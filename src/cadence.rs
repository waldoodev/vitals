//! Expected quiet periods. These affect the inactivity warning only.
//! No commands, paths, output or AI responses are stored here.
use crate::store;
use regex::Regex;
use std::{collections::BTreeMap, path::Path, sync::LazyLock};

pub const STEPS: [Option<i64>; 8] = [
    None,
    Some(300),
    Some(600),
    Some(900),
    Some(1800),
    Some(3600),
    Some(7200),
    Some(14400),
];

pub type Intervals = BTreeMap<String, (i64, i64)>;

pub fn load(dir: &Path) -> Intervals {
    store::read_json(&dir.join("intervals.json"))
}

pub fn set(
    dir: &Path,
    key: &str,
    started: i64,
    seconds: Option<i64>,
) -> std::io::Result<Intervals> {
    let mut rules = load(dir);
    if let Some(s) = seconds {
        if !(30..=86400).contains(&s) {
            return Err(std::io::Error::other(
                "expected interval outside 30s to 24h",
            ));
        }
        rules.insert(key.into(), (started, s));
    } else {
        rules.remove(key);
    }
    store::write_json(&dir.join("intervals.json"), &rules)?;
    Ok(rules)
}

pub fn get(rules: &Intervals, key: &str, started: i64) -> Option<i64> {
    let &(start, secs) = rules.get(key)?;
    (start == started && (30..=86400).contains(&secs)).then_some(secs)
}

pub fn grace(s: i64) -> i64 {
    (s / 10).clamp(60, 300)
}

/// A short list of opt-in, explicit, unit-bearing declarations. Never infer
/// a healthy monitor from its script name or a generic "retry in ..." line.
pub fn declared(text: &str) -> Option<i64> {
    static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)(?:^|[\s\]])(?:next (?:check|poll|scan|update) in|sleeping for|check interval\s*[:=])\s*(\d{1,5})\s*(seconds?|secs?|s|minutes?|mins?|m|hours?|hrs?|h)\b(?:[.!]?\s*)$"
    ).unwrap()
    });
    let c = DECLARED.captures(text)?;
    let seconds = c[1].parse::<i64>().ok()?
        * match c[2].as_bytes()[0].to_ascii_lowercase() {
            b'h' => 3600,
            b'm' => 60,
            _ => 1,
        };
    (30..=86400).contains(&seconds).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_intervals_are_accepted() {
        assert_eq!(declared("[12:17] Next check in 1 hour."), Some(3600));
        assert_eq!(declared("sleeping for 60 minutes"), Some(3600));
        assert_eq!(declared("check interval: 600s"), Some(600));
        for line in [
            "retry in 45 minutes",
            "analyze.py --timeout 1h",
            "next check in 1",
            "next check in 2 hours failed",
            "sleeping for 25h",
        ] {
            assert_eq!(declared(line), None, "{line}");
        }
    }
    #[test]
    fn interval_is_scoped_to_one_run() {
        let d = tempfile::tempdir().unwrap();
        set(d.path(), "pid:42:1", 1, Some(3600)).unwrap();
        let data = load(d.path());
        assert_eq!(get(&data, "pid:42:1", 1), Some(3600));
        assert_eq!(get(&data, "pid:42:1", 2), None);
        assert_eq!(get(&data, "pid:43:1", 1), None);
        assert!(set(d.path(), "pid:42:1", 1, None).unwrap().is_empty());
    }
}
