//! What a line a program printed is about: a timeout, a rate limit, a
//! retry, an error, a warning, or nothing special.
//!
//! This is plain text search. It is right most of the time and wrong now
//! and then (a line that prints a setting called `timeout` counts as a
//! timeout), which is fine: it only colours lines and counts them.

use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Timeout,
    RateLimit,
    Retry,
    Error,
    Warn,
    Plain,
}

static TIMEOUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(timed?[ _-]?out|deadline exceeded|etimedout|took too long|no response (from|in))",
    )
    .expect("valid")
});
/// "timeout=30", "timeout: 30s": a setting, not a timeout that happened.
static TIMEOUT_SETTING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)timeout['"]?\s*[=:]\s*['"]?\d"#).expect("valid"));
static RATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\b429\b|rate[ _-]?limit|too many requests|throttl|quota exceeded|exceeded (your|the) quota)")
        .expect("valid")
});
static RETRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\bretry|\bretrying|\bretried|\bretries\b|backing off|\bbackoff\b|\battempt \d+|\btrying again)")
        .expect("valid")
});
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(\berror\b|\berrors?:|exception|traceback|\bfatal\b|\bpanic|\bfailed\b|\bfailure\b|econnreset|econnrefused|connection (reset|refused|aborted|closed)|\b5\d\d (server )?error|\bhttp ?5\d\d\b|\bkilled\b|out of memory|\boom\b)",
    )
    .expect("valid")
});
/// "0 errors", "no failures", "errors=0": good news, not an error.
static NOT_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\b(0|no|zero|without) (errors?|failures?|exceptions?|failed)\b|\b(errors?|failed|failures?)\s*[=:]\s*0\b)")
        .expect("valid")
});
static WARN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bwarn(ing)?s?\b").expect("valid"));

pub fn classify(line: &str) -> Kind {
    // A setting like "timeout=30" alone is not a timeout, but a line can
    // have both: "ReadTimeout: Read timed out. (read timeout=30)".
    if TIMEOUT.is_match(line) && TIMEOUT.is_match(&TIMEOUT_SETTING.replace_all(line, " ")) {
        return Kind::Timeout;
    }
    if RATE.is_match(line) {
        return Kind::RateLimit;
    }
    if RETRY.is_match(line) {
        return Kind::Retry;
    }
    if ERROR.is_match(line) && !NOT_ERROR.is_match(line) {
        return Kind::Error;
    }
    if WARN.is_match(line) {
        return Kind::Warn;
    }
    Kind::Plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_sorted_by_what_they_say() {
        assert_eq!(
            classify("requests.exceptions.ReadTimeout: HTTPSConnectionPool"),
            Kind::Timeout
        );
        assert_eq!(classify("upstream timed out after 30s"), Kind::Timeout);
        assert_eq!(
            classify(
                "requests.exceptions.ReadTimeout: HTTPSConnectionPool(host='a', port=443): Read timed out. (read timeout=30)"
            ),
            Kind::Timeout
        );
        assert_eq!(classify("error: deadline exceeded"), Kind::Timeout);
        assert_eq!(classify("HTTP 429 Too Many Requests"), Kind::RateLimit);
        assert_eq!(classify("retrying in 4s (attempt 2/5)"), Kind::Retry);
        assert_eq!(classify("Traceback (most recent call last):"), Kind::Error);
        assert_eq!(classify("ECONNRESET while reading"), Kind::Error);
        assert_eq!(classify("DeprecationWarning: x"), Kind::Plain);
        assert_eq!(classify("warning: unused variable"), Kind::Warn);
        assert_eq!(classify("unit 12/400 done in 2.1s"), Kind::Plain);
    }

    #[test]
    fn good_news_and_settings_are_not_trouble() {
        assert_eq!(classify("finished: 0 errors, 3 warnings"), Kind::Warn);
        assert_eq!(classify("tests passed, no failures"), Kind::Plain);
        assert_eq!(classify("config: timeout=30 retries_max=5"), Kind::Plain);
        assert_eq!(classify("errors=0 ok=400"), Kind::Plain);
    }
}
