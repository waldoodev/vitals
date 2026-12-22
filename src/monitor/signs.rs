//! Signs of life: what shows that a job works, and how long it has shown
//! nothing.
//!
//! What each program used in its whole life is compared from look to look
//! and added up. So small steady work counts, however short the looks are: a
//! script that asks a web service every two seconds uses 0.3% of one core
//! and may print nothing for half an hour. A program that hangs uses next to
//! nothing.
//!
//! A silence only counts from when it was watched. Each vitals notes what it
//! measured (`seen.json`, numbers only) and the next one goes on from there.
//! That is how `vitals list`, which looks for a second, can know about the
//! hour before it.

use super::{Job, LOOP_WINDOW, Loop, Pauses, SETTLE};
use crate::procs::{CpuUsed, Proc};
use crate::{store, util};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Processor time that is a sign of life, in milliseconds for every ten
/// minutes since the last one. In ten minutes a hung script uses 0 to 15, an
/// idle `node` or `tail -f` 60 to 80, and a script that asks a web service
/// every five seconds 170 (measured on Windows).
const WORK_MS: u64 = 100;
/// The same for bytes read and written.
const WORK_BYTES: u64 = 16 * 1024;
const TEN_MINUTES: i64 = 600;
/// This much in one look is life at once, if it is 1% of a core or more.
const BURST_MS: u64 = 50;
/// A note this young is as good as a look just now.
const YOUNG: i64 = 90;
/// After a longer break than this, watching starts over.
const TOO_OLD: i64 = 3600;
/// Older notes are thrown away.
const KEEP_NOTES: i64 = 86_400;
/// Programs noted per job.
const NOTED_PROGRAMS: usize = 64;

/// What the last sign of life was.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sign {
    Output,
    Processor,
    Disk,
}

/// What a program had used when it was last looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Used {
    pid: u32,
    start: i64,
    cpu: CpuUsed,
    io: u64,
}

/// Adds up what a job's programs use between two signs of life.
#[derive(Clone, Debug, Default)]
pub(super) struct Meter {
    /// When it last read the counters.
    at: i64,
    programs: HashMap<u32, Used>,
    /// Used since then: since the last sign of life.
    since: i64,
    cpu: u64,
    io: u64,
    sign: Option<Sign>,
}

/// Whether `used` reaches `unit` for every ten minutes, and at least once.
fn enough(used: u64, unit: u64, seconds: i64) -> bool {
    let tens = seconds.max(TEN_MINUTES) as f64 / TEN_MINUTES as f64;
    used as f64 >= unit as f64 * tens
}

impl Meter {
    /// Adds what these programs used since the last look. The ones that do
    /// not count (a wait loop starting `sleep` again and again) are only
    /// remembered.
    pub(super) fn read<'a>(
        &mut self,
        now: i64,
        programs: impl Iterator<Item = (&'a Proc, CpuUsed, bool)>,
    ) {
        let before = std::mem::take(&mut self.programs);
        let (mut cpu, mut io) = (0u64, 0u64);
        for (p, used, counts) in programs {
            let (ms, bytes) = match before.get(&p.pid) {
                Some(old) if old.start.abs_diff(p.start) <= 2 => {
                    (used.since(old.cpu), p.io_total.saturating_sub(old.io))
                }
                // It started since the last look: all it used is new.
                _ if self.at > 0 && p.start >= self.at => (used.whole(), p.io_total),
                _ => (0, 0),
            };
            if counts {
                cpu = cpu.saturating_add(ms);
                io = io.saturating_add(bytes);
            }
            self.programs.insert(
                p.pid,
                Used {
                    pid: p.pid,
                    start: p.start,
                    cpu: used,
                    io: p.io_total,
                },
            );
        }
        if self.at == 0 {
            self.since = now;
        }
        self.cpu = self.cpu.saturating_add(cpu);
        self.io = self.io.saturating_add(io);
        let look = (now - self.at).max(1);
        let span = now - self.since;
        // 1% of one core is 10 ms in every second.
        self.sign = if cpu >= BURST_MS.max(10 * look as u64) || enough(self.cpu, WORK_MS, span) {
            Some(Sign::Processor)
        } else if enough(io, WORK_BYTES, look) || enough(self.io, WORK_BYTES, span) {
            Some(Sign::Disk)
        } else {
            None
        };
        self.at = now;
    }

    /// Whether the last look made it a sign of life.
    pub(super) fn sign(&self) -> Option<Sign> {
        self.sign
    }

    pub(super) fn clear(&mut self, now: i64) {
        self.since = now;
        self.cpu = 0;
        self.io = 0;
        self.sign = None;
    }
}

/// What one vitals measured of a job, for the next one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Note {
    /// When it last looked.
    at: i64,
    /// From when on the silence was watched.
    watched: i64,
    life: Option<i64>,
    /// The longest quiet stretch it came back from.
    gap: i64,
    /// Used since then.
    since: i64,
    cpu: u64,
    io: u64,
    /// When its wait loop was last seen, and how often it went round.
    loops: Option<(i64, usize)>,
    #[serde(default)]
    pauses: Pauses,
    programs: Vec<Used>,
}

impl Note {
    /// Two that watched at the same time know more together.
    fn join(self, other: Note) -> Note {
        let watched = self.watched.min(other.watched);
        let life = self.life.max(other.life);
        let gap = self.gap.max(other.gap);
        let loops = self.loops.max(other.loops);
        let pauses = Pauses {
            count: self.pauses.count.max(other.pauses.count),
            longest: self.pauses.longest.max(other.pauses.longest),
        };
        let newest = if other.at > self.at { other } else { self };
        Note {
            watched,
            life,
            gap,
            loops,
            pauses,
            ..newest
        }
    }
}

pub(super) type Notes = BTreeMap<String, Note>;

fn file(dir: &Path) -> PathBuf {
    dir.join("seen.json")
}

pub(super) fn load(dir: &Path) -> Notes {
    store::read_json(&file(dir))
}

/// Writes down what is known of each job. Several vitals may run at once,
/// so what the others wrote is kept.
pub(super) fn save(dir: &Path, jobs: &[Job], now: i64) -> std::io::Result<()> {
    let mut notes = load(dir);
    for job in jobs {
        if job.ended.is_some() {
            notes.remove(&job.key);
            continue;
        }
        let Some(mine) = job.note() else { continue };
        let note = match notes.remove(&job.key) {
            Some(other) if other.at >= mine.watched => mine.join(other),
            _ => mine,
        };
        notes.insert(job.key.clone(), note);
    }
    notes.retain(|_, n| (0..KEEP_NOTES).contains(&(now - n.at)));
    store::write_json(&file(dir), &notes)
}

impl Job {
    /// Nothing to note of a job without programs of its own: the files say
    /// all there is to know.
    fn note(&self) -> Option<Note> {
        if self.meter.programs.is_empty() || self.ghost_since.is_some() {
            return None;
        }
        let mut programs: Vec<Used> = self.meter.programs.values().copied().collect();
        programs.sort_unstable_by_key(|p| p.pid);
        programs.truncate(NOTED_PROGRAMS);
        Some(Note {
            at: self.meter.at,
            watched: self.watched,
            life: self.last_life,
            gap: self.longest_gap,
            since: self.meter.since,
            cpu: self.meter.cpu,
            io: self.meter.io,
            loops: self.loop_seen,
            pauses: self.pauses,
            programs,
        })
    }

    /// Goes on from what an earlier vitals noted. The first look compares.
    pub(super) fn recall(&mut self, note: &Note) {
        self.meter = Meter {
            at: note.at,
            programs: note.programs.iter().map(|p| (p.pid, *p)).collect(),
            since: note.since,
            cpu: note.cpu,
            io: note.io,
            sign: None,
        };
        self.loop_seen = note.loops;
        // The `sleep 1800` it was in then is no second pause now.
        self.pauses = note.pauses;
        self.known_pids = note.programs.iter().map(|p| p.pid).collect();
        self.recalled = Some(note.clone());
    }

    /// A wait loop another vitals has just seen going round. This one has
    /// not watched long enough to count for itself. The note does not say
    /// which command it repeats: `helper` is what it runs now.
    pub(super) fn noted_loop(&self, now: i64, helper: Option<&str>) -> Option<Loop> {
        let (at, times) = self.loop_seen?;
        (now - at <= YOUNG && now - self.first_seen < LOOP_WINDOW).then(|| Loop {
            command: util::short_command(helper.unwrap_or_default()),
            times,
            long: false,
        })
    }

    /// From when on nothing was seen, as far as it was watched.
    fn quiet_from(&self) -> i64 {
        self.last_life.unwrap_or(self.watched).max(self.watched)
    }

    /// Takes in what one look saw: a sign of life, or nothing.
    pub(super) fn record_activity(&mut self, now: i64, sign: Option<Sign>) {
        if self.ended.is_some() {
            return;
        }
        let sign = match self.recalled.take() {
            Some(note) => self.go_on_from(&note, now, sign),
            None => sign,
        };
        if let Some(sign) = sign {
            // Only a silence that was watched can be a habit of the job.
            let gap = now - self.quiet_from();
            if gap >= 30 {
                self.longest_gap = self.longest_gap.max(gap);
            }
            self.last_life = Some(now);
            self.sign = Some(sign);
            self.worked_since = None;
            self.meter.clear(now);
        } else if now - self.first_seen >= SETTLE {
            self.settle();
        }
    }

    fn go_on_from(&mut self, note: &Note, now: i64, sign: Option<Sign>) -> Option<Sign> {
        self.longest_gap = self.longest_gap.max(note.gap);
        self.last_life = note.life.max(Some(self.last_written()));
        let age = now - note.at;
        // A program it started since then shows that it went on. Others may
        // have come and gone.
        let went_on = sign.is_some() || (self.meter.programs.values()).any(|p| p.start > note.at);
        if age > YOUNG && (went_on || age > TOO_OLD) {
            // Nobody saw what it did since then, or it is too long ago to
            // say. Watching starts over.
            self.worked_since = went_on.then_some(note.at);
            self.meter.clear(now);
            return None;
        }
        self.watched = self.watched.min(note.watched);
        sign
    }

    /// With no sign of life seen yet, the files say when it last wrote.
    pub(super) fn settle(&mut self) {
        if self.last_life.is_none() {
            self.last_life = Some(self.last_written());
        }
    }

    fn last_written(&self) -> i64 {
        self.last_output
            .into_iter()
            .chain(self.outputs.iter().filter_map(|o| o.modified))
            .max()
            .unwrap_or(self.started)
            .max(self.started)
    }

    /// Nobody looked for `hole` seconds: the computer slept, or vitals was
    /// held up. That time is no silence of the job.
    pub(super) fn skip(&mut self, hole: i64) {
        self.watched = self.quiet_from() + hole;
        self.meter.since += hole;
    }

    /// From when on its silence was watched.
    pub fn seen_quiet_from(&self, now: i64) -> Option<i64> {
        self.last_life
            .map(|life| now - self.watched_silence(now, now - life))
    }

    /// How much of its `silence` was watched. A wait loop is seen going
    /// round, and a job without programs only has its files: there all of
    /// it counts.
    pub(super) fn watched_silence(&self, now: i64, silence: i64) -> i64 {
        if self.in_short_loop() || self.pids.is_empty() {
            silence
        } else {
            silence.min(now - self.watched)
        }
    }
}
