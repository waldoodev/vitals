//! One monitoring tick samples local processes, finds their owners, merges
//! jobs with previous observations, measures activity and evaluates alerts.
//!
//! Activity includes new output, CPU time, disk I/O and growth of data files.
//! A scheduled pause extends the inactivity window. Silence alone cannot
//! prove that a worker has hung.

mod discovery;
mod measure;
mod merge;
mod pauses;
mod signs;
mod verdict;
use discovery::squash;
pub use verdict::stuck_after;
use verdict::{loops_wait_for_work, subagents_wait_for_work, verdict};

use crate::classify::{Kind, Trouble};
use crate::claude::{self, TaskKind, Transcript};
use crate::follow::Follow;
use crate::limits::{Limits, Rule};
use crate::procs::Procs;
use crate::sys::{self, Conn, Exits};
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// Lines of output kept per job.
const KEEP_LINES: usize = 3000;
/// Both five-minute alert windows need exact, non-overlapping samples.
const KEEP_SECONDS: usize = 2 * 5 * 60;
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
/// A program that lost its launcher is a job of its own after this long. Git
/// Bash's list, read every few seconds, may still show what started it.
const ALONE_AFTER: i64 = 10;
/// An agent has this long to write down that a task ended or was stopped.
/// After that a task without programs is a ghost.
const GHOST_AFTER: i64 = 10;
/// More seconds than this between two looks, and nobody was watching.
const HOLE: i64 = 60;
/// How often a running vitals notes what it measured, in seconds.
const NOTE_EVERY: i64 = 60;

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
    /// The agent reports a task for which no worker can be identified.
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
    /// A prompt and subsequent inactivity suggest the job needs input.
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
    /// The command it runs most. Empty if only another vitals saw it.
    pub command: String,
    /// How many times in the last two minutes, or so far for a long one.
    pub times: usize,
    /// It pauses too long (`sleep 300`) to go round often enough to count.
    pub long: bool,
}

impl Loop {
    /// What it runs, for a sentence.
    fn what(&self) -> String {
        match self.command.as_str() {
            "" => "the same command".into(),
            command => format!("`{command}`"),
        }
    }
}

/// Whether something of a job still runs after its command ended.
pub enum GoesOn<'a> {
    No,
    /// Too early to tell: a program is only listed once it ran for a while.
    Maybe,
    As(&'a Job),
}

/// The long pauses (`sleep 300`) a job made on purpose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pauses {
    pub count: usize,
    pub longest: i64,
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
    /// What it reports that was not known before.
    pub trouble: Trouble,
    pub text: String,
    /// Which of the job's files it came from.
    pub source: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Second {
    pub at: i64,
    pub bytes: u64,
    pub lines: u32,
    pub timeouts: u32,
    pub errors: u32,
    pub retries: u32,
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

impl Minute {
    fn record(&mut self, second: &Second) {
        self.lines += second.lines;
        self.bytes += second.bytes;
        self.timeouts = self.timeouts.saturating_add(second.timeouts);
        self.errors = self.errors.saturating_add(second.errors);
        self.retries = self.retries.saturating_add(second.retries);
    }

    /// The half-open range of sample ages [to, from). Used by the dashboard
    /// and the alert detector so a displayed count and its warning agree.
    pub(crate) fn window<'a>(
        seconds: impl DoubleEndedIterator<Item = &'a Second>,
        now: i64,
        from: i64,
        to: i64,
    ) -> Self {
        let mut sum = Self::default();
        for s in seconds.rev().take_while(|s| now - s.at < from) {
            if now - s.at >= to {
                sum.record(s);
            }
        }
        sum
    }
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
    counters: crate::progress::Counters,
    // Keep evidence even after the corresponding lines scroll out of memory.
    earlier_trouble: Trouble,
    final_read: bool,
    pub last_output: Option<i64>,
    /// The last sign of life seen, or when its files were last written.
    pub last_life: Option<i64>,
    /// From when on its silence was watched. A longer silence is only known
    /// from its files.
    pub watched: i64,
    /// What the last sign of life was.
    sign: Option<signs::Sign>,
    /// It has worked since that earlier look, and nobody saw when.
    worked_since: Option<i64>,
    meter: signs::Meter,
    /// What an earlier vitals noted, until the first look has compared it.
    recalled: Option<signs::Note>,
    /// When its wait loop was last seen, and how often it went round.
    loop_seen: Option<(i64, usize)>,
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
    /// How many of those it has made: one is a pause, many are a loop.
    pauses: Pauses,
    /// When a `sleep` was last seen in it, however short.
    rested_at: Option<i64>,
    /// Programs of the job already seen, and when new ones started.
    known_pids: HashSet<u32>,
    spawns: VecDeque<(i64, String)>,
    /// Every command it has run, hashed, and when it ran one that was new.
    commands: HashSet<u64>,
    new_commands: VecDeque<i64>,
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
    /// Process start times when file and network observations were sampled.
    sampled: HashMap<u32, i64>,
    conns: HashMap<u32, Vec<Conn>>,
    /// Tasks too new to judge this look: their jobs stand as they are.
    unsure: HashSet<String>,
    /// Programs in an agent's shells that are no job yet. The files they
    /// write may show which task they belong to.
    unlisted: Vec<u32>,
    /// Program -> ports it listens on.
    listening: HashMap<u32, Vec<u16>>,
    /// Program -> files it has open for writing, from the last look.
    open: HashMap<u32, Vec<PathBuf>>,
    exits: Exits,
    limits: Limits,
    intervals: crate::cadence::Intervals,
    limits_stamp: Option<std::time::SystemTime>,
    /// What earlier looks measured, and when this one last added to it.
    notes: signs::Notes,
    noted: i64,
    last_look: i64,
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
        let notes = signs::load(&settings.data_dir);
        Monitor {
            settings,
            procs: Procs::new(),
            transcripts: HashMap::new(),
            sessions: Vec::new(),
            jobs: Vec::new(),
            sampled: HashMap::new(),
            conns: HashMap::new(),
            listening: HashMap::new(),
            unsure: HashSet::new(),
            unlisted: Vec::new(),
            open: HashMap::new(),
            exits: Exits::default(),
            limits,
            intervals,
            limits_stamp: None,
            notes,
            noted: util::now(),
            last_look: 0,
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
        self.mind_the_gap(now);
        self.procs.refresh();
        self.expire_samples();
        lap("procs");
        let found = self.discover(now);
        lap("discover");
        self.merge(found, now);
        if self.ticks % 5 == 1 {
            let pids: HashSet<_> = self
                .jobs
                .iter()
                .filter(|j| j.ended.is_none())
                .flat_map(|j| j.pids.iter().copied())
                .chain(self.unlisted.iter().copied())
                .collect();
            self.sampled = pids
                .iter()
                .filter_map(|&pid| self.procs.get(pid).map(|p| (pid, p.start)))
                .collect();
            self.find_files(&pids);
            lap("files");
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
            (&a.session, a.ended.is_some(), a.started, &a.key).cmp(&(
                &b.session,
                b.ended.is_some(),
                b.started,
                &b.key,
            ))
        });
        if now - self.noted >= NOTE_EVERY {
            self.note_down();
        }
    }

    /// Looks are a few seconds apart. After a longer break (the computer
    /// slept) nobody knows what the jobs did, and most did nothing: that is
    /// no reason to call them stuck.
    fn mind_the_gap(&mut self, now: i64) {
        let hole = now - self.last_look;
        if self.last_look > 0 && hole > HOLE {
            for job in self.jobs.iter_mut().filter(|j| j.ended.is_none()) {
                job.skip(hole);
            }
        }
        self.last_look = now;
    }

    /// Notes what was measured, for the next vitals that looks. Losing a
    /// note only makes the next look less sure, so a failure is no error.
    pub fn note_down(&mut self) {
        self.noted = util::now();
        let _ = signs::save(&self.settings.data_dir, &self.jobs, self.noted);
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

    /// OS probes run less often than discovery. A reused PID must not
    /// inherit the previous worker's log, connections or listening ports.
    fn expire_samples(&mut self) {
        self.sampled.retain(|&pid, start| {
            if self
                .procs
                .get(pid)
                .is_some_and(|p| p.alive && p.start == *start)
            {
                return true;
            }
            self.open.remove(&pid);
            self.conns.remove(&pid);
            self.listening.remove(&pid);
            false
        });
    }

    /// Which files each job's programs write.
    fn find_files(&mut self, pids: &HashSet<u32>) {
        let mut open: HashMap<u32, Vec<PathBuf>> = HashMap::new();
        for (pid, path) in sys::open_files(pids) {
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
            paths.sort_by(|a, b| rank_file(a).cmp(&rank_file(b)).then_with(|| a.cmp(b)));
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
        subagents_wait_for_work(&mut self.jobs);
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

    /// For a single look (`vitals list`): judge at once, instead of watching
    /// a few seconds first, and note it down for the next look.
    pub fn settle_now(&mut self) {
        for job in self.jobs.iter_mut().filter(|j| j.ended.is_none()) {
            job.settle();
        }
        self.judge(util::now());
        self.note_down();
    }

    /// `python job.py &` ends at once and leaves the job running on its own:
    /// whether that is so for a job that has ended.
    pub fn goes_on(&self, job: &Job, now: i64) -> GoesOn<'_> {
        let Some(ended) = job.ended.filter(|_| job.origin != Origin::Detached) else {
            return GoesOn::No;
        };
        let words = squash(&job.command);
        let left = self.jobs.iter().find(|j| {
            j.ended.is_none()
                && j.origin == Origin::Detached
                && j.session == job.session
                && (job.started - 5..=ended + 5).contains(&j.started)
                && !words.is_empty()
                && squash(&j.command) == words
        });
        match left {
            Some(next) => GoesOn::As(next),
            None if util::leaves_a_program(&job.command) && now - ended < ALONE_AFTER + 5 => {
                GoesOn::Maybe
            }
            None => GoesOn::No,
        }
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

/// Sums of the last `secs` seconds.
pub fn recent(job: &Job, secs: i64) -> Minute {
    recent_between(job, secs, 0)
}

/// Sums from `from` seconds ago up to `to` seconds ago.
fn recent_between(job: &Job, from: i64, to: i64) -> Minute {
    let now = job.seconds.back().map(|s| s.at).unwrap_or(0);
    if from <= KEEP_SECONDS as i64 {
        return Minute::window(job.seconds.iter(), now, from, to);
    }
    // Older history only has minute resolution. Switch at a whole minute
    // so the oldest partial minute of detailed history never counts twice.
    let cutoff = (now - KEEP_SECONDS as i64).div_euclid(60) * 60 + 60;
    let mut sum = Minute::window(job.seconds.iter(), now, now - cutoff + 1, to);
    for m in job
        .minutes
        .iter()
        .filter(|m| m.at < cutoff && (to..from).contains(&(now - m.at)))
    {
        sum.lines += m.lines;
        sum.bytes += m.bytes;
        sum.timeouts = sum.timeouts.saturating_add(m.timeouts);
        sum.errors = sum.errors.saturating_add(m.errors);
        sum.retries = sum.retries.saturating_add(m.retries);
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

/// A command that only runs vitals itself, like `vitals watch` or `cd x &&
/// vitals wait job`. One that runs something else too is a job, and so is
/// `vitals track -- python job.py`.
fn is_vitals(command: &str) -> bool {
    let mut found = false;
    for statement in util::statements(command) {
        match util::program_of(statement).as_deref() {
            Some("vitals") if !statement.split_whitespace().any(|w| w == "track") => found = true,
            Some("cd" | "echo" | "export" | "sleep" | "true" | "date") | None => {}
            _ => return false,
        }
    }
    found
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
mod tests;
