//! Time limits: background jobs have none of their own, so the person can
//! give them one. Over its limit a job is flagged, and if the person said
//! `--stop` for it, it is stopped.

use crate::store;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rule {
    /// A job's key (`task:bwquu009s`, `pid:18472:1797...`), text found in its
    /// command, or `*` for every job.
    pub matches: String,
    pub seconds: i64,
    /// Stop the job when it goes over. Never on unless asked for.
    #[serde(default)]
    pub stop: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Limits {
    #[serde(default)]
    pub rules: Vec<Rule>,
}

pub fn file(dir: &Path) -> PathBuf {
    dir.join("limits.json")
}

impl Limits {
    pub fn load(dir: &Path) -> Limits {
        store::read_json(&file(dir))
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        store::write_json(&file(dir), self)
    }

    /// The rule for a job: its own first, then one that matches its
    /// command, then the one for every job.
    pub fn for_job(&self, key: &str, command: &str, title: &str) -> Option<&Rule> {
        if let Some(rule) = self.rules.iter().find(|r| r.matches == key) {
            return Some(rule);
        }
        let command = command.to_lowercase();
        let title = title.to_lowercase();
        if let Some(rule) = self.rules.iter().find(|r| {
            r.matches != "*"
                && !r.matches.starts_with("task:")
                && !r.matches.starts_with("pid:")
                && {
                    let m = r.matches.to_lowercase();
                    command.contains(&m) || title.contains(&m)
                }
        }) {
            return Some(rule);
        }
        self.rules.iter().find(|r| r.matches == "*")
    }

    /// Sets or (with `None`) removes the limit for `matches`.
    pub fn set(&mut self, matches: &str, seconds: Option<i64>, stop: bool) {
        self.rules.retain(|r| r.matches != matches);
        if let Some(seconds) = seconds {
            self.rules.push(Rule {
                matches: matches.to_string(),
                seconds,
                stop,
            });
        }
    }
}

/// "90s", "15m", "2h", "1h30m", "1d", or a plain number of minutes.
pub fn parse_duration(text: &str) -> Option<i64> {
    let text = text.trim().to_ascii_lowercase();
    if text.is_empty() {
        return None;
    }
    if let Ok(minutes) = text.parse::<i64>() {
        return Some(minutes * 60);
    }
    let mut total = 0i64;
    let mut number = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let value: i64 = number.parse().ok()?;
        number.clear();
        total += value
            * match c {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86_400,
                _ => return None,
            };
    }
    if !number.is_empty() {
        return None;
    }
    (total > 0).then_some(total)
}

/// The steps the window offers, one press of `l` each.
pub const STEPS: [Option<i64>; 8] = [
    None,
    Some(15 * 60),
    Some(30 * 60),
    Some(3600),
    Some(2 * 3600),
    Some(4 * 3600),
    Some(8 * 3600),
    Some(24 * 3600),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_read() {
        assert_eq!(parse_duration("90s"), Some(90));
        assert_eq!(parse_duration("15m"), Some(900));
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("2"), Some(120));
        assert_eq!(parse_duration("soon"), None);
    }

    #[test]
    fn a_jobs_own_limit_comes_before_a_general_one() {
        let mut limits = Limits::default();
        limits.set("*", Some(4 * 3600), false);
        limits.set("train.py", Some(3600), false);
        limits.set("task:b1", Some(600), true);
        assert_eq!(
            limits
                .for_job("task:b1", "python train.py", "")
                .map(|r| r.seconds),
            Some(600)
        );
        assert_eq!(
            limits
                .for_job("task:b2", "python train.py", "")
                .map(|r| r.seconds),
            Some(3600)
        );
        assert_eq!(
            limits.for_job("task:b3", "npm test", "").map(|r| r.seconds),
            Some(4 * 3600)
        );
        limits.set("*", None, false);
        assert_eq!(limits.for_job("task:b3", "npm test", ""), None);
    }
}
