//! What a line a program printed is about: a timeout, a rate limit, a
//! retry, an error, a warning, or nothing special. And two questions about
//! a line: is it a program asking someone to type an answer, and is it a
//! program failing because nobody could.
//!
//! This is plain text search. It is right most of the time and wrong now
//! and then, which is fine: it colours lines and counts them, and the
//! counts only matter when they keep coming.

mod reader;
mod words;
pub use reader::{Reader, Reading};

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

/// The kinds that are trouble, the worst first.
const TROUBLE: [Kind; 4] = [Kind::Timeout, Kind::RateLimit, Kind::Error, Kind::Retry];

/// Which of two kinds says more about a line: higher first.
fn rank(kind: Kind) -> u8 {
    match kind {
        Kind::Timeout => 5,
        Kind::RateLimit => 4,
        Kind::Error => 3,
        Kind::Retry => 2,
        Kind::Warn => 1,
        Kind::Plain => 0,
    }
}

/// How much trouble a line reports. Mostly one of one kind, but a running
/// total ("errors=12") can have gone up by more.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Trouble {
    pub timeouts: u32,
    pub ratelimits: u32,
    pub retries: u32,
    pub errors: u32,
}

impl Trouble {
    pub const NONE: Trouble = Trouble {
        timeouts: 0,
        ratelimits: 0,
        retries: 0,
        errors: 0,
    };

    /// What a line of this kind reports.
    pub fn of(kind: Kind) -> Trouble {
        let mut one = Trouble::NONE;
        one.add(kind, 1);
        one
    }

    /// Everything that went wrong. Trying again is not a failure yet.
    pub fn failures(&self) -> u32 {
        self.timeouts
            .saturating_add(self.ratelimits)
            .saturating_add(self.errors)
    }

    fn slot(&mut self, kind: Kind) -> Option<&mut u32> {
        match kind {
            Kind::Timeout => Some(&mut self.timeouts),
            Kind::RateLimit => Some(&mut self.ratelimits),
            Kind::Retry => Some(&mut self.retries),
            Kind::Error => Some(&mut self.errors),
            Kind::Warn | Kind::Plain => None,
        }
    }

    fn get(mut self, kind: Kind) -> u32 {
        self.slot(kind).map_or(0, |n| *n)
    }

    fn add(&mut self, kind: Kind, more: u32) {
        if let Some(n) = self.slot(kind) {
            *n = n.saturating_add(more);
        }
    }

    fn take(&mut self, kind: Kind, less: u32) {
        if let Some(n) = self.slot(kind) {
            *n = n.saturating_sub(less);
        }
    }

    fn at_least(&mut self, kind: Kind, least: u32) {
        if let Some(n) = self.slot(kind) {
            *n = (*n).max(least);
        }
    }
}

impl std::ops::AddAssign for Trouble {
    fn add_assign(&mut self, other: Trouble) {
        for kind in TROUBLE {
            self.add(kind, other.get(kind));
        }
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid")
}

/// Timeouts as programs print them: Python, Node, Go, Java, curl, git,
/// databases, browsers, test runners, Windows.
static TIMEOUT: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(\btimed? out\b|timed?[_-]?out(?:s?\b|[^a-z]|error|exception|expired)",
        r"|deadline[ _]?exceeded|took too long|no response (from|in)",
        r"|did not (properly )?respond after a period of time|winerror 10060|\berrno 110\b",
        r#"|curl: \(28\)|(?:\b|_)(?:status|http|code)['"]?[ :=]*['"]?(?:408|504)\b|\b(408|504) gateway"#,
        r"|cancell?ing statement due to statement timeout)",
    ))
});
/// Words that say a timeout happened, not that one was set.
static HAPPENED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(timed[ _-]?out|time[ _-]?out(error|exception|expired)|etimedout|winerror 10060",
        r"|time[ _-]?out\b[^.;,|=]{0,40}\b(exceeded|expired|elapsed|reached)\b",
        r"|\b(exceeded|expired|reached)\b[^.;,|=]{0,20}\btime[ _-]?out|curl: \(28\))",
    ))
});
/// "timeout of 30s", "timeout set to 600": a setting, not a timeout that
/// happened. "timeout=30" is taken out with the words that report nothing.
static TIMEOUT_SETTING: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\btime[ _-]?out (?:of|to|is|set to|after) \d"));
static RATE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r#"(?i)((?:\b|_)(?:http(?:/[\d.]+)?|status|code|response|error)['"]?[ :=]+['"]?(?:429|529)\b"#,
        r"|\b(?:got|returned|received|answered|with) (?:an? )?(?:429|529)\b",
        r"|rate[ _-]?limit|too many requests|throttl|quota exceeded|exceeded (your|the) quota",
        r"|overloaded|resource[ _]exhausted|(?-i:SlowDown)|\bslow down\b|retry-after)",
    ))
});
static RETRY: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(\bretry|\bretrying|\bretried|\bretries\b|backing off|\bbackoff\b|\battempt \d+|\btrying again)",
    )
});
/// It tried again and stopped trying: an error, not a retry.
static GAVE_UP: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(\b(?:giving|gave|gives) up\b|\bmax(?:imum)?(?: number of)?[ _]?(?:retries|attempts)[ _](?:was |were )?(?:exceeded|reached)",
        r"|\b(?:retries|attempts) (?:exhausted|exceeded)|\b(?:out of|no more|no) (?:retries|attempts)(?: left)?\b",
        r"|\bfailed after (?:\w+ )?(?:retries|attempts|tries)\b)",
    ))
});
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)((?:\b|_)(?:error|exception|failed|failure|aborted|killed)\b|\b(?:errors|exceptions):",
        r"|(?-i:[A-Z]\w*(?:Error|Exception|Failure)\b|\bERR_[A-Z]|\bSIG(?:KILL|SEGV|ABRT|BUS|ILL)\b)",
        r"|traceback|\bfatal\b|\bpanic|\babort(?:ing)?\b|\bcrashed\b|\bdied unexpectedly",
        r"|econnreset|econnrefused|econnaborted|enotfound|eai_again|\bepipe\b",
        r"|connection (reset|refused|aborted|closed)|socket hang up",
        r"|\b5\d\d (server )?error\b|\bhttp ?5\d\d\b|unhandled (?:promise )?rejection",
        r"|out of memory|\boom\b|cannot allocate memory|bad_alloc|segmentation fault|core dumped",
        r"|no space left on device|not enough space on the disk|disk is full",
        r"|command not found|is not recognized as (?:an internal|the name)|cannot find module",
        r"|no such file or directory|cannot find the (?:file|path) specified",
        r"|permission denied|access is denied|terminate called after|\berr!)",
    ))
});
/// A test that passed, whatever its name says ("test_timeout ... ok").
static PASSED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(\bpassed(?:\s*$|\s*[^\sa-z]|\s+(?:in|with|and|but|on)\b)|\.\.\. ok\s*$",
        r"|^\s*(✓|✔|√)\s|^\s*PASS\s|^\s*ok\s+\d+\s)",
    ))
});
static WARN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bwarn(ing)?s?\b"));

/// What a line is about, read on its own. A `Reader` also knows the lines
/// before it.
pub fn classify(line: &str) -> Kind {
    let (totals, rest) = words::take_apart(line);
    TROUBLE
        .into_iter()
        .filter(|kind| totals.get(*kind) > 0)
        .chain([event(&rest)])
        .max_by_key(|kind| rank(*kind))
        .unwrap_or(Kind::Plain)
}

/// What a line without its totals, settings and names is about.
fn event(line: &str) -> Kind {
    // Claude Code writes "[killed]" under a task it stopped.
    if PASSED.is_match(line) || line.trim() == "[killed]" {
        return Kind::Plain;
    }
    // A setting alone is not a timeout, but a line can have both: "Read
    // timed out. (read timeout=30)".
    if TIMEOUT.is_match(line)
        && (HAPPENED.is_match(line) || TIMEOUT.is_match(&TIMEOUT_SETTING.replace_all(line, " ")))
    {
        return Kind::Timeout;
    }
    if RATE.is_match(line) {
        return Kind::RateLimit;
    }
    if GAVE_UP.is_match(line) {
        return Kind::Error;
    }
    if RETRY.is_match(line) {
        return Kind::Retry;
    }
    if ERROR.is_match(line) {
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
            "Error: connect ETIMEDOUT 203.0.113.7:443",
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
            "An error occurred (Throttling) when calling the ListItems operation: Rate exceeded",
        ] {
            assert_eq!(classify(line), Kind::RateLimit, "{line}");
        }
        let counted = Reader::default().read("{'ok': 90, 'ThrottlingException': 5}");
        assert_eq!(counted.trouble.ratelimits, 5);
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
            "TypeError: wrong number of arguments passed to load()",
            "OSError: [Errno 28] No space left on device",
            "terminate called after throwing an instance of 'std::bad_alloc'",
            "net::ERR_CONNECTION_REFUSED at http://localhost:3000",
            "'jq' is not recognized as an internal or external command,",
            "The system cannot find the path specified.",
            "Access is denied.",
            "ERROR:app.jobs:404 page not found",
            "2026-01-02 10:00:00.123 | ERROR    | app.jobs:load:42 - no such page",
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
            // Counts of nothing
            "[10:01:07] 20 of 80 units | not ok: 0 timeout, 0 error | 4 min",
            "chunk 1/90 rows 2165 22.5s retries 0",
            "fetched all 514 errors 0 175s",
            "{'ok': 786, 'fetch_error': 0}",
            "Tests run: 5, Failures: 0, Errors: 0, Skipped: 1",
            "sync done, failed: , succeeded: photos, notes",
            "store loaded: error=NONE (0)",
            r#"{"id":1,"error":null,"isError":false}"#,
            "last error: None",
            "item 5 | same | err None",
            "copied without any errors",
            "no fetch error and no timeout so far",
            // Settings and measurements
            "timeout=30 elapsed=12.3s 5/10",
            "max_errors=5 allowed_failures: 3",
            "job --on-error retry --timeout 600 started",
            "rate limit 330 per minute",
            "x-ratelimit-remaining: 4999",
            "epoch 3 loss 0.41 error 0.08",
            "error rate: 2.5%",
            "700 429s {'calls': 8019}",
            "340 / 1690 529s total 234882",
            // Names
            "    55 rows  technical_timeout",
            "statuses timeout,error,open",
            "step 2 (timeouts, errors, undecided items)",
            "('C', 'error', '-', 162)",
            "setting changed: name=profile.exceptions.cookies",
            "case below-average-failed-count",
            r"saved to C:\work\errors\timeout.txt",
            "runtime output: 12 rows",
            "throttle=0.5 workers=4",
            "Throttling: 5 requests per second",
            "token_throttle ready",
            // Places in the code
            "time by place: jobs/fetch.py:on_timeout:42 96s/8x | pace.py:_throttle:85 0s/1x",
            "2026-01-02 10:00:00.123 | INFO     | app.jobs:handle_error:42 - page 3 saved",
            r"D:\work\load.py:retry_failed:7 took 3 ms",
            // Claude Code's mark for a task it stopped
            "[killed]",
        ] {
            let kind = classify(line);
            assert!(
                matches!(kind, Kind::Plain | Kind::Warn),
                "{line} -> {kind:?}"
            );
        }
    }

    /// A number beside "failed" can be a status, a name or a place.
    #[test]
    fn a_failure_with_a_number_in_it_is_one_failure() {
        for line in [
            "Error: 404 not found",
            "Error: 0 rows came back",
            "HTTPError: 404 Client Error",
            "KeyError: 17",
            "download failed: 503",
            "fetch_error: 404 for item 9",
            "HTTP 500 error from upstream",
            "System error 5 has occurred",
            "make: *** [all] Error 1",
            "batch 12 failed",
            "worker #4 failed",
            "12/400 failed: bad row",
            "login failed 3 times",
            "connection to db (10.0.0.5), port 5432 failed",
        ] {
            let reading = Reader::default().read(line);
            assert_eq!(reading.trouble, Trouble::of(Kind::Error), "{line}");
        }
    }

    #[test]
    fn totals_are_read_in_front_of_their_word_and_behind_it() {
        for (line, errors) in [
            ("== 2 failed, 41 passed in 3.20s ==", 2),
            ("41 passed 2 failed 3 skipped in 3.2s", 2),
            ("test result: FAILED. 10 passed; 2 failed; 0 ignored", 2),
            ("Tests run: 5, Failures: 1, Errors: 0, Skipped: 0", 1),
            ("Found 3 errors in 2 files (checked 10 source files)", 3),
            ("done: 100 rows, 2 rows failed", 2),
            ("1,204 errors", 1204),
            ("ok 97 failed 3 skipped 2", 3),
            ("ok 786 failed 3 in 12s", 3),
            ("processed 786 errors 3", 3),
            ("fetched all 514 errors 3 175s", 3),
            ("ok: 786, error: 5", 5),
            ("failed rows: 7", 7),
            ("{'ok': 786, 'fetch_error': 1, 'parse_error': 2}", 3),
            ("[('ok', 2637), ('error', 71)]", 71),
            ("{'ReadTimeout': 1, 'HTTPError': 4}", 4),
        ] {
            let reading = Reader::default().read(line);
            assert_eq!(reading.trouble.errors, errors, "{line}");
        }
        let slow = Reader::default().read("{'ok': 2637, 'timeout': 71}");
        assert_eq!((slow.kind, slow.trouble.timeouts), (Kind::Timeout, 71));
    }

    #[test]
    fn a_program_that_stopped_trying_failed() {
        for line in [
            "upload still failed after 10 retries, giving up.",
            "RuntimeError: getItems failed after retries",
            "HTTPSConnectionPool(host='a', port=443): Max retries exceeded with url: /x (Caused by NewConnectionError('Connection refused'))",
        ] {
            assert_eq!(classify(line), Kind::Error, "{line}");
        }
    }

    #[test]
    fn status_codes_are_read_in_json_as_well() {
        for (line, kind) in [
            (
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":429,"message":"monthly limit"}}"#,
                Kind::RateLimit,
            ),
            ("GET /items status_code=429", Kind::RateLimit),
            (r#"{"status":504,"path":"/items"}"#, Kind::Timeout),
            ("rpc error: DEADLINE_EXCEEDED", Kind::Timeout),
        ] {
            assert_eq!(classify(line), kind, "{line}");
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
