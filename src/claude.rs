//! Claude Code: which windows are open, and what each one started.
//!
//! Claude Code keeps two things on disk that tell the whole story:
//!
//! - `~/.claude/sessions/<pid>.json`, one file per open window: its process
//!   number, its session, its folder, its name, busy or idle;
//! - the transcript of each session, `~/.claude/projects/<folder>/<id>.jsonl`.
//!   It records each command the agent ran, each background task it started
//!   (with the file its output goes to), the note Claude gets when a task
//!   ends ("completed (exit code 0)"), and the reminders that tell the agent
//!   a task is "still running".
//!
//! Transcripts can be very large, so each one is read once and then only
//! what was added since.

use crate::util;
use aho_corasick::AhoCorasick;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Claude Code's own folder.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    home_dir().map(|home| home.join(".claude"))
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|_| cfg!(windows))
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// One open Claude Code window, as it describes itself.
#[derive(Clone, Debug)]
pub struct Window {
    pub pid: u32,
    pub session_id: String,
    /// Sessions this window had before (after /clear, the id changes).
    pub former: Vec<String>,
    pub cwd: PathBuf,
    pub name: Option<String>,
    /// "busy" or "idle".
    pub status: Option<String>,
    pub started: Option<i64>,
    /// When the process started, by Claude Code's own record.
    pub proc_start: Option<i64>,
    pub updated: Option<i64>,
}

/// Every window Claude Code has a record of. Some may have ended without
/// cleaning up; the caller checks the process.
pub fn windows(dir: &Path) -> Vec<Window> {
    let Ok(entries) = std::fs::read_dir(dir.join("sessions")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(pid) = v["pid"].as_u64() else {
            continue;
        };
        let Some(session_id) = v["sessionId"].as_str() else {
            continue;
        };
        let former = v["formerNames"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|f| f["sessionId"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        out.push(Window {
            pid: pid as u32,
            session_id: session_id.to_string(),
            former,
            cwd: PathBuf::from(v["cwd"].as_str().unwrap_or("")),
            name: v["name"].as_str().map(String::from),
            status: v["status"].as_str().map(String::from),
            started: v["startedAt"].as_i64().map(|ms| ms / 1000),
            proc_start: v["procStart"].as_str().and_then(filetime_secs),
            updated: v["updatedAt"].as_i64().map(|ms| ms / 1000),
        });
    }
    out.sort_by_key(|w| w.started.unwrap_or(0));
    out
}

/// Windows keeps process start times in 100-nanosecond steps since 1601.
fn filetime_secs(text: &str) -> Option<i64> {
    let raw: u64 = text.parse().ok()?;
    if raw < 100_000_000_000_000_000 {
        return None;
    }
    Some((raw / 10_000_000) as i64 - 11_644_473_600)
}

/// Where Claude Code keeps the transcript of a session started in `cwd`.
pub fn transcript_path(dir: &Path, cwd: &Path, session_id: &str) -> Option<PathBuf> {
    let projects = dir.join("projects");
    let folder: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let direct = projects.join(&folder).join(format!("{session_id}.jsonl"));
    if direct.is_file() {
        return Some(direct);
    }
    // The folder name rule has changed between versions: look everywhere.
    let entries = std::fs::read_dir(&projects).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// The transcripts of the subagents of a session, newest first.
pub fn subagent_transcripts(transcript: &Path, newer_than: i64) -> Vec<(String, PathBuf)> {
    let Some(stem) = transcript.file_stem() else {
        return Vec::new();
    };
    let Some(parent) = transcript.parent() else {
        return Vec::new();
    };
    let dir = parent.join(stem).join("subagents");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(id) = name
            .strip_prefix("agent-")
            .and_then(|n| n.strip_suffix(".jsonl"))
        else {
            continue;
        };
        let modified = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .map(util::unix_of)
            .unwrap_or(0);
        if modified >= newer_than {
            out.push((id.to_string(), path));
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    Shell,
    Agent,
}

/// A background task, as the transcript tells it.
#[derive(Clone, Debug)]
pub struct Task {
    pub id: String,
    pub kind: TaskKind,
    pub title: String,
    pub command: String,
    pub output: Option<PathBuf>,
    pub started: i64,
    pub ended: Option<i64>,
    /// "completed", "failed", "killed", ...
    pub end_status: Option<String>,
    pub exit_code: Option<i64>,
    /// The last moment Claude was reminded the task is "still running".
    pub believed_running_at: Option<i64>,
    /// The subagent that started it, if one did.
    pub by_agent: Option<String>,
}

impl Task {
    /// Whether an end at `at` is news. A subagent can be resumed and end
    /// again; one end is often told twice within a moment.
    fn ends_anew(&self, at: i64) -> bool {
        self.ended
            .is_none_or(|before| self.kind == TaskKind::Agent && at > before + SAME_END)
    }

    /// A stopped or finished subagent that got a new message runs again.
    pub(crate) fn resume(&mut self, at: i64) {
        if self.kind == TaskKind::Agent && self.ended.is_some_and(|ended| ended <= at) {
            self.ended = None;
            self.end_status = None;
            self.exit_code = None;
        }
    }

    /// A parent transcript may only have a notification, while the subagent
    /// has the command and start time. Preserve the earliest start and the
    /// first known outcome regardless of which transcript was polled first.
    pub(crate) fn merge(&mut self, other: &Self) {
        self.started = self.started.min(other.started);
        self.believed_running_at = self.believed_running_at.max(other.believed_running_at);
        if self.ended.is_none() && other.ended.is_some() {
            self.ended = other.ended;
            self.end_status.clone_from(&other.end_status);
            self.exit_code = other.exit_code;
        }
        if self.command.is_empty() {
            self.command.clone_from(&other.command);
        }
        if self.title.is_empty() {
            self.title.clone_from(&other.title);
        }
        if self.output.is_none() {
            self.output.clone_from(&other.output);
        }
        if self.by_agent.is_none() {
            self.by_agent.clone_from(&other.by_agent);
        }
    }
}

/// A command the agent ran, background or not.
#[derive(Clone, Debug)]
pub struct Command {
    pub id: String,
    pub command: String,
    pub description: String,
    pub at: i64,
    pub background: bool,
    /// Its result has come back: a command the agent waited for is over.
    pub answered: bool,
    /// The background task it started.
    pub task: Option<String>,
}

/// What a background subagent was asked, until its result arrives.
#[derive(Clone, Debug)]
struct AgentCall {
    description: String,
    at: i64,
    background: bool,
}

pub struct Transcript {
    pub path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    pub commands: Vec<Command>,
    pub tasks: HashMap<String, Task>,
    agent_calls: HashMap<String, AgentCall>,
    /// When a subagent was last resumed. It may be another transcript that
    /// knows the subagent itself.
    pub resumed: HashMap<String, i64>,
    /// The notices already read. Claude Code writes each one down several
    /// times, and a late copy must not end a resumed subagent again.
    notices: HashSet<u64>,
    pub modified: Option<i64>,
    pub size: u64,
    /// The subagent this transcript belongs to, for a subagent's own.
    pub by_agent: Option<String>,
    /// When the last line was written, by the line's own time.
    pub last_line_at: Option<i64>,
}

/// Commands older than this are no longer matched to running programs.
const COMMANDS_KEPT: usize = 3000;
/// Two reports of an end this close together are about the same end.
const SAME_END: i64 = 5;

impl Transcript {
    pub fn new(path: PathBuf, by_agent: Option<String>) -> Transcript {
        Transcript {
            path,
            offset: 0,
            partial: Vec::new(),
            commands: Vec::new(),
            tasks: HashMap::new(),
            agent_calls: HashMap::new(),
            resumed: HashMap::new(),
            notices: HashSet::new(),
            modified: None,
            size: 0,
            by_agent,
            last_line_at: None,
        }
    }

    /// Reads what was added since the last look, at most `budget` bytes.
    pub fn poll(&mut self, budget: u64) {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return;
        };
        let size = meta.len();
        if size < self.offset {
            // A rotated file can reuse the same path and task IDs. Nothing
            // from the previous transcript belongs to the new one.
            *self = Self::new(self.path.clone(), self.by_agent.clone());
        }
        self.size = size;
        self.modified = meta.modified().ok().map(util::unix_of);
        if size == self.offset {
            return;
        }
        let Ok(mut file) = File::open(&self.path) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let want = (size - self.offset).min(budget);
        let mut chunk = Vec::with_capacity(want as usize);
        if file.take(want).read_to_end(&mut chunk).is_err() {
            return;
        }
        self.offset += chunk.len() as u64;
        self.partial.extend_from_slice(&chunk);
        let Some(cut) = self.partial.iter().rposition(|b| *b == b'\n') else {
            return;
        };
        let rest = self.partial.split_off(cut + 1);
        let whole = std::mem::replace(&mut self.partial, rest);
        for line in whole.split(|b| *b == b'\n') {
            if !line.is_empty() {
                self.line(line);
            }
        }
        if self.commands.len() > COMMANDS_KEPT {
            let extra = self.commands.len() - COMMANDS_KEPT;
            self.commands.drain(..extra);
        }
    }

    /// Whether the whole file has been read.
    pub fn caught_up(&self) -> bool {
        self.offset >= self.size
    }

    fn line(&mut self, raw: &[u8]) {
        // One pass over the line finds every word that matters; most lines
        // have none and are skipped without parsing.
        let mut seen = 0u16;
        for m in NEEDLES.find_overlapping_iter(raw) {
            seen |= 1 << m.pattern().as_u32();
        }
        let has = |n: Needle| seen & (1 << n as u16) != 0;
        let at = line_time(raw);
        if let Some(at) = at {
            self.last_line_at = Some(at);
        }
        if seen == 0 {
            return;
        }
        let at = at.or(self.last_line_at).unwrap_or(0);
        if has(Needle::ToolResult) {
            self.answers(raw);
        }
        if has(Needle::Notification)
            && let Ok(v) = serde_json::from_slice::<Value>(raw)
        {
            // Only notices Claude Code delivered, not the same words inside
            // something the agent wrote or a command printed.
            let mut texts = Vec::new();
            notification_texts(&v, &mut texts);
            for text in texts {
                self.notifications(&text, at);
            }
        }
        let tool_use = has(Needle::ToolUse);
        let shell = has(Needle::Bash) || has(Needle::PowerShell);
        let agent = has(Needle::Agent) || has(Needle::Task);
        let started = has(Needle::BackgroundTask) || has(Needle::AgentId);
        let status = has(Needle::TaskStatus);
        // The agent stopped a task itself (TaskStop, KillShell): no
        // notification follows.
        let stopped = has(Needle::Stopped) || has(Needle::Killed);
        let resumed = has(Needle::Resumed);
        if !(tool_use && (shell || agent)) && !started && !status && !stopped && !resumed {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(raw) else {
            return;
        };
        if stopped {
            let result = &v["toolUseResult"];
            let id = result["task_id"]
                .as_str()
                .or_else(|| result["shell_id"].as_str());
            if let Some(task) = id.and_then(|id| self.tasks.get_mut(id))
                && task.ends_anew(at)
            {
                task.ended = Some(at);
                task.end_status = Some("stopped by the agent".into());
            }
        }
        if resumed && let Some(id) = v["toolUseResult"]["resumedAgentId"].as_str() {
            self.resumed.insert(id.to_string(), at);
            if let Some(task) = self.tasks.get_mut(id) {
                task.resume(at);
            }
        }
        if tool_use && (shell || agent) {
            self.tool_uses(&v, at);
        }
        if started {
            self.results(&v, at);
        }
        if status {
            self.task_status(&v, at);
        }
    }

    /// A result has come back. Its line holds the whole output, so only the
    /// number of the command is looked up in it.
    fn answers(&mut self, raw: &[u8]) {
        for at in memchr::memmem::find_iter(raw, TOOL_RESULT) {
            let id = &raw[at + TOOL_RESULT.len()..];
            let Some(end) = memchr::memchr(b'"', id) else {
                return;
            };
            if let Some(command) = self
                .commands
                .iter_mut()
                .rev()
                .find(|c| c.id.as_bytes() == &id[..end])
            {
                command.answered = true;
            }
        }
    }

    fn tool_uses(&mut self, v: &Value, at: i64) {
        let Some(items) = v["message"]["content"].as_array() else {
            return;
        };
        for item in items {
            if item["type"] != "tool_use" {
                continue;
            }
            let id = item["id"].as_str().unwrap_or("").to_string();
            let input = &item["input"];
            // Written as true or as "true".
            let flag = &input["run_in_background"];
            let background = flag.as_bool().unwrap_or(false) || flag.as_str() == Some("true");
            match item["name"].as_str() {
                Some("Bash" | "PowerShell") => {
                    let Some(command) = input["command"].as_str() else {
                        continue;
                    };
                    self.commands.push(Command {
                        id,
                        command: command.to_string(),
                        description: input["description"].as_str().unwrap_or("").to_string(),
                        at,
                        background,
                        answered: false,
                        task: None,
                    });
                }
                Some("Agent" | "Task") => {
                    self.agent_calls.insert(
                        id,
                        AgentCall {
                            description: input["description"]
                                .as_str()
                                .unwrap_or("subagent")
                                .to_string(),
                            at,
                            background,
                        },
                    );
                }
                _ => {}
            }
        }
    }

    fn results(&mut self, v: &Value, at: i64) {
        let result = &v["toolUseResult"];
        if !result.is_object() {
            return;
        }
        let tool_use_id = v["message"]["content"]
            .as_array()
            .and_then(|items| items.iter().find_map(|i| i["tool_use_id"].as_str()))
            .unwrap_or("")
            .to_string();
        if let Some(command) = self.commands.iter_mut().rev().find(|c| c.id == tool_use_id) {
            command.answered = true;
            command.task = result["backgroundTaskId"].as_str().map(str::to_string);
        }
        if let Some(task_id) = result["backgroundTaskId"].as_str() {
            let command = self.commands.iter().rev().find(|c| c.id == tool_use_id);
            let output = result["backgroundOutputPath"].as_str().map(PathBuf::from);
            let task = self
                .tasks
                .entry(task_id.to_string())
                .or_insert_with(|| Task {
                    id: task_id.to_string(),
                    kind: TaskKind::Shell,
                    title: String::new(),
                    command: String::new(),
                    output: None,
                    started: at,
                    ended: None,
                    end_status: None,
                    exit_code: None,
                    believed_running_at: None,
                    by_agent: None,
                });
            if let Some(command) = command {
                task.command = command.command.clone();
                task.title = command.description.clone();
                task.started = command.at.min(at).max(1);
            }
            if output.is_some() {
                task.output = output;
            }
            task.by_agent = self.by_agent.clone();
        }
        if let Some(agent_id) = result["agentId"].as_str() {
            let Some(call) = self.agent_calls.get(&tool_use_id).cloned() else {
                return;
            };
            let launched = result["isAsync"].as_bool() == Some(true)
                || result["status"].as_str() == Some("async_launched");
            if !call.background && !launched {
                return;
            }
            let output = self
                .tasks
                .values()
                .find_map(|t| t.output.clone())
                .and_then(|o| o.parent().map(|dir| dir.join(format!("{agent_id}.output"))));
            self.tasks
                .entry(agent_id.to_string())
                .or_insert_with(|| Task {
                    id: agent_id.to_string(),
                    kind: TaskKind::Agent,
                    title: call.description.clone(),
                    command: call.description.clone(),
                    output,
                    started: call.at.max(1),
                    ended: None,
                    end_status: None,
                    exit_code: None,
                    believed_running_at: None,
                    by_agent: self.by_agent.clone(),
                });
        }
    }

    fn task_status(&mut self, v: &Value, at: i64) {
        let a = &v["attachment"];
        let Some(id) = a["taskId"].as_str() else {
            return;
        };
        let status = a["status"].as_str().unwrap_or("");
        let kind = if a["taskType"].as_str().is_some_and(|t| t.contains("agent")) {
            TaskKind::Agent
        } else {
            TaskKind::Shell
        };
        let task = self.tasks.entry(id.to_string()).or_insert_with(|| Task {
            id: id.to_string(),
            kind,
            title: a["description"].as_str().unwrap_or("").to_string(),
            command: a["shell"]["command"].as_str().unwrap_or("").to_string(),
            output: a["outputFilePath"].as_str().map(PathBuf::from),
            started: at,
            ended: None,
            end_status: None,
            exit_code: None,
            believed_running_at: None,
            by_agent: self.by_agent.clone(),
        });
        if task.title.is_empty() {
            task.title = a["description"].as_str().unwrap_or("").to_string();
        }
        if task.command.is_empty() {
            task.command = a["shell"]["command"].as_str().unwrap_or("").to_string();
        }
        if task.output.is_none() {
            task.output = a["outputFilePath"].as_str().map(PathBuf::from);
        }
        if status == "running" {
            task.believed_running_at = Some(task.believed_running_at.unwrap_or(0).max(at));
        } else if !status.is_empty() && task.ended.is_none() {
            task.ended = Some(at);
            task.end_status = Some(status.to_string());
        }
    }

    fn notifications(&mut self, text: &str, at: i64) {
        let mut rest = text;
        while let Some(start) = rest.find("<task-notification>") {
            let body = &rest[start..];
            let end = body
                .find("</task-notification>")
                .map(|e| e + 20)
                .unwrap_or(body.len());
            let one = &body[..end];
            rest = &body[end..];
            let mut hash = DefaultHasher::new();
            one.hash(&mut hash);
            if !self.notices.insert(hash.finish()) {
                continue;
            }
            let Some(id) = tag(one, "task-id") else {
                continue;
            };
            let status = tag(one, "status").unwrap_or_default();
            let summary = tag(one, "summary").unwrap_or_default();
            let exit_code = summary.find("exit code ").and_then(|i| {
                let digits: String = summary[i + 10..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '-')
                    .collect();
                digits.parse::<i64>().ok()
            });
            let output = tag(one, "output-file").map(|p| PathBuf::from(p.replace("\\\\", "\\")));
            let kind = if id.starts_with('a') && id.len() > 12 {
                TaskKind::Agent
            } else {
                TaskKind::Shell
            };
            let task = self.tasks.entry(id.clone()).or_insert_with(|| Task {
                id: id.clone(),
                kind,
                title: String::new(),
                command: String::new(),
                output: output.clone(),
                started: at,
                ended: None,
                end_status: None,
                exit_code: None,
                believed_running_at: None,
                by_agent: self.by_agent.clone(),
            });
            if task.title.is_empty() {
                // `Background command "Find the helper" completed (exit code 0)`
                if let Some(open) = summary.find('"')
                    && let Some(close) = summary[open + 1..].find('"')
                {
                    task.title = summary[open + 1..open + 1 + close].to_string();
                }
            }
            if status == "running" {
                continue;
            }
            // A notice with no status is news about a running task ("appears
            // to be waiting for interactive input"), unless it says it ended.
            let lower = summary.to_lowercase();
            let says_ended = [
                "completed",
                "failed",
                "exited",
                "stopped",
                "killed",
                "finished",
            ]
            .iter()
            .any(|w| lower.contains(w));
            if status.is_empty() && !says_ended {
                continue;
            }
            if task.ends_anew(at) {
                task.ended = Some(at);
                // With no status, the summary's own word says how.
                let from_summary = ["completed", "failed", "killed", "stopped"]
                    .into_iter()
                    .find(|w| lower.contains(w))
                    .unwrap_or("ended");
                task.end_status = Some(if status.is_empty() {
                    from_summary.into()
                } else {
                    status
                });
                task.exit_code = exit_code;
            }
        }
    }
}

/// The texts in a transcript line that are task notices Claude Code
/// delivered: not what the agent wrote (its messages and tool calls), and
/// not what a tool printed (a file or a log that holds such a notice).
fn notification_texts(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("assistant")
                || map.get("type").and_then(Value::as_str) == Some("tool_result")
                || map.get("type").and_then(Value::as_str) == Some("tool_use")
            {
                return;
            }
            for (key, value) in map {
                if key == "toolUseResult" || key == "input" {
                    continue;
                }
                notification_texts(value, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                notification_texts(item, out);
            }
        }
        Value::String(text) if text.contains("<task-notification>") => out.push(text.clone()),
        _ => {}
    }
}

fn tag(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = text.find(&open)? + open.len();
    let len = text[start..].find(&close)?;
    Some(text[start..start + len].to_string())
}

/// The words that make a transcript line worth reading, in the order of
/// `NEEDLES`.
#[derive(Clone, Copy)]
enum Needle {
    Notification,
    ToolUse,
    Bash,
    PowerShell,
    Agent,
    Task,
    BackgroundTask,
    AgentId,
    TaskStatus,
    Stopped,
    Killed,
    ToolResult,
    Resumed,
}

/// Inside a text the quotes would be escaped, so this is never a quotation.
const TOOL_RESULT: &[u8] = b"\"tool_use_id\":\"";

static NEEDLES: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::new([
        "<task-notification>",
        "\"type\":\"tool_use\"",
        "\"name\":\"Bash\"",
        "\"name\":\"PowerShell\"",
        "\"name\":\"Agent\"",
        "\"name\":\"Task\"",
        "\"backgroundTaskId\"",
        "\"agentId\"",
        "\"type\":\"task_status\"",
        "Successfully stopped task",
        "Successfully killed shell",
        "\"tool_use_id\":\"",
        "\"resumedAgentId\"",
    ])
    .expect("valid")
});

/// The `"timestamp"` of a transcript line, without reading all of it.
fn line_time(raw: &[u8]) -> Option<i64> {
    let needle = b"\"timestamp\":\"";
    let at = memchr::memmem::rfind(raw, needle)? + needle.len();
    let end = raw[at..].iter().position(|b| *b == b'"')?;
    util::parse_time(std::str::from_utf8(&raw[at..at + end]).ok()?)
}

/// One transcript line as what the agent did: "Bash: npm test",
/// "Read: src/cart.js", its words, and errors that came back.
pub fn summarize_line(line: &str) -> Vec<String> {
    let line = line.trim();
    if line.is_empty() {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let one_line = |text: &str, width: usize| -> String {
        let first = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        util::fit(first, width)
    };
    match v["type"].as_str() {
        Some("assistant") => {
            for item in v["message"]["content"].as_array().into_iter().flatten() {
                match item["type"].as_str() {
                    Some("text") => {
                        let text = item["text"].as_str().unwrap_or("");
                        if !text.trim().is_empty() {
                            out.push(format!("says: {}", one_line(text, 200)));
                        }
                    }
                    Some("tool_use") => {
                        let name = item["name"].as_str().unwrap_or("tool");
                        let input = &item["input"];
                        let detail = [
                            "command",
                            "file_path",
                            "path",
                            "pattern",
                            "url",
                            "query",
                            "description",
                            "prompt",
                        ]
                        .iter()
                        .find_map(|key| input[*key].as_str())
                        .unwrap_or("");
                        out.push(format!("{name}: {}", one_line(detail, 200)));
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            for item in v["message"]["content"].as_array().into_iter().flatten() {
                if item["type"] == "tool_result" && item["is_error"].as_bool() == Some(true) {
                    let text = match &item["content"] {
                        Value::String(s) => s.clone(),
                        Value::Array(parts) => parts
                            .iter()
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                        _ => String::new(),
                    };
                    out.push(format!("error: {}", one_line(&text, 200)));
                }
            }
        }
        _ => {}
    }
    out
}

/// Whether a command line is Claude Code's shell wrapper, which gets the
/// real command on stdin or in a variable and so does not show it.
pub fn is_wrapper(cmdline: &str) -> bool {
    [
        "__claude",
        "__CLAUDE",
        "CLAUDE_CODE_SHELL",
        "shell-snapshots",
    ]
    .iter()
    .any(|mark| cmdline.contains(mark))
        || cmdline.to_ascii_lowercase().contains("conhost.exe")
}

/// Whether a shell was started to be ready for the next command. It reads
/// the command when there is one, and ends after some 15 seconds without.
/// So it can be older than what it runs, and may never run anything.
pub fn waits_for_a_command(cmdline: &str) -> bool {
    cmdline.contains("__claude_line")
}

/// Extract the command from a Claude Code `bash -c "... eval '<command>' ..."` wrapper.
pub fn command_in_shell(cmdline: &str) -> Option<String> {
    let start = cmdline.find("eval '")? + 6;
    let rest = &cmdline[start..];
    let mut out = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\'' {
            // `'\''` is how a quote inside the command is written.
            if rest[i..].starts_with("'\\''") {
                out.push('\'');
                chars.next();
                chars.next();
                chars.next();
                continue;
            }
            // Newer versions hand the command over on stdin: the line only
            // names the variable that holds it.
            if out.contains("__claude_line") {
                return None;
            }
            return Some(out);
        }
        out.push(c);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript(lines: &[&str]) -> Transcript {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut t = Transcript::new(path, None);
        t.poll(1 << 30);
        t
    }

    #[test]
    fn a_background_task_is_followed_from_start_to_end() {
        let t = transcript(&[
            r#"{"type":"assistant","timestamp":"2026-12-18T17:31:10.000Z","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"python -u watch.py q3 600","description":"Watch queue q3","run_in_background":true}}]}}"#,
            r#"{"type":"user","timestamp":"2026-12-18T17:31:12.814Z","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"Command running in background with ID: bwq"}]},"toolUseResult":{"stdout":"","backgroundTaskId":"bwq","backgroundOutputPath":"C:\\tmp\\tasks\\bwq.output"}}"#,
            r#"{"type":"attachment","timestamp":"2026-12-18T18:32:00.763Z","attachment":{"type":"task_status","taskId":"bwq","taskType":"local_bash","description":"Watch queue q3","status":"running","outputFilePath":"C:\\tmp\\tasks\\bwq.output"}}"#,
        ]);
        // The command knows the task it started, and that it is answered.
        assert!(t.commands[0].answered);
        assert_eq!(t.commands[0].task.as_deref(), Some("bwq"));
        let task = &t.tasks["bwq"];
        assert_eq!(task.title, "Watch queue q3");
        assert_eq!(task.command, "python -u watch.py q3 600");
        assert_eq!(
            task.output.as_deref(),
            Some(Path::new("C:\\tmp\\tasks\\bwq.output"))
        );
        assert!(task.ended.is_none());
        assert!(task.believed_running_at.is_some());
        assert_eq!(t.commands.len(), 1);
    }

    /// Seen on 2026-12-19: `run_in_background` written as "true", a string.
    /// The subagent is still known from the start.
    #[test]
    fn a_subagent_started_with_a_string_flag_is_known_from_the_start() {
        let t = transcript(&[
            r#"{"type":"assistant","timestamp":"2026-12-19T05:33:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_9","name":"Agent","input":{"description":"Money test","prompt":"x","run_in_background":"true"}}]}}"#,
            r#"{"type":"user","timestamp":"2026-12-19T05:33:07.654Z","message":{"content":[{"tool_use_id":"toolu_9","type":"tool_result","content":[{"type":"text","text":"Async agent launched successfully."}]}]},"toolUseResult":{"isAsync":true,"status":"async_launched","agentId":"a7581374f85f3709c","description":"Money test"}}"#,
        ]);
        let task = &t.tasks["a7581374f85f3709c"];
        assert_eq!(task.kind, TaskKind::Agent);
        assert_eq!(task.title, "Money test");
        assert_eq!(
            task.started,
            util::parse_time("2026-12-19T05:33:00.000Z").unwrap()
        );
    }

    #[test]
    fn a_task_the_agent_stopped_is_ended() {
        let t = transcript(&[
            r#"{"type":"assistant","timestamp":"2026-12-18T17:31:10.000Z","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"python -u watch.py q3 600","description":"Watch queue q3","run_in_background":true}}]}}"#,
            r#"{"type":"user","timestamp":"2026-12-18T17:31:12.814Z","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"Command running in background with ID: bwq"}]},"toolUseResult":{"stdout":"","backgroundTaskId":"bwq","backgroundOutputPath":"C:\\tmp\\tasks\\bwq.output"}}"#,
            r#"{"type":"user","timestamp":"2026-12-18T17:40:00.000Z","message":{"content":[{"tool_use_id":"toolu_2","type":"tool_result","content":"{\"message\":\"Successfully stopped task: bwq (python -u watch.py q3 600)\"}"}]},"toolUseResult":{"message":"Successfully stopped task: bwq (python -u watch.py q3 600)","task_id":"bwq","task_type":"local_bash","command":"python -u watch.py q3 600"}}"#,
        ]);
        let task = &t.tasks["bwq"];
        assert!(task.ended.is_some());
        assert_eq!(task.end_status.as_deref(), Some("stopped by the agent"));
    }

    const AGENT_STARTED: &str = r#"{"type":"user","timestamp":"2026-12-22T11:55:53.000Z","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":[{"type":"text","text":"Async agent launched successfully."}]}]},"toolUseResult":{"isAsync":true,"status":"async_launched","agentId":"ae76c9a43aa307ba3","description":"Readers"}}"#;
    const AGENT_ASKED: &str = r#"{"type":"assistant","timestamp":"2026-12-22T11:55:52.000Z","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{"description":"Readers","prompt":"x","run_in_background":true}}]}}"#;
    const AGENT_RESUMED: &str = r#"{"type":"user","timestamp":"2026-12-22T12:31:30.989Z","message":{"content":[{"tool_use_id":"toolu_3","type":"tool_result","content":"ok"}]},"toolUseResult":{"success":true,"message":"Resuming agent ae76c9a","resumedAgentId":"ae76c9a43aa307ba3"}}"#;

    fn agent_notice(time: &str, status: &str, result: &str) -> String {
        format!(
            r#"{{"type":"queue-operation","operation":"enqueue","timestamp":"2026-12-22T{time}.000Z","content":"<task-notification>\n<task-id>ae76c9a43aa307ba3</task-id>\n<status>{status}</status>\n<summary>Agent \"Readers\" {status}</summary>\n<result>{result}</result>\n</task-notification>"}}"#
        )
    }

    /// Seen on 2026-12-22: nine subagents were paused at 13:30 and resumed a
    /// minute later. Their shells were called LEFT from then on.
    #[test]
    fn a_resumed_subagent_runs_until_its_next_end() {
        let killed = agent_notice("12:30:13", "killed", "half");
        // The copy the agent gets to read can come after the resume.
        let late_copy = killed.replace("12:30:13", "12:31:50");
        let mut lines = vec![AGENT_ASKED, AGENT_STARTED, &killed];
        assert!(
            transcript(&lines).tasks["ae76c9a43aa307ba3"]
                .ended
                .is_some()
        );
        lines.extend([AGENT_RESUMED, late_copy.as_str()]);
        let t = transcript(&lines);
        assert!(t.tasks["ae76c9a43aa307ba3"].ended.is_none());
        assert!(t.resumed.contains_key("ae76c9a43aa307ba3"));
        let done = agent_notice("12:50:00", "completed", "all of it");
        lines.push(&done);
        let t = transcript(&lines);
        let task = &t.tasks["ae76c9a43aa307ba3"];
        assert_eq!(task.end_status.as_deref(), Some("completed"));
        assert_eq!(task.ended, util::parse_time("2026-12-22T12:50:00.000Z"));
    }

    /// A subagent can end more than once, also when nothing told of the
    /// resume. The latest end counts.
    #[test]
    fn the_latest_end_of_a_subagent_counts() {
        let first = agent_notice("12:10:00", "completed", "one");
        let second = agent_notice("12:20:00", "completed", "two");
        let t = transcript(&[AGENT_ASKED, AGENT_STARTED, &first, &second]);
        assert_eq!(
            t.tasks["ae76c9a43aa307ba3"].ended,
            util::parse_time("2026-12-22T12:20:00.000Z")
        );
    }

    #[test]
    fn the_end_note_closes_a_task_with_its_exit_code() {
        let t = transcript(&[
            r#"{"type":"user","timestamp":"2026-12-18T10:00:00.000Z","message":{"content":"<task-notification>\n<task-id>bwn</task-id>\n<tool-use-id>toolu_9</tool-use-id>\n<output-file>C:\\Users\\x\\bwn.output</output-file>\n<status>completed</status>\n<summary>Background command \"Find the helper\" completed (exit code 3)</summary>\n</task-notification>"}}"#,
        ]);
        let task = &t.tasks["bwn"];
        assert_eq!(task.end_status.as_deref(), Some("completed"));
        assert_eq!(task.exit_code, Some(3));
        assert_eq!(task.title, "Find the helper");
    }

    /// Claude Code tells the agent a task looks stuck at a prompt. The task
    /// still runs: that notice is not its end.
    #[test]
    fn a_waiting_for_input_notice_does_not_end_the_task() {
        let t = transcript(&[
            r#"{"type":"user","timestamp":"2026-12-19T04:44:00.000Z","message":{"content":"<task-notification>\n<task-id>b24</task-id>\n<tool-use-id>toolu_9</tool-use-id>\n<output-file>C:\\Users\\x\\b24.output</output-file>\n<summary>Background command \"Ask\" appears to be waiting for interactive input</summary>\n</task-notification>\nLast output:\nDelete them too? [y/N]"}}"#,
        ]);
        let task = &t.tasks["b24"];
        assert!(task.ended.is_none(), "{task:?}");
        assert_eq!(task.title, "Ask");
    }

    /// A notice quoted in what the agent wrote, or in what a command
    /// printed, is not a notice.
    #[test]
    fn notices_inside_tool_calls_and_their_output_are_not_read() {
        let t = transcript(&[
            r#"{"type":"assistant","timestamp":"2026-12-19T04:44:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Edit","input":{"new_string":"<task-notification>\n<task-id>bfake1</task-id>\n<status>completed</status>\n<summary>Background command \"Ask\" completed</summary>\n</task-notification>"}}]}}"#,
            r#"{"type":"user","timestamp":"2026-12-19T04:44:01.000Z","message":{"content":[{"tool_use_id":"toolu_2","type":"tool_result","content":"<task-notification>\n<task-id>bfake2</task-id>\n<status>completed</status>\n</task-notification>"}]}}"#,
        ]);
        assert!(t.tasks.is_empty(), "{:?}", t.tasks.keys());
    }

    #[test]
    fn a_command_is_answered_when_its_result_is_there() {
        let t = transcript(&[
            r#"{"type":"assistant","timestamp":"2026-12-18T17:31:10.000Z","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"cargo test"}},{"type":"tool_use","id":"toolu_2","name":"Bash","input":{"command":"cat notes.jsonl"}},{"type":"tool_use","id":"toolu_3","name":"PowerShell","input":{"command":"Get-Date"}}]}}"#,
            // The output of a command may quote a transcript.
            r#"{"type":"user","timestamp":"2026-12-18T17:31:12.000Z","message":{"content":[{"tool_use_id":"toolu_2","type":"tool_result","content":"{\"tool_use_id\":\"toolu_1\"}","is_error":false}]},"toolUseResult":{"stdout":"{\"tool_use_id\":\"toolu_1\"}","interrupted":false}}"#,
        ]);
        let answered: Vec<bool> = t.commands.iter().map(|c| c.answered).collect();
        assert_eq!(answered, [false, true, false]);
        let t = transcript(&[
            r#"{"type":"assistant","timestamp":"2026-12-18T17:31:10.000Z","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"sleep 1"}},{"type":"tool_use","id":"toolu_2","name":"Bash","input":{"command":"sleep 2"}}]}}"#,
            // Two results in one line.
            r#"{"type":"user","timestamp":"2026-12-18T17:31:12.000Z","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"ok"},{"tool_use_id":"toolu_2","type":"tool_result","content":"ok"}]}}"#,
        ]);
        assert!(t.commands.iter().all(|c| c.answered));
    }

    #[test]
    fn the_command_inside_claudes_shell_line_is_found() {
        let line = r#""C:\Program Files\Git\bin\bash.exe" -c "source /c/snap.sh && { eval 'cd /d/x && python -u w.py q3 600' < /dev/null; } && pwd""#;
        assert_eq!(
            command_in_shell(line).as_deref(),
            Some("cd /d/x && python -u w.py q3 600")
        );
        let quoted = r#"bash -c "eval 'echo '\''hi'\'' there' < /dev/null""#;
        assert_eq!(command_in_shell(quoted).as_deref(), Some("echo 'hi' there"));
        assert_eq!(command_in_shell("python job.py"), None);
    }

    #[test]
    fn process_start_times_of_windows_are_read() {
        // 134418511809676988 is 2026-12-16 00:33:00 in Windows' clock.
        let secs = filetime_secs("134418511809676988").unwrap();
        assert!((secs - 1_797_377_580).abs() <= 1);
    }
}
