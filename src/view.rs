//! What the window shows: a copy of the monitor's findings, made once a
//! second. The monitor works on its own thread and hands these over, so the
//! window never waits for a slow look and keeps moving.

use crate::claude::{self, TaskKind};
use crate::limits::Rule;
use crate::monitor::{
    self, Alert, Counts, Minute, Monitor, Origin, OutLine, Second, Session, State,
};
use crate::sys::Conn;
use crate::util;
use std::path::PathBuf;

/// Lines of output handed to the window per job.
const LINES: usize = 400;

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// When it was taken.
    pub at: i64,
    pub sessions: Vec<Session>,
    pub jobs: Vec<JobView>,
    pub alerts: Vec<Alert>,
    /// This computer lets vitals see which files programs write.
    pub sees_files: bool,
    /// How many looks the monitor has taken.
    pub looks: u64,
    /// Answers to what the person asked for: "stopped 3 programs".
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FileView {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub binary: bool,
    pub modified: Option<i64>,
    pub transcript: bool,
}

#[derive(Clone, Debug)]
pub struct ProcRow {
    pub pid: u32,
    pub depth: usize,
    pub name: String,
    pub cmd: String,
    pub cpu: f32,
    pub memory: u64,
}

impl ProcRow {
    /// Its command, made short. Of a shell that Claude Code wrapped around a
    /// command it is that command, or only the name of the shell if the
    /// wrapper hides it.
    pub fn short(&self) -> String {
        if !claude::is_wrapper(&self.cmd) {
            return util::short_command(&self.cmd);
        }
        match claude::command_in_shell(&self.cmd) {
            Some(command) => util::short_command(&command),
            None => self.name.trim_end_matches(".exe").to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct JobView {
    pub key: String,
    pub session: Option<String>,
    pub agent: String,
    pub origin: Origin,
    pub title: String,
    pub command: String,
    pub pids: Vec<u32>,
    pub main_pid: Option<u32>,
    pub started: i64,
    pub ended: Option<i64>,
    pub exit_code: Option<i64>,
    pub end_note: Option<String>,
    pub believed_running: bool,
    pub by_agent: Option<String>,
    pub files: Vec<FileView>,
    pub lines: Vec<OutLine>,
    pub seconds: Vec<Second>,
    pub minutes: Vec<Minute>,
    pub totals: Counts,
    pub progress: Option<crate::progress::Progress>,
    pub last_output: Option<i64>,
    pub last_life: Option<i64>,
    pub longest_gap: i64,
    pub interval: Option<i64>,
    pub next_check: Option<i64>,
    /// Silent this long and it is called stuck.
    pub stuck_after: i64,
    pub state: State,
    pub why: String,
    pub cpu: f32,
    pub memory: u64,
    pub io: u64,
    pub conns: Vec<Conn>,
    pub limit: Option<Rule>,
    pub orphan: bool,
    pub ghost_since: Option<i64>,
    /// Ports it listens on: a server.
    pub listens: Vec<u16>,
    /// When the subagent that started it finished.
    pub agent_done: Option<i64>,
    /// For a subagent: shells it started that still run.
    pub shells_left: usize,
    /// The question it waits at.
    pub prompt: Option<String>,
    /// The command it only runs again and again.
    pub looping: Option<crate::monitor::Loop>,
    /// You said "I know": it needs you no longer.
    pub dismissed: bool,
    pub tree: Vec<ProcRow>,
}

impl JobView {
    /// Needs a look from you: it went wrong, and you have not said "I know".
    pub fn needs_you(&self) -> bool {
        self.state.alarming() && !self.dismissed
    }

    /// It has ended. A command the agent waited for is its own business
    /// once it ends: the agent saw how it went.
    pub fn finished(&self) -> bool {
        self.ended.is_some()
    }

    /// An ended command the agent waited for: nothing to show.
    pub fn spent(&self) -> bool {
        self.ended.is_some() && self.origin == crate::monitor::Origin::Command
    }

    /// Lines in the last `secs` seconds.
    pub fn recent(&self, secs: i64) -> Minute {
        let now = self.seconds.last().map(|s| s.at).unwrap_or(0);
        Minute::window(self.seconds.iter(), now, secs, 0)
    }

    /// Seconds since the last sign of life.
    pub fn silence(&self, now: i64) -> i64 {
        match (self.ended, self.ghost_since, self.last_life) {
            (_, Some(since), _) => now - since,
            (Some(_), _, _) => 0,
            (None, None, Some(life)) => now - life,
            _ => 0,
        }
    }

    /// How long it ran, or has run so far.
    pub fn runtime(&self, now: i64) -> i64 {
        self.ended.unwrap_or(now) - self.started
    }

    pub fn is_task(&self) -> bool {
        matches!(self.origin, Origin::Task { .. })
    }

    pub fn task_id(&self) -> Option<&str> {
        match &self.origin {
            Origin::Task { id, .. } => Some(id),
            _ => None,
        }
    }

    pub fn is_subagent(&self) -> bool {
        matches!(
            self.origin,
            Origin::Task {
                kind: TaskKind::Agent,
                ..
            }
        )
    }
}

impl Monitor {
    /// A copy of everything the window shows.
    pub fn view(&self, now: i64) -> Snapshot {
        let jobs = self
            .jobs
            .iter()
            .map(|job| {
                let mut tree = Vec::new();
                if let Some(root) = job.root.or_else(|| job.pids.first().copied()) {
                    self.tree_rows(root, 0, &job.pids, &mut tree);
                }
                // Programs of the job outside the tree from its root (a
                // holder of its output file, say).
                for pid in &job.pids {
                    if !tree.iter().any(|r: &ProcRow| r.pid == *pid)
                        && let Some(p) = self.procs.get(*pid)
                    {
                        tree.push(ProcRow {
                            pid: *pid,
                            depth: 0,
                            name: p.name.clone(),
                            cmd: p.cmd.clone(),
                            cpu: p.cpu,
                            memory: p.memory,
                        });
                    }
                }
                let skip = job.lines.len().saturating_sub(LINES);
                JobView {
                    key: job.key.clone(),
                    session: job.session.clone(),
                    agent: job.agent.clone(),
                    origin: job.origin.clone(),
                    title: job.title.clone(),
                    command: job.command.clone(),
                    pids: job.pids.clone(),
                    main_pid: job.main_pid,
                    started: job.started,
                    ended: job.ended,
                    exit_code: job.exit_code,
                    end_note: job.end_note.clone(),
                    believed_running: job.believed_running,
                    by_agent: job.by_agent.clone(),
                    files: job
                        .outputs
                        .iter()
                        .map(|f| FileView {
                            path: f.path.clone(),
                            name: f.name().to_string(),
                            size: f.size,
                            binary: f.binary,
                            modified: f.modified,
                            transcript: f.transcript,
                        })
                        .collect(),
                    lines: job.lines.iter().skip(skip).cloned().collect(),
                    seconds: job.seconds.iter().copied().collect(),
                    minutes: job.minutes.iter().copied().collect(),
                    totals: job.totals,
                    progress: job.progress.clone(),
                    last_output: job.last_output,
                    // A stuck job is flat for as long as it was watched.
                    last_life: if job.state == State::Stuck {
                        job.seen_quiet_from(now)
                    } else {
                        job.last_life
                    },
                    longest_gap: job.longest_gap,
                    interval: job.interval,
                    next_check: job.next_check,
                    stuck_after: monitor::stuck_after(job, self.settings.stuck_after),
                    state: job.state,
                    dismissed: self.dismissed.contains(&job.key),
                    why: job.why.clone(),
                    cpu: job.cpu,
                    memory: job.memory,
                    io: job.io,
                    conns: job.conns.clone(),
                    limit: job.limit.clone(),
                    orphan: job.orphan,
                    ghost_since: job.ghost_since,
                    listens: job.listens.clone(),
                    agent_done: job.agent_done,
                    shells_left: job.shells_left,
                    prompt: job.prompt.clone(),
                    looping: job.looping.clone(),
                    tree,
                }
            })
            .collect();
        Snapshot {
            at: now,
            sessions: self.sessions.clone(),
            jobs,
            alerts: self.alerts.clone(),
            sees_files: crate::sys::sees_open_files(),
            looks: self.ticks,
            notes: Vec::new(),
        }
    }

    fn tree_rows(&self, pid: u32, depth: usize, within: &[u32], out: &mut Vec<ProcRow>) {
        if depth > 12 || out.iter().any(|r| r.pid == pid) {
            return;
        }
        if let Some(p) = self.procs.get(pid)
            && p.alive
        {
            out.push(ProcRow {
                pid,
                depth,
                name: p.name.clone(),
                cmd: p.cmd.clone(),
                cpu: p.cpu,
                memory: p.memory,
            });
        }
        let mut kids: Vec<u32> = self
            .procs
            .descendants_direct(pid)
            .into_iter()
            .filter(|k| within.contains(k))
            .collect();
        kids.sort_unstable();
        for kid in kids {
            self.tree_rows(kid, depth + 1, within, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list of programs once called these shells "}", the last thing in
    /// the wrapper.
    #[test]
    fn a_wrapped_shell_goes_by_what_it_runs_or_by_its_name() {
        let short = |name: &str, cmd: &str| {
            let row = ProcRow {
                pid: 1,
                depth: 0,
                name: name.into(),
                cmd: cmd.into(),
                cpu: 0.0,
                memory: 0,
            };
            row.short()
        };
        let hidden =
            r#"bash.exe -c "read -r __claude_line || { exit 126; }; eval \"$__claude_line\"""#;
        assert_eq!(short("bash.exe", hidden), "bash");
        let shown = "bash -c \"source ~/.claude/shell-snapshots/a.sh && eval 'python batch.py'\"";
        assert_eq!(short("bash", shown), "python batch.py");
        let plain = "python.exe C:/work/batch.py";
        assert_eq!(short("python.exe", plain), "python batch.py");
    }
}
