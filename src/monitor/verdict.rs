//! Assign one state with a reason. The order here determines which alert
//! wins when, for example, a scheduled job is also waiting for input.
use super::{
    ASK_AFTER, Job, Kind, LEFT_AFTER, Origin, OutLine, Second, State, TaskKind, Trouble, recent,
    recent_between, signs::Sign,
};
use crate::{classify, sys, util};

/// This much silence from before a job was watched goes without saying.
const UNWATCHED: i64 = 60;

/// How long with no sign of life before a job counts as stuck: at least
/// the base, and three times the longest quiet stretch it came back from or
/// pauses for (`sleep 1800`) again and again.
pub fn stuck_after(job: &Job, base: i64) -> i64 {
    let rhythm = match job.pauses.count {
        0 | 1 => job.longest_gap,
        _ => job.longest_gap.max(job.pauses.longest),
    };
    let threshold = match job.interval {
        Some(s) => base.max(s + crate::cadence::grace(s)),
        None => base.max((rhythm * 3).min(4 * 3600)),
    };
    match (job.next_check, job.last_life) {
        (Some(due), Some(last)) if due > last => {
            threshold.max(due - last + crate::cadence::grace(due - last))
        }
        _ => threshold,
    }
}

/// A loop may be waiting for another live job in the same session.
/// Look up candidates only when a loop would otherwise raise an alert.
pub(super) fn loops_wait_for_work(jobs: &mut [Job]) {
    for index in 0..jobs.len() {
        let job = &jobs[index];
        let (State::Stuck, Some(session), Some(wait)) = (job.state, &job.session, &job.looping)
        else {
            continue;
        };
        let Some(work) = jobs.iter().find(|other| {
            other.session.as_ref() == Some(session)
                && other.ended.is_none()
                && other.looping.is_none()
                && matches!(
                    other.state,
                    State::Live | State::Busy | State::Wait | State::Quiet
                )
        }) else {
            continue;
        };
        let why = format!(
            "Repeating {} while \"{}\" is still active. The loop may be waiting for that job.",
            wait.what(),
            util::fit(&work.title, 50)
        );
        jobs[index].state = State::Quiet;
        jobs[index].why = why;
    }
}

/// A subagent writes nothing while it waits for a job it started itself. If
/// that job hangs, the job says so. A server never ends: nobody waits for it.
pub(super) fn subagents_wait_for_work(jobs: &mut [Job]) {
    // A subagent can wait for a subagent that waits itself.
    let mut changed = true;
    while std::mem::take(&mut changed) {
        for index in 0..jobs.len() {
            let job = &jobs[index];
            let (
                State::Stuck,
                Origin::Task {
                    id,
                    kind: TaskKind::Agent,
                },
            ) = (job.state, &job.origin)
            else {
                continue;
            };
            let Some(work) = jobs.iter().find(|other| {
                other.by_agent.as_ref() == Some(id)
                    && other.session == job.session
                    && other.ended.is_none()
                    && !matches!(other.state, State::Stuck | State::Ghost | State::Serving)
            }) else {
                continue;
            };
            let why = format!(
                "waits for \"{}\", which it started and which still runs.",
                util::fit(&work.title, 50)
            );
            jobs[index].state = State::Quiet;
            jobs[index].why = why;
            changed = true;
        }
    }
}

pub(super) fn verdict(job: &Job, now: i64, base_stuck: i64) -> (State, String) {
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
                "{who}. No matching worker found for {ago} (since {}).",
                util::clock(since)
            ),
        );
    }

    if let Some(ended) = job.ended {
        return finished(job, ended);
    }
    let Some(last_life) = job.last_life else {
        return (
            State::New,
            "just found: watching it for a few seconds".into(),
        );
    };
    let silence = now - last_life;
    let threshold = stuck_after(job, base_stuck);
    let remote = job.conns.iter().filter(|c| !c.local).count();
    let orphan = if job.orphan && job.agent == "codex" && job.session.is_some() {
        " Running independently of the original shell."
    } else if job.orphan {
        " Its agent has gone, so nobody is waiting for it."
    } else {
        ""
    };
    let printed_ago = now - job.last_output.unwrap_or(job.started);
    if let Some(question) = &job.prompt
        && silence >= ASK_AFTER
        && printed_ago >= ASK_AFTER
    {
        return (
            State::Asking,
            format!(
                "Waiting for input at \"{}\". Review the prompt in the original terminal.{orphan}",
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
        && now < until.saturating_add(5)
    {
        return (
            State::Quiet,
            format!(
                "sleeps on purpose (`{what}`), {} left.{left}{orphan}",
                util::dur((until - now).max(0))
            ),
        );
    }
    let watched = job.watched_silence(now, silence);
    if watched >= threshold && !serving {
        return stalled(job, silence, watched, printed_ago, remote, &left, orphan);
    }
    if let Some(alert) = runtime_alert(job, now, serving, orphan) {
        return alert;
    }
    if let Some(alert) = repeated_errors(job, now, orphan) {
        return alert;
    }
    if job.last_output.is_some_and(|t| now - t <= 30) {
        return printing(job, now, orphan);
    }
    // A server ticks over a little all the time: that is not work.
    if let Some(sign) = job.sign
        && silence <= 30
        && !(serving && job.cpu < 10.0)
    {
        let why = match sign {
            _ if job.cpu >= 1.0 => format!("processor {:.0}%", job.cpu),
            // Text output was shown above: this is a data file growing.
            Sign::Output | Sign::Disk => "reading and writing files".into(),
            _ => "a little at a time".into(),
        };
        return (
            State::Busy,
            format!("working without printing: {why}.{orphan}"),
        );
    }

    if serving {
        return server(job, &left, orphan);
    }
    if let Some(seconds) = job
        .interval
        .or_else(|| job.next_check.map(|t| (t - last_life).max(0)))
    {
        let left = threshold - watched;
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
    if silence > watched + UNWATCHED {
        // It was quiet before anybody looked. That may be a hang or a pause:
        // only the time it was watched can tell.
        if job.cpu >= 1.0 && !serving {
            return (
                State::Busy,
                format!(
                    "working without printing: processor {:.0}%.{orphan}",
                    job.cpu
                ),
            );
        }
        let printed = if job.outputs.iter().any(|o| !o.binary) {
            format!("no output for {}", util::dur(printed_ago))
        } else {
            "no output visible".into()
        };
        let state = if remote == 0 {
            State::Quiet
        } else {
            State::Wait
        };
        let why = match job.worked_since {
            Some(at) if watched < UNWATCHED => format!(
                "{printed}, but it has done something since the last look {} ago.",
                util::dur(now - at)
            ),
            _ if watched < 5 => format!(
                "{printed}. One short look cannot tell if it works. Called stuck after {} with no sign of life.",
                util::dur(threshold)
            ),
            _ => format!(
                "{printed}. No sign of life in the {} it was watched. Called stuck after {} of that.",
                util::dur(watched),
                util::dur(threshold)
            ),
        };
        return (state, format!("{why}{left}{orphan}"));
    }
    if let Some(l) = &job.looping {
        return (
            State::Quiet,
            format!(
                "waits in a loop: runs {} again and again, no output for {}. Called stuck after {}.{left}{orphan}",
                l.what(),
                util::dur(printed_ago),
                util::dur(threshold)
            ),
        );
    }
    if remote != 0 && silence >= 60 {
        return (
            State::Wait,
            format!(
                "waiting on the network for {} ({} connection{}). Called stuck after {}.{orphan}",
                util::dur(silence),
                remote,
                if remote == 1 { "" } else { "s" },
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

fn stalled(
    job: &Job,
    silence: i64,
    watched: i64,
    printed_ago: i64,
    remote: usize,
    left: &str,
    orphan: &str,
) -> (State, String) {
    if let Some(l) = &job.looping {
        let times = if l.long {
            format!("seen {} times", l.times)
        } else {
            format!("{} times in the last 2 minutes", l.times)
        };
        return (
            State::Stuck,
            format!(
                "no output for {}: it only runs {} again and again ({times}). A wait loop: what it waits for has not happened, and may never.{left}{orphan}",
                util::dur(printed_ago),
                l.what(),
            ),
        );
    }
    let prints = job.outputs.iter().any(|o| !o.binary);
    let what = if job.pids.is_empty() {
        format!("nothing new in its transcript for {}", util::dur(silence))
    } else if !prints {
        format!(
            "no processor, no disk, no growing files for {}",
            util::dur(watched)
        )
    } else if silence > watched + UNWATCHED {
        format!(
            "no output for {}, and no processor or disk in the {} it was watched",
            util::dur(printed_ago),
            util::dur(watched)
        )
    } else {
        format!(
            "no output, no processor, no disk for {}",
            util::dur(silence)
        )
    };
    let net = match remote {
        0 => String::new(),
        1 => job
            .conns
            .iter()
            .find(|c| !c.local)
            .map(|c| {
                format!(
                    " Open connection to {}. Check for a call with no timeout.",
                    c.remote
                )
            })
            .unwrap_or_default(),
        n => format!(" {n} open connections. Check for calls with no timeout."),
    };
    (State::Stuck, format!("{what}.{net}{left}{orphan}"))
}

fn runtime_alert(job: &Job, now: i64, serving: bool, orphan: &str) -> Option<(State, String)> {
    if let Some(limit) = &job.limit {
        let running = now - job.started;
        if running > limit.seconds {
            let action = if limit.stop {
                " It will be stopped."
            } else {
                ""
            };
            return Some((
                State::Over,
                format!(
                    "running {}, over its {} limit.{action}{orphan}",
                    util::dur(running),
                    util::dur(limit.seconds)
                ),
            ));
        }
    }
    if !serving
        && let Some(done) = job.agent_done
        && now - done >= LEFT_AFTER
    {
        let doing = match &job.looping {
            Some(l) => format!(" It only runs {} again and again: a wait loop.", l.what()),
            None => String::new(),
        };
        return Some((
            State::Left,
            format!(
                "its subagent finished {} ago, but this still runs, and nobody reads it.{doing} Stop it if nothing needs it.",
                util::dur(now - done)
            ),
        ));
    }

    None
}

/// Whether trouble came more than once. A single line can sum up a lot ("56
/// ok, 7 timeouts"): that is a report until the next one says more.
fn goes_on(job: &Job, second: fn(&Second) -> u32, line: fn(&Trouble) -> u32) -> bool {
    let mut seconds = job.seconds.iter().filter(|s| second(s) > 0);
    let mut lines = job.lines.iter().filter(|l| line(&l.trouble) > 0);
    seconds.nth(1).is_some() || lines.nth(1).is_some()
}

fn repeated_errors(job: &Job, now: i64, orphan: &str) -> Option<(State, String)> {
    let timeouts_go_on = || goes_on(job, |s| s.timeouts, |t| t.timeouts);
    let errors_go_on = || goes_on(job, |s| s.errors, |t| t.errors.max(t.ratelimits));
    if now - job.first_seen < 300 {
        // Not watched for five minutes yet: its last lines, the ones from
        // before vitals looked too, say how it has been going.
        let tail: Vec<_> = job
            .lines
            .iter()
            .rev()
            .take(100)
            .filter(|l| now - l.at < 300)
            .collect();
        let fresh = tail.first().is_some_and(|l| now - l.at <= 120);
        let mut trouble = Trouble::NONE;
        for line in &tail {
            trouble += line.trouble;
        }
        let timeouts = trouble.timeouts;
        let errors = trouble.errors.saturating_add(trouble.ratelimits);
        let among = format!("in its last {} lines", tail.len());
        if fresh && timeouts >= 3 && timeouts_go_on() {
            return Some((
                State::Timeouts,
                format!("{timeouts} timeouts {among}.{orphan}"),
            ));
        }
        if fresh && errors >= 5 && errors_go_on() {
            return Some((State::Errors, format!("{errors} errors {among}.{orphan}")));
        }
    }
    let five = recent(job, 300);
    if five.timeouts < 3 && five.errors < 5 {
        return None;
    }
    let before = recent_between(job, 600, 300);
    let watched = now - job.first_seen;
    let span = if watched < 300 {
        util::dur(watched.max(1))
    } else {
        "5 minutes".to_string()
    };
    let trend = |now: u32, before: u32| {
        if u64::from(now) > u64::from(before) * 3 / 2 + 1 {
            ", and rising"
        } else {
            ""
        }
    };
    if five.timeouts >= 3 && timeouts_go_on() {
        let trend = trend(five.timeouts, before.timeouts);
        let retries = if five.retries > 0 {
            format!(", {} retries", five.retries)
        } else {
            String::new()
        };
        return Some((
            State::Timeouts,
            format!(
                "{} timeouts in the last {span}{trend}{retries}.{orphan}",
                five.timeouts
            ),
        ));
    }
    if five.errors >= 5 && errors_go_on() {
        let trend = trend(five.errors, before.errors);
        return Some((
            State::Errors,
            format!("{} errors in the last {span}{trend}.{orphan}", five.errors),
        ));
    }

    None
}

fn printing(job: &Job, now: i64, orphan: &str) -> (State, String) {
    let watched = now - job.first_seen;
    let per_minute = recent(job, 60).lines;
    let span = if watched < 60 {
        util::dur(watched.max(1))
    } else {
        "minute".to_string()
    };
    let text = match per_minute {
        0 => "printed a moment ago.".to_string(),
        1 => format!("printing: 1 line in the last {span}."),
        n => format!("printing: {n} lines in the last {span}."),
    };
    (State::Live, format!("{text}{orphan}"))
}

fn server(job: &Job, left: &str, orphan: &str) -> (State, String) {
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
    (
        State::Serving,
        format!("a server{on}, waiting for visitors. Quiet is normal for a server.{left}{orphan}"),
    )
}

fn finished(job: &Job, ended: i64) -> (State, String) {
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
    let ask_note =
        " It needed someone to type an answer. Check the original prompt before trying again.";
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
        let mut trouble = job.earlier_trouble;
        let mut first: Option<&OutLine> = None;
        for line in &job.lines {
            trouble += line.trouble;
            if line.trouble.failures() > 0 {
                first.get_or_insert(line);
            }
        }
        let Trouble {
            timeouts,
            ratelimits,
            errors,
            ..
        } = trouble;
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
        if trouble.failures() > 0 || no_answer || asked.is_some() {
            let mut parts = Vec::new();
            for (n, word) in [
                (timeouts, "timeout"),
                (ratelimits, "rate limit"),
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
                    " It asked \"{}\". If it got no answer, check which default it used.",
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
    (State::Done, text)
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
