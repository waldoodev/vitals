//! Pings use structured observations, never commands, prompt text or raw log lines.
use crate::view::Snapshot;
use crate::{claude, codex, store, util};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    loaded: bool,
    lifetime: Option<(i64, Option<i64>)>,
    pub job: String,
    pub session: Option<String>,
    pub thread: Option<String>,
    pub agent: String,
    pub title: String,
    pub pid: Option<u32>,
    pub facts: Facts,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pid: Option<u32>,
    percent: Option<u8>,
    counts: Option<(u64, u64)>,
    changed: Option<i64>,
    state: String,
    task: Option<String>,
}

impl Facts {
    pub(crate) fn for_job(
        task: Option<&str>,
        pid: Option<u32>,
        pids: &[u32],
        state: crate::monitor::State,
        progress: Option<&crate::progress::Progress>,
        at: i64,
    ) -> Self {
        Self {
            pid: pid
                .filter(|n| pids.contains(n))
                .or_else(|| pids.first().copied()),
            task: task.map(str::to_owned),
            state: state.tag().to_owned(),
            counts: progress.and_then(|p| p.done.zip(p.total)),
            percent: progress.map(|p| p.percent),
            changed: progress.map(|p| (at - p.changed_at).max(0)),
        }
    }

    pub(crate) fn message(&self, fix: bool) -> String {
        if self.state == "SESSION" {
            return "Vitals session check. Report progress on your current jobs, what changed and any blockers. Read only. Do not modify, stop or restart anything.".into();
        }
        let mut info = "Vitals".to_owned();
        if let Some(task) = &self.task
            && task.len() <= 40
            && task.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            info.push_str(&format!(" task {task}"));
        }
        if let Some(pid) = self.pid {
            info.push_str(&format!(" PID {pid}"))
        }
        if self.state.len() <= 10 && self.state.bytes().all(|c| c.is_ascii_uppercase()) {
            info.push_str(&format!(" ({})", self.state))
        }
        if let Some(p) = self.percent {
            info.push_str(&format!(" at {p}%"));
            if let Some((n, t)) = self.counts {
                info.push_str(&format!(" ({n}/{t})"))
            }
            if let Some(age) = self.changed {
                info.push_str(&format!(", last change {} ago", util::dur(age)))
            }
        }
        let ask = if fix {
            "Diagnose this job and fix the cause if safe. Confirm the job identity and latest checkpoint first. Ask before stopping, restarting or deleting anything. Do not start a duplicate. Report what changed."
        } else {
            "Check progress and report what changed, any blocker and the next step. Read only. Do not modify, stop or restart the job."
        };
        format!("{info}. {ask}")
    }
}

impl Draft {
    pub fn new(s: &Snapshot, key: &str) -> Option<Self> {
        if let Some(session) = key.strip_prefix('@') {
            let owner = s.sessions.iter().find(|s| s.key == session)?;
            return Some(Self {
                job: key.to_owned(),
                lifetime: None,
                session: Some(session.into()),
                agent: owner.agent.clone(),
                title: owner.title.clone(),
                thread: owner.thread.clone(),
                pid: owner.pid,
                loaded: owner.busy.is_some(),
                facts: Facts {
                    state: "SESSION".into(),
                    task: None,
                    pid: None,
                    counts: None,
                    percent: None,
                    changed: None,
                },
            });
        }
        let j = s.jobs.iter().find(|j| j.key == key)?;
        let owner = s
            .sessions
            .iter()
            .find(|x| Some(&x.key) == j.session.as_ref() && x.agent == j.agent);
        // A detached Claude process can be grouped by a command/time
        // heuristic. A plausible display group is not a delivery address.
        let linked = owner.filter(|_| {
            !(j.agent == "claude-code" && j.origin == crate::monitor::Origin::Detached)
        });
        Some(Self {
            loaded: owner.is_some_and(|s| s.busy.is_some()),
            job: key.to_owned(),
            lifetime: Some((j.started, j.ended)),
            session: j.session.clone(),
            agent: j.agent.clone(),
            title: owner
                .map(|x| x.title.clone())
                .unwrap_or_else(|| "Unlinked job".into()),
            thread: linked.and_then(|x| x.thread.clone()),
            pid: owner.and_then(|x| x.pid),
            facts: Facts::for_job(
                key.strip_prefix("task:"),
                j.main_pid,
                &j.pids,
                j.state,
                j.progress.as_ref(),
                s.at,
            ),
        })
    }
    pub fn message(&self, fix: bool) -> String {
        self.facts.message(fix)
    }
    pub fn matches(&self, s: &Snapshot) -> bool {
        Self::new(s, &self.job).is_some_and(|now| {
            self.session == now.session
                && self.lifetime == now.lifetime
                && (self.agent != "codex" || now.loaded)
                && self.thread == now.thread
                && self.pid == now.pid
                && self.agent == now.agent
                && self.facts.pid == now.facts.pid
        })
    }
    pub fn connected(&self) -> bool {
        let Some(id) = self.thread.as_deref().filter(|id| codex::valid_id(id)) else {
            return false;
        };
        match self.agent.as_str() {
            "codex" => self.loaded && codex::available(),
            "claude-code" => self.pid.is_some_and(|pid| online(&bridge(id, pid))),
            _ => false,
        }
    }
    pub fn send(&self, fix: bool) -> Result<&'static str, &'static str> {
        let id = self
            .thread
            .as_deref()
            .filter(|id| codex::valid_id(id))
            .ok_or("Session is not linked")?;
        match self.agent.as_str() {
            "codex" => codex::ping(id, &self.message(fix)),
            "claude-code" => post(
                id,
                self.pid.ok_or("Claude session unavailable")?,
                self.facts.clone(),
                fix,
            ),
            _ => Err("No connected agent. Copy the draft instead."),
        }
    }
}

pub fn copy(text: &str) -> Result<&'static str, &'static str> {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    let programs = &["clip.exe"][..];
    #[cfg(target_os = "macos")]
    let programs = &["pbcopy"][..];
    #[cfg(not(any(windows, target_os = "macos")))]
    let programs = &["wl-copy", "xclip", "xsel"][..];
    for program in programs {
        let mut cmd = Command::new(program);
        if *program == "xclip" {
            cmd.args(["-selection", "clipboard"]);
        }
        if *program == "xsel" {
            cmd.args(["--clipboard", "--input"]);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        if let Ok(mut c) = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let wrote = c
                .stdin
                .take()
                .is_some_and(|mut w| w.write_all(text.as_bytes()).is_ok());
            if c.wait().is_ok_and(|s| s.success()) && wrote {
                return Ok("Copied. Paste into the intended session. Nothing sent.");
            }
        }
    }
    Err("Clipboard unavailable. Nothing sent.")
}

// A Claude channel has a separate local mailbox for each session and PID.
// Only a typed, short-lived request can cross the bridge. No arbitrary text.
#[derive(Serialize, Deserialize)]
struct Request {
    at: i64,
    fix: bool,
    facts: Facts,
}
fn bridge(id: &str, pid: u32) -> PathBuf {
    store::data_dir()
        .join("channels")
        .join(format!("{pid}-{id}"))
}
fn online(path: &std::path::Path) -> bool {
    path.join("online")
        .metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() < 5))
}
fn current(pid: u32) -> Option<String> {
    claude::windows(&claude::config_dir()?)
        .into_iter()
        .find(|w| w.pid == pid && codex::valid_id(&w.session_id))
        .map(|w| w.session_id)
}
fn post(id: &str, pid: u32, facts: Facts, fix: bool) -> Result<&'static str, &'static str> {
    let dir = bridge(id, pid);
    if !online(&dir) || current(pid).as_deref() != Some(id) {
        return Err("Claude channel unavailable. Copy the draft instead.");
    }
    let req = Request {
        at: util::now_ms(),
        fix,
        facts,
    };
    let msg = dir.join(format!("{}-{}.json", req.at, std::process::id()));
    store::write_json(&msg, &req).map_err(|_| "Could not queue ping")?;
    let ack = msg.with_extension("ack");
    for _ in 0..35 {
        std::thread::sleep(Duration::from_millis(100));
        if ack.exists() {
            let _ = std::fs::remove_file(ack);
            return Ok("Forwarded to Claude channel. Agent receipt unconfirmed.");
        }
    }
    let _ = std::fs::remove_file(msg);
    Err("Channel delivery unconfirmed. Check before retrying.")
}
fn emit(value: serde_json::Value) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}").and_then(|_| out.flush()).is_ok()
}
fn relay(pid: u32) {
    let mut last = 0;
    loop {
        std::thread::sleep(Duration::from_millis(350));
        let Some(id) = current(pid) else { continue };
        let dir = bridge(&id, pid);
        if util::now() != last {
            last = util::now();
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            if builder.recursive(true).create(&dir).is_err() {
                continue;
            }
            let _ = std::fs::write(dir.join("online"), b"");
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|x| x != "json")
                || !entry.file_type().is_ok_and(|t| t.is_file())
                || !entry.metadata().is_ok_and(|m| m.len() <= 2048)
            {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(req) = serde_json::from_slice::<Request>(&bytes) else {
                continue;
            };
            if std::fs::remove_file(&path).is_err()
                || !(0..3000).contains(&util::now_ms().saturating_sub(req.at))
                || current(pid) != Some(id.clone())
            {
                continue;
            }
            if !emit(
                serde_json::json!({"jsonrpc":"2.0","method":"notifications/claude/channel","params":{"content":req.facts.message(req.fix)}}),
            ) {
                return;
            }
            let _ = std::fs::write(path.with_extension("ack"), b"");
        }
    }
}
fn host_pid() -> Option<u32> {
    if let Some(pid) = std::env::var("CLAUDE_PID")
        .ok()
        .and_then(|n| n.parse::<u32>().ok())
    {
        return Some(pid);
    }
    // A native MCP subprocess may be launched without the Bash hook variables.
    // Only its direct parent can qualify, and relay() still checks the session file.
    let me = sysinfo::get_current_pid().ok()?;
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[me]),
        false,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    Some(system.process(me)?.parent()?.as_u32())
}

/// MCP over stdio. Claude must explicitly enable this channel for the session.
pub fn channel() -> i32 {
    use serde_json::{Value, json};
    let mut started = false;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = v["method"].as_str().unwrap_or("");
        if method == "notifications/initialized" && !started {
            started = true;
            if let Some(pid) = host_pid() {
                std::thread::spawn(move || relay(pid));
            } else {
                eprintln!("Vitals channel requires CLAUDE_PID from Claude Code.")
            }
        }
        let Some(id) = v.get("id") else { continue };
        let result = match method {
            "initialize" => {
                json!({"protocolVersion":v["params"]["protocolVersion"],"serverInfo":{"name":"vitals","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimental":{"claude/channel":{}}}})
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools":[]}),
            _ => {
                emit(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method"}}),
                );
                continue;
            }
        };
        if !emit(json!({"jsonrpc":"2.0","id":id,"result":result})) {
            break;
        }
    }
    0
}
