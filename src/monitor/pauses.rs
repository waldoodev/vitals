//! Jobs that wait on purpose: a long `sleep`, or a loop that only sleeps
//! and looks again.
//!
//! Going round in such a loop is no work, however busy starting `sleep`
//! keeps the processor. But a loop that waits for a program of its own
//! (`python job.py & while kill -0 $!; do sleep 5; done`), or that starts
//! something new every time, is a job like any other.

use super::{Job, LOOP_WINDOW, Loop};
use crate::procs::{Proc, Procs};
use crate::util;
use std::collections::{HashMap, HashSet, VecDeque};

/// Shorter pauses fit into the window three times, and are counted there.
const LONG: i64 = LOOP_WINDOW / 3;
/// Something new in three looks within this time, and it works through a
/// list.
const LIST_WINDOW: i64 = 600;
/// After this many different commands, remembering them starts over.
const COMMANDS: usize = 100_000;

/// How often each command was started in the last two minutes.
pub(super) fn count_starts(spawns: &VecDeque<(i64, String)>) -> HashMap<&str, usize> {
    let mut starts = HashMap::new();
    for (_, cmd) in spawns {
        *starts.entry(cmd.as_str()).or_default() += 1;
    }
    starts
}

impl Job {
    /// Takes in the programs that joined the job since the last look.
    pub(super) fn update_spawns(&mut self, procs: &Procs, now: i64) {
        let first_look = self.seconds.is_empty();
        let mut new_command = false;
        let mut pause = None;
        for p in self.pids.iter().filter_map(|pid| procs.get(*pid)) {
            let joined = !self.known_pids.contains(&p.pid);
            if first_look || joined {
                let new = self.commands.insert(util::hash(&p.cmd));
                new_command |= new && !is_sleep(p) && !util::is_shell(&p.name);
            }
            if joined && !first_look {
                self.spawns.push_back((now, p.cmd.clone()));
            }
            if !is_sleep(p) {
                continue;
            }
            if p.alive {
                self.rested_at = Some(now);
            }
            if let Some(seconds) = sleep_seconds(&p.cmd) {
                if joined {
                    self.pauses.count += 1;
                }
                self.pauses.longest = self.pauses.longest.max(seconds);
                if p.alive {
                    let until = p.start.saturating_add(seconds);
                    let reported = self.last_output.is_some_and(|t| t >= p.start - 60);
                    if self.pauses.count <= 1 || reported {
                        pause = Some((until, util::short_command(&p.cmd)));
                    }
                }
            }
        }
        // A `sleep 300` the agent asked for is a pause, not a hang. So is one
        // that follows a line of output: it reports and rests. More of them
        // without a word are a loop. And if something works beside it, that
        // `sleep` may just be a time limit.
        self.sleeping = pause.filter(|_| !self.has_worker(procs, now));
        if new_command && !first_look {
            self.new_commands.push_back(now);
        }
        if self.commands.len() > COMMANDS {
            self.commands.clear();
        }
        self.known_pids = self.pids.iter().copied().collect();
        while (self.spawns.front()).is_some_and(|(at, _)| now - at > LOOP_WINDOW) {
            self.spawns.pop_front();
        }
        while (self.new_commands.front()).is_some_and(|at| now - at > LIST_WINDOW) {
            self.new_commands.pop_front();
        }
    }

    /// Whether this look saw the next step of a list it works through, like
    /// `for id in ...; do curl example.com/$id; sleep 5; done`.
    pub(super) fn next_in_list(&self, now: i64) -> bool {
        self.works_through_a_list() && self.new_commands.back() == Some(&now)
    }

    fn works_through_a_list(&self) -> bool {
        self.new_commands.len() >= 3
    }

    /// Whether a program of the job, running since `since`, does something
    /// beside its shells and its `sleep`.
    fn has_worker(&self, procs: &Procs, since: i64) -> bool {
        let alive = || {
            let programs = self.pids.iter().filter_map(|pid| procs.get(*pid));
            programs.filter(|p| p.alive)
        };
        // Whatever started the loop only waits for it.
        let above: HashSet<u32> = alive()
            .filter(|p| is_sleep(p) || util::is_shell(&p.name) && !p.name.starts_with("conhost"))
            .flat_map(|p| procs.ancestors(p.pid))
            .collect();
        alive().any(|p| {
            p.start <= since
                && !above.contains(&p.pid)
                && !is_sleep(p)
                && !util::is_shell(&p.name)
                && !only_passes_on(p)
        })
    }

    /// Sees whether all it does is sleep and look again.
    pub(super) fn find_loop(&mut self, procs: &Procs, now: i64, growth: u64) {
        let quiet = self.last_output.is_none_or(|t| now - t > LOOP_WINDOW)
            && now - self.started > LOOP_WINDOW;
        self.looping = if !quiet
            || growth > 0
            || self.works_through_a_list()
            || self.has_worker(procs, now - LOOP_WINDOW)
        {
            None
        } else if let Some(counted) = self.counted_loop() {
            self.loop_seen = Some((now, counted.times));
            Some(counted)
        } else {
            let sleeps: Vec<&str> = (self.pids.iter().filter_map(|pid| procs.get(*pid)))
                .filter(|p| p.alive && is_sleep(p))
                .map(|p| p.cmd.as_str())
                .collect();
            let long = sleeps.iter().find(|cmd| sleep_seconds(cmd).is_some());
            self.noted_loop(now, sleeps.first().copied())
                .or_else(|| self.long_loop(now, long.copied()))
        };
    }

    /// Whether it is in a loop that is seen going round and round.
    pub(super) fn in_short_loop(&self) -> bool {
        self.looping.as_ref().is_some_and(|l| !l.long)
    }

    fn counted_loop(&self) -> Option<Loop> {
        count_starts(&self.spawns)
            .into_iter()
            .filter(|(cmd, times)| *times >= 3 && sleep_seconds(cmd).is_none())
            .max_by_key(|(cmd, n)| (*n, std::cmp::Reverse(cmd.len()), *cmd))
            .map(|(cmd, times)| Loop {
                command: util::short_command(cmd),
                times,
                long: false,
            })
    }

    /// With long pauses it goes round too seldom to be counted. The second
    /// one shows it.
    fn long_loop(&mut self, now: i64, pause: Option<&str>) -> Option<Loop> {
        if self.pauses.count < 2 || self.sleeping.is_some() {
            return None;
        }
        match pause {
            Some(cmd) => Some(Loop {
                command: util::short_command(cmd),
                times: self.pauses.count,
                long: true,
            }),
            // Between two of them it looks again.
            None => (self.looping.take())
                .filter(|l| l.long && self.rested_at.is_some_and(|t| now - t <= 30)),
        }
    }
}

/// A program that only lets time pass, however short.
pub(super) fn is_sleep(p: &Proc) -> bool {
    let name = p.name.to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "sleep" => true,
        // `timeout /t 5`, not `timeout 5 python job.py`.
        "timeout" => pause_of(&p.cmd).is_some(),
        _ => false,
    }
}

/// The end of a pipe: it only passes on what others print.
fn only_passes_on(p: &Proc) -> bool {
    let name = p.name.to_ascii_lowercase();
    matches!(
        name.strip_suffix(".exe").unwrap_or(&name),
        "tail" | "tee" | "cat" | "grep" | "head" | "sed" | "awk" | "gawk" | "cut" | "sort" | "wc"
    )
}

/// How long a `sleep` runs, if that is long enough to be a pause made on
/// purpose.
pub(super) fn sleep_seconds(cmd: &str) -> Option<i64> {
    pause_of(cmd).filter(|seconds| *seconds >= LONG)
}

/// `sleep 300`, `sleep 5m`, `Start-Sleep -Seconds 300`, `timeout /t 300`.
fn pause_of(cmd: &str) -> Option<i64> {
    static SLEEP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)^\s*(?:"[^"]*[/\\])?(?:[^"\s]*[/\\])?(?:sleep(?:\.exe)?"?\s+(\d+(?:\.\d+)?)([smhd]?)"#,
            r"|start-sleep(?:\s+-s(?:econds)?)?\s+(\d+)",
            r#"|timeout(?:\.exe)?"?\s+(?:/nobreak\s+)?(?:/t\s+)?(\d+)(?:\s+/nobreak)?)\s*$"#,
        ))
        .expect("valid")
    });
    let c = SLEEP.captures(cmd)?;
    if let Some(n) = c.get(1) {
        let n: f64 = n.as_str().parse().ok()?;
        let unit = match c.get(2).map(|u| u.as_str().to_ascii_lowercase()).as_deref() {
            Some("m") => 60.0,
            Some("h") => 3600.0,
            Some("d") => 86_400.0,
            _ => 1.0,
        };
        Some((n * unit) as i64)
    } else {
        c.get(3).or(c.get(4))?.as_str().parse().ok()
    }
}
