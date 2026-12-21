//! What a line a program printed is about: a timeout, a rate limit, a
//! retry, an error, a warning, or nothing special. And two questions about
//! a line: is it a program asking someone to type an answer, and is it a
//! program failing because nobody could.
//!
//! This is plain text search. It is right most of the time and wrong now
//! and then, which is fine: it colours lines and counts them, and the
//! counts only matter when they keep coming.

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

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid")
}

/// Timeouts as programs print them: Python, Node, Go, Java, curl, git,
/// databases, browsers, test runners, Windows.
static TIMEOUT: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(timed?[ _-]?out|deadline exceeded|took too long|no response (from|in)",
        r"|did not (properly )?respond after a period of time|winerror 10060|\berrno 110\b",
        r"|curl: \(28\)|\b(status|http|code)[ :=]*(408|504)\b|\b(408|504) gateway",
        r"|cancell?ing statement due to statement timeout)",
    ))
});
/// Words that say a timeout happened, not that one was set.
static HAPPENED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(exceeded|expired|elapsed|timed[ _-]?out|time[ _-]?out(error|exception)|etimedout|winerror 10060|curl: \(28\))",
    )
});
/// "timeout=30", "timeout_seconds: 30", "--timeout 600", "timeout of 30s":
/// a setting, not a timeout that happened.
static TIMEOUT_SETTING: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r#"(?i)(\w*time[ _-]?outs?\w*['"]?\s*[=:]\s*['"]?\d"#,
        r"|--[\w-]*time[_-]?out[\w-]*[ =]\d",
        r"|\btime[ _-]?out (of|to|is|set to|after) \d)",
    ))
});
static RATE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(\b(?:http(?:/[\d.]+)?|status|code|response)[ :=]+(?:429|529)\b|rate[ _-]?limit|too many requests|throttl|quota exceeded|exceeded (your|the) quota",
        r"|overloaded|resource[ _]exhausted|slow ?down|retry-after)",
    ))
});
static RETRY: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(\bretry|\bretrying|\bretried|\bretries\b|backing off|\bbackoff\b|\battempt \d+|\btrying again)",
    )
});
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(\berror\b|\berrors?:|[a-z_]+(error|exception)\b|exception|traceback|\bfatal\b|\bpanic",
        r"|\bfailed\b|\bfailure\b|econnreset|econnrefused|econnaborted|enotfound|eai_again",
        r"|connection (reset|refused|aborted|closed)|socket hang up|\b5\d\d (server )?error|\bhttp ?5\d\d\b",
        r"|\bkilled\b|out of memory|\boom\b|\babort(ed|ing)?\b|segmentation fault|core dumped",
        r"|command not found|no such file or directory|permission denied|cannot find module|\berr!)",
    ))
});
/// "0 errors", "no failures", "errors=0", "error.log": not an error.
static NOT_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(\b(0|no|zero|without) (errors?|failures?|exceptions?|failed)\b",
        r"|\b(errors?|failed|failures?)\s*[=:]\s*0\b",
        r"|\berrors?\.(log|txt|json|py|js|ts|rs|md|html)\b)",
    ))
});
/// A test that passed, whatever its name says ("test_timeout ... ok").
static PASSED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(\bpassed\b|\.\.\. ok\s*$|^\s*(✓|✔|√)\s|^\s*PASS\s|\bok\s+\d+\s)"));
static FAILED_COUNT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b[1-9]\d* (failed|errors?|failures?)\b"));
static WARN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bwarn(ing)?s?\b"));

pub fn classify(line: &str) -> Kind {
    if PASSED.is_match(line) && !FAILED_COUNT.is_match(line) {
        return Kind::Plain;
    }
    // A setting like "timeout=30" alone is not a timeout, but a line can
    // have both: "ReadTimeout: Read timed out. (read timeout=30)".
    if TIMEOUT.is_match(line)
        && (HAPPENED.is_match(line) || TIMEOUT.is_match(&TIMEOUT_SETTING.replace_all(line, " ")))
    {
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

/// A question that wants a typed answer, whatever ends the line.
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)([\[(]\s*\[?y(es)?\]?\s*/\s*\[?n(o)?\]?|\by/n\b",
        r"|\b(password|passphrase|passcode|pin|otp|token|username)\b.{0,80}:\s*$",
        r"|press (any key|enter|return)|hit enter|waiting for (your )?(input|confirmation|answer)",
        r"|terminate batch job|input is not from a terminal",
        r"|^\s*\?\s+.+(›|»|>)\s*\S*\s*$)",
    ))
});
/// A line left open (no newline yet) that ends like a question or a field.
static OPEN_QUESTION: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(\?\s*$|^\s*(enter|type|choose|select|pick|name|email)\b[^:]{0,60}:\s*$|>\s*$)")
});

/// Whether a program that printed `line` and then went quiet is waiting
/// for someone to type. `open`: the line has no newline yet, the way a
/// prompt is printed.
pub fn asks(line: &str, open: bool) -> bool {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() || line.len() > 300 {
        return false;
    }
    ASKS.is_match(line) || (open && OPEN_QUESTION.is_match(line))
}

/// A program that failed because it wanted a typed answer and there was
/// nobody to give one.
static NO_ANSWER: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(eoferror|eof when reading a line|not a (tty|terminal)|inappropriate ioctl for device",
        r"|the input device is not a tty|stdin is not a (tty|terminal)|no tty present",
        r"|input is not from a terminal|(cannot|can't|unable to) prompt|non-?interactive mode",
        r"|user interactivity has been disabled|empty commit message)",
    ))
});

pub fn wanted_an_answer(line: &str) -> bool {
    NO_ANSWER.is_match(line)
}

/// "Press any key": a pause, not a question whose answer matters.
pub fn only_a_pause(line: &str) -> bool {
    static PAUSE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)(press (any key|enter|return)|hit enter|terminate batch job)"));
    PAUSE.is_match(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real lines, as each program prints them.
    #[test]
    fn timeouts_from_many_programs_are_seen() {
        let lines = [
            // Python
            "requests.exceptions.ReadTimeout: HTTPSConnectionPool(host='a', port=443): Read timed out. (read timeout=30)",
            "requests.exceptions.ConnectTimeout: HTTPSConnectionPool(host='api.x.com', port=443): Max retries exceeded",
            "httpx.ReadTimeout: The read operation timed out",
            "TimeoutError: [Errno 110] Connection timed out",
            "asyncio.exceptions.TimeoutError",
            "socket.timeout: timed out",
            "subprocess.TimeoutExpired: Command '['make']' timed out after 600 seconds",
            "urllib3.exceptions.ReadTimeoutError: HTTPSConnectionPool(host='x', port=443): Read timed out.",
            "OSError: [WinError 10060] A connection attempt failed because the connected party did not properly respond after a period of time",
            // Node
            "Error: connect ETIMEDOUT 104.18.12.5:443",
            "Error: ESOCKETTIMEDOUT",
            "TypeError: fetch failed [cause]: ConnectTimeoutError: Connect Timeout Error (attempted address: api.x.com:443, timeout: 10000ms)",
            "UND_ERR_HEADERS_TIMEOUT",
            "AxiosError: timeout of 30000ms exceeded",
            // Go, Java, databases
            "Get \"https://x\": context deadline exceeded (Client.Timeout exceeded while awaiting headers)",
            "dial tcp 10.0.0.5:5432: i/o timeout",
            "java.net.SocketTimeoutException: Read timed out",
            "ERROR: canceling statement due to statement timeout",
            "Lock wait timeout exceeded; try restarting transaction",
            "sqlalchemy.exc.TimeoutError: QueuePool limit of size 5 overflow 10 reached, connection timed out, timeout 30.00",
            // Tools
            "curl: (28) Connection timed out after 2001 milliseconds",
            "curl: (28) Operation timed out after 30000 milliseconds with 0 bytes received",
            "fatal: unable to access 'https://github.com/x/y.git/': Failed to connect to github.com port 443 after 21045 ms: Timed out",
            "npm ERR! network request to https://registry.npmjs.org/x failed, reason: ETIMEDOUT",
            "TimeoutError: page.goto: Timeout 30000ms exceeded.",
            "TimeoutError: Navigation timeout of 30000 ms exceeded",
            "Error: Timeout of 2000ms exceeded. For async tests and hooks, ensure \"done()\" is called",
            "thrown: \"Exceeded timeout of 5000 ms for a test.",
            "<html><head><title>504 Gateway Time-out</title></head>",
            "HTTP status 504 from upstream",
            "upstream timed out (110: Connection timed out) while reading response header from upstream",
            "Error: deadline exceeded",
        ];
        for line in lines {
            assert_eq!(classify(line), Kind::Timeout, "{line}");
        }
    }

    #[test]
    fn limits_and_overloads_are_rate_limits() {
        assert_eq!(classify("item saved 429"), Kind::Plain);
        assert_eq!(classify("529/1000"), Kind::Plain);
        for line in [
            "HTTP 429 Too Many Requests",
            "anthropic.RateLimitError: Error code: 429 - rate_limit_error",
            "anthropic.InternalServerError: Error code: 529 - {'type': 'error', 'error': {'type': 'overloaded_error', 'message': 'Overloaded'}}",
            "openai.RateLimitError: You exceeded your current quota",
            "google.api_core.exceptions.ResourceExhausted: 429 RESOURCE_EXHAUSTED",
            "botocore.exceptions.ClientError: An error occurred (SlowDown) when calling the PutObject operation",
            "Request was throttled. Expected available in 3 seconds.",
        ] {
            assert_eq!(classify(line), Kind::RateLimit, "{line}");
        }
    }

    #[test]
    fn errors_from_many_programs_are_seen() {
        for line in [
            "Traceback (most recent call last):",
            "RuntimeError: database is locked",
            "ModuleNotFoundError: No module named 'pandas'",
            "KeyError: 'price'",
            "ECONNRESET while reading",
            "Error: socket hang up",
            "getaddrinfo ENOTFOUND api.x.com",
            "npm ERR! code ELIFECYCLE",
            "thread 'main' panicked at src/main.rs:4:5:",
            "Segmentation fault (core dumped)",
            "bash: jq: command not found",
            "Aborting commit due to empty commit message.",
            "psycopg2.OperationalError: connection to server at \"db\" (10.0.0.5), port 5432 failed",
            "FAILED tests/test_api.py::test_upload - AssertionError",
            "== 1 failed, 41 passed in 3.20s ==",
        ] {
            assert_eq!(classify(line), Kind::Error, "{line}");
        }
    }

    #[test]
    fn retries_and_warnings() {
        assert_eq!(classify("retrying in 4s (attempt 2/5)"), Kind::Retry);
        assert_eq!(classify("Backing off fetch(...) for 2.4s"), Kind::Retry);
        assert_eq!(classify("warning: unused variable"), Kind::Warn);
        assert_eq!(classify("finished: 0 errors, 3 warnings"), Kind::Warn);
    }

    /// Lines that look alarming to a plain word search, and are not.
    #[test]
    fn good_news_settings_and_names_are_not_trouble() {
        for line in [
            "config: timeout=30 retries_max=5",
            "timeout_seconds: 30",
            "starting worker with --timeout 600",
            "using a timeout of 30s per request",
            "errors=0 ok=400",
            "tests passed, no failures",
            "writing details to error.log",
            "tests/test_client.py::test_timeout_is_retried PASSED",
            "test client::tests::timeout_is_handled ... ok",
            "  ✓ handles a timeout (5 ms)",
            "PASS src/timeout.test.js",
            "== 42 passed in 3.20s ==",
            "unit 12/400 done in 2.1s",
            "DeprecationWarning: x",
        ] {
            let kind = classify(line);
            assert!(
                matches!(kind, Kind::Plain | Kind::Warn),
                "{line} -> {kind:?}"
            );
        }
    }

    #[test]
    fn questions_that_want_an_answer_are_seen() {
        for line in [
            "Delete them too? [y/N] ",
            "Proceed ([y]/n)? ",
            "Do you want to continue? [Y/n] ",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "Enter passphrase for key '/home/a/.ssh/id_ed25519': ",
            "[sudo] password for waldo: ",
            "Password: ",
            "Username for 'https://github.com': ",
            "Press any key to continue . . . ",
            "Terminate batch job (Y/N)? ",
            "Vim: Warning: Input is not from a terminal",
            "? Project name › my-app",
            "Waiting for your confirmation",
        ] {
            assert!(asks(line, true), "{line}");
            assert!(asks(line, false), "{line}");
        }
        // Printed with no newline after it: a prompt.
        assert!(asks("Overwrite existing files? ", true));
        assert!(asks("Enter the project name: ", true));
        assert!(asks(">>> ", true));
    }

    #[test]
    fn ordinary_lines_are_not_questions() {
        for line in [
            "What changed? Three files.",
            "unit 12/400 done",
            "password reset emails sent: 12",
            "token: refreshed",
            "",
        ] {
            assert!(!asks(line, false), "{line}");
        }
        // A question that ended its line and went on is a log line.
        assert!(!asks("Is the cache warm? yes", true));
    }

    #[test]
    fn failing_for_want_of_an_answer_is_seen() {
        assert!(wanted_an_answer("EOFError: EOF when reading a line"));
        assert!(wanted_an_answer("the input device is not a TTY"));
        assert!(wanted_an_answer(
            "stty: 'standard input': Inappropriate ioctl for device"
        ));
        assert!(wanted_an_answer(
            "Aborting commit due to empty commit message."
        ));
        assert!(wanted_an_answer(
            "error: Cannot prompt because user interactivity has been disabled."
        ));
        assert!(!wanted_an_answer("RuntimeError: database is locked"));
    }
}
