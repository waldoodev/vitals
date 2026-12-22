//! Measured progress only. A busy CPU cannot tell us how much work remains,
//! and most pairs of numbers a program prints are not progress either: "used
//! 38 of 40 GB", "exact in 3 of 5", "accuracy: 91%". Some lines leave no
//! doubt ("batch 15/20"). Any other number is only shown once it was seen
//! to move.

use regex::Regex;
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::sync::LazyLock;

/// A counter at 100% is over when the job printed other things this long.
const LINGER: i64 = 60;
/// A counter that stood still this long makes room for one that moves.
const STALE: i64 = 120;
/// How many counters that may not be progress are remembered.
const REMEMBER: usize = 16;

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Progress {
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub percent: u8,
    pub changed_at: i64,
    pub source: usize,
    pub eta_seconds: Option<i64>,
    #[serde(skip)]
    baseline: Option<(u64, i64)>,
}

impl Progress {
    pub fn from_counts(done: u64, total: u64, at: i64, source: usize) -> Option<Self> {
        if total == 0 || done > total {
            return None;
        }
        Some(Self {
            done: Some(done),
            total: Some(total),
            percent: ((done as u128 * 100) / total as u128) as u8,
            changed_at: at,
            source,
            eta_seconds: None,
            baseline: Some((done, at)),
        })
    }

    pub fn summary(&self) -> String {
        match (self.done, self.total) {
            (Some(d), Some(t)) => format!("{}%  {d}/{t}", self.percent),
            _ => format!("{}%", self.percent),
        }
    }

    /// The same counter one reading later: how fast it goes.
    fn follows(mut self, before: &Progress) -> Progress {
        let (Some((base, start)), Some(done), Some(total)) =
            (before.baseline, self.done, self.total)
        else {
            return self;
        };
        let seconds = self.changed_at - start;
        // Lines printed before Vitals looked all have one time, the file's:
        // the last of them is where the clock starts.
        if seconds > 0 && done > before.done.unwrap_or(0) && done > base {
            self.baseline = before.baseline;
            if seconds >= 5 && done < total {
                self.eta_seconds = Some(
                    ((total - done) as f64 * seconds as f64 / (done - base) as f64).ceil() as i64,
                );
            }
        }
        self
    }
}

/// Finds the counter that says how far a job is among the numbers it prints.
#[derive(Default)]
pub struct Counters {
    /// Counters that may be progress, until they move.
    unsure: VecDeque<Unsure>,
    /// The one of them that is shown now.
    shown: Option<Key>,
}

/// What makes two readings the same counter.
#[derive(Clone, PartialEq, Eq)]
struct Key {
    label: String,
    total: Option<u64>,
    source: usize,
}

struct Unsure {
    key: Key,
    value: u64,
    rises: u8,
}

impl Counters {
    /// Reads one line of output. `shown` is the job's progress so far.
    pub fn read(&mut self, shown: &mut Option<Progress>, line: &str, at: i64, source: usize) {
        static STAGE: LazyLock<Regex> =
            LazyLock::new(|| re(r"(?i)^\s*(?:=+\s*)?(?:stage|step|phase)\s+[\w.-]+"));
        // A log discovered later can contain an older stage or counter.
        if line.trim().is_empty() || shown.as_ref().is_some_and(|p| at < p.changed_at) {
            return;
        }
        let found = find(line);
        if found.is_empty() {
            let over = shown.as_ref().is_some_and(|p| {
                p.source == source && STAGE.is_match(line)
                    || p.percent == 100 && at - p.changed_at > LINGER
            });
            if over {
                *shown = None;
            }
            return;
        }
        let next = if let Some(sure) = found.iter().find(|f| f.sure) {
            self.shown = None;
            sure.reading(at, source)
        } else {
            self.moved(&found, shown.as_ref(), at, source)
        };
        let Some(next) = next else { return };
        let before = shown
            .as_ref()
            .filter(|p| p.source == source && p.total == next.total);
        match before {
            Some(p) if (p.done, p.percent) == (next.done, next.percent) => {}
            Some(p) => *shown = Some(next.follows(p)),
            // "4 of 4 files are fine" out of nowhere: nobody saw it get there.
            None if next.percent == 100 => {}
            None => *shown = Some(next),
        }
    }

    /// The first of the counters that was seen to go up, if it may be shown:
    /// it never takes the place of one that still moves.
    fn moved(
        &mut self,
        found: &[Found],
        shown: Option<&Progress>,
        at: i64,
        source: usize,
    ) -> Option<Progress> {
        let mut first = None;
        for f in found {
            // "3/10  4/10  5/10": which one would it be?
            if found.iter().filter(|other| other.is_like(f)).count() > 1 {
                continue;
            }
            let key = Key {
                label: f.label.clone(),
                total: f.count.map(|(_, total)| total),
                source,
            };
            let value = f.count.map_or(u64::from(f.percent), |(done, _)| done);
            let known = self.unsure.iter().position(|u| u.key == key);
            let mut one = match known.and_then(|i| self.unsure.remove(i)) {
                Some(one) => one,
                None => Unsure {
                    key,
                    value,
                    rises: 0,
                },
            };
            match value.cmp(&one.value) {
                Ordering::Greater => one.rises = one.rises.saturating_add(1),
                Ordering::Less => one.rises = 0,
                Ordering::Equal => {}
            }
            one.value = value;
            // A percentage alone may be any number that goes up and down.
            let enough = if one.key.total.is_some() { 1 } else { 2 };
            if first.is_none() && one.rises >= enough {
                let free = shown.is_none_or(|p| {
                    self.shown.as_ref() == Some(&one.key)
                        || p.percent == 100
                        || at - p.changed_at > STALE
                });
                if free {
                    self.shown = Some(one.key.clone());
                    first = f.reading(at, source);
                }
            }
            self.unsure.push_back(one);
            if self.unsure.len() > REMEMBER {
                self.unsure.pop_front();
            }
        }
        first
    }
}

/// A number in a line that says how far something is.
struct Found {
    count: Option<(u64, u64)>,
    percent: u8,
    /// The words around it, to know it again.
    label: String,
    /// The line leaves no doubt that this is progress.
    sure: bool,
}

impl Found {
    fn is_like(&self, other: &Found) -> bool {
        self.label == other.label && self.count.map(|c| c.1) == other.count.map(|c| c.1)
    }

    fn reading(&self, at: i64, source: usize) -> Option<Progress> {
        match self.count {
            Some((done, total)) => Progress::from_counts(done, total, at, source),
            None => Some(Progress {
                done: None,
                total: None,
                percent: self.percent,
                changed_at: at,
                source,
                eta_seconds: None,
                baseline: None,
            }),
        }
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid")
}

/// Every number in the line that may be progress.
fn find(line: &str) -> Vec<Found> {
    static COUNT: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"(?i)(?:^|[\s|\[(=:#])([0-9][0-9,]*)\s*(?:/|\b(?:out )?of\b)\s*([0-9][0-9,]*)",
            r"(?:$|[\s|\]):,;]|\.(?:\D|$))",
        ))
    });
    static PERCENT: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|[\s|\[(:=>])([0-9]{1,3})(?:\.[0-9]+)?\s?%(?:$|[^\w%])"));
    let mut found = Vec::new();
    // A table row lines up numbers that have nothing to do with each other.
    let table = line.trim_start().starts_with('|');
    if table || !line.contains(['/', '%']) && !line.contains(" of ") {
        return found;
    }

    let mut counts = Vec::new();
    let mut from = 0;
    while let Some(c) = COUNT.captures_at(line, from) {
        let (Some(done), Some(total)) = (c.get(1), c.get(2)) else {
            break;
        };
        from = total.end();
        counts.push((done.start()..from, number(&c[1]).zip(number(&c[2]))));
    }
    let crowd = counts.len() > 2;
    for (range, count) in counts {
        let Some((done, total)) = count.filter(|(done, total)| *total > 0 && done <= total) else {
            continue;
        };
        let place = Place::new(line, range, crowd);
        if let Some(sure) = place.count(total) {
            found.push(Found {
                count: Some((done, total)),
                percent: 0,
                label: place.label(),
                sure,
            });
        }
    }

    let mut from = 0;
    while let Some(c) = PERCENT.captures_at(line, from) {
        let Some(digits) = c.get(1) else { break };
        let sign = digits.end() + line[digits.end()..].find('%').map_or(0, |i| i + 1);
        from = sign;
        let place = Place::new(line, digits.start()..sign, crowd);
        let percent = digits.as_str().parse().unwrap_or(u8::MAX);
        if percent <= 100
            && let Some(sure) = place.percent()
        {
            found.push(Found {
                count: None,
                percent,
                label: place.label(),
                sure,
            });
        }
    }
    found
}

fn number(s: &str) -> Option<u64> {
    if s.contains(',') {
        let mut parts = s.split(',');
        if parts.next()?.len() > 3 || parts.any(|p| p.len() != 3) {
            return None;
        }
    }
    s.replace(',', "").parse().ok()
}

/// Things that are used, limited, tried or measured: their numbers go up as
/// well, but never say how much work is left.
const OTHER: &[&str] = &[
    "accuracy",
    "acc",
    "active",
    "alive",
    "attempt",
    "attempts",
    "available",
    "backoff",
    "battery",
    "budget",
    "busy",
    "cap",
    "confidence",
    "connections",
    "context",
    "cost",
    "coverage",
    "cpu",
    "credit",
    "credits",
    "cu",
    "disk",
    "elapsed",
    "error",
    "errors",
    "fail",
    "failed",
    "failures",
    "fps",
    "free",
    "full",
    "gpu",
    "guard",
    "heap",
    "hit",
    "hits",
    "idle",
    "left",
    "level",
    "limit",
    "loss",
    "mem",
    "memory",
    "missing",
    "online",
    "pool",
    "precision",
    "priority",
    "quality",
    "queue",
    "quota",
    "ram",
    "rank",
    "rate",
    "rating",
    "ratio",
    "recall",
    "remaining",
    "retries",
    "retry",
    "retrying",
    "rps",
    "score",
    "share",
    "similarity",
    "skipped",
    "sleep",
    "sleeping",
    "slots",
    "speed",
    "spent",
    "swap",
    "threads",
    "timeout",
    "timeouts",
    "tokens",
    "top",
    "tries",
    "try",
    "usage",
    "used",
    "utilization",
    "version",
    "vram",
    "waited",
    "waiting",
    "win",
    "wins",
    "won",
    "workers",
];

/// One of these with a number behind it is a place in a row of them.
const PIECE: &[&str] = &[
    "batch",
    "block",
    "case",
    "chapter",
    "chunk",
    "commit",
    "crate",
    "day",
    "doc",
    "document",
    "episode",
    "epoch",
    "example",
    "file",
    "fold",
    "frame",
    "group",
    "image",
    "item",
    "iter",
    "iteration",
    "job",
    "layer",
    "line",
    "message",
    "migration",
    "module",
    "package",
    "page",
    "part",
    "partition",
    "pass",
    "phase",
    "progress",
    "query",
    "question",
    "record",
    "request",
    "round",
    "row",
    "run",
    "sample",
    "scene",
    "section",
    "segment",
    "shard",
    "slice",
    "split",
    "stage",
    "step",
    "table",
    "task",
    "test",
    "tile",
    "trial",
    "unit",
    "url",
    "video",
];

/// Work that was done, one after the other.
const DONE: &[&str] = &[
    "analysed",
    "analyzed",
    "built",
    "checked",
    "compiled",
    "complete",
    "completed",
    "compressed",
    "computed",
    "converted",
    "copied",
    "crawled",
    "decoded",
    "done",
    "downloaded",
    "embedded",
    "encoded",
    "evaluated",
    "exported",
    "extracted",
    "fetched",
    "finished",
    "handled",
    "imported",
    "indexed",
    "inserted",
    "labeled",
    "labelled",
    "loaded",
    "migrated",
    "moved",
    "parsed",
    "processed",
    "read",
    "received",
    "rendered",
    "saved",
    "scanned",
    "sent",
    "stored",
    "synced",
    "tested",
    "transcribed",
    "translated",
    "uploaded",
    "visited",
    "walked",
    "written",
    "wrote",
];

/// Words that end like "loading" and are no work.
const NOT_WORK: &[&str] = &[
    "according",
    "being",
    "containing",
    "covering",
    "during",
    "existing",
    "failing",
    "following",
    "having",
    "including",
    "matching",
    "meaning",
    "missing",
    "nothing",
    "passing",
    "pending",
    "rating",
    "remaining",
    "running",
    "setting",
    "something",
    "starting",
    "string",
    "using",
    "warning",
];

/// "7 of 12 tests passed", "3 of 5 have it": a sentence, not a counter.
const SAID: &[&str] = &[
    "agree",
    "are",
    "at",
    "changed",
    "correct",
    "covered",
    "exact",
    "found",
    "from",
    "had",
    "has",
    "have",
    "in",
    "is",
    "kept",
    "matched",
    "need",
    "needs",
    "new",
    "ok",
    "pass",
    "passed",
    "resolved",
    "same",
    "unchanged",
    "valid",
    "was",
    "were",
    "with",
];

fn is_work(word: &str) -> bool {
    PIECE.contains(&word)
        || DONE.contains(&word)
        || word.len() > 5 && word.ends_with("ing") && !NOT_WORK.contains(&word)
}

/// Where a number stands in its line.
struct Place<'a> {
    lead: &'a str,
    tail: &'a str,
    /// The words in front of it, up to a comma or a bar, the nearest last.
    before: Vec<String>,
    /// The words behind it, up to any stop.
    after: Vec<String>,
    /// Three or more counters stand in this line.
    crowd: bool,
}

impl<'a> Place<'a> {
    fn new(line: &'a str, at: std::ops::Range<usize>, crowd: bool) -> Place<'a> {
        let (lead, tail) = (&line[..at.start], &line[at.end..]);
        let near = lead.rsplit(['|', ',', ';']).next().unwrap_or(lead);
        let mut before = words(near);
        before.drain(..before.len().saturating_sub(4));
        const STOPS: &[char] = &[
            '|', ',', ';', ':', '(', ')', '[', ']', '{', '}', '<', '\'', '"',
        ];
        let next = tail.split(STOPS).next().unwrap_or(tail);
        let number = next.find(|c: char| c.is_ascii_digit());
        let mut after = words(&next[..number.unwrap_or(next.len())]);
        if number.is_some() {
            // "3/10 loss 0.45": that word belongs to the next number.
            after.pop();
        }
        after.truncate(3);
        Place {
            lead,
            tail,
            before,
            after,
            crowd,
        }
    }

    fn label(&self) -> String {
        let after = self.after.first().into_iter();
        let label: Vec<&str> = self.before.iter().chain(after).map(|w| &**w).collect();
        label.join(" ")
    }

    /// `None` when it is no progress, else whether that is sure.
    fn count(&self, total: u64) -> Option<bool> {
        /// "1701 / 2013 = 84.5 %" compares two numbers.
        static RATIO: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*=\s*\d"));
        /// "12/22 10:01:07": a date.
        static CLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"^\s+\d{1,2}:\d\d"));
        if RATIO.is_match(self.tail) || total <= 31 && CLOCK.is_match(self.tail) {
            return None;
        }
        if self.known()? || self.in_brackets() || self.has_a_bar() {
            return Some(true);
        }
        if self.crowd {
            return None;
        }
        let starts = self.starts_the_line()
            || self.lead.trim_end().ends_with(['|', ',', ';']) && !self.after.is_empty();
        Some(starts && !self.after.iter().any(|w| SAID.contains(&&**w)))
    }

    fn percent(&self) -> Option<bool> {
        /// "45.2% of 100.00MiB".
        static SIZE: LazyLock<Regex> =
            LazyLock::new(|| re(r"^\s*of\s+~?\s*[\d.,]+\s*[KMGT]?i?B\b"));
        /// The other half of "1701 / 2013 = 84.5 %".
        static RESULT: LazyLock<Regex> = LazyLock::new(|| re(r"\d\s*=\s*$"));
        if RESULT.is_match(self.lead) {
            return None;
        }
        let near = self.known()?;
        let starts = self.starts_the_line();
        let alone = self.tail.trim().is_empty()
            || SIZE.is_match(self.tail)
            || self
                .after
                .first()
                .is_some_and(|w| w == "eta" || DONE.contains(&&**w));
        if near || self.in_brackets() || self.has_a_bar() || starts && alone {
            return Some(true);
        }
        (starts || self.lead.trim_end().ends_with(':')).then_some(false)
    }

    /// What the words next to it say: `None` for a budget or a score, true
    /// for work.
    fn known(&self) -> Option<bool> {
        let other = |words: &[String]| words.iter().any(|w| OTHER.contains(&&**w));
        let last = self.before.last();
        let work = last.is_some_and(|w| is_work(w));
        if other(&self.after) || last.is_some_and(|w| OTHER.contains(&&**w)) {
            return None;
        }
        // "guard: spent so far 79/100", but "after 3 errors: fetched 64/100".
        if !work && other(&self.before) {
            return None;
        }
        Some(work)
    }

    /// Only a time, a level or the name of a worker stands in front of it.
    fn starts_the_line(&self) -> bool {
        static START: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"^(?:\s|\[[^\]]*\]|\d{4}[-/]\d\d[-/]\d\d[T ]?|\d{1,2}:\d\d(?::\d\d)?(?:[.,]\d+)?Z?",
                r"|(?:INFO|DEBUG|TRACE|NOTICE|WARN(?:ING)?)\b(?::[\w.]+)?:?|[A-Za-z]+[ #_-]?\d+:",
                r"|[-*>•.=#:])*$",
            ))
        });
        START.is_match(self.lead)
    }

    /// "[3/10]", "[ 78%]", "45% (450/1000)", "Downloading model (3/10)".
    fn in_brackets(&self) -> bool {
        let (lead, tail) = (self.lead.trim_end(), self.tail.trim_start());
        if lead.ends_with('[') && tail.starts_with(']') {
            return true;
        }
        let Some(front) = lead.strip_suffix('(').filter(|_| tail.starts_with(')')) else {
            return false;
        };
        front.trim_end().ends_with('%') || words(front).first().is_some_and(|w| is_work(w))
    }

    /// Beside a drawn bar: "30%|###  | 31/100", "[=====>    ] 45%".
    fn has_a_bar(&self) -> bool {
        static BEFORE: LazyLock<Regex> =
            LazyLock::new(|| re(r"(?:%\s*\|.*\||[#=>█▉▊▋▌▍▎▏▓▒░━╸─•.\s-]{4,}[\]|>▏▕])\s*$"));
        static AFTER: LazyLock<Regex> =
            LazyLock::new(|| re(r"^(?:\||\s*(?:▕|\|?[█▉▊▋▌▍▎▏▓▒░━#=]{2,}|\[[#=>.\s█-]{3,}))"));
        BEFORE.is_match(self.lead) || AFTER.is_match(self.tail)
    }
}

/// The words in a text, in small letters and without numbers.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the job's progress is after these lines, a second apart.
    fn after(lines: &[&str]) -> Option<Progress> {
        let mut counters = Counters::default();
        let mut shown = None;
        for (at, line) in (10..).zip(lines) {
            counters.read(&mut shown, line, at, 0);
        }
        shown
    }

    #[test]
    fn counters_and_bars() {
        for (text, pct) in [
            ("fetched 6,400 of 10,000 rows", 64),
            ("batch 15 / 20", 75),
            ("loading part 5/10", 50),
            ("Train:  30%|###| 31/100 [00:01<00:09]", 31),
            ("progress=89.2%", 89),
            ("tests/foo.py ... [ 78%]", 78),
            ("worker 1: fetched 568/2310 files", 24),
            ("worker 1: 30/400", 7),
            ("Epoch 3/10 loss 0.45 accuracy 91%", 30),
            ("Epoch [3/10], Step [20/100], Loss: 0.41", 30),
            ("[10:01:07] 20 of 80 units | not ok: 0 timeout, 0 error", 25),
            (
                "100 of 169 {'ok': 99, 'moved': 1} {'calls': 14388} 1434s",
                59,
            ),
            (
                "3 | a1b2 C | ops [('ok', 1)] | 13 of 40 units, 187,044 spent",
                32,
            ),
            ("2026-01-02 10:00:07 INFO 45/100 pages", 45),
            ("INFO:root:45/100", 45),
            ("[45/123] Compiling foo.cpp", 36),
            ("#8 [3/10] RUN npm ci", 30),
            ("[ 45%] Building CXX object foo.o", 45),
            ("    Building [====>      ] 123/456: serde, tokio", 26),
            (
                "Receiving objects:  45% (450/1000), 1.2 MiB | 500 KiB/s",
                45,
            ),
            ("Downloading model.bin (3/10)", 30),
            ("Processing file 3 of 10: a.txt", 30),
            ("Downloading 3/10...", 30),
            ("step 3 out of 10", 30),
            ("45/938 [====>.........] - ETA: 10s - loss: 0.3", 4),
            ("[download]  45.2% of 100.00MiB at 1.2MiB/s ETA 00:30", 45),
            (
                "model.bin:  45%|####5     | 2.21G/4.92G [00:10<00:12, 220MB/s]",
                45,
            ),
            ("pulling 8eeb52dfb3bb...  45% ▕███      ▏ 2.1 GB/4.7 GB", 45),
            (" 45% [=======>      ] 45,000  1.2MB/s  eta 3s", 45),
            ("<=====--------> 45% EXECUTING [12s]", 45),
            ("after 3 errors: fetched 64/100", 64),
        ] {
            let p = after(&[text]);
            assert_eq!(p.map(|p| p.percent), Some(pct), "{text}");
        }
    }

    #[test]
    fn ignores_noise() {
        for text in [
            "HTTP 429",
            "retrying (attempt 3/5)",
            "CPU: 85%",
            "99/10",
            "5/0",
            "2026/02/01",
            "2/3/2025",
            "192.0.2.1/24",
            "progress: 109%",
            "disk usage: 88%",
            "12:34:56",
            "working...",
            "12/22 10:01:07 server started",
            // Used up, tried, broken
            "BUDGET GUARD: 1,761 left (used 38,239 of 40,000; fewer than 2,000)",
            "guard: spent so far 79/100",
            "memory 10/16 GB",
            "context: 45000/200000 tokens",
            "3 of 5 workers are busy",
            "12/400 failed: bad row",
            "3/10 tests failed",
            "queue: 30/100 items left",
            "win rate: 45%",
            // Said once, about something else
            "exact in 3 of 5; denied: 0",
            "matched 120 of 500 rows",
            "bets covered: 8806 of 8806",
            "8806 of 8806 bets covered",
            "7 of 12 tests passed",
            "new outputs: 1 of 1",
            "share of the total: 99%",
            "it fell by 12% since May",
            "object-cover object-[67%_center]",
            // Tables
            "| 3/10 | 4/10 | 5/10 |",
            "L   |   1070 |    514 |   1701 /   2013 =  84.5 % | 95 % | 212",
            "3/10  4/10  5/10  6/10",
        ] {
            let p = after(&[text]);
            assert!(p.is_none(), "{text} -> {p:?}");
        }
    }

    /// Nobody can tell from one line what "matched 120 of 500" is about: a
    /// result, or how far it is. The next line tells.
    #[test]
    fn a_number_that_moves_is_progress() {
        let p = after(&["matched 120 of 500 rows", "matched 130 of 500 rows"]);
        assert_eq!(p.unwrap().summary(), "26%  130/500");
        // Two rows of a table do not move.
        let rows = [
            "north W 245/959 | L 496/2257 | P 134/617",
            "south W 565/959 | L 1327/2257 | P 324/617",
        ];
        assert!(after(&rows).is_none());
        // Not a lower one, another total or another thing.
        for other in [
            "matched 90 of 500 rows",
            "matched 130 of 700 rows",
            "kept 130 of 500 files",
        ] {
            let p = after(&["matched 120 of 500 rows", other]);
            assert!(p.is_none(), "{other}");
        }
        // A bare percentage has to rise twice: many things go up and down.
        assert!(after(&["north: 45%", "north: 47%"]).is_none());
        assert!(after(&["north: 45%", "north: 47%", "north: 46%", "north: 47%"]).is_none());
        let p = after(&["north: 45%", "north: 47%", "north: 52%"]);
        assert_eq!(p.unwrap().percent, 52);
    }

    #[test]
    fn a_doubtful_counter_does_not_push_a_sure_one_away() {
        let mut lines = vec!["batch 3/10", "seen 5 of 90 names", "seen 6 of 90 names"];
        assert_eq!(after(&lines).unwrap().percent, 30);
        lines.push("batch 4/10");
        assert_eq!(after(&lines).unwrap().percent, 40);
        // Until that one stands still for long.
        let mut counters = Counters::default();
        let mut shown = None;
        for (at, line) in [
            (0, "batch 9/10"),
            (100, "seen 5 of 90 names"),
            (200, "seen 9 of 90 names"),
        ] {
            counters.read(&mut shown, line, at, 0);
        }
        assert_eq!(shown.unwrap().percent, 10);
    }

    /// "100%" on a job that has gone on to something else would tell an
    /// agent that it is finished.
    #[test]
    fn a_finished_counter_goes_away_when_the_job_goes_on() {
        let mut counters = Counters::default();
        let mut shown = None;
        let mut read = |line: &str, at: i64| {
            counters.read(&mut shown, line, at, 0);
            shown.as_ref().map(|p| p.percent)
        };
        assert_eq!(read("4 of 4", 0), None, "nobody saw it get there");
        assert_eq!(read("3 of 4", 10), Some(75));
        assert_eq!(read("4 of 4", 20), Some(100));
        assert_eq!(read("writing the report", 50), Some(100));
        assert_eq!(read("still writing the report", 90), None);
    }

    #[test]
    fn stale_backlog_cannot_replace_or_reset_newer_progress() {
        let mut counters = Counters::default();
        let mut p = None;
        counters.read(&mut p, "processed 640/1000", 120, 0);
        counters.read(&mut p, "processed 120/1000", 60, 1);
        counters.read(&mut p, "stage 1", 50, 0);
        assert_eq!(p.as_ref().unwrap().percent, 64);
        counters.read(&mut p, "stage 2", 140, 0);
        assert!(p.is_none());
    }

    /// Vitals finds a job halfway: what it printed before all has one time,
    /// the file's. From there it does one a second, so 499 seconds to go.
    #[test]
    fn the_time_left_is_not_reckoned_from_lines_printed_before() {
        let mut counters = Counters::default();
        let mut p = None;
        for done in 1..=491 {
            counters.read(&mut p, &format!("{done}/1000"), 100, 0);
        }
        counters.read(&mut p, "501/1000", 110, 0);
        assert_eq!(p.unwrap().eta_seconds, Some(499));
    }

    #[test]
    fn repeats_are_not_progress_and_a_new_stage_resets_speed() {
        let mut counters = Counters::default();
        let mut p = None;
        for (t, line) in [(0, "10/100"), (10, "20/100"), (40, "20/100")] {
            counters.read(&mut p, line, t, 0);
        }
        assert_eq!(p.as_ref().unwrap().changed_at, 10);
        assert_eq!(p.as_ref().unwrap().eta_seconds, Some(80));
        counters.read(&mut p, "=== STEP 2", 42, 0);
        assert!(p.is_none());
    }
}
