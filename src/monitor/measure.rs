//! One sample per job. Separate log input, process activity, and the
//! history update so they all describe the same instant.
use super::{
    BACKLOG, Counts, Job, KEEP_LINES, KEEP_MINUTES, KEEP_SECONDS, LOOP_WINDOW, Minute, Monitor,
    OutLine, Second, is_vitals,
    pauses::{count_starts, is_sleep},
    signs::Sign,
    tracker,
};
use crate::{
    classify::{self, Kind, Reading, Trouble},
    procs::{Proc, Procs},
    util,
};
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
            let sign = if second.bytes > 0 || data_growth > 0 {
                Some(Sign::Output)
            } else if work_cpu >= 25.0 || job.next_in_list(now) {
                Some(Sign::Processor)
            } else {
                job.meter.sign()
            };
            job.record_activity(now, sign);
            job.append_sample(second, sign.is_some());
        }
    }
}

impl Second {
    fn record_line(&mut self, totals: &mut Counts, reading: Reading) {
        let Trouble {
            timeouts,
            ratelimits,
            retries,
            errors,
        } = reading.trouble;
        self.lines += 1;
        self.timeouts = self.timeouts.saturating_add(timeouts);
        self.retries = self.retries.saturating_add(retries);
        self.errors = self
            .errors
            .saturating_add(errors.saturating_add(ratelimits));
        totals.lines += 1;
        totals.timeouts += u64::from(timeouts);
        totals.ratelimits += u64::from(ratelimits);
        totals.retries += u64::from(retries);
        totals.errors += u64::from(errors);
        totals.warnings += u64::from(reading.kind == Kind::Warn);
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
                let reading = if reports {
                    Reading::PLAIN
                } else {
                    follow.reader.read(&text)
                };
                if !old {
                    second.record_line(&mut self.totals, reading);
                }
                if !reports && !follow.transcript && !old && !text.trim().is_empty() {
                    // Backlog lines have no trustworthy per-line timestamp.
                    self.next_check = if reading.kind == Kind::Plain {
                        crate::cadence::declared(&text).map(|s| now + s)
                    } else {
                        None
                    };
                }
                if !reports
                    && !follow.transcript
                    && !reading.trace
                    && (fresh.backlog || fresh.bytes > 0)
                {
                    self.counters
                        .read(&mut self.progress, &text, observed_at, index);
                }
                self.lines.push_back(OutLine {
                    at: observed_at,
                    kind: reading.kind,
                    trouble: reading.trouble,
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
                self.counters
                    .read(&mut self.progress, &s, observed_at, index);
            }
        }
        while self.lines.len() > KEEP_LINES {
            if let Some(line) = self.lines.pop_front() {
                self.earlier_trouble += line.trouble;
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

    /// Return CPU excluding repeated helper commands in wait loops.
    fn sample_workers(&mut self, procs: &Procs, dir: &Path, now: i64, growth: u64) -> f32 {
        // A job that only starts the same short commands again and again
        // (`sleep 5`, `pgrep`, `curl localhost`) is waiting in a loop, not
        // working, however busy starting them keeps the processor.
        let starts = count_starts(&self.spawns);
        let repeated = |p: &Proc| starts.get(p.cmd.as_str()).is_some_and(|n| *n >= 3);
        // While it rests, its shell only starts the next `sleep`.
        let rests = self.rested_at.is_some_and(|t| now - t <= LOOP_WINDOW);
        let works = |p: &Proc| !(repeated(p) || is_sleep(p) || rests && util::is_shell(&p.name));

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
            if !repeated(p) {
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
        self.meter.read(
            now,
            self.pids
                .iter()
                .filter_map(|id| procs.get(*id))
                .filter(|p| p.alive)
                .map(|p| (p, procs.cpu_used(p), works(p))),
        );
        self.find_loop(procs, now, growth);
        if self.in_short_loop() {
            // Going round is no life.
            self.meter.clear(now);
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
