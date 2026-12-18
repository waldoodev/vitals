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
use crate::classify::{Kind, classify};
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
    /// Ended well.
    Done,
    /// Ended badly: an error code, killed, failed.
    Died,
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
            State::Died => "DIED",
        }
    }

    /// How much it needs a look: higher first.
    pub fn weight(self) -> u8 {
        match self {
            State::Stuck | State::Ghost => 9,
            State::Died => 7,
            State::Over => 6,
            State::Timeouts | State::Errors => 5,
            State::Wait => 3,
            State::Quiet => 2,
            State::New | State::Live | State::Busy => 1,
            State::Done => 0,
        }
    }

    pub fn ended(self) -> bool {
        matches!(self, State::Done | State::Died | State::Ghost)
    }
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
    pub last_output: Option<i64>,
    pub last_life: Option<i64>,
    /// The longest quiet stretch it came back from.
    pub longest_gap: i64,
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
    seen_life: bool,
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
}

pub struct Monitor {
    pub settings: Settings,
    pub procs: Procs,
    transcripts: HashMap<PathBuf, Transcript>,
    pub sessions: Vec<Session>,
    pub jobs: Vec<Job>,
    conns: HashMap<u32, Vec<Conn>>,
    /// Program -> files it has open for writing, from the last look.
    open: HashMap<u32, Vec<PathBuf>>,
    exits: Exits,
    limits: Limits,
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
        Monitor {
            settings,
            procs: Procs::new(),
            transcripts: HashMap::new(),
            sessions: Vec::new(),
            jobs: Vec::new(),
            conns: HashMap::new(),
            open: HashMap::new(),
            exits: Exits::default(),
            limits,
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
            lap("conns");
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
            let title = window
                .name
                .clone()
                .unwrap_or_else(|| window.cwd.to_string_lossy().into_owned());
            sessions.push(Session {
                key: key.clone(),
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
                    // The shell that runs vitals itself.
                    placed.extend(pids.iter().copied());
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
            let mut matched_tasks: HashSet<String> = HashSet::new();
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
                let ran = if inner.is_none() {
                    all_commands
                        .iter()
                        .filter(|(s, _)| *s == key)
                        .map(|(_, c)| (fit(&c.command, c.at, start, &inside), c))
                        .filter(|(score, _)| *score > 0.0)
                        .max_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, c)| c.clone())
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
                        });
                    }
                    None => {
                        let started = p.start;
                        // Quick commands come and go; only ones that take a
                        // while are worth a row.
                        if now - started < 3 {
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
                        });
                    }
                }
            }

            // Tasks with no program running them: ended, a subagent, or a ghost.
            let dead_agents: HashSet<String> = tasks
                .values()
                .filter(|t| t.kind == TaskKind::Agent && t.ended.is_some())
                .map(|t| t.id.clone())
                .collect();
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
                // A shell task nothing runs. Only judge it once the whole
                // transcript is read, and give a new task a moment to start.
                if !caught_up || now - task.started < 30 || now - task.started > 7 * 86_400 {
                    continue;
                }
                // Something may still hold its output file open.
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
                if !holders.is_empty() {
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
                let last_sign = task
                    .output
                    .as_ref()
                    .and_then(|o| std::fs::metadata(o).ok())
                    .and_then(|m| m.modified().ok())
                    .map(util::unix_of)
                    .unwrap_or(task.started);
                let started_by_finished_agent = task
                    .by_agent
                    .as_ref()
                    .is_some_and(|a| dead_agents.contains(a));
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
                let main = self.main_of(&pids);
                let shown = main
                    .and_then(|m| self.procs.get(m))
                    .map(|m| m.cmd.clone())
                    .unwrap_or_else(|| c.cmd.clone());
                if now - c.start < 3 {
                    continue;
                }
                found.push(Found {
                    key: format!("pid:{}:{}", child, c.start),
                    session: Some(key.clone()),
                    agent: name.into(),
                    origin: Origin::Child,
                    title: util::short_command(&shown),
                    command: c.cmd.clone(),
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
                    && !placed.contains(&p.pid)
                    && !agent_pids.contains(&p.pid)
                    && p.parent.is_none_or(|pp| !self.procs.alive(pp))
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
            });
        }

        self.sessions = sessions;
        found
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
        for f in found {
            if !seen.insert(f.key.clone()) {
                continue;
            }
            match self.jobs.iter_mut().find(|j| j.key == f.key) {
                Some(job) => {
                    job.pids = f.pids.clone();
                    job.main_pid = f.main_pid.or(job.main_pid);
                    job.root = f.root.or(job.root);
                    job.believed_running = f.believed_running;
                    job.believed_at = f.believed_at;
                    job.orphan = f.orphan;
                    job.ghost_since = f.ghost_since;
                    if !f.title.is_empty() {
                        job.title = f.title.clone();
                    }
                    if f.ended.is_some() && job.ended.is_none() {
                        job.ended = f.ended;
                        job.end_note = f.end_note.clone();
                        job.exit_code = f.exit_code.or(job.exit_code);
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
                        last_output: None,
                        last_life: None,
                        longest_gap: 0,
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
                        seen_life: false,
                    });
                }
            }
        }
        // Jobs no longer found have ended.
        for job in &mut self.jobs {
            if seen.contains(&job.key) || job.ended.is_some() {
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
            if job.ended.is_some() && job.outputs.iter().all(|o| o.size > 0 || o.missing) {
                // Read the last lines once more, then leave it.
                if !job.seconds.is_empty() {
                    continue;
                }
            }
            let mut second = Second {
                at: now,
                alive: !job.pids.is_empty(),
                ..Second::default()
            };
            let mut data_growth = 0u64;
            let first_look = job.seconds.is_empty();
            for (index, follow) in job.outputs.iter_mut().enumerate() {
                let fresh = follow.poll(BACKLOG);
                if follow.binary {
                    data_growth += fresh.bytes;
                    continue;
                }
                second.bytes += fresh.bytes;
                // A file found later than its job: its old lines are not new.
                let old = first_look || fresh.backlog;
                for text in fresh.lines {
                    let kind = classify(&text);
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
            }
            while job.lines.len() > KEEP_LINES {
                job.lines.pop_front();
            }
            let (mut cpu, mut io, mut memory) = (0f32, 0u64, 0u64);
            for pid in &job.pids {
                if let Some(p) = self.procs.get(*pid)
                    && p.alive
                {
                    cpu += p.cpu;
                    io += p.io;
                    memory += p.memory;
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
                    .filter(|o| !o.binary)
                    .filter_map(|o| o.modified)
                    .max();
                job.last_output = written.or(job.last_output);
            }
            let lively = second.bytes > 0 || cpu >= 1.0 || io >= 16 * 1024 || data_growth > 0;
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
        for job in &mut self.jobs {
            job.limit = self
                .limits
                .for_job(&job.key, &job.command, &job.title)
                .cloned();
            let (state, why) = verdict(job, now, base_stuck);
            job.state = state;
            job.why = why;
            let worth = matches!(
                state,
                State::Stuck
                    | State::Ghost
                    | State::Died
                    | State::Over
                    | State::Timeouts
                    | State::Errors
            );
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
        let Some(job) = self.jobs.iter().find(|j| j.key == key) else {
            return 0;
        };
        let mut pids = job.pids.clone();
        pids.reverse();
        pids.into_iter().filter(|pid| sys::stop(*pid)).count()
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
    base.max((job.longest_gap * 3).min(4 * 3600))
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
        let bad = job.exit_code.is_some_and(|c| c != 0)
            || matches!(note, "failed" | "killed" | "error" | "stopped");
        let how = match (job.exit_code, note) {
            (Some(code), _) => format!("exit code {code}"),
            (None, "") => "how it ended is not known".to_string(),
            (None, other) => other.to_string(),
        };
        let stopped = if job.stopped_by_limit {
            ", stopped by its time limit"
        } else {
            ""
        };
        let text = format!(
            "ended at {} ({how}{stopped}), after {}",
            util::clock(ended),
            util::dur(ended - job.started)
        );
        return (if bad { State::Died } else { State::Done }, text);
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
    let orphan = if job.orphan {
        " Its agent has gone, so nobody is waiting for it."
    } else {
        ""
    };
    let five = recent(job, 300);
    let before = recent_between(job, 600, 300);
    if silence >= threshold {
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
            format!("{what} for {}.{net}{orphan}", util::dur(silence)),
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
        return (
            State::Live,
            format!("printing: {per_minute} lines in the last {span}.{orphan}"),
        );
    }
    if silence <= 30 {
        let why = if job.cpu >= 1.0 {
            format!("working without printing: processor {:.0}%.", job.cpu)
        } else {
            "working without printing: reading and writing files.".to_string()
        };
        return (State::Busy, format!("{why}{orphan}"));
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
fn squash(text: &str) -> String {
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
        "/__pycache__/",
        "/node_modules/.cache/",
        "/proc/",
        "/sys/",
        "/dev/",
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

    fn command(text: &str, at: i64) -> (String, claude::Command) {
        (
            "claude:1".to_string(),
            claude::Command {
                id: "t".into(),
                command: text.into(),
                description: "Start q3".into(),
                at,
                background: false,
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
            last_output: None,
            last_life: None,
            longest_gap: 0,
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
            seen_life: false,
        }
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
