//! The commands.

use crate::limits::{Limits, parse_duration};
use crate::monitor::{GoesOn, Job, Monitor, Origin, Settings, State};
use crate::tui::{self, Look, Pen};
use crate::util;
use clap::{Parser, Subcommand};
use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "vitals",
    version,
    about = "See every program your AI agents started, live: what is moving, what is stuck, what timed out, and what the agent only thinks is still running.",
    after_help = "With no command, opens the window. Try `vitals demo` to see it with demo jobs."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// How the window looks.
    #[arg(long, value_enum, default_value_t = Look::Sessions, global = true)]
    look: Look,
    /// What the traces are drawn with (t switches in the window).
    #[arg(long, value_enum, default_value_t = Pen::Line, global = true)]
    pen: Pen,
    /// Call a job stuck after this long with no sign of life (it learns
    /// longer for jobs that rest a lot). Like 10m, 1h.
    #[arg(long, value_name = "TIME", global = true)]
    stuck_after: Option<String>,
    /// Also show the agents' own helpers (code search, tool servers).
    #[arg(long, global = true)]
    helpers: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Compare recent output to one compact status, locally. No AI calls.
    Savings {
        /// Job key, PID, or unique text. Optional in the demo.
        #[arg(required_unless_present = "demo")]
        job: Option<String>,
        /// Use only synthetic data.
        #[arg(long)]
        demo: bool,
        /// Model this many reads of the same sample.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=10000))]
        checks: u32,
        /// Optional input price in USD per million tokens.
        #[arg(long, value_parser = crate::savings::price)]
        usd_per_million: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// MCP stdio channel for opt-in pings to a running Claude Code session.
    Channel,
    /// List loaded sessions on the existing local Codex app server.
    CodexSessions,
    /// Run a program, passing through its output and sharing only progress counters.
    Track {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// The window with demo jobs, to see what it does.
    Demo,
    /// Every agent and job, once, as text.
    List {
        /// As JSON, for scripts and agents.
        #[arg(long)]
        json: bool,
    },
    /// Waits until a job ends or goes bad, then says how. For agents: run
    /// it in the background next to a long job, to be woken when it matters.
    Wait {
        /// The job: its key, a Claude task id, a process number, or words
        /// from its title or command.
        job: String,
        /// What to wait for. Any of: done, died, stuck, ghost, over,
        /// timeouts, errors, asking, left. "done" means any end: done,
        /// check, stopped or ended.
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "done,died,stuck,ghost,over,timeouts,asking,left"
        )]
        until: Vec<String>,
        /// Give up after this long, and say how it is doing. Like 30m.
        #[arg(long, value_name = "TIME")]
        timeout: Option<String>,
    },
    /// How a job is doing, in one line. For agents: far cheaper than
    /// reading its output.
    Status {
        /// The job: its key, a Claude task id, a process number, or words
        /// from its title or command.
        job: String,
        /// As JSON.
        #[arg(long)]
        json: bool,
    },
    /// Gives the AI agents here (Claude Code, Codex) the Vitals skills, so
    /// they wait on long jobs with vitals instead of checking on them.
    Setup {
        /// Take it out again.
        #[arg(long)]
        undo: bool,
        /// Only print the skills.
        #[arg(long)]
        print: bool,
        /// Only bring skills that are there already up to date. The
        /// installers do this after an update.
        #[arg(long, conflicts_with_all = ["undo", "print"])]
        refresh: bool,
    },
    /// Prints a line each time a job changes state, as it happens. Leave
    /// it open in a terminal, or let an agent read it.
    Watch {
        /// Only jobs with these words in their title or command.
        #[arg(long)]
        only: Option<String>,
        /// Stop after this long. Like 10m.
        #[arg(long = "for", value_name = "TIME")]
        duration: Option<String>,
        /// One JSON object a line.
        #[arg(long)]
        json: bool,
    },
    /// Gives jobs a time limit. Past it a job is flagged, and with --stop it
    /// is stopped (only while the window or `vitals wait` runs).
    Limit {
        /// A job's key, words from its command, or * for every job. Leave
        /// out to list the limits.
        matches: Option<String>,
        /// How long: 30m, 2h, 1h30m. `off` takes the limit away.
        time: Option<String>,
        /// Stop the job when it goes over.
        #[arg(long)]
        stop: bool,
    },
    /// Stops every program of a job.
    Stop {
        job: String,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Draws the window to a file or to the screen, without opening it.
    Snapshot {
        /// Use the jobs of the demo.
        #[arg(long)]
        demo: bool,
        #[arg(long, default_value_t = 150)]
        width: u16,
        #[arg(long, default_value_t = 48)]
        height: u16,
        /// Keys to press first: J down, K up, H left, L right, a line break is Enter.
        #[arg(long, default_value = "")]
        keys: String,
        /// Write an HTML page here instead of printing text.
        #[arg(long)]
        html: Option<PathBuf>,
        /// The moment to draw, in seconds since 1970 (the demo looks the
        /// same at the same moment).
        #[arg(long)]
        at: Option<i64>,
        /// With the demo and --html: this many frames, for an animation.
        /// They go to FILE-000.html, FILE-001.html and on.
        #[arg(long, default_value_t = 1)]
        frames: usize,
        /// Milliseconds between frames.
        #[arg(long, default_value_t = 150)]
        step: i64,
    },
    /// What an agent's hook runs after each command it sends to the
    /// background: watches the job and wakes the agent only if it goes bad.
    #[command(hide = true)]
    Hook {
        /// The agent: claude-code.
        agent: String,
    },
    /// Why a program is not in the list, by its process number: its command,
    /// its parent, and the agent it belongs to.
    #[command(name = "why-not")]
    WhyNot { pid: u32 },
    /// A pretend job, for trying vitals out.
    #[command(hide = true)]
    FakeJob {
        #[arg(value_enum)]
        behaviour: crate::fake::Behaviour,
        #[arg(long)]
        log: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        seconds: u64,
    },
}

pub fn run() -> i32 {
    let cli = Cli::parse();
    let mut settings = Settings::standard();
    if let Some(text) = &cli.stuck_after {
        match parse_duration(text) {
            Some(s) if s > 0 => settings.stuck_after = s,
            _ => {
                eprintln!("vitals: --stuck-after wants a time like 10m or 1h, not {text:?}");
                return 2;
            }
        }
    }
    settings.show_helpers = cli.helpers;
    match cli.command {
        Some(Command::Channel) => crate::ping::channel(),
        Some(Command::Track { command }) => crate::track::run(command),
        Some(Command::CodexSessions) => match crate::codex::loaded() {
            Ok(sessions) => {
                println!("{} loaded Codex sessions", sessions.len());
                for s in sessions {
                    println!(
                        "{}   {}   {}",
                        s.key,
                        if s.busy == Some(true) {
                            "working"
                        } else {
                            "idle"
                        },
                        s.title
                    );
                }
                0
            }
            Err(e) => {
                eprintln!("vitals: {e}");
                1
            }
        },
        None => window(settings, cli.look, cli.pen, false),
        Some(Command::Demo) => window(settings, cli.look, cli.pen, true),
        Some(Command::Savings {
            job,
            demo,
            checks,
            usd_per_million,
            json,
        }) => {
            let (snap, key) = if demo {
                let snap = crate::demo::snapshot(1797641320);
                let wanted = job.as_deref().unwrap_or("analyze.py");
                let mut hits = snap.jobs.iter().filter(|j| {
                    j.key == wanted || j.command.contains(wanted) || j.title.contains(wanted)
                });
                let key = hits
                    .next()
                    .map(|j| j.key.clone())
                    .filter(|_| hits.next().is_none());
                (snap, key)
            } else {
                let monitor = look_twice(settings);
                let key = match find(&monitor.jobs, job.as_deref().unwrap_or_default()) {
                    Ok(j) => Some(j.key.clone()),
                    Err(msg) => {
                        eprintln!("vitals: {msg}");
                        return 3;
                    }
                };
                (monitor.view(util::now()), key)
            };
            let Some(j) = snap.jobs.iter().find(|j| Some(&j.key) == key.as_ref()) else {
                eprintln!("vitals: choose a unique job");
                return 3;
            };
            let Some(sample) = crate::savings::Sample::from_job(j) else {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({"available":false,"reason":"No usable output sample"})
                    )
                } else {
                    println!("No usable output sample. Savings unknown.")
                }
                return 0;
            };
            let r = sample.compare(
                checks as usize,
                usd_per_million.or_else(crate::savings::configured_price),
            );
            if json {
                println!("{}", serde_json::json!(r))
            } else {
                println!(
                    "{} log line{} · {} tokens per read · one status {} tokens ({})",
                    sample.lines,
                    if sample.lines == 1 { "" } else { "s" },
                    sample.log_tokens,
                    sample.status_tokens,
                    r.encoding
                );
                if checks == 1 {
                    println!("One log read vs one status · {}", r.description());
                } else {
                    println!(
                        "{checks} log reads vs one status · {} · {} fewer poll{}",
                        r.description(),
                        r.fewer_polls,
                        if r.fewer_polls == 1 { "" } else { "s" }
                    );
                }
                if let Some(cost) = r.cost() {
                    println!("{cost}")
                }
                println!("{}", r.basis);
            }
            0
        }
        Some(Command::List { json }) => list(settings, json),
        Some(Command::Wait {
            job,
            until,
            timeout,
        }) => wait(settings, &job, &until, timeout.as_deref()),
        Some(Command::Status { job, json }) => status(settings, &job, json),
        Some(Command::Hook { agent }) => hook(settings, &agent),
        Some(Command::WhyNot { pid }) => why_not(settings, pid),
        Some(Command::Setup {
            undo,
            print,
            refresh,
        }) => setup(undo, print, refresh),
        Some(Command::Watch {
            only,
            duration,
            json,
        }) => watch(settings, only.as_deref(), duration.as_deref(), json),
        Some(Command::Limit {
            matches,
            time,
            stop,
        }) => limit(settings, matches, time, stop),
        Some(Command::Stop { job, yes }) => stop(settings, &job, yes),
        Some(Command::Snapshot {
            demo,
            width,
            height,
            keys,
            html,
            at,
            frames,
            step,
        }) => {
            if frames > 1 {
                frames_to(
                    cli.look, cli.pen, demo, width, height, &keys, html, at, frames, step,
                )
            } else {
                snapshot(
                    settings, cli.look, cli.pen, demo, width, height, &keys, html, at,
                )
            }
        }
        Some(Command::FakeJob {
            behaviour,
            log,
            seconds,
        }) => crate::fake::run(behaviour, log.as_deref(), seconds),
    }
}

fn window(mut settings: Settings, look: Look, pen: Pen, demo: bool) -> i32 {
    settings.enforce = true;
    match tui::run(settings, look, pen, demo) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("vitals: {e}");
            1
        }
    }
}

/// Two looks a second apart: the first finds everything, the second
/// measures it.
fn look_twice(settings: Settings) -> Monitor {
    let mut monitor = Monitor::new(settings);
    monitor.tick();
    // Long sessions take a few looks to read the first time.
    let started = std::time::Instant::now();
    while !monitor.caught_up() && started.elapsed() < Duration::from_secs(30) {
        monitor.tick();
    }
    std::thread::sleep(Duration::from_millis(1100));
    monitor.tick();
    monitor.settle_now();
    monitor
}

fn list(settings: Settings, json: bool) -> i32 {
    let monitor = look_twice(settings);
    let now = util::now();
    if json {
        let jobs: Vec<serde_json::Value> = monitor
            .jobs
            .iter()
            .map(|j| {
                let five = crate::monitor::recent(j, 300);
                serde_json::json!({
                    "key": j.key,
                    "session": j.session,
                    "agent": j.agent,
                    "kind": j.origin.label(),
                    "title": j.title,
                    "command": j.command,
                    "state": j.state.tag(),
                    "progress": j.progress,
                    "expected_interval_seconds": j.interval,
                    "next_check_at": j.next_check,
                    "why": j.why,
                    "started": j.started,
                    "ended": j.ended,
                    "exit_code": j.exit_code,
                    "main_pid": j.main_pid,
                    "pids": j.pids,
                    "last_output": j.last_output,
                    "last_sign_of_life": j.last_life,
                    "watched_since": j.watched,
                    "cpu_percent": j.cpu,
                    "timeouts_last_5_min": five.timeouts,
                    "errors_last_5_min": five.errors,
                    "agent_thinks_it_runs": j.believed_running,
                    "files": j.outputs.iter().map(|o| o.path.to_string_lossy().into_owned()).collect::<Vec<_>>(),
                })
            })
            .collect();
        let sessions: Vec<serde_json::Value> = monitor
            .sessions
            .iter()
            .map(|s| serde_json::json!({"key": s.key, "agent": s.agent, "pid": s.pid, "title": s.title, "busy": s.busy}))
            .collect();
        let out = serde_json::json!({"at": now, "agents": sessions, "jobs": jobs});
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return 0;
    }
    if monitor.sessions.is_empty() && monitor.jobs.is_empty() {
        println!("No AI agent is running, and no job one started.");
        return 0;
    }
    let print_job = |j: &Job| {
        println!(
            "  {:<8} {:>8}  {}",
            j.state.tag(),
            util::dur(now - j.started),
            j.title
        );
        if let Some(p) = &j.progress {
            println!("  {:<8} {:>8}  {}", "", "", p.summary());
        }
        println!("  {:<8} {:>8}  {}", "", "", j.why);
        println!("  {:<8} {:>8}  {}", "", "", j.key);
    };
    for s in &monitor.sessions {
        let busy = match s.busy {
            Some(true) => ", working",
            Some(false) => ", idle",
            None => "",
        };
        println!(
            "{}  {}  ({}{busy})",
            s.agent,
            s.title,
            s.pid
                .map(|p| format!("pid {p}"))
                .unwrap_or_else(|| s.key.clone())
        );
        let jobs: Vec<&Job> = monitor
            .jobs
            .iter()
            .filter(|j| j.session.as_deref() == Some(s.key.as_str()))
            .collect();
        if jobs.is_empty() {
            println!("  no jobs");
        }
        for j in jobs {
            print_job(j);
        }
        println!();
    }
    let loose: Vec<&Job> = monitor
        .jobs
        .iter()
        .filter(|j| {
            j.session
                .as_ref()
                .is_none_or(|k| !monitor.sessions.iter().any(|s| &s.key == k))
        })
        .collect();
    if !loose.is_empty() {
        println!("jobs whose agent has gone (or that broke away from it)");
        for j in loose {
            println!("  {}:", j.agent);
            print_job(j);
        }
    }
    0
}

/// The job `text` names: its key, a task id, a process number, or words
/// from its title or command that fit only one job.
fn find<'a>(jobs: &'a [Job], text: &str) -> Result<&'a Job, String> {
    if let Some(j) = jobs.iter().find(|j| j.key == text) {
        return Ok(j);
    }
    if let Some(j) = jobs.iter().find(|j| j.key == format!("task:{text}")) {
        return Ok(j);
    }
    if let Ok(pid) = text.parse::<u32>()
        && let Some(j) = jobs.iter().find(|j| j.pids.contains(&pid))
    {
        return Ok(j);
    }
    let lower = text.to_lowercase();
    let hits: Vec<&Job> = jobs
        .iter()
        .filter(|j| {
            j.title.to_lowercase().contains(&lower) || j.command.to_lowercase().contains(&lower)
        })
        .collect();
    // An old run of the same job is no reason to ask which one.
    let running: Vec<&Job> = hits.iter().copied().filter(|j| j.ended.is_none()).collect();
    if running.len() == 1 {
        return Ok(running[0]);
    }
    match hits.len() {
        1 => Ok(hits[0]),
        0 => Err(format!(
            "no job matches {text:?}. `vitals list` shows them all (ended jobs stay listed for 30 minutes)."
        )),
        n => Err(format!(
            "{n} jobs match {text:?}: {}. Use a key from `vitals list`.",
            hits.iter()
                .map(|j| j.key.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn state_named(name: &str) -> Option<State> {
    Some(match name.trim().to_lowercase().as_str() {
        "done" => State::Done,
        "died" | "failed" => State::Died,
        "stuck" | "flatline" => State::Stuck,
        "ghost" => State::Ghost,
        "over" => State::Over,
        "timeouts" | "timeout" => State::Timeouts,
        "errors" => State::Errors,
        "quiet" => State::Quiet,
        "wait" => State::Wait,
        "asking" | "asks" => State::Asking,
        "left" => State::Left,
        "check" | "done?" | "flawed" => State::Flawed,
        "stopped" => State::Stopped,
        "ended" => State::Ended,
        "serving" | "server" => State::Serving,
        _ => return None,
    })
}

fn wait(mut settings: Settings, text: &str, until: &[String], timeout: Option<&str>) -> i32 {
    let mut wanted = Vec::new();
    for name in until {
        match state_named(name) {
            Some(s) => wanted.push(s),
            None => {
                eprintln!("vitals: --until does not know {name:?}");
                return 2;
            }
        }
    }
    // A job that says it is done, but had trouble on the way, has ended too.
    // Waiting for "done" means waiting for the end, however it comes.
    if wanted.contains(&State::Done) {
        for s in [State::Flawed, State::Stopped, State::Ended] {
            if !wanted.contains(&s) {
                wanted.push(s);
            }
        }
    }
    let limit = match timeout.map(parse_duration) {
        Some(None) => {
            eprintln!("vitals: --timeout wants a time like 30m");
            return 2;
        }
        Some(Some(s)) => Some(Duration::from_secs(s.max(1) as u64)),
        None => None,
    };
    settings.enforce = true;
    let began = Instant::now();
    let mut monitor = look_twice(settings);
    // An agent often asks right after starting the job: give it a moment to
    // show up.
    let mut key = loop {
        match find(&monitor.jobs, text) {
            Ok(j) => break j.key.clone(),
            Err(e) if began.elapsed() >= Duration::from_secs(20) || e.contains("jobs match") => {
                eprintln!("vitals: {e}");
                return 3;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_secs(1));
                monitor.tick();
            }
        }
    };
    loop {
        let Some(job) = monitor.jobs.iter().find(|j| j.key == key) else {
            println!("GONE: {text} is no longer listed.");
            return 0;
        };
        let time_is_up = limit.is_some_and(|l| began.elapsed() >= l);
        let maybe_goes_on = match monitor.goes_on(job, util::now()) {
            GoesOn::As(next) => {
                key = next.key.clone();
                continue;
            }
            GoesOn::Maybe => !time_is_up,
            GoesOn::No => false,
        };
        if wanted.contains(&job.state) && !maybe_goes_on {
            println!("{}: {} — {}", job.state.tag(), job.title, job.why);
            if let Some(last) = job.lines.back() {
                println!("last line: {}", last.text);
            }
            return if job.state == State::Done { 0 } else { 1 };
        }
        if time_is_up {
            println!("still {}: {} — {}", job.state.tag(), job.title, job.why);
            return 4;
        }
        std::thread::sleep(Duration::from_secs(1));
        monitor.tick();
    }
}

/// How a job is doing, in one line (and its last line of output).
fn status(settings: Settings, text: &str, json: bool) -> i32 {
    let monitor = look_twice(settings);
    let job = match find(&monitor.jobs, text) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("vitals: {e}");
            return 3;
        }
    };
    let job = match monitor.goes_on(job, util::now()) {
        GoesOn::As(next) => next,
        _ => job,
    };
    let last = job.lines.back().map(|l| l.text.trim().to_string());
    if json {
        let line = serde_json::json!({
            "key": job.key,
            "title": job.title,
            "state": job.state.tag(),
            "progress": job.progress,
            "expected_interval_seconds": job.interval,
            "next_check_at": job.next_check,
            "session": job.session,
            "why": job.why,
            "running_for": job.ended.unwrap_or_else(util::now) - job.started,
            "main_pid": job.main_pid,
            "pids": job.pids,
            "lines": job.totals.lines,
            "timeouts": job.totals.timeouts,
            "errors": job.totals.errors,
            "last_line": last,
        });
        println!("{line}");
    } else {
        print!(
            "{}",
            crate::savings::status_text(
                job.state,
                &job.title,
                &job.why,
                job.progress.as_ref(),
                last.as_deref()
            )
        );
    }
    0
}

/// Claude Code runs this after every Bash or PowerShell call, in the
/// background (`asyncRewake`). For a command that went to the background it
/// watches the job, and wakes the agent (exit code 2, the message on stderr)
/// only when the job goes bad: stuck, asking, timing out, over its limit,
/// gone, or left behind. A job that ends is told to the agent by Claude Code
/// itself, so then it says nothing. A healthy job costs the agent nothing.
fn hook(mut settings: Settings, agent: &str) -> i32 {
    use std::io::Read;
    if agent != "claude-code" {
        return 0;
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    if let Some(log) = std::env::var_os("VITALS_HOOK_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
    {
        let _ = writeln!(file, "{input}");
    }
    let Ok(event) = serde_json::from_str::<serde_json::Value>(&input) else {
        return 0;
    };
    let Some(id) = crate::setup::background_task(&event) else {
        return 0;
    };
    settings.enforce = true;
    let began = Instant::now();
    let mut monitor = look_twice(settings);
    // The task is written down a moment after the command returns.
    let mut key = format!("task:{id}");
    while !monitor.jobs.iter().any(|j| j.key == key) {
        if began.elapsed() >= Duration::from_secs(30) {
            return 0;
        }
        std::thread::sleep(Duration::from_secs(1));
        monitor.tick();
    }
    let bad = [
        State::Stuck,
        State::Asking,
        State::Timeouts,
        State::Over,
        State::Ghost,
        State::Left,
    ];
    // One look can be wrong. Only what the next look says too is worth a turn.
    let mut before = None;
    loop {
        let Some(job) = monitor.jobs.iter().find(|j| j.key == key) else {
            return 0;
        };
        match monitor.goes_on(job, util::now()) {
            GoesOn::As(next) => {
                key = next.key.clone();
                continue;
            }
            GoesOn::Maybe => {}
            GoesOn::No if job.ended.is_some() => return 0,
            GoesOn::No => {
                // Claude Code tells the agent itself when a job ends, but
                // late while the agent is busy (4 minutes, seen here): a
                // ghost is only news once Claude Code has had plenty of time.
                let early_ghost = job.state == State::Ghost
                    && job.ghost_since.is_some_and(|t| util::now() - t < 600);
                let now = (bad.contains(&job.state) && !early_ghost).then_some(job.state);
                if now.is_some() && now == before {
                    eprintln!("{}", crate::setup::wake_text(&id, job));
                    return 2;
                }
                before = now;
            }
        }
        // Gentler than the window: one look every five seconds (a look
        // costs 20 to 40 ms, and one runs for each background job).
        std::thread::sleep(Duration::from_secs(5));
        monitor.tick();
    }
}

/// What vitals sees of one program, and which job it is in.
fn why_not(settings: Settings, pid: u32) -> i32 {
    let monitor = look_twice(settings);
    let Some(p) = monitor.procs.get(pid) else {
        println!("vitals: no program {pid} (it may have ended).");
        return 3;
    };
    println!("program {pid}: {}", p.name);
    println!("command: {}", p.cmd);
    match p.parent {
        Some(parent) => println!("parent: {parent}"),
        None => println!("parent: none that still runs"),
    }
    let mark = match &p.mark {
        Some(m) => match m.agent_pid {
            Some(a) => format!("{} (its program: {a})", m.agent),
            None => m.agent.to_string(),
        },
        None if p.env_read() => "none".to_string(),
        None => "its environment could not be read".to_string(),
    };
    println!("started by an AI agent: {mark}");
    match monitor.jobs.iter().find(|j| j.pids.contains(&pid)) {
        Some(j) => println!("in job {} ({}): {}", j.key, j.state.tag(), j.title),
        None => println!("in no job: {}", monitor.why_not(pid)),
    }
    0
}

/// Tells the agents about vitals, or takes it back.
fn setup(undo: bool, print: bool, refresh: bool) -> i32 {
    if print {
        for (_, text) in crate::setup::SKILLS {
            println!("{text}");
        }
        return 0;
    }
    let Some(home) = crate::claude::home_dir() else {
        eprintln!("vitals: cannot find your home folder");
        return 1;
    };
    if refresh {
        for line in crate::setup::refresh(&home) {
            println!("{line}");
        }
        return 0;
    }
    let said = crate::setup::apply(&home, undo);
    if said.is_empty() {
        println!("No AI agent found here (no ~/.claude, ~/.agents or other agent folder).");
        return 0;
    }
    for line in said {
        println!("{line}");
    }
    if !undo {
        println!(
            "Claude Code sees new skills at once; restart the others. `vitals setup --undo` takes them out."
        );
    }
    0
}

/// A line each time a job changes state.
fn watch(mut settings: Settings, only: Option<&str>, duration: Option<&str>, json: bool) -> i32 {
    let limit = match duration.map(parse_duration) {
        Some(None) => {
            eprintln!("vitals: --for wants a time like 10m");
            return 2;
        }
        Some(Some(s)) => Some(Duration::from_secs(s.max(1) as u64)),
        None => None,
    };
    let words: Vec<String> = only
        .map(|o| o.split_whitespace().map(|w| w.to_lowercase()).collect())
        .unwrap_or_default();
    settings.enforce = true;
    let began = Instant::now();
    let mut monitor = look_twice(settings);
    let mut told = Told::default();
    // Jobs that ended before the watch began are old news.
    let from = util::now() - 2;
    for job in &monitor.jobs {
        if job.ended.is_some_and(|e| e < from) {
            told.news(&job.key, job.state, &job.why, from);
        }
    }
    if !json {
        println!("vitals is watching. A line each time a job changes. Ctrl+C stops.");
    }
    loop {
        for job in &monitor.jobs {
            if job.state == State::New {
                continue;
            }
            let text = format!("{} {}", job.title, job.command).to_lowercase();
            if !words.iter().all(|w| text.contains(w.as_str())) {
                continue;
            }
            let now = util::now();
            let age = job.ended.unwrap_or(now) - job.started;
            if words.is_empty() && told.leaves_out(&job.key, &job.origin, job.state, age) {
                continue;
            }
            if !told.news(&job.key, job.state, &job.why, now) {
                continue;
            }
            if json {
                let line = serde_json::json!({
                    "at": util::now(),
                    "key": job.key,
                    "title": job.title,
                    "command": job.command,
                    "state": job.state.tag(),
                    "progress":job.progress,
                    "why": job.why,
                });
                println!("{line}");
            } else {
                println!(
                    "{}  {:<7}  {}: {}",
                    util::clock(util::now()),
                    job.state.tag(),
                    util::fit(&job.title, 60),
                    job.why
                );
            }
        }
        let _ = std::io::stdout().flush();
        if limit.is_some_and(|l| began.elapsed() >= l) {
            return 0;
        }
        std::thread::sleep(Duration::from_secs(1));
        monitor.tick();
    }
}

/// What `vitals watch` has said about each job.
#[derive(Default)]
struct Told {
    last: HashMap<String, (State, String)>,
    /// A change it has not mentioned yet, and since when it holds.
    held: HashMap<String, (State, i64)>,
}

impl Told {
    /// Most commands an agent waits for take seconds, and it sees for itself
    /// how they went. One that takes longer or gets into trouble is told.
    fn leaves_out(&self, key: &str, origin: &Origin, state: State, age: i64) -> bool {
        *origin == Origin::Command && !state.alarming() && age < 60 && !self.last.contains_key(key)
    }

    /// Whether there is news: a new state, or the same bad state with a new
    /// reason. A job that works, rests and works again is fine all along, so
    /// a change between two such states has to hold for a minute.
    fn news(&mut self, key: &str, state: State, why: &str, now: i64) -> bool {
        let fine = |s: State| !s.alarming() && !s.ended();
        let news = match self.last.get(key) {
            None => true,
            Some((last, old)) if *last == state => {
                self.held.remove(key);
                state.alarming() && first_words(old) != first_words(why)
            }
            Some((last, _)) if fine(*last) && fine(state) => {
                let held = self.held.entry(key.into()).or_insert((state, now));
                if held.0 != state {
                    *held = (state, now);
                }
                now - held.1 >= 60
            }
            Some(_) => true,
        };
        if news {
            self.held.remove(key);
            self.last.insert(key.into(), (state, why.into()));
        }
        news
    }
}

/// The start of a reason, without the numbers that change every second.
fn first_words(why: &str) -> String {
    why.split(['.', ':'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_ascii_digit())
        .collect()
}

fn limit(settings: Settings, matches: Option<String>, time: Option<String>, stop: bool) -> i32 {
    let dir = settings.data_dir.clone();
    let mut limits = Limits::load(&dir);
    let Some(matches) = matches else {
        if limits.rules.is_empty() {
            println!(
                "No time limits. Example: vitals limit '*' 4h, or vitals limit fetch_prices 30m --stop"
            );
        }
        for rule in &limits.rules {
            println!(
                "{:<40} {:>10}{}",
                rule.matches,
                util::dur(rule.seconds),
                if rule.stop {
                    "  then stopped"
                } else {
                    "  then flagged"
                }
            );
        }
        return 0;
    };
    let Some(time) = time else {
        eprintln!("vitals: how long? Like: vitals limit {matches} 2h (or off)");
        return 2;
    };
    let seconds = if time == "off" || time == "none" {
        None
    } else {
        match parse_duration(&time) {
            Some(s) if s > 0 => Some(s),
            _ => {
                eprintln!("vitals: {time:?} is not a time like 30m, 2h or 1h30m");
                return 2;
            }
        }
    };
    limits.set(&matches, seconds, stop);
    if let Err(e) = limits.save(&dir) {
        eprintln!("vitals: could not save the limit: {e}");
        return 1;
    }
    match seconds {
        None => println!("Limit for {matches} taken away."),
        Some(s) => println!(
            "Limit for {matches}: {}, then {}.",
            util::dur(s),
            if stop {
                "stopped (while the window or `vitals wait` runs)"
            } else {
                "flagged"
            }
        ),
    }
    0
}

fn stop(settings: Settings, text: &str, yes: bool) -> i32 {
    let mut monitor = look_twice(settings);
    let (key, title, count) = match find(&monitor.jobs, text) {
        Ok(j) => (j.key.clone(), j.title.clone(), j.pids.len()),
        Err(e) => {
            eprintln!("vitals: {e}");
            return 3;
        }
    };
    if count == 0 {
        println!("{title}: nothing runs it, so there is nothing to stop.");
        return 0;
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            eprintln!("vitals: add --yes to stop without being asked");
            return 2;
        }
        print!(
            "Stop {title} ({count} program{})? [y/N] ",
            if count == 1 { "" } else { "s" }
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !answer.trim().eq_ignore_ascii_case("y") {
            println!("Left running.");
            return 0;
        }
    }
    let n = monitor.stop_job(&key);
    println!(
        "Stopped {n} of {count} program{}.",
        if count == 1 { "" } else { "s" }
    );
    0
}

#[allow(clippy::too_many_arguments)]
fn snapshot(
    settings: Settings,
    look: Look,
    pen: Pen,
    demo: bool,
    width: u16,
    height: u16,
    keys: &str,
    html: Option<PathBuf>,
    at: Option<i64>,
) -> i32 {
    let at = at.unwrap_or_else(util::now);
    let snap = if demo {
        crate::demo::snapshot(at)
    } else {
        look_twice(settings).view(at)
    };
    let keys = keys.replace("\\n", "\n").replace("\\e", "\x1b");
    match html {
        Some(path) => {
            let page =
                tui::snapshot_html(look, pen, snap, width, height, &keys, at * 1000 + 250, demo);
            if let Err(e) = std::fs::write(&path, page) {
                eprintln!("vitals: could not write {}: {e}", path.display());
                return 1;
            }
            0
        }
        None => {
            print!(
                "{}",
                tui::snapshot_text(look, pen, snap, width, height, &keys, at * 1000 + 250, demo)
            );
            0
        }
    }
}

/// The frames of an animation of the demo, as HTML pages.
#[allow(clippy::too_many_arguments)]
fn frames_to(
    look: Look,
    pen: Pen,
    demo: bool,
    width: u16,
    height: u16,
    keys: &str,
    html: Option<PathBuf>,
    at: Option<i64>,
    frames: usize,
    step: i64,
) -> i32 {
    let Some(path) = html.filter(|_| demo) else {
        eprintln!("vitals: --frames needs --demo and --html");
        return 2;
    };
    let keys = keys.replace("\\n", "\n").replace("\\e", "\x1b");
    let start = at.unwrap_or_else(util::now) * 1000 + 250;
    let stem = path.with_extension("");
    let pages = tui::demo_frames_html(look, pen, width, height, &keys, start, frames, step.max(1));
    for (n, page) in pages.into_iter().enumerate() {
        let file = PathBuf::from(format!("{}-{n:03}.html", stem.display()));
        if let Err(e) = std::fs::write(&file, page) {
            eprintln!("vitals: could not write {}: {e}", file.display());
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_opens_in_the_sessions_look() {
        let cli = Cli::try_parse_from(["vitals"]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cli.look, Look::Sessions);
        let cli =
            Cli::try_parse_from(["vitals", "--look", "monitor"]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cli.look, Look::Monitor);
    }

    #[test]
    fn short_commands_of_the_agent_do_not_fill_the_watch() {
        let mut told = Told::default();
        let left_out =
            |told: &Told, state, age| told.leaves_out("ls", &Origin::Command, state, age);
        assert!(left_out(&told, State::Busy, 5));
        assert!(left_out(&told, State::Done, 8));
        assert!(!told.leaves_out("job", &Origin::Detached, State::Done, 8));
        // One that takes longer or asks something is told, and so is its end.
        assert!(!left_out(&told, State::Busy, 60));
        assert!(!left_out(&told, State::Asking, 12));
        assert!(told.news("ls", State::Asking, "Waiting for input", 12));
        assert!(!left_out(&told, State::Done, 20));
    }

    #[test]
    fn a_job_with_a_steady_rhythm_does_not_fill_the_watch() {
        let mut told = Told::default();
        // It prints for 35 seconds and rests for 40, for an hour.
        let rhythm = |at: i64| match at % 75 {
            0..35 => State::Live,
            _ => State::Quiet,
        };
        let lines = (0..3600)
            .filter(|&at| told.news("a", rhythm(at), "quiet for 31s", at))
            .count();
        assert_eq!(lines, 1);
        // Trouble and the end are told at once.
        assert!(told.news("a", State::Stuck, "no output for 10m 00s", 3600));
        assert!(!told.news("a", State::Stuck, "no output for 10m 01s", 3601));
        assert!(told.news("a", State::Live, "printing", 3700));
        assert!(told.news("a", State::Done, "ended", 3701));
        // So is a change that lasts.
        assert!(told.news("b", State::Live, "printing", 0));
        assert!(!told.news("b", State::Quiet, "quiet", 1));
        assert!(!told.news("b", State::Quiet, "quiet", 60));
        assert!(told.news("b", State::Quiet, "quiet", 61));
        assert!(!told.news("b", State::Quiet, "quiet", 200));
    }
}
