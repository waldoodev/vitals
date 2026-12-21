//! Claude Code records task IDs and commands in multiple transcripts.
//! Read each file once per scan, then match the resulting window to live jobs.

use super::{Scan, matching::fit, title};
use crate::claude::{self, Command, Task, TaskKind, Transcript};
use crate::monitor::{Found, Origin, Session, Settings, is_vitals, same_path};
use crate::procs::{Proc, Procs};
use crate::util;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const TRANSCRIPT_BUDGET: u64 = 96 << 20;
const SUBAGENT_AGE: i64 = 3 * 86_400;
const TASK_AGE: i64 = 7 * 86_400;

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

    fn read(&mut self, log: &'a Transcript, by_agent: Option<String>) {
        self.caught_up &= log.caught_up();
        if let Some(id) = by_agent {
            self.subagent_files.insert(id, log.path.clone());
        } else {
            self.last_activity = self.last_activity.max(log.modified);
        }
        self.commands.extend(&log.commands);
        for (id, task) in &log.tasks {
            self.tasks
                .entry(id.clone())
                .and_modify(|stored| stored.merge(task))
                .or_insert_with(|| task.clone());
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
        // Commands already accounted for cannot also describe this shell.
        let eligible = self.commands.iter().copied().filter(|c| {
            (!c.answered || c.background)
                && c.task.as_deref().is_none_or(|id| {
                    !matched.contains(id) && self.tasks.get(id).is_none_or(|t| t.ended.is_none())
                })
        });
        let mut close = None;
        let mut nearby = 0;
        let mut best = None;
        let mut high = 0.0;
        for c in eligible {
            let score = fit(&c.command, c.at, shell.root.start, &shell.inside);
            if score > 0.0 && score >= high {
                high = score;
                best = Some(c);
            }
            if (-2..=5).contains(&(shell.root.start - c.at)) {
                nearby += 1;
                close = Some(c);
            }
        }
        // PowerShell can hide the command. Use timing alone only when unique.
        best.or_else(|| close.filter(|_| nearby == 1))
    }

    fn foreground(
        &self,
        shell: Shell<'_>,
        matched: &HashSet<&str>,
        scan: &Scan<'_>,
    ) -> Option<Found> {
        if scan.now - shell.root.start < 3 {
            return None;
        }
        let ran = if let Some(inner) = &shell.inner {
            self.commands
                .iter()
                .rev()
                .copied()
                .find(|c| same_command(&c.command, inner))
        } else {
            self.command_for(&shell, matched)
        };
        // A newly backgrounded command will soon have its own task ID.
        if ran.is_some_and(|c| c.background && scan.now - c.at < 60) {
            return None;
        }
        let description = ran.map_or("", |c| c.description.as_str());
        let command = shell
            .inner
            .or_else(|| ran.map(|c| c.command.clone()))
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
    inner: Option<String>,
    inside: String,
}

fn same_command(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

impl Shell<'_> {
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
            None => fit(&task.command, task.started, self.root.start, &self.inside),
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
            let shell = Shell {
                root,
                pids,
                inner: claude::command_in_shell(&root.cmd),
                inside,
            };
            if shell.pids.contains(&self.procs.me()) {
                // A task running Vitals itself must not reappear as a ghost.
                matched.extend(
                    window
                        .tasks
                        .values()
                        .filter(|t| shell.is_monitor(t))
                        .map(|t| t.id.as_str()),
                );
            } else {
                shells.push(shell);
            }
        }

        let pairs = self.pair_tasks(window, &shells, &mut matched);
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
            } else if let Some(job) = window.foreground(shell, &matched, self) {
                self.found.push(job);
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
        } else if !window.caught_up || self.now - task.started < 30 {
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
