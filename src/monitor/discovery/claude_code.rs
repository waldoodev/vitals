//! Claude Code records task IDs and commands in multiple transcripts.
//! Read each file once per scan, then match the resulting window to live jobs.

use super::{Scan, matching::fit, only_vitals, title};
use crate::claude::{self, Command, Task, TaskKind, Transcript};
use crate::monitor::{Found, GHOST_AFTER, Origin, Session, Settings, is_vitals, same_path};
use crate::procs::{Proc, Procs};
use crate::util;
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const TRANSCRIPT_BUDGET: u64 = 96 << 20;
const SUBAGENT_AGE: i64 = 3 * 86_400;
const TASK_AGE: i64 = 7 * 86_400;
/// A subagent that still writes this long after its end was resumed.
const WRITES_ON: i64 = 30;

/// Keep only the transcripts of live windows. In particular an unread tail
/// from a closed session must not keep one-shot commands waiting forever.
pub(super) fn windows<'a>(
    settings: &Settings,
    procs: &Procs,
    transcripts: &'a mut HashMap<PathBuf, Transcript>,
    now: i64,
) -> Vec<Window<'a>> {
    let Some(dir) = settings.claude_dir.as_deref() else {
        transcripts.clear();
        return Vec::new();
    };
    let mut active = HashSet::new();
    let mut sources = Vec::new();
    for info in claude::windows(dir) {
        let alive = procs.get(info.pid).is_some_and(|p| {
            p.alive
                && p.name.to_ascii_lowercase().contains("claude")
                && info.proc_start.is_none_or(|s| p.start.abs_diff(s) <= 5)
        });
        if !alive {
            continue;
        }
        let paths = paths_for(dir, &info, now);
        for (path, by_agent) in &paths {
            if active.insert(path.clone()) {
                transcripts
                    .entry(path.clone())
                    .or_insert_with(|| Transcript::new(path.clone(), by_agent.clone()))
                    .poll(TRANSCRIPT_BUDGET);
            }
        }
        sources.push((info, paths));
    }
    transcripts.retain(|path, _| active.contains(path));
    sources
        .into_iter()
        .map(|(info, paths)| {
            let mut window = Window::new(info);
            for (path, _) in &paths {
                window.resumes(&transcripts[path]);
            }
            for (path, by_agent) in paths {
                window.read(&transcripts[&path], by_agent);
            }
            window
        })
        .collect()
}

fn paths_for(dir: &Path, info: &claude::Window, now: i64) -> Vec<(PathBuf, Option<String>)> {
    let mut paths = Vec::new();
    // /clear leaves tasks from the previous session running in this window.
    for id in std::iter::once(&info.session_id).chain(&info.former) {
        let Some(path) = claude::transcript_path(dir, &info.cwd, id) else {
            continue;
        };
        for (agent, sub) in claude::subagent_transcripts(&path, now - SUBAGENT_AGE) {
            paths.push((sub, Some(agent)));
        }
        paths.push((path, None));
    }
    paths
}

/// Commands are borrowed because one long-lived window can have thousands.
pub(super) struct Window<'a> {
    info: claude::Window,
    key: String,
    last_activity: Option<i64>,
    caught_up: bool,
    subagent_files: HashMap<String, PathBuf>,
    /// When each subagent was last known to be at work again.
    resumed: HashMap<String, i64>,
    tasks: HashMap<String, Task>,
    commands: Vec<&'a Command>,
}

impl<'a> Window<'a> {
    fn new(info: claude::Window) -> Self {
        Self {
            key: format!("claude:{}", info.pid),
            info,
            last_activity: None,
            caught_up: true,
            subagent_files: HashMap::new(),
            resumed: HashMap::new(),
            tasks: HashMap::new(),
            commands: Vec::new(),
        }
    }

    pub(super) fn pid(&self) -> u32 {
        self.info.pid
    }

    pub(super) fn commands(&self) -> impl Iterator<Item = (&str, &Command)> {
        self.commands.iter().map(|&c| (self.key.as_str(), c))
    }

    /// Goes before `read`: the end of a subagent and its resume can stand in
    /// different transcripts. You can also resume one by writing to it
    /// yourself. Then only its own transcript, which grows again, tells.
    fn resumes(&mut self, log: &Transcript) {
        let told = log.resumed.iter().map(|(id, at)| (id, *at));
        let writes = log
            .by_agent
            .iter()
            .zip(log.last_line_at.map(|at| at - WRITES_ON));
        for (id, at) in told.chain(writes) {
            let last = self.resumed.entry(id.clone()).or_insert(at);
            *last = at.max(*last);
        }
    }

    fn read(&mut self, log: &'a Transcript, by_agent: Option<String>) {
        self.caught_up &= log.caught_up();
        if let Some(id) = by_agent {
            self.subagent_files.insert(id, log.path.clone());
        } else {
            self.last_activity = self.last_activity.max(log.modified);
        }
        self.commands.extend(&log.commands);
        for (id, task) in &log.tasks {
            let mut task = task.clone();
            if let Some(&at) = self.resumed.get(id) {
                task.resume(at);
            }
            match self.tasks.entry(id.clone()) {
                Entry::Occupied(mut stored) => stored.get_mut().merge(&task),
                Entry::Vacant(free) => {
                    free.insert(task);
                }
            }
        }
    }

    fn session(&self) -> Session {
        let info = &self.info;
        Session {
            key: self.key.clone(),
            thread: Some(info.session_id.clone()),
            agent: "claude-code".into(),
            pid: Some(info.pid),
            title: info
                .name
                .clone()
                .unwrap_or_else(|| info.cwd.to_string_lossy().into_owned()),
            cwd: Some(info.cwd.clone()),
            busy: info.status.as_deref().map(|s| s == "busy"),
            started: info.started,
            last_activity: self.last_activity,
        }
    }

    fn task(&self, task: &Task) -> Found {
        let agent_done = task
            .by_agent
            .as_ref()
            .and_then(|id| self.tasks.get(id))
            .filter(|t| t.kind == TaskKind::Agent)
            .and_then(|t| t.ended);
        Found {
            key: format!("task:{}", task.id),
            session: Some(self.key.clone()),
            agent: "claude-code".into(),
            origin: Origin::Task {
                id: task.id.clone(),
                kind: task.kind,
            },
            title: title(&task.title, &task.command),
            command: task.command.clone(),
            root: None,
            pids: Vec::new(),
            main_pid: None,
            started: task.started,
            ended: task.ended,
            end_note: task.end_status.clone(),
            exit_code: task.exit_code,
            believed_running: task.ended.is_none(),
            believed_at: task.believed_running_at,
            output: task.output.clone(),
            transcript: None,
            by_agent: task.by_agent.clone(),
            orphan: false,
            ghost_since: None,
            agent_done,
        }
    }

    fn command_for(&self, shell: &Shell<'_>, matched: &HashSet<&str>) -> Option<&Command> {
        if let Some(line) = shell.inner.as_ref().or(shell.line.as_ref()) {
            let exact = self
                .commands
                .iter()
                .rev()
                .copied()
                .find(|c| same_command(&c.command, line));
            if exact.is_some() || shell.inner.is_some() {
                return exact;
            }
        }
        // Commands already accounted for cannot also describe this shell.
        let eligible = self.commands.iter().copied().filter(|c| {
            c.task.as_deref().is_none_or(|id| {
                !matched.contains(id) && self.tasks.get(id).is_none_or(|t| t.ended.is_none())
            })
        });
        let words = shell.words();
        let together = if claude::waits_for_a_command(&shell.root.cmd) {
            -20..=5
        } else {
            -2..=5
        };
        let mut close = None;
        let mut nearby = 0;
        let mut best = None;
        let mut high = 0.0;
        for c in eligible {
            let score = fit(&c.command, c.at, shell.root.start, &words);
            if score > 0.0 && score >= high {
                high = score;
                best = Some(c);
            }
            let waited_for = !c.answered || c.background;
            if waited_for && together.contains(&(shell.root.start - c.at)) {
                nearby += 1;
                close = Some(c);
            }
        }
        // PowerShell can hide the command. Use timing alone only when unique,
        // and never for a shell that says itself what it runs: a hook starts
        // at the same time as the command it belongs to.
        best.or_else(|| close.filter(|_| nearby == 1 && shell.line.is_none()))
    }

    fn foreground(
        &self,
        shell: Shell<'_>,
        matched: &HashSet<&str>,
        scan: &Scan<'_>,
    ) -> Option<Found> {
        if scan.now - shell.root.start < 3
            || (!scan.settings.show_helpers
                && (only_vitals(scan.procs, &shell.pids) || shell.is_spare(scan)))
        {
            return None;
        }
        let ran = self.command_for(&shell, matched);
        // A newly backgrounded command will soon have its own task ID.
        if ran.is_some_and(|c| c.background && scan.now - c.at < 60) {
            return None;
        }
        let description = ran.map_or("", |c| c.description.as_str());
        let command = shell
            .inner
            .or_else(|| ran.map(|c| c.command.clone()))
            .or(shell.line)
            .or_else(|| (!shell.inside.is_empty()).then_some(shell.inside))
            .unwrap_or_else(|| shell.root.cmd.clone());
        let mut job = scan.process(
            shell.root,
            shell.pids,
            "claude-code",
            Origin::Command,
            Some(self.key.clone()),
        );
        job.title = title(description, &command);
        job.command = command;
        Some(job)
    }
}

/// A command passed to a shell on stdin is often absent from its arguments.
/// In that case the programs inside the shell help identify the task.
struct Shell<'a> {
    root: &'a Proc,
    pids: Vec<u32>,
    /// The agent's command, word for word.
    inner: Option<String>,
    /// What the shell itself says it runs, unless that is only a wrapper.
    line: Option<String>,
    inside: String,
}

fn line_of(root: &Proc) -> Option<String> {
    let line = if util::is_shell(&root.name) {
        util::inner_command(&root.cmd)
    } else {
        Some(root.cmd.clone())
    };
    line.filter(|l| !l.trim().is_empty() && !claude::is_wrapper(l))
}

pub(super) fn same_command(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

impl Shell<'_> {
    fn words(&self) -> String {
        match &self.line {
            Some(line) => format!("{line} ; {}", self.inside),
            None => self.inside.clone(),
        }
    }

    /// Started by Claude Code for its next command, which has not come yet:
    /// nothing runs in it, and nothing did when it was last looked at.
    fn is_spare(&self, scan: &Scan<'_>) -> bool {
        let programs = self.pids.iter().filter_map(|pid| scan.procs.get(*pid));
        claude::waits_for_a_command(&self.root.cmd)
            && self.inside.is_empty()
            && programs.map(|p| p.cpu).sum::<f32>() < 1.0
            && !(scan.jobs.iter())
                .any(|j| j.root == Some(self.root.pid) && j.started == self.root.start)
    }

    fn is_monitor(&self, t: &Task) -> bool {
        t.ended.is_none()
            && match &self.inner {
                Some(inner) => same_command(inner, &t.command),
                None => is_vitals(&t.command) && t.started.abs_diff(self.root.start) <= 120,
            }
    }

    fn score(&self, task: &Task, open: &HashMap<u32, Vec<PathBuf>>) -> f32 {
        if task.ended.is_some() || task.kind != TaskKind::Shell {
            return 0.0;
        }
        if task.output.as_ref().is_some_and(|out| {
            self.pids
                .iter()
                .filter_map(|pid| open.get(pid))
                .flatten()
                .any(|f| same_path(f, out))
        }) {
            return 20.0;
        }
        if task.command.is_empty() {
            return 0.0;
        }
        match &self.inner {
            Some(inner) if same_command(inner, &task.command) => 10.0,
            Some(_) => 0.0,
            None => fit(&task.command, task.started, self.root.start, &self.words()),
        }
    }
}

impl Scan<'_> {
    pub(super) fn claude_window(&mut self, window: &Window<'_>) {
        self.sessions.push(window.session());
        let mut shells = Vec::new();
        let mut matched = HashSet::new();
        for root in self.children(window.pid()) {
            let pids = self.claim(root.pid);
            let inside = pids[1..]
                .iter()
                .filter_map(|id| self.procs.get(*id))
                .filter(|p| !claude::is_wrapper(&p.cmd))
                .map(|p| p.cmd.as_str())
                .collect::<Vec<_>>()
                .join(" ; ");
            shells.push(Shell {
                root,
                pids,
                inner: claude::command_in_shell(&root.cmd),
                line: line_of(root),
                inside,
            });
        }

        let pairs = self.pair_tasks(window, &shells, &mut matched);
        // The task this vitals runs in is not listed, and is no ghost. If
        // its shell does not show what it runs, go by the time it started.
        let me = self.procs.me();
        if let Some(own) = shells.iter().find(|s| s.pids.contains(&me))
            && !pairs.contains_key(&own.root.pid)
        {
            let tasks = window.tasks.values().filter(|t| own.is_monitor(t));
            matched.extend(tasks.map(|t| t.id.as_str()));
        }
        shells.retain(|s| !s.pids.contains(&me));
        for shell in shells {
            if let Some(task) = pairs.get(&shell.root.pid) {
                let mut job = window.task(task);
                job.root = Some(shell.root.pid);
                job.main_pid = self.main_of(&shell.pids);
                job.pids = shell.pids;
                job.started = job.started.min(shell.root.start);
                if let Some(inner) = shell.inner {
                    job.command = inner;
                    job.title = title(&task.title, &job.command);
                }
                self.found.push(job);
                continue;
            }
            let pids = shell.pids.clone();
            match window.foreground(shell, &matched, self) {
                Some(job) => self.found.push(job),
                None => self.unlisted.extend(pids),
            }
        }
        for task in window.tasks.values() {
            if !matched.contains(task.id.as_str()) {
                self.unmatched_task(window, task);
            }
        }
    }

    fn pair_tasks<'a>(
        &self,
        window: &'a Window<'_>,
        shells: &[Shell<'_>],
        matched: &mut HashSet<&'a str>,
    ) -> HashMap<u32, &'a Task> {
        let mut candidates = Vec::new();
        for shell in shells {
            for task in window.tasks.values() {
                let score = shell.score(task, self.open);
                if score > 0.0 {
                    candidates.push((
                        score,
                        task.started.abs_diff(shell.root.start),
                        shell.root.pid,
                        task,
                    ));
                }
            }
        }
        // Exact matches can tie when the same script runs twice. Prefer the
        // closest launch time, then a stable PID/ID order across refreshes.
        candidates.sort_unstable_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| (a.1, a.2, &a.3.id).cmp(&(b.1, b.2, &b.3.id)))
        });
        let mut pairs = HashMap::new();
        for (_, _, pid, task) in candidates {
            if !pairs.contains_key(&pid) && matched.insert(task.id.as_str()) {
                pairs.insert(pid, task);
            }
        }
        pairs
    }

    fn unmatched_task(&mut self, window: &Window<'_>, task: &Task) {
        if let Some(ended) = task.ended {
            if self.now - ended < self.settings.keep_ended {
                self.found.push(window.task(task));
            }
            return;
        }
        let mut job = window.task(task);
        if task.kind == TaskKind::Agent {
            // The transcript is the activity signal for an in-process agent.
            job.transcript = window.subagent_files.get(&task.id).cloned();
            self.found.push(job);
            return;
        }
        if self.now - task.started > TASK_AGE {
            return;
        }
        // A launcher can exit while its worker still holds the output file.
        if let Some(out) = &task.output {
            job.pids = self.output_holders(window, out);
        }
        if !job.pids.is_empty() {
            job.root = job.pids.first().copied();
            job.main_pid = self.main_of(&job.pids);
        } else if let Some(ended) = task.output.as_deref().and_then(killed_at) {
            // Stopping a subagent kills its shells, and no notice follows.
            if self.now - ended >= self.settings.keep_ended {
                return;
            }
            job.ended = Some(ended.max(task.started));
            job.end_note = Some("killed".into());
            job.believed_running = false;
        } else if self.first_look
            || !window.caught_up
            || self.now - task.started < 30
            || self.has_just_gone(&job.key)
        {
            self.unsure.insert(job.key);
            return;
        } else {
            let last_sign = task
                .output
                .as_ref()
                .and_then(|out| std::fs::metadata(out).ok())
                .and_then(|m| m.modified().ok())
                .map(util::unix_of)
                .unwrap_or(task.started);
            job.ghost_since = Some(last_sign.max(task.started));
            job.orphan = job.agent_done.is_some();
        }
        self.found.push(job);
    }

    /// Whether the programs of a job ended only a moment ago.
    fn has_just_gone(&self, key: &str) -> bool {
        let job = self.jobs.iter().find(|j| j.key == key);
        job.into_iter()
            .flat_map(|j| &j.pids)
            .filter_map(|&pid| self.procs.get(pid)?.ended_at)
            .any(|at| self.now - at < GHOST_AFTER)
    }

    fn output_holders(&mut self, window: &Window<'_>, output: &Path) -> Vec<u32> {
        let mut holders: Vec<_> = self
            .open
            .iter()
            .filter_map(|(&pid, paths)| {
                let p = self.procs.get(pid)?;
                // A shared log is weaker evidence than a live parent or an
                // explicit agent mark. Only recover unclaimed detached work.
                if !p.alive
                    || !self.available(pid)
                    || !paths.iter().any(|path| same_path(path, output))
                    || self.inside_job(pid)
                {
                    return None;
                }
                if let Some(mark) = &p.mark
                    && (mark.agent != "claude-code"
                        || mark.agent_pid.is_some_and(|owner| {
                            owner != window.pid() || self.owner(p, mark.agent, owner).is_none()
                        }))
                {
                    return None;
                }
                Some(pid)
            })
            .collect();
        holders.sort_unstable_by_key(|&pid| (self.procs.ancestors(pid).len(), pid));
        let mut pids = Vec::new();
        for pid in holders {
            if self.available(pid) {
                pids.extend(self.claim(pid));
            }
        }
        pids
    }
}

/// When Claude Code killed the shell that wrote this output: it leaves
/// `[killed]` as the last line. Only asked once no program is left.
fn killed_at(output: &Path) -> Option<i64> {
    const MARK: &[u8] = b"[killed]";
    let mut file = std::fs::File::open(output).ok()?;
    let meta = file.metadata().ok()?;
    file.seek(SeekFrom::Start(meta.len().saturating_sub(64)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    let line = tail.trim_ascii_end().rsplit(|b| *b == b'\n').next()?;
    (line.trim_ascii() == MARK).then(|| meta.modified().ok().map(util::unix_of))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_killed_shell_is_known_by_its_last_line() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("b1.output");
        for (text, killed) in [
            ("\n[killed]\n", true),
            ("one\r\ntwo\r\n[killed]\r\n", true),
            ("[killed]", true),
            ("[killed]\nstarted again\n", false),
            ("worker 3 was [killed]\n", false),
            ("", false),
        ] {
            std::fs::write(&path, text).expect("write");
            assert_eq!(killed_at(&path).is_some(), killed, "{text:?}");
        }
        assert!(killed_at(&dir.path().join("none")).is_none());
    }

    /// Written to directly, a finished subagent leaves no note of its
    /// resume. Its own transcript grows again.
    #[test]
    fn a_subagent_that_writes_on_after_its_end_runs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = |name: &str, by: Option<&str>, lines: &[&str]| {
            let path = dir.path().join(name);
            std::fs::write(&path, lines.join("\n") + "\n").expect("write");
            let mut t = Transcript::new(path, by.map(str::to_string));
            t.poll(1 << 20);
            t
        };
        let id = "a7581374f85f3709c";
        let main = log(
            "main.jsonl",
            None,
            &[
                r#"{"type":"user","timestamp":"2026-12-22T12:00:00.000Z","message":{"content":"<task-notification>\n<task-id>a7581374f85f3709c</task-id>\n<status>completed</status>\n<summary>Agent \"Money test\" completed</summary>\n</task-notification>"}}"#,
            ],
        );
        let ended_after = |line: &str| {
            let own = log("own.jsonl", Some(id), &[line]);
            let mut window = Window::new(claude::Window {
                pid: 1,
                session_id: "main".into(),
                former: Vec::new(),
                cwd: dir.path().to_path_buf(),
                name: None,
                status: None,
                started: None,
                proc_start: None,
                updated: None,
            });
            window.resumes(&main);
            window.resumes(&own);
            window.read(&main, None);
            window.read(&own, Some(id.into()));
            window.tasks[id].ended.is_some()
        };
        // Its last words can be written down a moment after its end.
        assert!(ended_after(
            r#"{"type":"assistant","timestamp":"2026-12-22T12:00:04.000Z"}"#
        ));
        assert!(!ended_after(
            r#"{"type":"assistant","timestamp":"2026-12-22T12:05:00.000Z"}"#
        ));
    }
}
