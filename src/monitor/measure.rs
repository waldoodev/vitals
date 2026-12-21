//! One sample per job. Separate log input, process activity, and the
//! history update so they all describe the same instant.
use super::{
    BACKLOG, Counts, Job, KEEP_LINES, KEEP_MINUTES, KEEP_SECONDS, LOOP_WINDOW, Loop, Minute,
    Monitor, OutLine, SETTLE, Second, is_vitals, tracker,
};
use crate::{
    classify::{self, Kind, classify},
    procs::Procs,
    util,
};
use std::collections::HashMap;
use std::path::Path;

impl Monitor {
    pub(super) fn measure(&mut self, now: i64) {
        for job in &mut self.jobs {
            if job.ended.is_some() && job.final_read {
                continue;
            }
            job.final_read = job.ended.is_some();
            let reports = is_vitals(&job.command)
                && !job
                    .pids
                    .iter()
                    .any(|id| self.procs.get(*id).is_some_and(tracker));
            let mut second = Second {
                at: now,
                alive: !job.pids.is_empty(),
                ..Second::default()
            };
            let data_growth = job.read_output(&mut second, reports);
            job.update_spawns(&self.procs, now);
            let work_cpu = job.sample_workers(
                &self.procs,
                &self.settings.data_dir,
                now,
                data_growth + second.bytes,
            );
            second.cpu = job.cpu;
            second.io = job.io + data_growth;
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

            job.prompt = job.pending_question();
            let lively = second.bytes > 0
                || data_growth > 0
                || if job.looping.is_some() {
                    work_cpu >= 25.0
                } else {
                    job.cpu >= 1.0 || job.io >= 16 * 1024
                };
            job.record_activity(now, lively);
            job.append_sample(second, lively);
        }
    }
}

impl Second {
    fn record_line(&mut self, totals: &mut Counts, kind: Kind) {
        self.lines += 1;
        totals.lines += 1;
        match kind {
            Kind::Timeout => {
                self.timeouts += 1;
                totals.timeouts += 1;
            }
            Kind::RateLimit => {
                self.errors += 1;
                totals.ratelimits += 1;
            }
            Kind::Retry => {
                self.retries += 1;
                totals.retries += 1;
            }
            Kind::Error => {
                self.errors += 1;
                totals.errors += 1;
            }
            Kind::Warn => totals.warnings += 1,
            Kind::Plain => {}
        }
    }
}

impl Job {
    /// Returns growth of binary files separately from text output.
    fn read_output(&mut self, second: &mut Second, reports: bool) -> u64 {
        let now = second.at;
        let mut data_growth = 0u64;
        let first_look = self.seconds.is_empty();
        for (index, follow) in self.outputs.iter_mut().enumerate() {
            let mut fresh = follow.poll(BACKLOG);
            if self.final_read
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
            // Flushing an existing partial line at exit must not make it
            // newer than progress already observed from another file.
            let old = first_look || fresh.backlog || fresh.bytes == 0;
            let observed_at = if old {
                follow.modified.unwrap_or(now).min(now)
            } else {
                now
            };
            for text in fresh.lines {
                // Vitals' own reports name other jobs' timeouts and
                // errors: they are not its own.
                let kind = if reports {
                    Kind::Plain
                } else {
                    classify(&text)
                };
                if !old {
                    second.record_line(&mut self.totals, kind);
                }
                if !reports && !follow.transcript && !old && !text.trim().is_empty() {
                    // Backlog lines have no trustworthy per-line timestamp.
                    self.next_check = if kind == Kind::Plain {
                        crate::cadence::declared(&text).map(|s| now + s)
                    } else {
                        None
                    };
                }
                if !reports
                    && !follow.transcript
                    && kind == Kind::Plain
                    && (fresh.backlog || fresh.bytes > 0)
                {
                    crate::progress::Progress::observe(
                        &mut self.progress,
                        &text,
                        observed_at,
                        index,
                    );
                }
                self.lines.push_back(OutLine {
                    at: observed_at,
                    kind,
                    text,
                    source: index.min(255) as u8,
                });
            }
            if !self.final_read
                && (fresh.backlog || fresh.bytes > 0)
                && !reports
                && !follow.transcript
                && let Some(s) = follow.pending_text()
            {
                crate::progress::Progress::observe(&mut self.progress, &s, observed_at, index);
            }
        }
        while self.lines.len() > KEEP_LINES {
            if let Some(line) = self.lines.pop_front() {
                match line.kind {
                    Kind::Timeout => self.earlier_errors[0] += 1,
                    Kind::RateLimit => self.earlier_errors[1] += 1,
                    Kind::Error if line.text.trim() != "[killed]" => self.earlier_errors[2] += 1,
                    _ => {}
                }
            }
        }
        if second.bytes > 0 {
            self.last_output = Some(now);
        }
        if first_look {
            // What happened before vitals was watching: the files say
            // when they were last written.
            let written = self
                .outputs
                .iter()
                .filter(|o| !o.binary && o.size > 0)
                .filter_map(|o| o.modified)
                .max();
            self.last_output = written.or(self.last_output);
        }

        data_growth
    }

    fn update_spawns(&mut self, procs: &Procs, now: i64) {
        let first_look = self.seconds.is_empty();
        // Programs that joined the job since the last look. A job that
        // only starts the same short commands again and again (`sleep
        // 5`, `pgrep`, `curl localhost`) is waiting in a loop, not
        // working, however busy starting them keeps the processor.
        for pid in &self.pids {
            if !self.known_pids.contains(pid)
                && let Some(p) = procs.get(*pid)
            {
                if !first_look {
                    self.spawns.push_back((now, p.cmd.clone()));
                }
                if sleep_seconds(&p.cmd).is_some() {
                    self.sleeps_seen += 1;
                }
            }
        }
        // A `sleep 300` the agent asked for is a pause, not a hang. Only
        // the first one: a job that keeps starting them is a loop.
        self.sleeping = if self.sleeps_seen <= 1 {
            self.pids
                .iter()
                .filter_map(|pid| procs.get(*pid))
                .filter(|p| p.alive)
                .find_map(|p| {
                    sleep_seconds(&p.cmd)
                        .map(|s| (p.start.saturating_add(s), util::short_command(&p.cmd)))
                })
        } else {
            None
        };
        self.known_pids = self.pids.iter().copied().collect();
        while self
            .spawns
            .front()
            .is_some_and(|(at, _)| now - at > LOOP_WINDOW)
        {
            self.spawns.pop_front();
        }
    }

    /// Return CPU excluding repeated helper commands in wait loops.
    fn sample_workers(&mut self, procs: &Procs, dir: &Path, now: i64, growth: u64) -> f32 {
        let mut starts: HashMap<&str, usize> = HashMap::new();
        for (_, cmd) in &self.spawns {
            *starts.entry(cmd.as_str()).or_default() += 1;
        }

        let mut work_cpu = 0.0;
        self.cpu = 0.0;
        self.io = 0;
        self.memory = 0;
        for p in self
            .pids
            .iter()
            .filter_map(|&id| procs.get(id))
            .filter(|p| p.alive)
        {
            self.cpu += p.cpu;
            self.io += p.io;
            self.memory += p.memory;
            if starts.get(p.cmd.as_str()).copied().unwrap_or(0) < 3 {
                work_cpu += p.cpu;
            }
            if tracker(p)
                && let Some(measured) = crate::track::read(dir, p.pid, p.start)
            {
                if let Some(sample) = &measured {
                    if self
                        .progress
                        .as_ref()
                        .is_some_and(|old| old.changed_at > sample.changed_at)
                    {
                        continue;
                    }
                    self.last_life = self.last_life.max(Some(sample.changed_at));
                }
                self.progress = measured;
            }
        }
        let was_looping = self.looping.is_some();
        let quiet = self.last_output.is_none_or(|t| now - t > LOOP_WINDOW)
            && now - self.started > LOOP_WINDOW;
        self.looping = if quiet && growth == 0 {
            starts
                .into_iter()
                .filter(|(_, times)| *times >= 3)
                .max_by_key(|(cmd, n)| (*n, std::cmp::Reverse(cmd.len()), *cmd))
                .map(|(cmd, times)| Loop {
                    command: util::short_command(cmd),
                    times,
                })
        } else {
            None
        };
        if self.looping.is_some() && !was_looping {
            // The loop going round was never life: it has been waiting
            // since it last printed.
            self.last_life = Some(self.last_output.unwrap_or(self.started).max(self.started));
        }

        work_cpu
    }

    fn pending_question(&self) -> Option<String> {
        if self.ended.is_some() {
            return None;
        }
        self.outputs
            .iter()
            .filter(|o| !o.binary && !o.is_transcript())
            .filter_map(|o| o.pending_text())
            .find(|s| classify::asks(s, true))
            .map(|s| s.trim().to_owned())
            .or_else(|| {
                self.lines
                    .back()
                    .filter(|l| classify::asks(&l.text, false))
                    .map(|l| l.text.trim().to_owned())
            })
    }

    fn record_activity(&mut self, now: i64, lively: bool) {
        if lively && self.ended.is_none() {
            if let Some(last) = self.last_life {
                let gap = now - last;
                if gap >= 30 {
                    self.longest_gap = self.longest_gap.max(gap);
                }
            }
            self.last_life = Some(now);
            self.seen_life = true;
        }
        // After a few seconds with no sign, believe the files about how
        // long it has really been quiet.
        if !self.seen_life && now - self.first_seen >= SETTLE && self.last_life.is_none() {
            let base = self
                .last_output
                .into_iter()
                .chain(self.outputs.iter().filter_map(|o| o.modified))
                .max()
                .unwrap_or(self.started);
            self.last_life = Some(base.max(self.started));
        }
    }

    fn append_sample(&mut self, second: Second, lively: bool) {
        let now = second.at;
        self.seconds.push_back(second);
        while self.seconds.len() > KEEP_SECONDS {
            self.seconds.pop_front();
        }
        let minute_at = now - now.rem_euclid(60);
        if self.minutes.back().is_none_or(|m| m.at != minute_at) {
            self.minutes.push_back(Minute {
                at: minute_at,
                ..Minute::default()
            });
            while self.minutes.len() > KEEP_MINUTES {
                self.minutes.pop_front();
            }
        }
        if let Some(m) = self.minutes.back_mut() {
            m.record(&second);
            if lively {
                m.lively += 1;
            }
        }
    }
}

/// How long a `sleep` runs: `sleep 300`, `sleep 5m`, `Start-Sleep -Seconds
/// 300`, `timeout /t 300`. Only pauses of half a minute or more.
pub(super) fn sleep_seconds(cmd: &str) -> Option<i64> {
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
