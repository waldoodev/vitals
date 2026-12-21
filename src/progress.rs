//! Measured progress only. A busy CPU cannot tell us how much work remains.
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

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

static COUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[\s|\[(=:])([0-9][0-9,]*)\s*(?:/|\bof\b)\s*([0-9][0-9,]*)(?:$|[\s|\]):,;])",
    )
    .unwrap()
});
static PCT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)(?:^\s*|\[\s*|\b(?:progress|complete[d]?|processed|download(?:ed|ing)?)\s*[:=]?\s*|:\s*)([0-9]{1,3})(?:\.[0-9]+)?\s*%"
).unwrap()
});
static IGNORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)\b(?:attempt|retry|retries|backoff|cpu|memory|disk usage|coverage|accuracy|utilization|loss|error rate)\b"
).unwrap()
});
static STAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:=+\s*)?(?:stage|step|phase)\s+[\w.-]+").unwrap());

fn number(s: &str) -> Option<u64> {
    if s.contains(',') {
        let mut parts = s.split(',');
        if parts.next()?.len() > 3 || parts.any(|p| p.len() != 3) {
            return None;
        }
    }
    s.replace(',', "").parse().ok()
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

    pub fn observe(slot: &mut Option<Self>, line: &str, at: i64, source: usize) {
        // A log discovered later can contain an older stage or counter.
        if slot.as_ref().is_some_and(|p| at < p.changed_at) {
            return;
        }
        if !line.contains(['/', '%']) && !line.contains(" of ") {
            if slot.as_ref().is_some_and(|p| p.source == source) && STAGE.is_match(line) {
                *slot = None
            }
            return;
        }
        if IGNORE.is_match(line) {
            return;
        }
        let mut next = if let Some(c) = COUNT.captures(line) {
            let (Some(d), Some(t)) = (number(&c[1]), number(&c[2])) else {
                return;
            };
            let Some(p) = Self::from_counts(d, t, at, source) else {
                return;
            };
            p
        } else if let Some(c) = PCT.captures(line) {
            let Ok(percent @ 0..=100) = c[1].parse::<u8>() else {
                return;
            };
            Self {
                done: None,
                total: None,
                percent,
                changed_at: at,
                source,
                eta_seconds: None,
                baseline: None,
            }
        } else {
            return;
        };
        if let Some(prev) = slot
            .as_ref()
            .filter(|p| p.source == source && p.total == next.total)
        {
            if (prev.done, prev.percent) == (next.done, next.percent) {
                return;
            }
            if let (Some((base, start)), Some(done), Some(total)) =
                (prev.baseline, next.done, next.total)
                && done > prev.done.unwrap_or(0)
                && done > base
                && at >= start
            {
                next.baseline = prev.baseline;
                let seconds = at - start;
                if seconds >= 5 && done < total {
                    next.eta_seconds = Some(
                        ((total - done) as f64 * seconds as f64 / (done - base) as f64).ceil()
                            as i64,
                    );
                }
            }
        }
        *slot = Some(next);
    }

    pub fn summary(&self) -> String {
        match (self.done, self.total) {
            (Some(d), Some(t)) => format!("{}%  {d}/{t}", self.percent),
            _ => format!("{}%", self.percent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counters_and_bars() {
        for (text, pct) in [
            ("fetched 6,400 of 10,000 rows", 64),
            ("batch 15 / 20", 75),
            ("loading part 5/10", 50),
            ("Train:  30%|###| 31/100 [00:01<00:09]", 31),
            ("progress=89.2%", 89),
            ("tests/foo.py ... [ 78%]", 78),
            ("4 of 4", 100),
        ] {
            let mut p = None;
            Progress::observe(&mut p, text, 10, 0);
            assert_eq!(p.unwrap().percent, pct, "{text}");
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
        ] {
            let mut p = None;
            Progress::observe(&mut p, text, 10, 0);
            assert!(p.is_none(), "{text}");
        }
    }
    #[test]
    fn stale_backlog_cannot_replace_or_reset_newer_progress() {
        let mut p = None;
        Progress::observe(&mut p, "processed 640/1000", 120, 0);
        Progress::observe(&mut p, "processed 120/1000", 60, 1);
        Progress::observe(&mut p, "stage 1", 50, 0);
        assert_eq!(p.as_ref().unwrap().percent, 64);
        Progress::observe(&mut p, "stage 2", 140, 0);
        assert!(p.is_none());
    }

    #[test]
    fn repeats_are_not_progress_and_a_new_stage_resets_speed() {
        let mut p = None;
        for (t, line) in [(0, "10/100"), (10, "20/100"), (40, "20/100")] {
            Progress::observe(&mut p, line, t, 0)
        }
        assert_eq!(p.as_ref().unwrap().changed_at, 10);
        assert_eq!(p.as_ref().unwrap().eta_seconds, Some(80));
        Progress::observe(&mut p, "=== STEP 2", 42, 0);
        assert!(p.is_none());
    }
}
