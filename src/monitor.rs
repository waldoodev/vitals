//! The heart of vitals: one look a second at every agent and every program
//! it started, and a verdict for each.
//!
//! A job is alive when it shows a sign of life: it prints, it uses the
//! processor, it reads or writes the disk, or a file it writes grows. A job
//! that shows none for long enough is stuck, and the verdict says what it
//! is still holding (network connections that never answer are the usual
//! reason a job hangs for hours). How long is "long enough" is learned per
//! job: one that always rests ten minutes between rounds is not called
//! stuck after eleven.

use crate::agents;
use crate::classify::{self, Kind, classify};
use crate::claude::{self, TaskKind, Transcript};
use crate::follow::Follow;
use crate::limits::{Limits, Rule};
use crate::procs::Procs;
use crate::sys::{self, Conn, Exits};
use crate::util;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// Lines of output kept per job.
const KEEP_LINES: usize = 3000;
/// Seconds kept one by one, for the moving strip.
const KEEP_SECONDS: usize = 240;
/// Minutes kept, for the hour view.
const KEEP_MINUTES: usize = 240;
/// How much of a file is shown when it is first found.
const BACKLOG: u64 = 48 * 1024;
/// A job is watched this long before it is judged.
const SETTLE: i64 = 8;
/// How far back the programs a job starts are counted, to see a loop.
const LOOP_WINDOW: i64 = 120;
/// Quiet this long at a question, and it is waiting for an answer.
const ASK_AFTER: i64 = 10;
/// A shell still running this long after its subagent finished is left.
const LEFT_AFTER: i64 = 60;

#[derive(Clone, Debug)]
pub struct Settings {
    pub claude_dir: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// No sign of life for this long and a job is stuck, at the least.
    pub stuck_after: i64,
    /// An ended job stays on the list this long.
    pub keep_ended: i64,
    /// Show an agent's own helpers (its code search, tool servers) too.
    pub show_helpers: bool,
    /// Whether a job may be stopped when it goes over a limit the person
    /// gave with `--stop`. Only a running window or `vitals watch` does it.
    pub enforce: bool,
}

impl Settings {
    pub fn standard() -> Settings {
        Settings {
            claude_dir: claude::config_dir(),
            data_dir: crate::store::data_dir(),
            stuck_after: 10 * 60,
            keep_ended: 30 * 60,
            show_helpers: false,
            enforce: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum State {
    /// Just found; watched a few seconds before it is judged.
    New,
    /// Printing.
    Live,
    /// Working without printing: processor or disk.
    Busy,
    /// Nothing for a while, holding network connections.
    Wait,
    /// Nothing for a while, not long enough to call it stuck.
    Quiet,
    /// Timeouts keep coming.
    Timeouts,
    /// Errors keep coming.
    Errors,
    /// Running longer than its time limit.
    Over,
    /// No sign of life for far too long.
    Stuck,
    /// The agent still counts it as running, but nothing runs it.
    Ghost,
    /// Ended well, for sure: exit code 0 or "completed", nothing wrong in
    /// its output.
    Done,
    /// Stopped on purpose: by the agent, by you, or by its time limit.
    Stopped,
    /// Ended, and how is not known.
    Ended,
    /// Ended badly: an error code, killed, failed.
    Died,
    /// Waits for someone to type an answer, where nobody can.
    Asking,
    /// Still runs after the subagent that started it has finished.
    Left,
    /// Ended "well", but its output had timeouts or errors on the way.
    Flawed,
    /// A server: listens for visitors, quiet is normal.
    Serving,
}

impl State {
    pub fn tag(self) -> &'static str {
        match self {
            State::New => "NEW",
            State::Live => "LIVE",
            State::Busy => "BUSY",
            State::Wait => "WAIT",
            State::Quiet => "QUIET",
            State::Timeouts => "TIMEOUT",
            State::Errors => "ERRORS",
            State::Over => "OVER",
            State::Stuck => "STUCK",
            State::Ghost => "GHOST",
            State::Done => "DONE",
            State::Stopped => "STOPPED",
            State::Ended => "ENDED",
            State::Died => "DIED",
            State::Asking => "ASKING",
            State::Left => "LEFT",
            State::Flawed => "CHECK",
            State::Serving => "SERVING",
        }
    }

    /// How much it needs a look: higher first.
    pub fn weight(self) -> u8 {
        match self {
            State::Stuck | State::Ghost => 9,
            State::Asking => 8,
            State::Died => 7,
            State::Over | State::Left => 6,
            State::Timeouts | State::Errors | State::Flawed => 5,
            State::Wait => 3,
            State::Quiet => 2,
            State::New | State::Live | State::Busy | State::Serving => 1,
            State::Done | State::Stopped | State::Ended => 0,
        }
    }

    pub fn ended(self) -> bool {
        matches!(
            self,
            State::Done
                | State::Stopped
                | State::Ended
                | State::Died
                | State::Ghost
                | State::Flawed
        )
    }

    /// Worth an alert and a place on top of the window.
    pub fn alarming(self) -> bool {
        self.weight() >= 5
    }
}

/// A job that only runs the same short commands again and again, like
/// `while ...; do sleep 5; done`, and prints nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loop {
    /// The command it runs most.
    pub command: String,
    /// How many times in the last two minutes.
    pub times: usize,
}

/// Where a job came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A background task of Claude Code: a shell, or a subagent.
    Task { id: String, kind: TaskKind },
    /// A command the agent is running right now and waits for.
    Command,
    /// A program an agent started that now runs on its own.
    Detached,
    /// A program an agent (other than Claude Code) started.
    Child,
}

impl Origin {
    pub fn label(&self) -> &'static str {
        match self {
            Origin::Task {
                kind: TaskKind::Shell,
                ..
            } => "background shell",
            Origin::Task {
                kind: TaskKind::Agent,
                ..
            } => "background subagent",
            Origin::Command => "command (the agent waits for it)",
            Origin::Detached => "started by the agent, runs on its own",
            Origin::Child => "started by the agent",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub key: String,
    /// Native conversation identifier, never inferred from the directory.
    pub thread: Option<String>,
    pub agent: String,
    pub pid: Option<u32>,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub busy: Option<bool>,
    pub started: Option<i64>,
    /// When its transcript last changed.
    pub last_activity: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct OutLine {
    pub at: i64,
    pub kind: Kind,
    pub text: String,
    /// Which of the job's files it came from.
    pub source: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Second {
    pub at: i64,
    pub bytes: u64,
    pub lines: u32,
    pub timeouts: u16,
    pub errors: u16,
    pub retries: u16,
    pub cpu: f32,
    pub io: u64,
    pub alive: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Minute {
    pub at: i64,
    pub lines: u32,
    pub bytes: u64,
    pub timeouts: u32,
    pub errors: u32,
    pub retries: u32,
    /// Seconds of this minute with any sign of life.
    pub lively: u16,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub lines: u64,
    pub timeouts: u64,
    pub ratelimits: u64,
    pub retries: u64,
    pub errors: u64,
    pub warnings: u64,
}

pub struct Job {
    pub key: String,
    pub session: Option<String>,
    pub agent: String,
    pub origin: Origin,
    pub title: String,
    pub command: String,
    pub root: Option<u32>,
    pub pids: Vec<u32>,
    pub main_pid: Option<u32>,
    pub started: i64,
    pub ended: Option<i64>,
    pub exit_code: Option<i64>,
    /// How the agent was told it ended: "completed", "killed", ...
    pub end_note: Option<String>,
    /// The agent still counts it as running.
    pub believed_running: bool,
    /// When Claude was last reminded it is "still running".
    pub believed_at: Option<i64>,
    /// The subagent that started it.
    pub by_agent: Option<String>,
    pub outputs: Vec<Follow>,
    pub lines: VecDeque<OutLine>,
    pub seconds: VecDeque<Second>,
    pub minutes: VecDeque<Minute>,
    pub totals: Counts,
    pub progress: Option<crate::progress::Progress>,
    // Keep evidence even after the corresponding lines scroll out of memory.
    earlier_errors: [usize; 3],
    final_read: bool,
    pub last_output: Option<i64>,
    pub last_life: Option<i64>,
    /// The longest quiet stretch it came back from.
    pub longest_gap: i64,
    pub interval: Option<i64>,
    /// An explicit one-off sleep/check message observed in job output.
    pub next_check: Option<i64>,
    pub first_seen: i64,
    pub state: State,
    pub why: String,
    pub cpu: f32,
    pub memory: u64,
    pub io: u64,
    pub conns: Vec<Conn>,
    pub limit: Option<Rule>,
    /// Its agent has gone: nobody waits for it any more.
    pub orphan: bool,
    /// For a ghost: when it last showed a sign of life.
    pub ghost_since: Option<i64>,
    /// A job vitals stopped because it went over its limit.
    pub stopped_by_limit: bool,
    /// You stopped it, in the window or with `vitals stop`.
    pub stopped_by_you: bool,
    seen_life: bool,
    /// Ports it listens on: it is a server.
    pub listens: Vec<u16>,
    /// When the subagent that started it finished.
    pub agent_done: Option<i64>,
    /// For a subagent: shells it started that still run.
    pub shells_left: usize,
    /// The question it printed last, if it is waiting at one.
    pub prompt: Option<String>,
    /// It only re-runs the same short commands and prints nothing.
    pub looping: Option<Loop>,
    /// When a `sleep` it runs on purpose is over, if one runs now.
    pub sleeping: Option<(i64, String)>,
    /// Programs of the job already seen, and when new ones started.
    known_pids: HashSet<u32>,
    spawns: VecDeque<(i64, String)>,
    /// How many `sleep`s it has started: one is a pause, many are a loop.
    sleeps_seen: u32,
}

/// Something that just went wrong, once per change.
#[derive(Clone, Debug)]
pub struct Alert {
    pub at: i64,
    pub job: String,
    pub state: State,
    pub text: String,
}

/// A job as one look found it, before it is merged with what is known.
#[derive(Clone, Debug)]
struct Found {
    key: String,
    session: Option<String>,
    agent: String,
    origin: Origin,
    title: String,
    command: String,
    root: Option<u32>,
    pids: Vec<u32>,
    main_pid: Option<u32>,
    started: i64,
    ended: Option<i64>,
    end_note: Option<String>,
    exit_code: Option<i64>,
    believed_running: bool,
    believed_at: Option<i64>,
    output: Option<PathBuf>,
    transcript: Option<PathBuf>,
    by_agent: Option<String>,
    orphan: bool,
    ghost_since: Option<i64>,
    agent_done: Option<i64>,
}

pub struct Monitor {
    pub settings: Settings,
    pub procs: Procs,
    transcripts: HashMap<PathBuf, Transcript>,
    pub sessions: Vec<Session>,
    pub jobs: Vec<Job>,
    conns: HashMap<u32, Vec<Conn>>,
    /// Tasks too new to judge this look: their jobs stand as they are.
    unsure: HashSet<String>,
    /// Program -> ports it listens on.
    listening: HashMap<u32, Vec<u16>>,
    /// Program -> files it has open for writing, from the last look.
    open: HashMap<u32, Vec<PathBuf>>,
    exits: Exits,
    limits: Limits,
    intervals: crate::cadence::Intervals,
    limits_stamp: Option<std::time::SystemTime>,
    pub ticks: u64,
    pub started: i64,
    pub alerts: Vec<Alert>,
    alerted: HashMap<String, State>,
    /// Ghosts the person said they know about.
    pub dismissed: HashSet<String>,
}

impl Monitor {
    pub fn new(settings: Settings) -> Monitor {
        let limits = Limits::load(&settings.data_dir);
        let intervals = crate::cadence::load(&settings.data_dir);
        Monitor {
            settings,
            procs: Procs::new(),
            transcripts: HashMap::new(),
            sessions: Vec::new(),
            jobs: Vec::new(),
            conns: HashMap::new(),
            listening: HashMap::new(),
            unsure: HashSet::new(),
            open: HashMap::new(),
            exits: Exits::default(),
            limits,
            intervals,
            limits_stamp: None,
            ticks: 0,
            started: util::now(),
            alerts: Vec::new(),
            alerted: HashMap::new(),
            dismissed: HashSet::new(),
        }
    }

    /// One look. Call it once a second.
    pub fn tick(&mut self) {
        let now = util::now();
        self.ticks += 1;
        let trace = std::env::var_os("VITALS_TRACE").is_some();
        let clock = std::time::Instant::now();
        let lap = |what: &str| {
            if trace {
                eprintln!("TIME {what} {:?}", clock.elapsed());
            }
        };
        self.reload_limits();
        self.procs.refresh();
        lap("procs");
        let found = self.discover(now);
        lap("discover");
        self.merge(found, now);
        if self.ticks % 5 == 1 {
            self.find_files();
            lap("files");
            let pids: HashSet<u32> = self
                .jobs
                .iter()
                .flat_map(|j| j.pids.iter().copied())
                .collect();
            self.conns = sys::connections(&pids);
            self.listening = sys::listening(&pids);
            lap("conns");
        }
        // Stops made in the window and with `vitals stop`, so no stop you
        // made reads as a failure.
        if self.ticks % 3 == 1 {
            self.read_stops();
        }
        self.measure(now);
        lap("measure");
        self.judge(now);
        self.enforce(now);
        self.jobs.sort_by(|a, b| {
            (
                a.session.clone(),
                a.ended.is_some(),
                a.started,
                a.key.clone(),
            )
                .cmp(&(
                    b.session.clone(),
                    b.ended.is_some(),
                    b.started,
                    b.key.clone(),
                ))
        });
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn set_interval(
        &mut self,
        key: &str,
        started: i64,
        interval: Option<i64>,
    ) -> std::io::Result<()> {
        if !self
            .jobs
            .iter()
            .any(|j| j.key == key && j.started == started && j.ended.is_none() && !j.state.ended())
        {
            return Err(std::io::Error::other("job changed or ended"));
        }
        self.intervals = crate::cadence::set(&self.settings.data_dir, key, started, interval)?;
        Ok(())
    }

    /// Sets a limit and keeps it on disk.
    pub fn set_limit(
        &mut self,
        matches: &str,
        seconds: Option<i64>,
        stop: bool,
    ) -> std::io::Result<()> {
        self.limits.set(matches, seconds, stop);
        let saved = self.limits.save(&self.settings.data_dir);
        self.limits_stamp = std::fs::metadata(crate::limits::file(&self.settings.data_dir))
            .and_then(|m| m.modified())
            .ok();
        saved
    }

    fn reload_limits(&mut self) {
        if self.ticks % 5 != 1 {
            return;
        }
        self.intervals = crate::cadence::load(&self.settings.data_dir);
        let stamp = std::fs::metadata(crate::limits::file(&self.settings.data_dir))
            .and_then(|m| m.modified())
            .ok();
        if stamp != self.limits_stamp {
            self.limits_stamp = stamp;
            self.limits = Limits::load(&self.settings.data_dir);
        }
    }

    fn transcript(&mut self, path: &Path, by_agent: Option<String>) -> &mut Transcript {
        let entry = self
            .transcripts
            .entry(path.to_path_buf())
            .or_insert_with(|| Transcript::new(path.to_path_buf(), by_agent));
        entry.poll(96 << 20);
        entry
    }

    /// Finds every agent and every job, as things stand this second.
    fn discover(&mut self, now: i64) -> Vec<Found> {
        let mut sessions = Vec::new();
        let mut found: Vec<Found> = Vec::new();
        self.unsure.clear();
        let me = self.procs.me();
        // Programs already placed in a job, so nothing is counted twice.
        let mut placed: HashSet<u32> = HashSet::new();
        let mut agent_pids: HashSet<u32> = HashSet::new();
        let mut all_commands: Vec<(String, claude::Command)> = Vec::new();

        // Claude Code windows, as Claude Code lists them.
        let windows = self
            .settings
            .claude_dir
            .as_deref()
            .map(claude::windows)
            .unwrap_or_default();
        let mut claude_pids = HashSet::new();
        for window in windows {
            let alive = self.procs.get(window.pid).is_some_and(|p| {
                p.alive
                    && p.name.to_ascii_lowercase().contains("claude")
                    && window.proc_start.is_none_or(|s| (p.start - s).abs() <= 5)
            });
            if !alive {
                continue;
            }
            claude_pids.insert(window.pid);
            agent_pids.insert(window.pid);
            let key = format!("claude:{}", window.pid);
            let Some(dir) = self.settings.claude_dir.clone() else {
                continue;
            };
            // This session, the ones it had before /clear, and their subagents.
            let mut paths: Vec<(PathBuf, Option<String>)> = Vec::new();
            for id in std::iter::once(&window.session_id).chain(window.former.iter()) {
                if let Some(path) = claude::transcript_path(&dir, &window.cwd, id) {
                    for (agent, sub) in claude::subagent_transcripts(&path, now - 3 * 86_400) {
                        paths.push((sub, Some(agent)));
                    }
                    paths.push((path, None));
                }
            }
            let mut tasks: HashMap<String, claude::Task> = HashMap::new();
            let mut last_activity: Option<i64> = None;
            let mut caught_up = true;
            let mut subagent_files: HashMap<String, (PathBuf, Option<i64>)> = HashMap::new();
            for (path, by_agent) in &paths {
                let t = self.transcript(path, by_agent.clone());
                caught_up &= t.caught_up();
                if by_agent.is_none() {
                    last_activity = last_activity.max(t.modified);
                } else if let Some(agent) = by_agent {
                    subagent_files.insert(agent.clone(), (path.clone(), t.modified));
                }
                for c in &t.commands {
                    all_commands.push((key.clone(), c.clone()));
                }
                for (id, task) in &t.tasks {
                    let merged = tasks.entry(id.clone()).or_insert_with(|| task.clone());
                    // A transcript that first hears of it late (from a notice)
                    // does not know when it began: the earliest is right.
                    merged.started = merged.started.min(task.started);
                    if merged.ended.is_none() && task.ended.is_some() {
                        merged.ended = task.ended;
                        merged.end_status = task.end_status.clone();
                        merged.exit_code = task.exit_code;
                    }
                    if merged.command.is_empty() {
                        merged.command = task.command.clone();
                    }
                    if merged.title.is_empty() {
                        merged.title = task.title.clone();
                    }
                    if merged.output.is_none() {
                        merged.output = task.output.clone();
                    }
                    merged.believed_running_at =
                        merged.believed_running_at.max(task.believed_running_at);
                    if merged.by_agent.is_none() {
                        merged.by_agent = task.by_agent.clone();
                    }
                }
            }
            // Subagents that have finished, and when.
            let finished_agents: HashMap<String, i64> = tasks
                .values()
                .filter(|t| t.kind == TaskKind::Agent)
                .filter_map(|t| t.ended.map(|e| (t.id.clone(), e)))
                .collect();
            let agent_done_of = |task: &claude::Task| {
                task.by_agent
                    .as_ref()
                    .and_then(|a| finished_agents.get(a).copied())
            };
            let title = window
                .name
                .clone()
                .unwrap_or_else(|| window.cwd.to_string_lossy().into_owned());
            sessions.push(Session {
                key: key.clone(),
                thread: Some(window.session_id.clone()),
                agent: "claude-code".into(),
                pid: Some(window.pid),
                title,
                cwd: Some(window.cwd.clone()),
                busy: window.status.as_deref().map(|s| s == "busy"),
                started: window.started,
                last_activity,
            });

            // The programs this window runs right now. Claude Code hands a
            // shell its command on stdin, so the shell's own command line
            // often does not say what it runs: what runs inside it, and when
            // it started, tell which command it is.
            struct Shell {
                child: u32,
                pids: Vec<u32>,
                inner: Option<String>,
                inside: String,
                start: i64,
            }
            let mut shells: Vec<Shell> = Vec::new();
            let mut own_tasks: HashSet<String> = HashSet::new();
            for &child in self.procs.children(window.pid) {
                let Some(p) = self.procs.get(child) else {
                    continue;
                };
                if !p.alive || child == me {
                    continue;
                }
                if !self.settings.show_helpers && agents::is_helper(p) {
                    continue;
                }
                let mut pids = vec![child];
                pids.extend(self.procs.descendants(child));
                if pids.contains(&me) {
                    // The shell that runs vitals itself: not a job, and its
                    // task is not a ghost.
                    placed.extend(pids.iter().copied());
                    let inner = claude::command_in_shell(&p.cmd);
                    for t in tasks.values() {
                        let fits = match &inner {
                            Some(inner) => squash(inner) == squash(&t.command),
                            None => is_vitals(&t.command) && (t.started - p.start).abs() <= 120,
                        };
                        if t.ended.is_none() && fits {
                            own_tasks.insert(t.id.clone());
                        }
                    }
                    continue;
                }
                placed.extend(pids.iter().copied());
                let inner = claude::command_in_shell(&p.cmd);
                let inside = pids[1..]
                    .iter()
                    .filter_map(|pid| self.procs.get(*pid))
                    .filter(|q| q.alive && !claude::is_wrapper(&q.cmd))
                    .map(|q| q.cmd.as_str())
                    .collect::<Vec<_>>()
                    .join(" ; ");
                shells.push(Shell {
                    child,
                    pids,
                    inner,
                    inside,
                    start: p.start,
                });
            }
            // Pair shells with the tasks they run, best fits first.
            let mut pairs: Vec<(f32, usize, String)> = Vec::new();
            for (i, shell) in shells.iter().enumerate() {
                for t in tasks.values() {
                    if t.ended.is_some() || t.command.is_empty() || t.kind == TaskKind::Agent {
                        continue;
                    }
                    let score = match &shell.inner {
                        Some(inner) if squash(inner) == squash(&t.command) => 10.0,
                        Some(_) => 0.0,
                        None => fit(&t.command, t.started, shell.start, &shell.inside),
                    };
                    if score > 0.0 {
                        pairs.push((score, i, t.id.clone()));
                    }
                }
            }
            pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut matched_tasks: HashSet<String> = own_tasks;
            let mut task_of: HashMap<usize, String> = HashMap::new();
            for (_, i, id) in pairs {
                if task_of.contains_key(&i) || matched_tasks.contains(&id) {
                    continue;
                }
                matched_tasks.insert(id.clone());
                task_of.insert(i, id);
            }
            for (i, shell) in shells.into_iter().enumerate() {
                let Shell {
                    child,
                    pids,
                    inner,
                    inside,
                    start,
                } = shell;
                let Some(p) = self.procs.get(child).cloned() else {
                    continue;
                };
                let task = task_of.get(&i).and_then(|id| tasks.get(id));
                let main = self.main_of(&pids);
                // What it runs: as the agent wrote it, else what is inside.
                // A command that is over, or whose task ended or runs
                // elsewhere, is not what this shell runs.
                let could_be = |c: &claude::Command| {
                    !(c.answered && !c.background)
                        && c.task.as_ref().is_none_or(|t| {
                            !matched_tasks.contains(t)
                                && tasks.get(t).is_none_or(|t| t.ended.is_none())
                        })
                };
                let ran = if inner.is_none() {
                    all_commands
                        .iter()
                        .filter(|(s, c)| *s == key && could_be(c))
                        .map(|(_, c)| (fit(&c.command, c.at, start, &inside), c))
                        .filter(|(score, _)| *score > 0.0)
                        .max_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, c)| c.clone())
                        .or_else(|| {
                            // Nothing inside to go by (PowerShell gets its
                            // command out of sight): the one command the
                            // agent sent in the same few seconds.
                            let close: Vec<_> = all_commands
                                .iter()
                                .filter(|(s, c)| {
                                    *s == key && could_be(c) && (-2..=5).contains(&(start - c.at))
                                })
                                .collect();
                            (close.len() == 1).then(|| close[0].1.clone())
                        })
                } else {
                    None
                };
                let command = inner
                    .clone()
                    .or_else(|| task.map(|t| t.command.clone()))
                    .or_else(|| ran.as_ref().map(|c| c.command.clone()))
                    .or_else(|| (!inside.is_empty()).then(|| inside.clone()))
                    .unwrap_or_else(|| p.cmd.clone());
                match task {
                    Some(task) => {
                        found.push(Found {
                            key: format!("task:{}", task.id),
                            session: Some(key.clone()),
                            agent: "claude-code".into(),
                            origin: Origin::Task {
                                id: task.id.clone(),
                                kind: task.kind,
                            },
                            title: nonempty(&task.title, &util::short_command(&command)),
                            command,
                            root: Some(child),
                            pids,
                            main_pid: main,
                            started: task.started.min(p.start),
                            ended: None,
                            end_note: None,
                            exit_code: None,
                            believed_running: true,
                            believed_at: task.believed_running_at,
                            output: task.output.clone(),
                            transcript: None,
                            by_agent: task.by_agent.clone(),
                            orphan: false,
                            ghost_since: None,
                            agent_done: agent_done_of(task),
                        });
                    }
                    None => {
                        let started = p.start;
                        // Quick commands come and go; only ones that take a
                        // while are worth a row.
                        if now - started < 3 {
                            continue;
                        }
                        // A command the agent sent to the background whose
                        // task is not written down yet: it will be in a
                        // moment, as that task.
                        let background = all_commands.iter().any(|(s, c)| {
                            *s == key
                                && c.background
                                && now - c.at < 60
                                && (inner
                                    .as_ref()
                                    .is_some_and(|i| squash(i) == squash(&c.command))
                                    || ran.as_ref().is_some_and(|r| r.id == c.id))
                        });
                        if background {
                            continue;
                        }
                        let description = match &inner {
                            Some(inner) => all_commands
                                .iter()
                                .rev()
                                .find(|(s, c)| *s == key && squash(&c.command) == squash(inner))
                                .map(|(_, c)| c.description.clone())
                                .unwrap_or_default(),
                            None => ran
                                .as_ref()
                                .map(|c| c.description.clone())
                                .unwrap_or_default(),
                        };
                        found.push(Found {
                            key: format!("pid:{}:{}", child, p.start),
                            session: Some(key.clone()),
                            agent: "claude-code".into(),
                            origin: Origin::Command,
                            title: nonempty(&description, &util::short_command(&command)),
                            command,
                            root: Some(child),
                            pids,
                            main_pid: main,
                            started,
                            ended: None,
                            end_note: None,
                            exit_code: None,
                            believed_running: true,
                            believed_at: None,
                            output: None,
                            transcript: None,
                            by_agent: None,
                            orphan: false,
                            ghost_since: None,
                            agent_done: None,
                        });
                    }
                }
            }

            // Tasks with no program running them: ended, a subagent, or a ghost.
            for task in tasks.values() {
                if matched_tasks.contains(&task.id) {
                    continue;
                }
                let base = Found {
                    key: format!("task:{}", task.id),
                    session: Some(key.clone()),
                    agent: "claude-code".into(),
                    origin: Origin::Task {
                        id: task.id.clone(),
                        kind: task.kind,
                    },
                    title: nonempty(&task.title, &util::short_command(&task.command)),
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
                    agent_done: agent_done_of(task),
                };
                if let Some(ended) = task.ended {
                    if now - ended < self.settings.keep_ended {
                        found.push(base);
                    }
                    continue;
                }
                if task.kind == TaskKind::Agent {
                    // A subagent runs inside Claude Code: its transcript
                    // growing is its sign of life.
                    let transcript = subagent_files.get(&task.id).map(|(p, _)| p.clone());
                    found.push(Found { transcript, ..base });
                    continue;
                }
                // A shell task its shell no longer runs. The shell Claude
                // Code starts it with often exits after a few seconds and
                // leaves the job running on its own: what holds the task's
                // output file open is the job.
                let recent = now - task.started <= 7 * 86_400;
                let holders: Vec<u32> = task
                    .output
                    .as_ref()
                    .map(|out| {
                        self.open
                            .iter()
                            .filter(|(pid, files)| {
                                self.procs.alive(**pid) && files.iter().any(|f| same_path(f, out))
                            })
                            .map(|(pid, _)| *pid)
                            .collect()
                    })
                    .unwrap_or_default();
                if recent && !holders.is_empty() {
                    let mut pids = holders.clone();
                    for h in &holders {
                        pids.extend(self.procs.descendants(*h));
                    }
                    pids.sort_unstable();
                    pids.dedup();
                    placed.extend(pids.iter().copied());
                    let main = self.main_of(&pids);
                    found.push(Found {
                        root: holders.first().copied(),
                        main_pid: main,
                        pids,
                        ..base
                    });
                    continue;
                }
                // Nothing runs it. Only judge it once the whole transcript is
                // read, and give a new task a moment to start.
                if !caught_up || now - task.started < 30 || !recent {
                    // Too soon to tell: what is known about it stands.
                    if recent {
                        self.unsure.insert(format!("task:{}", task.id));
                    }
                    continue;
                }
                let last_sign = task
                    .output
                    .as_ref()
                    .and_then(|o| std::fs::metadata(o).ok())
                    .and_then(|m| m.modified().ok())
                    .map(util::unix_of)
                    .unwrap_or(task.started);
                let started_by_finished_agent = agent_done_of(task).is_some();
                found.push(Found {
                    ghost_since: Some(last_sign.max(task.started)),
                    orphan: started_by_finished_agent,
                    ..base
                });
            }
        }

        // Other agents: every program that is one, and is not inside another.
        let mut others: Vec<(u32, &'static str)> = Vec::new();
        for p in self.procs.alive_list() {
            if claude_pids.contains(&p.pid) || p.pid == me {
                continue;
            }
            let Some(name) = agents::agent_of(p) else {
                continue;
            };
            let nested = self.procs.ancestors(p.pid).iter().any(|a| {
                claude_pids.contains(a)
                    || self.procs.get(*a).and_then(agents::agent_of) == Some(name)
            });
            if nested {
                continue;
            }
            others.push((p.pid, name));
        }
        others.sort_unstable();
        for (pid, name) in others {
            agent_pids.insert(pid);
            let Some(p) = self.procs.get(pid).cloned() else {
                continue;
            };
            let key = format!("{name}:{pid}");
            sessions.push(Session {
                key: key.clone(),
                thread: None,
                agent: name.into(),
                pid: Some(pid),
                title: p
                    .cwd
                    .as_ref()
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|| name.to_string()),
                cwd: p.cwd.clone(),
                busy: None,
                started: Some(p.start),
                last_activity: None,
            });
            for &child in self.procs.children(pid) {
                let Some(c) = self.procs.get(child) else {
                    continue;
                };
                if !c.alive || child == me || (!self.settings.show_helpers && agents::is_helper(c))
                {
                    continue;
                }
                if agents::agent_of(c).is_some() {
                    continue;
                }
                let mut pids = vec![child];
                pids.extend(self.procs.descendants(child));
                placed.extend(pids.iter().copied());
                // The shell that runs vitals itself is not a job.
                if pids.contains(&me) {
                    continue;
                }
                let main = self.main_of(&pids);
                // Agents run a command through a shell line
                // (`powershell -Command "..."`): the job is named after what
                // that line runs, not after whichever program runs right now.
                // Codex puts that line in a sandbox runner, as another user
                // whose programs often can't be read.
                let inner = if agents::is_sandbox_runner(&c.name) {
                    pids.iter()
                        .skip(1)
                        .filter_map(|p| self.procs.get(*p))
                        .find_map(|p| util::inner_command(&p.cmd))
                } else {
                    util::inner_command(&c.cmd)
                };
                let shown = match &inner {
                    Some(text) => text.clone(),
                    None => main
                        .filter(|m| *m != child)
                        .and_then(|m| self.procs.get(m))
                        .map(|m| m.cmd.clone())
                        .filter(|m| !m.trim().is_empty())
                        .unwrap_or_else(|| c.cmd.clone()),
                };
                if now - c.start < 3 {
                    continue;
                }
                found.push(Found {
                    key: format!("pid:{}:{}", child, c.start),
                    session: Some(key.clone()),
                    agent: name.into(),
                    origin: Origin::Child,
                    title: util::short_command(&shown),
                    command: inner.unwrap_or_else(|| c.cmd.clone()),
                    root: Some(child),
                    pids,
                    main_pid: main,
                    started: c.start,
                    ended: None,
                    end_note: None,
                    exit_code: None,
                    believed_running: true,
                    believed_at: None,
                    output: None,
                    transcript: None,
                    by_agent: None,
                    orphan: false,
                    ghost_since: None,
                    agent_done: None,
                });
            }
        }

        // Programs an agent started that went off on their own: no living
        // parent, started right after a command the agent ran that names them.
        let oldest = all_commands.iter().map(|(_, c)| c.at).min().unwrap_or(now);
        let mut roots: Vec<u32> = self
            .procs
            .alive_list()
            .filter(|p| {
                p.pid != me
                    && p.start >= oldest - 5
                    && !agents::is_helper(p)
                    && !placed.contains(&p.pid)
                    && !agent_pids.contains(&p.pid)
                    && p.parent.is_none_or(|pp| !self.procs.alive(pp))
                    // This pass guesses from Claude Code's commands; a
                    // program marked by another agent is that agent's.
                    && p.mark.as_ref().is_none_or(|m| m.agent == "claude-code")
            })
            .map(|p| p.pid)
            .collect();
        roots.sort_unstable();
        for root in roots {
            if placed.contains(&root) {
                continue;
            }
            let Some(p) = self.procs.get(root).cloned() else {
                continue;
            };
            // A program inside a tree already placed is not a root.
            if self
                .procs
                .ancestors(root)
                .iter()
                .any(|a| placed.contains(a) || agent_pids.contains(a))
            {
                continue;
            }
            let Some((session, command)) = best_command(&p.cmd, p.start, &all_commands) else {
                continue;
            };
            let mut pids = vec![root];
            pids.extend(self.procs.descendants(root));
            placed.extend(pids.iter().copied());
            let main = self.main_of(&pids);
            let title = nonempty(&command.description, &util::short_command(&command.command));
            found.push(Found {
                key: format!("pid:{}:{}", root, p.start),
                session: Some(session.clone()),
                agent: "claude-code".into(),
                origin: Origin::Detached,
                title,
                command: command.command.clone(),
                root: Some(root),
                pids,
                main_pid: main,
                started: p.start,
                ended: None,
                end_note: None,
                exit_code: None,
                believed_running: false,
                believed_at: None,
                output: None,
                transcript: None,
                by_agent: None,
                orphan: !sessions.iter().any(|s| s.key == *session),
                ghost_since: None,
                agent_done: None,
            });
        }

        // Programs that carry an AI agent's mark in their environment and
        // that nothing above placed: started in a way the trees don't show
        // (`nohup ... &`, `start`, `setsid`), or left behind by an agent
        // that has quit. Any agent, however it started them.
        let unplaced_mark = |p: &crate::procs::Proc| {
            p.alive
                && p.mark.is_some()
                && p.pid != me
                && !placed.contains(&p.pid)
                && !agent_pids.contains(&p.pid)
                && agents::agent_of(p).is_none()
        };
        let mut marked: Vec<u32> = self
            .procs
            .alive_list()
            .filter(|p| {
                unplaced_mark(p)
                    // A moment's grace: Git Bash leaves a task's program
                    // with a dead parent for a few seconds.
                    && now - p.start >= 10
                    && !agents::is_helper(p)
                    // Only the top of a marked tree.
                    && p
                        .parent
                        .and_then(|pp| self.procs.get(pp))
                        .is_none_or(|pp| !unplaced_mark(pp))
            })
            .map(|p| p.pid)
            .collect();
        marked.sort_unstable();
        for root in marked {
            if placed.contains(&root) {
                continue;
            }
            // Inside a living agent's tree it belongs to that agent's own
            // machinery (hooks, tool servers), not to its jobs.
            if self
                .procs
                .ancestors(root)
                .iter()
                .any(|a| placed.contains(a) || agent_pids.contains(a))
            {
                continue;
            }
            let Some(p) = self.procs.get(root).cloned() else {
                continue;
            };
            let Some(mark) = p.mark.clone() else {
                continue;
            };
            let mut pids = vec![root];
            pids.extend(self.procs.descendants(root));
            placed.extend(pids.iter().copied());
            if pids.contains(&me) {
                continue;
            }
            let main = self.main_of(&pids);
            let inner = util::inner_command(&p.cmd);
            let shown = match &inner {
                Some(text) => text.clone(),
                None if !util::is_shell(&p.name) => p.cmd.clone(),
                None => main
                    .and_then(|m| self.procs.get(m))
                    .map(|m| m.cmd.clone())
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| p.cmd.clone()),
            };
            // Its agent's session, where the mark names the agent's program
            // and that program still runs; else it has none.
            let session = sessions
                .iter()
                .find(|s| mark.agent_pid.is_some() && s.pid == mark.agent_pid)
                .map(|s| s.key.clone());
            found.push(Found {
                key: format!("pid:{}:{}", root, p.start),
                orphan: session.is_none(),
                session,
                agent: mark.agent.into(),
                origin: Origin::Detached,
                title: util::short_command(&shown),
                command: inner.unwrap_or_else(|| p.cmd.clone()),
                root: Some(root),
                pids,
                main_pid: main,
                started: p.start,
                ended: None,
                end_note: None,
                exit_code: None,
                believed_running: false,
                believed_at: None,
                output: None,
                transcript: None,
                by_agent: None,
                ghost_since: None,
                agent_done: None,
            });
        }

        self.sessions = sessions;
        // A terminal user can explicitly opt a command into monitoring too.
        for p in self
            .procs
            .alive_list()
            .filter(|p| p.pid != me && tracker(p) && !placed.contains(&p.pid))
        {
            if self.procs.ancestors(p.pid).iter().any(|id| {
                agent_pids.contains(id)
                    || placed.contains(id)
                    || self.procs.get(*id).is_some_and(tracker)
            }) {
                continue;
            }
            let mut pids = vec![p.pid];
            pids.extend(self.procs.descendants(p.pid));
            if pids.contains(&me) {
                continue;
            }
            let key = format!("terminal:{}:{}", p.pid, p.start);
            self.sessions.push(Session {
                key: key.clone(),
                thread: None,
                agent: "terminal".into(),
                pid: Some(p.pid),
                title: p
                    .cwd
                    .as_deref()
                    .and_then(Path::file_name)
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Tracked command".into()),
                cwd: p.cwd.clone(),
                busy: None,
                started: Some(p.start),
                last_activity: None,
            });
            found.push(Found {
                key: format!("pid:{}:{}", p.pid, p.start),
                session: Some(key),
                agent: "terminal".into(),
                origin: Origin::Child,
                title: util::short_command(&p.cmd),
                command: p.cmd.clone(),
                root: Some(p.pid),
                main_pid: Some(p.pid),
                pids,
                started: p.start,
                ended: None,
                exit_code: None,
                end_note: None,
                believed_running: false,
                believed_at: None,
                output: None,
                transcript: None,
                by_agent: None,
                orphan: false,
                ghost_since: None,
                agent_done: None,
            });
        }
        // An agent's `vitals wait` beside its job only watches: it is not
        // work, and its exit code says how the job went, not how it did.
        if !self.settings.show_helpers {
            found.retain(|f| {
                (!is_vitals(&f.command) && !is_vitals(&f.title))
                    || f.pids
                        .iter()
                        .any(|pid| self.procs.get(*pid).is_some_and(tracker))
            });
        }
        self.group_codex(&mut found);
        found
    }

    fn group_codex(&mut self, found: &mut [Found]) {
        let mut names = None;
        let mut hosts = HashSet::new();
        for job in found.iter_mut().filter(|j| j.agent == "codex") {
            let mut ids = job
                .pids
                .iter()
                .filter_map(|id| self.procs.get(*id)?.mark.as_ref()?.thread.as_deref());
            let Some(id) = ids.next() else { continue };
            if ids.any(|other| other != id) {
                continue;
            }
            let key = format!("codex:{id}");
            if let Some(host) = job.session.replace(key.clone()) {
                hosts.insert(host);
            }
            if self.sessions.iter().any(|s| s.key == key) {
                continue;
            }
            let cwd = job
                .root
                .and_then(|pid| self.procs.get(pid))
                .and_then(|p| p.cwd.clone());
            let title = names
                .get_or_insert_with(crate::codex::titles)
                .get(id)
                .cloned()
                .unwrap_or_else(|| crate::codex::fallback(id, cwd.as_deref()));
            self.sessions.push(Session {
                key,
                thread: Some(id.to_owned()),
                agent: "codex".into(),
                pid: None,
                title,
                cwd,
                busy: None,
                started: None,
                last_activity: None,
            });
        }
        self.sessions.retain(|s| {
            !hosts.contains(&s.key) || found.iter().any(|j| j.session.as_ref() == Some(&s.key))
        });
    }

    /// The program a job is about: the deepest one that is not a shell.
    fn main_of(&self, pids: &[u32]) -> Option<u32> {
        let mut best: Option<(usize, f32, u32)> = None;
        for pid in pids {
            let Some(p) = self.procs.get(*pid) else {
                continue;
            };
            if !p.alive || util::is_shell(&p.name) {
                continue;
            }
            let depth = self.procs.ancestors(*pid).len();
            let score = (depth, p.cpu, *pid);
            if best.is_none_or(|b| (score.0, score.1) > (b.0, b.1)) {
                best = Some(score);
            }
        }
        best.map(|b| b.2).or_else(|| pids.first().copied())
    }

    fn merge(&mut self, found: Vec<Found>, now: i64) {
        let mut seen: HashSet<String> = HashSet::new();
        // Programs that belong to a job this look. A command whose program
        // is now in another job (its task showed up) has not ended: it moved.
        let taken: HashSet<u32> = found.iter().flat_map(|f| f.pids.iter().copied()).collect();
        let mut moved: HashSet<String> = HashSet::new();
        for f in found {
            if !seen.insert(f.key.clone()) {
                continue;
            }
            match self.jobs.iter_mut().find(|j| j.key == f.key) {
                Some(job) => {
                    job.session.clone_from(&f.session);
                    job.pids = f.pids.clone();
                    job.main_pid = f.main_pid.or(job.main_pid);
                    job.root = f.root.or(job.root);
                    job.believed_running = f.believed_running;
                    job.believed_at = f.believed_at;
                    job.orphan = f.orphan;
                    job.ghost_since = f.ghost_since;
                    job.agent_done = f.agent_done;
                    if !f.title.is_empty() {
                        job.title = f.title.clone();
                    }
                    if f.ended.is_some() && job.ended.is_none() {
                        job.ended = f.ended;
                        job.end_note = f.end_note.clone();
                        job.exit_code = f.exit_code.or(job.exit_code);
                    } else if f.ended.is_some() {
                        // Its programs were seen to go first; the agent's
                        // notice says how it went.
                        if f.end_note.is_some()
                            && job.end_note.as_deref().is_none_or(|n| n == "ended")
                        {
                            job.end_note = f.end_note.clone();
                        }
                        if job.exit_code.is_none() {
                            job.exit_code = f.exit_code;
                        }
                    }
                    if f.ended.is_none()
                        && !f.pids.is_empty()
                        && job.ended.is_some()
                        && f.ghost_since.is_none()
                    {
                        job.ended = None;
                    }
                    if let Some(out) = &f.output
                        && !job.outputs.iter().any(|o| same_path(&o.path, out))
                    {
                        job.outputs.insert(0, Follow::new(out.clone()));
                    }
                    if let Some(t) = &f.transcript
                        && !job.outputs.iter().any(|o| same_path(&o.path, t))
                    {
                        job.outputs.insert(0, Follow::transcript(t.clone()));
                    }
                }
                None => {
                    let mut outputs = Vec::new();
                    if let Some(t) = &f.transcript {
                        outputs.push(Follow::transcript(t.clone()));
                    }
                    if let Some(out) = &f.output {
                        outputs.push(Follow::new(out.clone()));
                    }
                    let limit = self.limits.for_job(&f.key, &f.command, &f.title).cloned();
                    self.jobs.push(Job {
                        key: f.key.clone(),
                        session: f.session.clone(),
                        agent: f.agent.clone(),
                        origin: f.origin.clone(),
                        title: f.title.clone(),
                        command: f.command.clone(),
                        root: f.root,
                        pids: f.pids.clone(),
                        main_pid: f.main_pid,
                        started: f.started,
                        ended: f.ended,
                        exit_code: f.exit_code,
                        end_note: f.end_note.clone(),
                        believed_running: f.believed_running,
                        believed_at: f.believed_at,
                        by_agent: f.by_agent.clone(),
                        outputs,
                        lines: VecDeque::new(),
                        seconds: VecDeque::new(),
                        minutes: VecDeque::new(),
                        totals: Counts::default(),
                        progress: None,
                        earlier_errors: [0; 3],
                        final_read: false,
                        last_output: None,
                        last_life: None,
                        longest_gap: 0,
                        interval: None,
                        next_check: None,
                        first_seen: now,
                        state: State::New,
                        why: "just found: watching it for a few seconds".into(),
                        cpu: 0.0,
                        memory: 0,
                        io: 0,
                        conns: Vec::new(),
                        limit,
                        orphan: f.orphan,
                        ghost_since: f.ghost_since,
                        stopped_by_limit: false,
                        stopped_by_you: false,
                        seen_life: false,
                        listens: Vec::new(),
                        agent_done: f.agent_done,
                        shells_left: 0,
                        prompt: None,
                        looping: None,
                        known_pids: HashSet::new(),
                        spawns: VecDeque::new(),
                        sleeping: None,
                        sleeps_seen: 0,
                    });
                }
            }
        }
        // Jobs no longer found have ended.
        for job in &mut self.jobs {
            if seen.contains(&job.key) || job.ended.is_some() {
                continue;
            }
            if matches!(job.origin, Origin::Command | Origin::Detached)
                && job.root.is_some_and(|r| taken.contains(&r))
            {
                moved.insert(job.key.clone());
                continue;
            }
            if self.unsure.contains(&job.key) {
                continue;
            }
            job.ended = Some(now);
            for pid in job.main_pid.iter().chain(job.root.iter()) {
                if let Some(code) = self.exits.take(*pid) {
                    job.exit_code = Some(code);
                    break;
                }
            }
            job.pids.clear();
            job.believed_running = false;
        }
        let keep = self.settings.keep_ended;
        self.jobs.retain(|j| {
            if moved.contains(&j.key) {
                return false;
            }
            let ended_for = j.ended.map(|e| now - e).unwrap_or(0);
            match j.origin {
                Origin::Command => ended_for < 60,
                _ => ended_for < keep || seen.contains(&j.key) && j.ghost_since.is_some(),
            }
        });
        // Hold a handle on each job's main programs, to learn how they ended.
        let watched: HashSet<u32> = self
            .jobs
            .iter()
            .filter(|j| j.ended.is_none())
            .flat_map(|j| j.main_pid.iter().chain(j.root.iter()).copied())
            .collect();
        for pid in &watched {
            self.exits.watch(*pid);
        }
        let mut keep_pids = watched;
        for job in &self.jobs {
            if let Some(code) = job.exit_code {
                let _ = code;
            }
            keep_pids.extend(job.main_pid.iter().chain(job.root.iter()).copied());
        }
        self.exits.keep_only(&keep_pids);
    }

    /// Which files each job's programs write: its logs, its data.
    fn find_files(&mut self) {
        let pids: HashSet<u32> = self
            .jobs
            .iter()
            .filter(|j| j.ended.is_none())
            .flat_map(|j| j.pids.iter().copied())
            .collect();
        let mut open: HashMap<u32, Vec<PathBuf>> = HashMap::new();
        for (pid, path) in sys::open_files(&pids) {
            if worth_following(&path) {
                open.entry(pid).or_default().push(path);
            }
        }
        // A task's output file is also held by its own shell; keep the
        // list of every holder for the ghost check.
        self.open = open;
        for job in &mut self.jobs {
            if job.ended.is_some() {
                continue;
            }
            let mut paths: Vec<PathBuf> = job
                .pids
                .iter()
                .filter_map(|pid| self.open.get(pid))
                .flatten()
                .cloned()
                .collect();
            paths.sort_by_key(|p| (rank_file(p), p.clone()));
            paths.dedup();
            for path in paths {
                if job.outputs.len() >= 8 {
                    break;
                }
                if !job.outputs.iter().any(|o| same_path(&o.path, &path)) {
                    job.outputs.push(Follow::new(path));
                }
            }
        }
    }

    fn measure(&mut self, now: i64) {
        for job in &mut self.jobs {
            let reports = is_vitals(&job.command)
                && !job
                    .pids
                    .iter()
                    .any(|id| self.procs.get(*id).is_some_and(tracker));
            if job.ended.is_some() && job.final_read {
                continue;
            }
            job.final_read = job.ended.is_some();
            let mut second = Second {
                at: now,
                alive: !job.pids.is_empty(),
                ..Second::default()
            };
            let mut data_growth = 0u64;
            let first_look = job.seconds.is_empty();
            for (index, follow) in job.outputs.iter_mut().enumerate() {
                let mut fresh = follow.poll(BACKLOG);
                if job.final_read
                    && !follow.transcript
                    && let Some(s) = follow.pending_text()
                {
                    fresh.lines.push(s);
                }
                if follow.binary {
                    data_growth += fresh.bytes;
                    continue;
                }
                second.bytes += fresh.bytes;
                // A file found later than its job: its old lines are not new.
                let old = first_look || fresh.backlog;
                for text in fresh.lines {
                    // Vitals' own reports name other jobs' timeouts and
                    // errors: they are not its own.
                    let kind = if reports {
                        Kind::Plain
                    } else {
                        classify(&text)
                    };
                    if !old {
                        second.lines += 1;
                        job.totals.lines += 1;
                        match kind {
                            Kind::Timeout => {
                                second.timeouts += 1;
                                job.totals.timeouts += 1;
                            }
                            Kind::RateLimit => {
                                second.errors += 1;
                                job.totals.ratelimits += 1;
                            }
                            Kind::Retry => {
                                second.retries += 1;
                                job.totals.retries += 1;
                            }
                            Kind::Error => {
                                second.errors += 1;
                                job.totals.errors += 1;
                            }
                            Kind::Warn => job.totals.warnings += 1,
                            Kind::Plain => {}
                        }
                    }
                    if !reports && !follow.transcript && !old && !text.trim().is_empty() {
                        // Backlog lines have no trustworthy per-line timestamp.
                        job.next_check = if kind == Kind::Plain {
                            crate::cadence::declared(&text).map(|s| now + s)
                        } else {
                            None
                        };
                    }
                    if !reports && !follow.transcript && kind == Kind::Plain {
                        crate::progress::Progress::observe(
                            &mut job.progress,
                            &text,
                            if old {
                                follow.modified.unwrap_or(now).min(now)
                            } else {
                                now
                            },
                            index,
                        );
                    }
                    job.lines.push_back(OutLine {
                        at: if old {
                            follow.modified.unwrap_or(now)
                        } else {
                            now
                        },
                        kind,
                        text,
                        source: index.min(255) as u8,
                    });
                }
                if !job.final_read
                    && !reports
                    && !follow.transcript
                    && let Some(s) = follow.pending_text()
                {
                    crate::progress::Progress::observe(&mut job.progress, &s, now, index);
                }
            }
            while job.lines.len() > KEEP_LINES {
                if let Some(line) = job.lines.pop_front() {
                    match line.kind {
                        Kind::Timeout => job.earlier_errors[0] += 1,
                        Kind::RateLimit => job.earlier_errors[1] += 1,
                        Kind::Error if line.text.trim() != "[killed]" => job.earlier_errors[2] += 1,
                        _ => {}
                    }
                }
            }
            // Programs that joined the job since the last look. A job that
            // only starts the same short commands again and again (`sleep
            // 5`, `pgrep`, `curl localhost`) is waiting in a loop, not
            // working, however busy starting them keeps the processor.
            for pid in &job.pids {
                if !job.known_pids.contains(pid)
                    && let Some(p) = self.procs.get(*pid)
                {
                    if !first_look {
                        job.spawns.push_back((now, p.cmd.clone()));
                    }
                    if sleep_seconds(&p.cmd).is_some() {
                        job.sleeps_seen += 1;
                    }
                }
            }
            // A `sleep 300` the agent asked for is a pause, not a hang. Only
            // the first one: a job that keeps starting them is a loop.
            job.sleeping = if job.sleeps_seen <= 1 {
                job.pids
                    .iter()
                    .filter_map(|pid| self.procs.get(*pid))
                    .filter(|p| p.alive)
                    .find_map(|p| {
                        sleep_seconds(&p.cmd).map(|s| (p.start + s, util::short_command(&p.cmd)))
                    })
            } else {
                None
            };
            job.known_pids = job.pids.iter().copied().collect();
            while job
                .spawns
                .front()
                .is_some_and(|(at, _)| now - at > LOOP_WINDOW)
            {
                job.spawns.pop_front();
            }
            let mut starts: HashMap<&str, usize> = HashMap::new();
            for (_, cmd) in &job.spawns {
                *starts.entry(cmd.as_str()).or_default() += 1;
            }
            let repeated: HashSet<String> = starts
                .iter()
                .filter(|(_, n)| **n >= 3)
                .map(|(c, _)| c.to_string())
                .collect();
            let (mut cpu, mut io, mut memory) = (0f32, 0u64, 0u64);
            let mut work_cpu = 0f32;
            for pid in &job.pids {
                if let Some(p) = self.procs.get(*pid)
                    && p.alive
                {
                    cpu += p.cpu;
                    io += p.io;
                    memory += p.memory;
                    if tracker(p)
                        && let Some(measured) =
                            crate::track::read(&self.settings.data_dir, p.pid, p.start)
                    {
                        if let Some(sample) = &measured
                            && job
                                .progress
                                .as_ref()
                                .is_none_or(|old| old.changed_at < sample.changed_at)
                        {
                            job.last_life = Some(sample.changed_at);
                        }
                        job.progress = measured;
                    }
                    if !repeated.contains(&p.cmd) {
                        work_cpu += p.cpu;
                    }
                }
            }
            job.cpu = cpu;
            job.io = io;
            job.memory = memory;
            job.conns = job
                .pids
                .iter()
                .filter_map(|pid| self.conns.get(pid))
                .flatten()
                .cloned()
                .collect();
            let mut listens: Vec<u16> = job
                .pids
                .iter()
                .filter_map(|pid| self.listening.get(pid))
                .flatten()
                .copied()
                .collect();
            listens.sort_unstable();
            listens.dedup();
            job.listens = listens;
            second.cpu = cpu;
            second.io = io + data_growth;
            if second.bytes > 0 {
                job.last_output = Some(now);
            }
            if first_look {
                // What happened before vitals was watching: the files say
                // when they were last written.
                let written = job
                    .outputs
                    .iter()
                    .filter(|o| !o.binary && o.size > 0)
                    .filter_map(|o| o.modified)
                    .max();
                job.last_output = written.or(job.last_output);
            }
            let quiet_for_a_while = job.last_output.is_none_or(|t| now - t > LOOP_WINDOW)
                && now - job.started > LOOP_WINDOW;
            let was_looping = job.looping.is_some();
            job.looping = if !repeated.is_empty()
                && quiet_for_a_while
                && second.bytes == 0
                && data_growth == 0
            {
                starts
                    .iter()
                    .filter(|(c, _)| repeated.contains(**c))
                    .max_by_key(|(c, n)| (**n, std::cmp::Reverse(c.len())))
                    .map(|(c, n)| Loop {
                        command: util::short_command(c),
                        times: *n,
                    })
            } else {
                None
            };
            if job.looping.is_some() && !was_looping {
                // The loop going round was never life: it has been waiting
                // since it last printed.
                job.last_life = Some(job.last_output.unwrap_or(job.started).max(job.started));
            }
            // The question it is waiting at, if any: a prompt is printed
            // with no newline after it, or ends a line that wants an answer.
            job.prompt = if job.ended.is_none() {
                let open = job
                    .outputs
                    .iter()
                    .filter(|o| !o.binary && !o.is_transcript())
                    .find_map(|o| o.pending_text());
                match open {
                    Some(text) if classify::asks(&text, true) => Some(text.trim().to_string()),
                    _ => job
                        .lines
                        .back()
                        .filter(|l| classify::asks(&l.text, false))
                        .map(|l| l.text.trim().to_string()),
                }
            } else {
                None
            };
            let lively = second.bytes > 0
                || data_growth > 0
                || if job.looping.is_some() {
                    // Only real work counts, not the loop going round.
                    work_cpu >= 25.0
                } else {
                    cpu >= 1.0 || io >= 16 * 1024
                };
            if lively && job.ended.is_none() {
                if let Some(last) = job.last_life {
                    let gap = now - last;
                    if gap >= 30 {
                        job.longest_gap = job.longest_gap.max(gap);
                    }
                }
                job.last_life = Some(now);
                job.seen_life = true;
            }
            // After a few seconds with no sign, believe the files about how
            // long it has really been quiet.
            if !job.seen_life && now - job.first_seen >= SETTLE && job.last_life.is_none() {
                let base = job
                    .last_output
                    .into_iter()
                    .chain(job.outputs.iter().filter_map(|o| o.modified))
                    .max()
                    .unwrap_or(job.started);
                job.last_life = Some(base.max(job.started));
            }
            job.seconds.push_back(second);
            while job.seconds.len() > KEEP_SECONDS {
                job.seconds.pop_front();
            }
            let minute_at = now - now.rem_euclid(60);
            if job.minutes.back().is_none_or(|m| m.at != minute_at) {
                job.minutes.push_back(Minute {
                    at: minute_at,
                    ..Minute::default()
                });
                while job.minutes.len() > KEEP_MINUTES {
                    job.minutes.pop_front();
                }
            }
            if let Some(m) = job.minutes.back_mut() {
                m.lines += second.lines;
                m.bytes += second.bytes;
                m.timeouts += u32::from(second.timeouts);
                m.errors += u32::from(second.errors);
                m.retries += u32::from(second.retries);
                if lively {
                    m.lively += 1;
                }
            }
        }
    }

    fn judge(&mut self, now: i64) {
        let base_stuck = self.settings.stuck_after;
        let mut alerts = Vec::new();
        // Shells each subagent started that still run.
        let mut running_by_agent: HashMap<String, usize> = HashMap::new();
        for job in &self.jobs {
            if job.ended.is_none()
                && job.ghost_since.is_none()
                && let Some(agent) = &job.by_agent
            {
                *running_by_agent.entry(agent.clone()).or_default() += 1;
            }
        }
        for job in &mut self.jobs {
            if let Origin::Task {
                id,
                kind: TaskKind::Agent,
            } = &job.origin
            {
                job.shells_left = running_by_agent.get(id).copied().unwrap_or(0);
            }
            job.limit = self
                .limits
                .for_job(&job.key, &job.command, &job.title)
                .cloned();
            job.interval = crate::cadence::get(&self.intervals, &job.key, job.started);
            let (state, why) = verdict(job, now, base_stuck);
            job.state = state;
            job.why = why;
        }
        loops_wait_for_work(&mut self.jobs);
        for job in &mut self.jobs {
            let state = job.state;
            let worth = state.alarming();
            let before = self.alerted.get(&job.key).copied();
            if worth && before != Some(state) && !self.dismissed.contains(&job.key) {
                alerts.push(Alert {
                    at: now,
                    job: job.key.clone(),
                    state,
                    text: format!("{}: {}", util::fit(&job.title, 60), job.why),
                });
            }
            if job.state != State::New {
                self.alerted.insert(job.key.clone(), state);
            }
        }
        self.alerts.extend(alerts);
        if self.alerts.len() > 200 {
            let extra = self.alerts.len() - 200;
            self.alerts.drain(..extra);
        }
    }

    /// Stops jobs over a limit that says `stop`, when allowed to.
    fn enforce(&mut self, now: i64) {
        if !self.settings.enforce {
            return;
        }
        let mut stop: Vec<u32> = Vec::new();
        for job in &mut self.jobs {
            if job.state != State::Over || job.stopped_by_limit {
                continue;
            }
            if job.limit.as_ref().is_some_and(|l| l.stop) {
                job.stopped_by_limit = true;
                // The deepest first, so no parent restarts a child.
                let mut pids = job.pids.clone();
                pids.reverse();
                stop.extend(pids);
                self.alerts.push(Alert {
                    at: now,
                    job: job.key.clone(),
                    state: State::Over,
                    text: format!(
                        "{}: stopped, it went over its limit",
                        util::fit(&job.title, 60)
                    ),
                });
            }
        }
        for pid in stop {
            sys::stop(pid);
        }
    }

    /// Stops every program of a job. Only when the person asks.
    pub fn stop_job(&mut self, key: &str) -> usize {
        let Some(job) = self.jobs.iter_mut().find(|j| j.key == key) else {
            return 0;
        };
        job.stopped_by_you = true;
        let mut pids = job.pids.clone();
        pids.reverse();
        // Written down first: whoever looks next knows it was you.
        self.note_stop(key);
        pids.into_iter().filter(|pid| sys::stop(*pid)).count()
    }

    fn stops_file(&self) -> PathBuf {
        self.settings.data_dir.join("stopped.txt")
    }

    /// Adds a stop to the file of stops: a line `key<TAB>when`, a week kept.
    fn note_stop(&self, key: &str) {
        let now = util::now();
        let path = self.stops_file();
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<&str> = old
            .lines()
            .filter(|l| {
                l.split('\t')
                    .nth(1)
                    .and_then(|t| t.parse::<i64>().ok())
                    .is_some_and(|t| now - t < 7 * 86_400)
            })
            .collect();
        let new = format!("{key}\t{now}");
        lines.push(&new);
        let _ = std::fs::create_dir_all(&self.settings.data_dir);
        let _ = std::fs::write(&path, lines.join("\n") + "\n");
    }

    fn read_stops(&mut self) {
        let Ok(text) = std::fs::read_to_string(self.stops_file()) else {
            return;
        };
        for line in text.lines() {
            let mut parts = line.split('\t');
            let (Some(key), Some(at)) = (
                parts.next(),
                parts.next().and_then(|t| t.parse::<i64>().ok()),
            ) else {
                continue;
            };
            for job in self.jobs.iter_mut().filter(|j| j.key == key) {
                // A stop before this run began was for an earlier one.
                if at >= job.started - 5 {
                    job.stopped_by_you = true;
                }
            }
        }
    }

    /// Whether every agent transcript has been read to its end. A long
    /// session takes a few looks the first time.
    pub fn caught_up(&self) -> bool {
        self.transcripts.values().all(|t| t.caught_up())
    }

    /// For a single look (`vitals list`): believe the files about when each
    /// job last showed life, instead of watching a few seconds first.
    pub fn settle_now(&mut self) {
        let now = util::now();
        for job in &mut self.jobs {
            if job.last_life.is_some() || job.ended.is_some() {
                continue;
            }
            let written = job.outputs.iter().filter_map(|o| o.modified).max();
            let base = job
                .last_output
                .into_iter()
                .chain(written)
                .max()
                .unwrap_or(job.started);
            job.last_life = Some(base.max(job.started));
        }
        self.judge(now);
    }

    /// The person knows about this ghost: no more alerts for it.
    pub fn dismiss(&mut self, key: &str) {
        self.dismissed.insert(key.to_string());
    }

    pub fn session(&self, key: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.key == key)
    }

    /// The worst problems first, for the tip line and `vitals list`.
    pub fn worst(&self) -> Vec<&Job> {
        let mut jobs: Vec<&Job> = self.jobs.iter().filter(|j| j.state.weight() >= 5).collect();
        jobs.sort_by_key(|j| std::cmp::Reverse(j.state.weight()));
        jobs
    }
}

/// How long with no sign of life before a job counts as stuck: at least
/// the base, and three times the longest quiet stretch it came back from.
pub fn stuck_after(job: &Job, base: i64) -> i64 {
    let threshold = match job.interval {
        Some(s) => base.max(s + crate::cadence::grace(s)),
        None => base.max((job.longest_gap * 3).min(4 * 3600)),
    };
    match (job.next_check, job.last_life) {
        (Some(due), Some(last)) if due > last => {
            threshold.max(due - last + crate::cadence::grace(due - last))
        }
        _ => threshold,
    }
}

/// A wait loop waits for something. While another job of its session still
/// works, that is most likely what it waits for: it is not stuck. Only a
/// loop with nothing alive to wait for stays STUCK.
fn loops_wait_for_work(jobs: &mut [Job]) {
    let working: Vec<(Option<String>, String, String)> = jobs
        .iter()
        .filter(|j| {
            j.ended.is_none()
                && j.looping.is_none()
                && matches!(
                    j.state,
                    State::Live | State::Busy | State::Wait | State::Quiet
                )
        })
        .map(|j| (j.session.clone(), j.key.clone(), j.title.clone()))
        .collect();
    for job in jobs.iter_mut() {
        if job.state != State::Stuck || job.session.is_none() {
            continue;
        }
        let Some(l) = &job.looping else { continue };
        if let Some((_, _, title)) = working
            .iter()
            .find(|(session, key, _)| *session == job.session && *key != job.key)
        {
            job.state = State::Quiet;
            job.why = format!(
                "a wait loop (it runs `{}` again and again) while \"{}\" still works: most likely it waits for that.",
                l.command,
                util::fit(title, 50)
            );
        }
    }
}

fn verdict(job: &Job, now: i64, base_stuck: i64) -> (State, String) {
    if let Some(since) = job.ghost_since {
        let ago = util::dur(now - since);
        let who = if job.orphan {
            "Its subagent finished, but Claude still counts this shell as running"
        } else if job.believed_at.is_some_and(|at| now - at < 6 * 3600) {
            "Claude still reminds itself this is running"
        } else {
            "Claude never got word that this ended"
        };
        return (
            State::Ghost,
            format!(
                "{who}. Nothing runs it: no sign of it for {ago} (since {}).",
                util::clock(since)
            ),
        );
    }
    if let Some(ended) = job.ended {
        let note = job.end_note.as_deref().unwrap_or("");
        // A command the agent waits for: the agent sees how it ended itself.
        let foreground = job.origin == Origin::Command;
        // Stopped on purpose, by the agent, by you or by its limit: whatever
        // exit code that leaves behind, it did not fail.
        let stopped_by = if job.stopped_by_you {
            Some("from vitals")
        } else if job.stopped_by_limit {
            Some("by its time limit")
        } else if note == "stopped by the agent" {
            Some("by the agent")
        } else if matches!(note, "killed" | "stopped") {
            Some("in Claude Code")
        } else {
            None
        };
        let bad = stopped_by.is_none()
            && (!foreground && job.exit_code.is_some_and(|c| c != 0)
                || matches!(note, "failed" | "error"));
        // Sure it went well: exit code 0, or the agent said "completed".
        let known = job.exit_code.is_some() || note == "completed";
        let how = match (job.exit_code, note) {
            (Some(code), _) => format!("exit code {code}"),
            (None, "") | (None, "ended") => "how it ended is not known".to_string(),
            (None, other) => other.to_string(),
        };
        // The exit code of a command the agent waited for is the code of the
        // shell Claude Code wraps it in, not the command's: leave it out.
        let mut text = match stopped_by {
            Some(by) => format!(
                "stopped {by} at {}, after {}",
                util::clock(ended),
                util::dur(ended - job.started)
            ),
            None if foreground => format!(
                "ended at {}, after {}",
                util::clock(ended),
                util::dur(ended - job.started)
            ),
            None => format!(
                "ended at {} ({how}), after {}",
                util::clock(ended),
                util::dur(ended - job.started)
            ),
        };
        let subagent = matches!(
            job.origin,
            Origin::Task {
                kind: TaskKind::Agent,
                ..
            }
        );
        if subagent && job.shells_left > 0 {
            let n = job.shells_left;
            text.push_str(&format!(
                ". {n} shell{} it started still run{}: see LEFT",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" }
            ));
        }
        // The last lines say what really happened, whatever the exit code.
        let tail: Vec<&OutLine> = job.lines.iter().rev().take(40).collect();
        let no_answer = tail.iter().any(|l| classify::wanted_an_answer(&l.text));
        // A yes/no question in the background gets no answer, and the
        // program goes on with its default: often "no", sometimes "yes".
        let asked = tail
            .iter()
            .rev()
            .find(|l| classify::asks(&l.text, false) && !classify::only_a_pause(&l.text))
            .map(|l| l.text.trim().to_string());
        let ask_note = " It wanted someone to type an answer, and in the background nobody can: give the answer up front (often --yes, -y or -m), or run it yourself.";
        if bad {
            if let Some(line) = tail
                .iter()
                .find(|l| matches!(l.kind, Kind::Error | Kind::Timeout | Kind::RateLimit))
            {
                text.push_str(&format!(
                    ". Last error: {}",
                    util::fit(line.text.trim(), 120)
                ));
            }
            if no_answer {
                text.push('.');
                text.push_str(ask_note);
            }
            return (State::Died, text);
        }
        // Stopped on purpose: how it went up to then is news, not a warning.
        let stopped_on_purpose = stopped_by.is_some();
        if !subagent && !foreground {
            let [mut timeouts, mut limits, mut errors] = job.earlier_errors;
            let mut first: Option<&OutLine> = None;
            for line in &job.lines {
                // Claude Code's own mark when a task is stopped.
                if line.text.trim() == "[killed]" {
                    continue;
                }
                match line.kind {
                    Kind::Timeout => timeouts += 1,
                    Kind::RateLimit => limits += 1,
                    Kind::Error => errors += 1,
                    _ => continue,
                }
                first.get_or_insert(line);
            }
            if stopped_on_purpose {
                let parts: Vec<String> = [(timeouts, "timeout"), (errors, "error")]
                    .iter()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, word)| format!("{n} {word}{}", if *n == 1 { "" } else { "s" }))
                    .collect();
                if !parts.is_empty() {
                    text.push_str(&format!(". Up to then: {}", parts.join(", ")));
                }
                return (State::Stopped, text);
            }
            if timeouts + limits + errors > 0 || no_answer || asked.is_some() {
                let mut parts = Vec::new();
                for (n, word) in [
                    (timeouts, "timeout"),
                    (limits, "rate limit"),
                    (errors, "error"),
                ] {
                    if n > 0 {
                        parts.push(format!("{n} {word}{}", if n == 1 { "" } else { "s" }));
                    }
                }
                let mut why =
                    format!("{text}. That looks like a success, but its output says otherwise");
                if !parts.is_empty() {
                    why.push_str(&format!(": {} on the way", parts.join(", ")));
                }
                if let Some(line) = first {
                    why.push_str(&format!(" (first: {})", util::fit(line.text.trim(), 100)));
                }
                why.push_str(". Some of its work may be missing: check the results.");
                if no_answer {
                    why.push_str(ask_note);
                } else if let Some(question) = &asked {
                    why.push_str(&format!(
                        " It asked \"{}\" and, in the background, got no answer: it went on with its default.",
                        util::fit(question, 80)
                    ));
                }
                return (State::Flawed, why);
            }
        }
        if stopped_on_purpose {
            return (State::Stopped, text);
        }
        // Not sure it went well: say so, never "done".
        if !known && !foreground {
            return (State::Ended, text);
        }
        if job.outputs.is_empty() && job.lines.is_empty() && !foreground {
            // Another agent's job: its output goes to the agent, not to a
            // file vitals can read, so timeouts on the way are not seen.
            text.push_str(". Vitals can't see this job's output, so it can't tell whether it printed errors or timeouts on the way: look at the output before you call it a full success");
        }
        return (State::Done, text);
    }
    if job.last_life.is_none() {
        return (
            State::New,
            "just found: watching it for a few seconds".into(),
        );
    }
    let last_life = job.last_life.unwrap_or(now);
    let silence = now - last_life;
    let threshold = stuck_after(job, base_stuck);
    let remote: Vec<&Conn> = job.conns.iter().filter(|c| !c.local).collect();
    let orphan = if job.orphan && job.agent == "codex" && job.session.is_some() {
        " Running independently of the original shell."
    } else if job.orphan {
        " Its agent has gone, so nobody is waiting for it."
    } else {
        ""
    };
    let five = recent(job, 300);
    let before = recent_between(job, 600, 300);
    let printed_ago = now - job.last_output.unwrap_or(job.started);
    if let Some(question) = &job.prompt
        && silence >= ASK_AFTER
        && printed_ago >= ASK_AFTER
    {
        return (
            State::Asking,
            format!(
                "it asks \"{}\" and waits for an answer. In the background nobody can type one, so it waits for ever: stop it, and run it with the answer given (often --yes or -y).{orphan}",
                util::fit(question, 80)
            ),
        );
    }
    let serving =
        !job.listens.is_empty() || (!sys::sees_network() && looks_like_server(&job.command));
    let left = job
        .agent_done
        .map(|done| format!(" Its subagent finished {} ago.", util::dur(now - done)))
        .unwrap_or_default();
    if let Some((until, what)) = &job.sleeping
        && job.looping.is_none()
        && now < until + 5
    {
        return (
            State::Quiet,
            format!(
                "sleeps on purpose (`{what}`), {} left.{left}{orphan}",
                util::dur((until - now).max(0))
            ),
        );
    }
    // A job discovered halfway through a pause may have started hours
    // earlier. Process age alone is not a measurement of idle time.
    let opaque = !job.seen_life
        && job.last_output.is_none()
        && job.longest_gap == 0
        && job.outputs.is_empty()
        && job.sleeping.is_none()
        && job.looping.is_none()
        && remote.is_empty();
    let observed_silence = if opaque {
        silence.min((now - job.first_seen).max(0))
    } else {
        silence
    };
    if observed_silence >= threshold && !serving {
        if let Some(l) = &job.looping {
            return (
                State::Stuck,
                format!(
                    "no output for {}: it only runs `{}` again and again ({} times in the last 2 minutes). A wait loop: what it waits for has not happened, and may never.{left}{orphan}",
                    util::dur(printed_ago),
                    l.command,
                    l.times
                ),
            );
        }
        let what = if job.outputs.iter().any(|o| !o.binary) {
            "no output, no processor, no disk"
        } else {
            "no processor, no disk, no growing files"
        };
        let net = match remote.len() {
            0 => String::new(),
            1 => format!(
                " It holds a network connection ({}) that sends nothing: most likely a call with no timeout.",
                remote[0].remote
            ),
            n => format!(
                " It holds {n} network connections that send nothing: most likely calls with no timeout."
            ),
        };
        return (
            State::Stuck,
            format!(
                "{what} for {}.{net}{left}{orphan}",
                util::dur(observed_silence)
            ),
        );
    }
    if let Some(limit) = &job.limit {
        let running = now - job.started;
        if running > limit.seconds {
            let action = if limit.stop {
                " It will be stopped."
            } else {
                ""
            };
            return (
                State::Over,
                format!(
                    "running {}, over its {} limit.{action}{orphan}",
                    util::dur(running),
                    util::dur(limit.seconds)
                ),
            );
        }
    }
    if !serving
        && let Some(done) = job.agent_done
        && now - done >= LEFT_AFTER
    {
        let doing = match &job.looping {
            Some(l) => format!(
                " It only runs `{}` again and again: a wait loop.",
                l.command
            ),
            None => String::new(),
        };
        return (
            State::Left,
            format!(
                "its subagent finished {} ago, but this still runs, and nobody reads it.{doing} Stop it if nothing needs it.",
                util::dur(now - done)
            ),
        );
    }
    if now - job.first_seen < 300 {
        // Not watched for five minutes yet: its last lines, the ones from
        // before vitals looked too, say how it has been going.
        let tail: Vec<&OutLine> = job.lines.iter().rev().take(100).collect();
        let fresh = tail.first().is_some_and(|l| now - l.at <= 120);
        let timeouts = tail.iter().filter(|l| l.kind == Kind::Timeout).count();
        let errors = tail
            .iter()
            .filter(|l| matches!(l.kind, Kind::Error | Kind::RateLimit))
            .count();
        if fresh && timeouts >= 3 {
            return (
                State::Timeouts,
                format!(
                    "{timeouts} of its last {} lines are timeouts.{orphan}",
                    tail.len()
                ),
            );
        }
        if fresh && errors >= 5 {
            return (
                State::Errors,
                format!(
                    "{errors} of its last {} lines are errors.{orphan}",
                    tail.len()
                ),
            );
        }
    }
    let watched = now - job.first_seen;
    let span = if watched < 300 {
        util::dur(watched.max(1))
    } else {
        "5 minutes".to_string()
    };
    if five.timeouts >= 3 {
        let trend = if five.timeouts > before.timeouts * 3 / 2 + 1 {
            ", and rising"
        } else {
            ""
        };
        let retries = if five.retries > 0 {
            format!(", {} retries", five.retries)
        } else {
            String::new()
        };
        return (
            State::Timeouts,
            format!(
                "{} timeouts in the last {span}{trend}{retries}.{orphan}",
                five.timeouts
            ),
        );
    }
    if five.errors >= 5 {
        let trend = if five.errors > before.errors * 3 / 2 + 1 {
            ", and rising"
        } else {
            ""
        };
        return (
            State::Errors,
            format!("{} errors in the last {span}{trend}.{orphan}", five.errors),
        );
    }
    let printed_recently = job.last_output.is_some_and(|t| now - t <= 30);
    if printed_recently {
        let per_minute = recent(job, 60).lines;
        let span = if watched < 60 {
            util::dur(watched.max(1))
        } else {
            "minute".to_string()
        };
        let text = if per_minute == 0 {
            "printed a moment ago.".to_string()
        } else {
            format!("printing: {per_minute} lines in the last {span}.")
        };
        return (State::Live, format!("{text}{orphan}"));
    }
    // A server ticks over a little all the time: that is not work.
    if silence <= 30 && !(serving && job.cpu < 10.0) {
        let why = if job.cpu >= 1.0 {
            format!("working without printing: processor {:.0}%.", job.cpu)
        } else {
            "working without printing: reading and writing files.".to_string()
        };
        return (State::Busy, format!("{why}{orphan}"));
    }
    if serving {
        let on = match job.listens.len() {
            0 => String::new(),
            1 => format!(" on port {}", job.listens[0]),
            _ => format!(
                " on ports {}",
                job.listens
                    .iter()
                    .map(|p| p.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        return (
            State::Serving,
            format!(
                "a server{on}, waiting for visitors. Quiet is normal for a server.{left}{orphan}"
            ),
        );
    }
    if let Some(seconds) = job
        .interval
        .or_else(|| job.next_check.map(|t| (t - last_life).max(0)))
    {
        let left = threshold - observed_silence;
        if left > 0 && seconds > 0 {
            return (
                State::Quiet,
                format!(
                    "Expected pause up to {}. Inactivity warning in {} if still quiet.",
                    util::short_dur(seconds),
                    util::dur(left)
                ),
            );
        }
    }
    if opaque && silence > observed_silence {
        return (
            State::Quiet,
            format!(
                "No output visible. Watching for {}. Set an expected interval if this job sleeps.",
                util::dur(observed_silence)
            ),
        );
    }
    if let Some(l) = &job.looping {
        return (
            State::Quiet,
            format!(
                "waits in a loop: runs `{}` again and again, no output for {}. Called stuck after {}.{left}{orphan}",
                l.command,
                util::dur(printed_ago),
                util::dur(threshold)
            ),
        );
    }
    if !remote.is_empty() && silence >= 60 {
        return (
            State::Wait,
            format!(
                "waiting on the network for {} ({} connection{}). Called stuck after {}.{orphan}",
                util::dur(silence),
                remote.len(),
                if remote.len() == 1 { "" } else { "s" },
                util::dur(threshold)
            ),
        );
    }
    (
        State::Quiet,
        format!(
            "quiet for {}. Called stuck after {}.{orphan}",
            util::dur(silence),
            util::dur(threshold)
        ),
    )
}

/// How long a `sleep` runs: `sleep 300`, `sleep 5m`, `Start-Sleep -Seconds
/// 300`, `timeout /t 300`. Only pauses of half a minute or more.
fn sleep_seconds(cmd: &str) -> Option<i64> {
    static SLEEP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)^\s*(?:"[^"]*[/\\])?(?:[^"\s]*[/\\])?(?:sleep(?:\.exe)?"?\s+(\d+(?:\.\d+)?)([smhd]?)"#,
            r"|start-sleep(?:\s+-s(?:econds)?)?\s+(\d+)|timeout(?:\.exe)?\s+/t\s+(\d+))\s*$",
        ))
        .expect("valid")
    });
    let c = SLEEP.captures(cmd)?;
    let seconds = if let Some(n) = c.get(1) {
        let n: f64 = n.as_str().parse().ok()?;
        let unit = match c.get(2).map(|u| u.as_str().to_ascii_lowercase()).as_deref() {
            Some("m") => 60.0,
            Some("h") => 3600.0,
            Some("d") => 86_400.0,
            _ => 1.0,
        };
        (n * unit) as i64
    } else {
        c.get(3).or(c.get(4))?.as_str().parse().ok()?
    };
    (seconds >= 30).then_some(seconds)
}

/// Commands that start a server, for systems where listening ports can't
/// be seen.
fn looks_like_server(command: &str) -> bool {
    let c = command.to_lowercase();
    [
        "http.server",
        "runserver",
        "uvicorn",
        "gunicorn",
        "flask run",
        "next dev",
        "next start",
        "vite",
        "webpack serve",
        "webpack-dev-server",
        "npm run dev",
        "npm start",
        "npm run start",
        "yarn dev",
        "pnpm dev",
        "bun dev",
        "rails s",
        "rails server",
        "nodemon",
        "jupyter",
        "streamlit run",
        "hugo server",
        "jekyll serve",
        "php -s",
        "http-server",
        "live-server",
        "ng serve",
        "expo start",
        "storybook",
        "compose up",
    ]
    .iter()
    .any(|w| c.contains(w))
}

/// Sums of the last `secs` seconds.
pub fn recent(job: &Job, secs: i64) -> Minute {
    recent_between(job, secs, 0)
}

/// Sums from `from` seconds ago up to `to` seconds ago.
fn recent_between(job: &Job, from: i64, to: i64) -> Minute {
    let now = job.seconds.back().map(|s| s.at).unwrap_or(0);
    let mut sum = Minute::default();
    for s in job
        .seconds
        .iter()
        .filter(|s| now - s.at < from && now - s.at >= to)
    {
        sum.lines += s.lines;
        sum.bytes += s.bytes;
        sum.timeouts += u32::from(s.timeouts);
        sum.errors += u32::from(s.errors);
        sum.retries += u32::from(s.retries);
    }
    // Older than what is kept second by second: use the minutes.
    if from > KEEP_SECONDS as i64 {
        for m in job
            .minutes
            .iter()
            .filter(|m| now - m.at < from && now - m.at >= KEEP_SECONDS as i64)
        {
            sum.lines += m.lines;
            sum.timeouts += m.timeouts;
            sum.errors += m.errors;
            sum.retries += m.retries;
        }
    }
    sum
}

fn tracker(p: &crate::procs::Proc) -> bool {
    if !matches!(
        p.name.to_ascii_lowercase().as_str(),
        "vitals" | "vitals.exe"
    ) {
        return false;
    }
    let cmd = p.cmd.trim_start();
    let args = if let Some(quoted) = cmd.strip_prefix('"') {
        quoted.split_once('"')
    } else {
        cmd.split_once(char::is_whitespace)
    };
    args.and_then(|(_, rest)| rest.split_whitespace().next()) == Some("track")
}

/// A command that runs vitals itself, like `vitals watch` or `vitals wait`.
fn is_vitals(command: &str) -> bool {
    command
        .split(['&', ';', '|'])
        .filter_map(|part| part.split_whitespace().next())
        .any(|program| {
            let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
            let name = name.trim_matches('"').to_ascii_lowercase();
            name == "vitals" || name == "vitals.exe"
        })
}

/// The command a detached program most likely came from, and its session.
fn best_command<'a>(
    cmdline: &str,
    start: i64,
    commands: &'a [(String, claude::Command)],
) -> Option<(&'a String, &'a claude::Command)> {
    let wanted = words(cmdline);
    if wanted.is_empty() {
        return None;
    }
    let mut best: Option<(f32, &'a String, &'a claude::Command)> = None;
    for (session, command) in commands {
        if start < command.at - 5 || start > command.at + 300 {
            continue;
        }
        let have: HashSet<String> = words(&command.command).into_iter().collect();
        let matched: Vec<&String> = wanted.iter().filter(|w| have.contains(*w)).collect();
        let strong = matched
            .iter()
            .any(|w| (w.contains('.') && w.chars().any(|c| c.is_alphabetic())) || w.len() >= 8);
        let score = matched.len() as f32 / wanted.len() as f32;
        if strong && score >= 0.5 && best.is_none_or(|b| score > b.0) {
            best = Some((score, session, command));
        }
    }
    best.map(|b| (b.1, b.2))
}

/// How well a command the agent ran at `at` fits a shell that started at
/// `start` and runs `inside`. 0 is no fit. The words must fit; the time
/// only decides between commands with the same words.
fn fit(command: &str, at: i64, start: i64, inside: &str) -> f32 {
    let late = start - at;
    if !(-20..=120).contains(&late) {
        return 0.0;
    }
    let wanted = words(command);
    let have: HashSet<String> = words(inside).into_iter().collect();
    if wanted.is_empty() || have.is_empty() {
        return 0.0;
    }
    let matched = wanted.iter().filter(|w| have.contains(*w)).count() as f32 / wanted.len() as f32;
    if matched < 0.5 {
        return 0.0;
    }
    matched + 0.2 * (1.0 - late.abs() as f32 / 120.0)
}

/// The words of a command that say what it is: file names and arguments,
/// not the interpreter or its switches.
fn words(cmd: &str) -> Vec<String> {
    const COMMON: [&str; 24] = [
        "python",
        "python3",
        "py",
        "bash",
        "sh",
        "node",
        "cmd",
        "powershell",
        "pwsh",
        "uv",
        "run",
        "npx",
        "exec",
        "start",
        "utf8",
        "true",
        "false",
        "nohup",
        "setsid",
        "env",
        "cd",
        "echo",
        "and",
        "the",
    ];
    let mut out = Vec::new();
    for word in util::split_words(
        &cmd.replace("&&", " ")
            .replace(['|', ';', '(', ')', '<', '>'], " "),
    ) {
        let base = util::base_name(&word).to_lowercase();
        let base = base.strip_suffix(".exe").unwrap_or(&base).to_string();
        if base.len() < 3 || base.starts_with('-') || COMMON.contains(&base.as_str()) {
            continue;
        }
        if !out.contains(&base) {
            out.push(base);
        }
    }
    out
}

/// Whitespace squeezed, for comparing commands.
pub fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn nonempty(first: &str, second: &str) -> String {
    if first.trim().is_empty() {
        second.to_string()
    } else {
        first.trim().to_string()
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        norm(a) == norm(b)
    } else {
        a == b
    }
}

/// Files a job writes that are worth following. Not the system's, not an
/// agent's own records, not a lock or a cache.
fn worth_following(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let skip_parts = [
        "c:/windows/",
        "/appdata/local/microsoft/",
        "/.git/",
        "/.claude/projects/",
        "/.codex/",
        "/daemon.stderr.log",
        "/daemon.stdout.log",
        "/__pycache__/",
        "/node_modules/.cache/",
        "/proc/",
        "/sys/",
        "/dev/",
        // Virus scanners that load into every program (Malwarebytes into
        // each PowerShell) and keep their own log open in it.
        "/malwarebytes/",
        "/windows defender/",
        "/avast software/",
        "/avg/",
        "/eset/",
        "/kaspersky lab/",
        "/bitdefender/",
        "/mcafee/",
        "/norton/",
        "/sophos/",
    ];
    if skip_parts.iter().any(|p| text.contains(p)) {
        return false;
    }
    let skip_ends = [
        ".pyc",
        ".lock",
        ".etl",
        ".pf",
        ".tmp-journal",
        "-journal",
        ".pid",
    ];
    if skip_ends.iter().any(|e| text.ends_with(e)) {
        return false;
    }
    path.is_file()
}

/// Logs first, then other text, then data.
fn rank_file(path: &Path) -> u8 {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();
    if name.ends_with(".output")
        || name.ends_with(".log")
        || name.contains("log")
        || name.ends_with(".out")
        || name.ends_with(".err")
    {
        0
    } else if name.ends_with(".txt") || name.ends_with(".jsonl") || name.ends_with(".csv") {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_monitor(dir: &Path) -> Monitor {
        let mut settings = Settings::standard();
        settings.claude_dir = None;
        settings.data_dir = dir.to_owned();
        let mut m = Monitor::new(settings);
        m.procs = Procs::from_list(Vec::new());
        m
    }

    #[test]
    fn only_a_fresh_declaration_can_postpone_a_warning() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let mut m = test_monitor(dir.path());
        let now = util::now();
        let path = dir.path().join("poll.log");
        let mut out = std::fs::File::create(&path).unwrap();
        writeln!(out, "next check in 12 hours").unwrap();
        let mut j = job(now);
        j.outputs.push(Follow::new(path));
        m.jobs.push(j);
        m.measure(now);
        assert_eq!(m.jobs[0].next_check, None);
        writeln!(out, "next check in 1 hour").unwrap();
        m.measure(now + 1);
        assert_eq!(m.jobs[0].next_check, Some(now + 3601));
        assert_eq!(verdict(&m.jobs[0], now + 1800, 600).0, State::Quiet);
        assert_eq!(verdict(&m.jobs[0], now + 3901, 600).0, State::Stuck);
        writeln!(out, "processed 74/200").unwrap();
        m.measure(now + 3902);
        assert_eq!(m.jobs[0].next_check, None);
        assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 37);
    }

    #[test]
    fn terminal_errors_count_even_after_scrolling_or_exit() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let mut m = test_monitor(dir.path());
        let t = util::now();
        let path = dir.path().join("batch.log");
        let mut out = std::fs::File::create(&path).unwrap();
        writeln!(out, "Starting batch").unwrap();
        let mut j = job(t);
        j.outputs.push(Follow::new(path));
        m.jobs.push(j);
        m.measure(t);
        writeln!(
            out,
            "curl: (28) Connection timed out\n{}",
            "item saved\n".repeat(3200)
        )
        .unwrap();
        writeln!(out, "6,400 of 10,000 rows").unwrap();
        m.measure(t + 2);
        assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 64);
        write!(out, "curl: (28) Connection timed out").unwrap();
        let j = &mut m.jobs[0];
        j.ended = Some(t + 3);
        j.exit_code = Some(0);
        m.measure(t + 3);
        m.measure(t + 4);
        let (state, why) = verdict(&m.jobs[0], t + 4, 600);
        assert_eq!(state, State::Flawed);
        assert!(why.contains("2 timeouts"), "{why}");
    }

    #[test]
    fn codex_log_is_not_a_job_log() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "daemon.stderr.log",
            ".codex/diagnostics.log",
            "analysis.log",
        ] {
            let p = dir.path().join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "hello").unwrap();
            assert_eq!(worth_following(&p), name == "analysis.log");
        }
    }

    #[test]
    fn two_threads_in_one_working_directory_stay_separate() {
        use crate::procs::fake;
        let dir = tempfile::tempdir().unwrap();
        let mut m = test_monitor(dir.path());
        let now = 1_000_000;
        let mut ps = vec![fake(50, None, "codex", "codex", now - 180)];
        for (pid, n) in [(51, 1), (52, 2), (53, 1)] {
            let mut p = fake(pid, Some(50), "python", "python batch.py", now - 120);
            p.cwd = Some(dir.path().into());
            p.mark = agents::mark_of(&[format!(
                "CODEX_THREAD_ID=12345678-9abc-4567-8123-45678901234{n}"
            )]);
            ps.push(p);
        }
        m.procs = Procs::from_list(ps);
        let jobs = m.discover(now);
        assert_eq!(jobs.len(), 3);
        assert_eq!(m.sessions.len(), 2);
        let owner = |pid| {
            jobs.iter()
                .find(|j| j.root == Some(pid))
                .unwrap()
                .session
                .clone()
        };
        assert_eq!(owner(51), owner(53));
        assert_ne!(owner(51), owner(52));
    }

    #[test]
    fn a_tracked_terminal_job_gets_its_own_progress() {
        use crate::procs::fake;
        assert!(!tracker(&fake(2, None, "vitals", "vitals wait track", 0)));
        assert!(tracker(&fake(
            2,
            None,
            "vitals.exe",
            r#""C:\My Tools\vitals.exe" track -- python batch.py"#,
            0
        )));
        let dir = tempfile::tempdir().unwrap();
        let mut m = test_monitor(dir.path());
        let now = util::now();
        let p = fake(
            413,
            None,
            "vitals",
            "vitals track -- python batch.py",
            now - 20,
        );
        m.procs = Procs::from_list(vec![p]);
        let jobs = m.discover(now);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].agent, "terminal");
        let mut j = job(now);
        j.pids = vec![413];
        m.jobs.push(j);
        crate::store::write_json(
            &dir.path().join("progress/413.json"),
            &crate::progress::Progress::from_counts(4, 5, now, 0),
        )
        .unwrap();
        m.measure(now);
        assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 80);
        crate::store::write_json(
            &dir.path().join("progress/413.json"),
            &None::<crate::progress::Progress>,
        )
        .unwrap();
        m.measure(now + 1);
        assert!(m.jobs[0].progress.is_none());
    }

    /// Malwarebytes keeps its log open in every PowerShell: on this computer
    /// it was the only "output" vitals found for an Antigravity job.
    #[test]
    fn a_virus_scanner_log_is_not_a_jobs_output() {
        let dir = tempfile::tempdir().expect("temp dir");
        let scanner = dir
            .path()
            .join("AppData/Local/Malwarebytes/Logs/MBAMSI.alt18.log");
        let own = dir.path().join("work/run.log");
        for file in [&scanner, &own] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        assert!(!worth_following(&scanner));
        assert!(worth_following(&own));
    }

    fn command(text: &str, at: i64) -> (String, claude::Command) {
        (
            "claude:1".to_string(),
            claude::Command {
                id: "t".into(),
                command: text.into(),
                description: "Start q3".into(),
                at,
                background: false,
                answered: false,
                task: None,
            },
        )
    }

    #[test]
    fn a_detached_job_is_traced_to_the_command_that_started_it() {
        let commands = vec![
            command(
                "cd /d/x && python scripts/jobs.py start q3 --mem-gb 3.2 -- bash D:/x/scripts/r11_rounds.sh q3.txt",
                1000,
            ),
            command("ls -la", 1001),
        ];
        let found = best_command(
            r"D:\venv\Scripts\python.exe -X utf8 D:\data\tools\job_wrapper.py 3.2 -- bash D:/x/scripts/r11_rounds.sh q3.txt",
            1002,
            &commands,
        );
        assert_eq!(found.map(|(_, c)| c.at), Some(1000));
        // Too late to be that command's program.
        assert!(
            best_command(
                r"python job_wrapper.py 3.2 -- bash r11_rounds.sh q3.txt",
                5000,
                &commands
            )
            .is_none()
        );
        // Something else entirely.
        assert!(best_command("chrome.exe --type=renderer", 1002, &commands).is_none());
    }

    fn job(now: i64) -> Job {
        Job {
            key: "k".into(),
            session: None,
            agent: "claude-code".into(),
            origin: Origin::Detached,
            title: "job".into(),
            command: "python job.py".into(),
            root: Some(1),
            pids: vec![1],
            main_pid: Some(1),
            started: now - 50_000,
            ended: None,
            exit_code: None,
            end_note: None,
            believed_running: false,
            believed_at: None,
            by_agent: None,
            outputs: Vec::new(),
            lines: VecDeque::new(),
            seconds: VecDeque::new(),
            minutes: VecDeque::new(),
            totals: Counts::default(),
            progress: None,
            earlier_errors: [0; 3],
            final_read: false,
            last_output: None,
            last_life: None,
            longest_gap: 0,
            interval: None,
            next_check: None,
            first_seen: now - 100,
            state: State::New,
            why: String::new(),
            cpu: 0.0,
            memory: 0,
            io: 0,
            conns: Vec::new(),
            limit: None,
            orphan: false,
            ghost_since: None,
            stopped_by_limit: false,
            stopped_by_you: false,
            seen_life: false,
            listens: Vec::new(),
            agent_done: None,
            shells_left: 0,
            prompt: None,
            looping: None,
            known_pids: HashSet::new(),
            spawns: VecDeque::new(),
            sleeping: None,
            sleeps_seen: 0,
        }
    }

    fn line(text: &str) -> OutLine {
        OutLine {
            at: 0,
            kind: classify(text),
            text: text.into(),
            source: 0,
        }
    }

    fn found(key: &str, origin: Origin, pids: Vec<u32>, now: i64) -> Found {
        Found {
            key: key.into(),
            session: Some("s".into()),
            agent: "claude-code".into(),
            origin,
            title: "Run the job".into(),
            command: "bash job.sh".into(),
            root: pids.first().copied(),
            main_pid: pids.last().copied(),
            pids,
            started: now - 5,
            ended: None,
            end_note: None,
            exit_code: None,
            believed_running: true,
            believed_at: None,
            output: None,
            transcript: None,
            by_agent: None,
            orphan: false,
            ghost_since: None,
            agent_done: None,
        }
    }

    /// `vitals watch` prints other jobs' timeouts: that is no reason to call
    /// the watch itself a job with timeouts.
    #[test]
    fn vitals_own_reports_are_told_apart() {
        assert!(is_vitals("vitals watch --stuck-after 2m"));
        assert!(is_vitals("cd /c/x && target/release/vitals.exe wait fetch"));
        assert!(is_vitals(r#""C:\Users\me\.local\bin\vitals.exe" list"#));
        // A project folder called vitals is not vitals.
        assert!(!is_vitals("python C:/Users/me/vitals/cases/stall.py"));
        assert!(!is_vitals("cd vitals && cargo test"));
        assert!(!is_vitals("python vitals_report.py"));
        assert!(!is_vitals("grep vitals notes.txt"));
    }

    /// The shell Claude Code starts a task with exits after a few seconds:
    /// for a look the job runs on its own, then its task takes it over.
    /// That is the same job going on, not one that ended.
    #[test]
    fn a_job_its_task_takes_over_has_not_ended() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut settings = Settings::standard();
        settings.claude_dir = None;
        settings.data_dir = dir.path().to_path_buf();
        let mut monitor = Monitor::new(settings);
        let now = 1_000_000;
        monitor.merge(
            vec![found("pid:50:1", Origin::Detached, vec![50, 51], now)],
            now,
        );
        let task = Origin::Task {
            id: "b1".into(),
            kind: TaskKind::Shell,
        };
        monitor.merge(vec![found("task:b1", task, vec![50, 51], now + 1)], now + 1);
        assert_eq!(
            monitor.jobs.len(),
            1,
            "{:?}",
            monitor.jobs.iter().map(|j| &j.key).collect::<Vec<_>>()
        );
        assert_eq!(monitor.jobs[0].key, "task:b1");
        assert!(monitor.jobs[0].ended.is_none());
    }

    /// Whatever started it, a program with an agent's mark is that agent's
    /// job: here one Codex cut loose (`nohup ... &`) before it quit.
    #[test]
    fn a_program_with_an_agents_mark_is_its_job_however_it_started() {
        use crate::agents::Mark;
        use crate::procs::fake;
        let dir = tempfile::tempdir().expect("temp dir");
        let mut settings = Settings::standard();
        settings.claude_dir = None;
        settings.data_dir = dir.path().to_path_buf();
        let mut monitor = Monitor::new(settings);
        let now = 1_000_000;
        let codex = Some(Mark {
            agent: "codex",
            thread: None,
            agent_pid: None,
        });
        // Its parent (pid 9) is gone.
        let mut sync = fake(20, Some(9), "python", "python sync.py", now - 100);
        sync.mark = codex.clone();
        let mut curl = fake(21, Some(20), "curl", "curl -sS http://x", now - 2);
        curl.mark = codex.clone();
        let mut fresh = fake(30, Some(9), "python", "python new.py", now - 3);
        fresh.mark = codex.clone();
        let mut watcher = fake(
            40,
            Some(9),
            "undone",
            "undone watch --background",
            now - 9999,
        );
        watcher.mark = codex.clone();
        let plain = fake(50, Some(9), "python", "python mine.py", now - 100);
        monitor.procs = Procs::from_list(vec![sync, curl, fresh, watcher, plain]);
        let found = monitor.discover(now);
        assert_eq!(
            found.len(),
            1,
            "{:?}",
            found.iter().map(|f| &f.key).collect::<Vec<_>>()
        );
        let job = &found[0];
        assert_eq!(job.agent, "codex");
        assert_eq!(job.origin, Origin::Detached);
        assert_eq!(job.title, "python sync.py");
        assert!(job.pids.contains(&21), "its own programs come with it");
        assert!(job.session.is_none() && job.orphan);
    }

    /// Issue #117681: a loop that only sleeps and checks, for ever. Its
    /// shell keeps the processor a little busy starting `sleep`, which
    /// must not count as work.
    #[test]
    fn a_wait_loop_is_seen_and_called_stuck() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut settings = Settings::standard();
        settings.claude_dir = None;
        settings.data_dir = dir.path().to_path_buf();
        let mut monitor = Monitor::new(settings);
        let start = 1_000_000;
        let mut j = job(start);
        j.started = start - 1000;
        j.first_seen = start;
        monitor.jobs.push(j);
        for t in 0..200 {
            let now = start + t;
            let sleep_pid = 100 + (t / 5) as u32;
            let mut shell = crate::procs::fake(1, None, "bash", "bash waitloop.sh", start - 1000);
            shell.cpu = 3.0;
            let mut sleep = crate::procs::fake(sleep_pid, Some(1), "sleep", "sleep 5", now - t % 5);
            sleep.io = 40_000;
            monitor.procs = Procs::from_list(vec![shell, sleep]);
            monitor.jobs[0].pids = vec![1, sleep_pid];
            monitor.measure(now);
        }
        let now = start + 199;
        let j = &monitor.jobs[0];
        let looping = j.looping.clone().expect("a loop is seen");
        assert_eq!(looping.command, "sleep 5");
        assert!(looping.times >= 20, "{looping:?}");
        let (state, why) = verdict(j, now, 60);
        assert_eq!(state, State::Stuck, "{why}");
        assert!(why.contains("`sleep 5` again and again"), "{why}");
        // Before it is stuck, it says it waits in a loop.
        let (state, why) = verdict(j, now, 3600);
        assert_eq!(state, State::Quiet, "{why}");
        assert!(why.starts_with("waits in a loop"), "{why}");
    }

    #[test]
    fn a_pause_is_told_from_a_sleep_in_a_loop() {
        assert_eq!(sleep_seconds("sleep 240"), Some(240));
        assert_eq!(
            sleep_seconds(r#""C:\Program Files\Git\usr\bin\sleep.exe" 240"#),
            Some(240)
        );
        assert_eq!(sleep_seconds("/usr/bin/sleep 5m"), Some(300));
        assert_eq!(sleep_seconds("Start-Sleep -Seconds 120"), Some(120));
        assert_eq!(sleep_seconds("timeout /t 60"), Some(60));
        assert_eq!(sleep_seconds("sleep 5"), None);
        assert_eq!(sleep_seconds("python sleep.py 300"), None);
        let now = 100_000;
        let mut j = job(now);
        j.last_life = Some(now - 1200);
        j.sleeping = Some((now + 300, "sleep 1800".into()));
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Quiet, "{why}");
        assert!(why.starts_with("sleeps on purpose"), "{why}");
        // Once it should have woken up, silence counts again.
        j.sleeping = Some((now - 60, "sleep 1800".into()));
        assert_eq!(verdict(&j, now, 600).0, State::Stuck);
    }

    /// A watcher that waits hours for a job that works is not stuck; one
    /// that waits for a job that hangs, or for nothing, is.
    #[test]
    fn a_wait_loop_is_stuck_only_with_nothing_alive_to_wait_for() {
        let now = 100_000;
        let wait_loop = || {
            let mut lp = job(now);
            lp.key = "task:loop".into();
            lp.session = Some("claude:1".into());
            lp.last_life = Some(now - 3600);
            lp.looping = Some(Loop {
                command: "sleep 60".into(),
                times: 3,
            });
            let (state, why) = verdict(&lp, now, 600);
            assert_eq!(state, State::Stuck, "{why}");
            lp.state = state;
            lp.why = why;
            lp
        };
        let work = |state: State, session: &str| {
            let mut w = job(now);
            w.key = "task:work".into();
            w.session = Some(session.into());
            w.title = "Rule round tr15".into();
            w.state = state;
            w
        };
        let mut jobs = vec![wait_loop(), work(State::Busy, "claude:1")];
        loops_wait_for_work(&mut jobs);
        assert_eq!(jobs[0].state, State::Quiet, "{}", jobs[0].why);
        assert!(jobs[0].why.contains("Rule round tr15"), "{}", jobs[0].why);
        // What it waits for hangs too: still stuck.
        let mut jobs = vec![wait_loop(), work(State::Stuck, "claude:1")];
        loops_wait_for_work(&mut jobs);
        assert_eq!(jobs[0].state, State::Stuck);
        // A job of another session is no reason.
        let mut jobs = vec![wait_loop(), work(State::Busy, "claude:2")];
        loops_wait_for_work(&mut jobs);
        assert_eq!(jobs[0].state, State::Stuck);
    }

    #[test]
    fn a_shell_left_by_a_finished_subagent_is_called_out() {
        let now = 100_000;
        let mut j = job(now);
        j.last_life = Some(now);
        j.agent_done = Some(now - 21 * 3600);
        j.looping = Some(Loop {
            command: "sleep 5".into(),
            times: 24,
        });
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Left, "{why}");
        assert!(why.contains("finished 21h 00m ago"), "{why}");
        assert!(why.contains("wait loop"), "{why}");
        // Not in its first minute: the subagent may just be wrapping up.
        j.agent_done = Some(now - 20);
        assert_ne!(verdict(&j, now, 600).0, State::Left);
    }

    #[test]
    fn a_finished_subagent_says_its_shells_still_run() {
        let now = 100_000;
        let mut j = job(now);
        j.origin = Origin::Task {
            id: "a1".into(),
            kind: TaskKind::Agent,
        };
        j.ended = Some(now - 60);
        j.end_note = Some("completed".into());
        j.shells_left = 2;
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Done, "{why}");
        assert!(why.contains("2 shells it started still run"), "{why}");
    }

    #[test]
    fn a_job_waiting_at_a_question_is_asking() {
        let now = 100_000;
        let mut j = job(now);
        j.prompt = Some("Delete them too? [y/N]".into());
        j.last_life = Some(now - 30);
        j.last_output = Some(now - 30);
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Asking, "{why}");
        assert!(why.contains("Delete them too? [y/N]"), "{why}");
        // Still working after printing it: not waiting.
        j.last_life = Some(now);
        assert_ne!(verdict(&j, now, 600).0, State::Asking);
    }

    #[test]
    fn a_quiet_server_is_not_stuck() {
        let now = 100_000;
        let mut j = job(now);
        j.listens = vec![8000];
        j.last_life = Some(now - 5 * 3600);
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Serving, "{why}");
        assert!(why.contains("port 8000"), "{why}");
    }

    /// The job says "Done!" and ends with exit code 0, but half its calls
    /// timed out: what an agent reading the last line misses.
    #[test]
    fn done_with_timeouts_on_the_way_is_not_plain_done() {
        let now = 100_000;
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.exit_code = Some(0);
        for text in [
            "item 1: saved",
            "curl: (28) Connection timed out after 2001 milliseconds",
            "item 2: skipped",
            "curl: (28) Connection timed out after 2002 milliseconds",
            "item 3: skipped",
            "Done! All items processed.",
        ] {
            j.lines.push_back(line(text));
        }
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Flawed, "{why}");
        assert!(why.contains("2 timeouts on the way"), "{why}");
        assert!(why.contains("first: curl: (28)"), "{why}");
        // A clean run stays plain done.
        j.lines.clear();
        j.lines.push_back(line("Done! All items processed."));
        assert_eq!(verdict(&j, now, 600).0, State::Done);
    }

    #[test]
    fn git_giving_up_for_want_of_a_message_is_not_plain_done() {
        let now = 100_000;
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.exit_code = Some(0);
        for text in [
            "committing...",
            "Aborting commit due to empty commit message.",
            "committed",
        ] {
            j.lines.push_back(line(text));
        }
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Flawed, "{why}");
        assert!(why.contains("type an answer"), "{why}");
    }

    /// A job stopped on purpose is STOPPED: not done, and not a failure,
    /// whatever it printed before or whatever exit code it was left with.
    #[test]
    fn a_job_stopped_on_purpose_is_stopped() {
        let now = 100_000;
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.end_note = Some("stopped by the agent".into());
        for text in [
            "curl: (28) Connection timed out after 2001 milliseconds",
            "[killed]",
        ] {
            j.lines.push_back(line(text));
        }
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Stopped, "{why}");
        assert!(why.starts_with("stopped by the agent"), "{why}");
        assert!(why.ends_with("Up to then: 1 timeout"), "{why}");
        // Stopped by you: Claude Code then reports a failure, exit code 1.
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.end_note = Some("failed".into());
        j.exit_code = Some(1);
        j.stopped_by_you = true;
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Stopped, "{why}");
        assert!(why.starts_with("stopped from vitals"), "{why}");
    }

    /// DONE only when it is sure: an end nobody can tell the way of is
    /// ENDED, and a clean exit 0 is DONE.
    #[test]
    fn done_is_only_said_when_sure() {
        let now = 100_000;
        let mut j = job(now);
        j.ended = Some(now - 10);
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Ended, "{why}");
        assert!(why.contains("how it ended is not known"), "{why}");
        j.exit_code = Some(0);
        assert_eq!(verdict(&j, now, 600).0, State::Done);
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.end_note = Some("completed".into());
        assert_eq!(verdict(&j, now, 600).0, State::Done);
    }

    /// A stop made with `vitals stop` is written down, and a window that is
    /// already open reads it.
    #[test]
    fn a_stop_by_you_is_known_to_every_vitals() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut settings = Settings::standard();
        settings.claude_dir = None;
        settings.data_dir = dir.path().to_path_buf();
        let mut one = Monitor::new(settings.clone());
        let now = util::now();
        let mut j = job(now);
        j.key = "task:b9".into();
        j.started = now - 60;
        one.jobs.push(j);
        one.stop_job("task:b9");
        let mut other = Monitor::new(settings);
        let mut j = job(now);
        j.key = "task:b9".into();
        j.started = now - 60;
        other.jobs.push(j);
        other.read_stops();
        assert!(other.jobs[0].stopped_by_you);
    }

    /// A yes/no question in the background is answered by nobody, and the
    /// program goes on with its default.
    #[test]
    fn a_question_nobody_answered_is_not_plain_done() {
        let now = 100_000;
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.exit_code = Some(0);
        for text in ["found 1,204 old rows", "Delete them too? [y/N] kept them"] {
            j.lines.push_back(line(text));
        }
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Flawed, "{why}");
        assert!(why.contains("got no answer"), "{why}");
        // "Press any key" is only a pause.
        j.lines.clear();
        for text in ["build finished", "Press any key to continue . . . ", "done"] {
            j.lines.push_back(line(text));
        }
        assert_eq!(verdict(&j, now, 600).0, State::Done);
    }

    #[test]
    fn a_failed_job_says_its_last_error_and_why() {
        let now = 100_000;
        let mut j = job(now);
        j.ended = Some(now - 10);
        j.exit_code = Some(1);
        for text in [
            "Delete them too? [y/N] Traceback (most recent call last):",
            "  File \"asks.py\", line 6, in <module>",
            "EOFError: EOF when reading a line",
        ] {
            j.lines.push_back(line(text));
        }
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Died, "{why}");
        assert!(why.contains("Last error: EOFError"), "{why}");
        assert!(why.contains("type an answer"), "{why}");
    }

    #[test]
    fn a_job_silent_for_hours_holding_a_connection_is_stuck() {
        let now = 100_000;
        let mut j = job(now);
        j.last_life = Some(now - 13 * 3600 - 120);
        j.conns = vec![Conn {
            remote: "104.18.12.5:443".into(),
            local: false,
        }];
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Stuck);
        assert!(why.contains("13h 02m"), "{why}");
        assert!(why.contains("no timeout"), "{why}");
    }

    #[test]
    fn a_scheduled_monitor_gets_a_bounded_quiet_window() {
        let now = 100000;
        let mut j = job(now);
        j.seen_life = true;
        j.last_life = Some(now - 1200);
        j.last_output = Some(now - 1200);
        assert_eq!(verdict(&j, now, 600).0, State::Stuck);
        j.interval = Some(3600);
        assert_eq!(verdict(&j, now, 600).0, State::Quiet);
        j.prompt = Some("Proceed? [y/N]".into());
        assert_eq!(verdict(&j, now, 600).0, State::Asking);
        j.prompt = None;
        assert_eq!(verdict(&j, now + 2700, 600).0, State::Stuck);
        j.interval = None;
        j.next_check = Some(now + 2400);
        assert_eq!(verdict(&j, now, 600).0, State::Quiet);
        assert_eq!(verdict(&j, now + 2700, 600).0, State::Stuck);
    }

    #[test]
    fn cannot_infer_a_stall_from_an_opaque_process_age_alone() {
        let now = 100000;
        let mut j = job(now);
        j.seen_life = false;
        j.last_life = Some(now - 7200);
        j.first_seen = now - 10;
        assert_eq!(verdict(&j, now, 600).0, State::Quiet);
        assert_eq!(verdict(&j, now + 600, 600).0, State::Stuck);
    }

    #[test]
    fn a_job_that_always_rests_long_is_given_more_time() {
        let now = 100_000;
        let mut j = job(now);
        j.longest_gap = 600;
        j.last_life = Some(now - 900);
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Quiet, "{why}");
        j.last_life = Some(now - 1900);
        assert_eq!(verdict(&j, now, 600).0, State::Stuck);
    }

    #[test]
    fn timeouts_that_keep_coming_are_called_out() {
        let now = 100_000;
        let mut j = job(now);
        j.last_life = Some(now);
        j.last_output = Some(now);
        for i in 0..120 {
            j.seconds.push_back(Second {
                at: now - 119 + i,
                lines: 2,
                timeouts: u16::from(i % 20 == 0),
                ..Second::default()
            });
        }
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Timeouts, "{why}");
        assert!(why.starts_with("6 timeouts"), "{why}");
    }

    #[test]
    fn a_job_over_its_limit_is_flagged() {
        let now = 100_000;
        let mut j = job(now);
        j.last_life = Some(now);
        j.last_output = Some(now);
        j.limit = Some(Rule {
            matches: "*".into(),
            seconds: 3600,
            stop: false,
        });
        assert_eq!(verdict(&j, now, 600).0, State::Over);
    }

    #[test]
    fn a_ghost_says_what_the_agent_believes() {
        let now = 100_000;
        let mut j = job(now);
        j.ghost_since = Some(now - 21 * 3600);
        j.orphan = true;
        let (state, why) = verdict(&j, now, 600);
        assert_eq!(state, State::Ghost);
        assert!(why.starts_with("Its subagent finished"), "{why}");
        assert!(why.contains("21h 00m"), "{why}");
    }
}
