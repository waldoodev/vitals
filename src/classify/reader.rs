//! Reading one program's output line after line. A line on its own can say
//! what it is about, but not whether it is news: a crash prints twenty
//! lines about one failure, and "errors=3" stands in every progress line
//! long after the third error.

use super::{Kind, TROUBLE, Trouble, event, rank, re, words};
use regex::Regex;
use std::collections::VecDeque;
use std::sync::LazyLock;

/// How many values of a running total are kept.
const REMEMBER: usize = 32;
/// Lines of something else in the middle of a traceback before it is over.
const STRAYS: u8 = 3;

/// What one line says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reading {
    pub kind: Kind,
    /// The trouble it reports that was not known before.
    pub trouble: Trouble,
    /// Part of a stack trace: source code and places, not output.
    pub trace: bool,
}

impl Reading {
    fn of(kind: Kind) -> Reading {
        Reading {
            kind,
            trouble: Trouble::of(kind),
            trace: false,
        }
    }

    pub const PLAIN: Reading = Reading {
        kind: Kind::Plain,
        trouble: Trouble::NONE,
        trace: false,
    };
    const TRACE: Reading = Reading {
        trace: true,
        ..Reading::PLAIN
    };
}

#[derive(Default)]
pub struct Reader {
    /// The output began before the first line read here.
    pub late: bool,
    /// Inside a Python traceback: what a log puts in front of its lines.
    trace: Option<String>,
    strays: u8,
    /// The next line is source code, shown under `File "x.py", line 3`.
    source: bool,
    /// What the failure is that the last lines were about, counted already.
    failure: Option<Kind>,
    /// Its traceback is complete, so the next one is another failure.
    closed: bool,
    npm: bool,
    /// The latest values of the running totals, in the order of `TROUBLE`.
    totals: [VecDeque<u32>; TROUBLE.len()],
    /// Counted line by line since a running total last went up.
    loose: Trouble,
}

impl Reader {
    pub fn read(&mut self, line: &str) -> Reading {
        if let Some(at) = line.find("Traceback (most recent call last)") {
            if self.closed {
                self.failure = None;
                self.closed = false;
            }
            self.trace = Some(shape(&line[..at]));
            self.strays = 0;
            return Reading::TRACE;
        }
        if let Some(reading) = self.in_traceback(line) {
            return reading;
        }
        if CHAINED.is_match(line) {
            self.closed = false;
            return Reading::TRACE;
        }
        let source = std::mem::take(&mut self.source);
        if source && line.starts_with([' ', '\t']) {
            return Reading::TRACE;
        }
        if FRAME.is_match(line) {
            self.source = line.trim_start().starts_with("File ");
            return Reading::TRACE;
        }
        self.output(line)
    }

    /// The lines of a traceback count for nothing, up to the one that names
    /// the exception.
    fn in_traceback(&mut self, line: &str) -> Option<Reading> {
        static EXCEPTION: LazyLock<Regex> =
            LazyLock::new(|| re(r"^(?:[A-Za-z_]\w*\.)*[A-Za-z_]*[A-Z]\w*\s*(?::|$)"));
        let prefix = self.trace.as_ref()?;
        let body = match (line.get(..prefix.len()), line.get(prefix.len()..)) {
            (Some(front), Some(body)) if shape(front) == *prefix => body,
            _ => line,
        };
        if body.starts_with([' ', '\t', '|', '+', '│', '╭', '╰']) {
            return Some(Reading::TRACE);
        }
        if EXCEPTION.is_match(body) {
            self.trace = None;
            let kind = match super::classify(body) {
                kind @ (Kind::Timeout | Kind::RateLimit) => kind,
                _ => Kind::Error,
            };
            let reading = self.same_failure(kind);
            self.closed = true;
            return Some(reading);
        }
        // Another program writes to the same file.
        self.strays += 1;
        if self.strays > STRAYS {
            self.trace = None;
        }
        let (failure, closed) = (self.failure, self.closed);
        let reading = self.output(line);
        (self.failure, self.closed) = (failure, closed);
        Some(reading)
    }

    /// One more line about a failure: it counts only when it says something
    /// worse, like the timeout behind a "fetch failed".
    fn same_failure(&mut self, kind: Kind) -> Reading {
        let known = self.failure.is_some_and(|f| rank(f) >= rank(kind));
        if known {
            return Reading {
                trouble: Trouble::NONE,
                ..Reading::of(kind)
            };
        }
        self.failure = Some(kind);
        self.loose.add(kind, 1);
        Reading::of(kind)
    }

    fn output(&mut self, line: &str) -> Reading {
        let (totals, rest) = words::take_apart(line);
        let kind = event(&rest);
        let npm = line.starts_with("npm ERR!") || line.starts_with("npm error");
        let detail = self.failure.is_some() && (npm && self.npm || DETAIL.is_match(line));
        self.npm = npm;
        if detail && Trouble::of(kind) != Trouble::NONE {
            return self.same_failure(kind);
        }
        self.closed = false;
        self.failure = (Trouble::of(kind) != Trouble::NONE).then_some(kind);

        let mut reading = Reading::of(kind);
        for (index, one) in TROUBLE.into_iter().enumerate() {
            let total = totals.get(one);
            if total == 0 {
                continue;
            }
            let rise = self.rise(index, total);
            if rise == 0 {
                continue;
            }
            // Errors printed one by one are in the total as well.
            let news = rise.saturating_sub(self.loose.get(one));
            self.loose.take(one, rise);
            reading.trouble.at_least(one, news);
            if rank(one) > rank(reading.kind) {
                reading.kind = one;
            }
        }
        self.loose.add(kind, 1);
        reading
    }

    /// How far a running total went up. It is compared with the largest one
    /// seen lately that is not above it: so two workers with a total each,
    /// and a total that starts again from zero, are told apart.
    fn rise(&mut self, index: usize, total: u32) -> u32 {
        let seen = &mut self.totals[index];
        let first = seen.is_empty();
        let before = seen.iter().filter(|s| **s <= total).max().copied();
        seen.retain(|s| *s != total);
        seen.push_back(total);
        if seen.len() > REMEMBER {
            seen.pop_front();
        }
        let rise = total - before.unwrap_or(0);
        // Nobody saw these happen: they may be hours old.
        if first && self.late {
            rise.min(1)
        } else {
            rise
        }
    }
}

/// Two time stamps of one log look the same with their digits blanked.
fn shape(prefix: &str) -> String {
    prefix.replace(|c: char| c.is_ascii_digit(), "0")
}

/// Python's words between two tracebacks of one failure.
static CHAINED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        "During handling of the above exception, another exception occurred",
        "|The above exception was the direct cause of the following exception",
    ))
});

/// A place in a stack trace: Python, JavaScript, Java, .NET, PowerShell.
static FRAME: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r#"^\s*File "[^"]+", line \d+"#,
        r"|^\s+at\s+\S.*(?:\)|:\d+)\s*\{?\s*$",
        r"|^\s*\.\.\. \d+ more\s*$",
        r"|^\s*\+ (?:CategoryInfo|FullyQualifiedErrorId)\s*:",
    ))
});

/// What some programs add below an error: Java, Node.
static DETAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^\s*(?:Caused by:|\[(?:cause|errors)\]:)",
        r"|^\s+(?:code|errno|syscall|type|name|status|statusText|message|cause):\s",
    ))
});

#[cfg(test)]
mod tests {
    use super::*;

    /// What a program's output adds up to.
    fn count(output: &str) -> Trouble {
        let mut reader = Reader::default();
        let mut sum = Trouble::default();
        for line in output.lines().filter(|l| !l.trim().is_empty()) {
            sum += reader.read(line).trouble;
        }
        sum
    }

    fn timeouts(n: u32) -> Trouble {
        Trouble {
            timeouts: n,
            ..Trouble::default()
        }
    }

    fn errors(n: u32) -> Trouble {
        Trouble {
            errors: n,
            ..Trouble::default()
        }
    }

    #[test]
    fn a_running_total_counts_what_it_went_up_by() {
        assert_eq!(
            count("10/400 ok=10 errors=0\n20/400 ok=19 errors=1\n30/400 ok=29 errors=1"),
            errors(1)
        );
        assert_eq!(
            count(
                "100 of 900 {'ok': 97, 'fetch_error': 3}\n200 of 900 {'ok': 190, 'fetch_error': 10}"
            ),
            errors(10)
        );
        assert_eq!(
            count(
                "[10:01:07] 20 of 80 | not ok: 0 timeout, 0 error\n[10:09:12] 40 of 80 | not ok: 2 timeout, 1 error\n[10:15:44] 60 of 80 | not ok: 2 timeout, 1 error"
            ),
            Trouble {
                timeouts: 2,
                errors: 1,
                ..Trouble::default()
            }
        );
    }

    /// Lines from real jobs that had gone well.
    #[test]
    fn a_year_and_a_count_of_nothing_are_no_trouble() {
        let title = "Fix Canon, Epson, HP Printer Offline Errors 2026 Guide";
        assert_eq!(count(title), Trouble::NONE);
        assert_eq!(count("errors 2026, ok 7"), Trouble::NONE);
        assert_eq!(count("errors: 2026"), errors(2026));
        assert_eq!(
            count("units finished: 13 (ok 13, timeout / cap 0, other 0)"),
            Trouble::NONE
        );
        assert_eq!(
            count("units finished: 19 (ok 7, timeout / cap 12, other 0)"),
            timeouts(12)
        );
        // Not in a row of counts: it happened.
        assert_eq!(count("unit 4: timeout / attempt 3"), timeouts(1));
    }

    #[test]
    fn totals_of_several_workers_and_of_a_new_stage_are_told_apart() {
        // Two workers, a total each.
        assert_eq!(
            count("a: errors=5\nb: errors=2\na: errors=5\nb: errors=2\na: errors=6\nb: errors=2"),
            errors(8)
        );
        // It starts again from zero.
        assert_eq!(
            count("errors=4\nerrors=9\n=== part 2\nerrors=0\nerrors=0\nerrors=2\nerrors=2"),
            errors(11)
        );
    }

    #[test]
    fn an_error_and_the_total_it_is_in_count_once() {
        assert_eq!(
            count(
                "fetch failed: 0xa1\n10/90 ok=9 failed=1\nfetch failed: 0xb2\nfetch failed: 0xc3\n20/90 ok=17 failed=3\nDone: 87 ok, 3 failed"
            ),
            errors(3)
        );
    }

    /// What happened before Vitals looked is not said to have just happened.
    #[test]
    fn a_total_found_halfway_through_is_only_a_start() {
        let mut reader = Reader {
            late: true,
            ..Reader::default()
        };
        assert_eq!(reader.read("done=9000 errors=412").trouble, errors(1));
        assert_eq!(reader.read("done=9100 errors=412").trouble, errors(0));
        assert_eq!(reader.read("done=9200 errors=415").trouble, errors(3));
    }

    const CRASH: &str = r#"Traceback (most recent call last):
  File "/app/job.py", line 12, in <module>
    main()
  File "/app/job.py", line 8, in main
    return pool.result(timeout)
           ^^^^^^^^^^^^^^^^^^^^
  File "/app/job.py", line 4, in load
    raise RuntimeError("database is locked")
RuntimeError: database is locked"#;

    #[test]
    fn a_traceback_is_one_failure() {
        assert_eq!(count(CRASH), errors(1));
        // Every call crashes: each one counts.
        assert_eq!(count(&[CRASH; 4].join("\n")), errors(4));
        // logger.exception() prints its message right above it.
        assert_eq!(
            count(&format!("ERROR:root:item 12 failed\n{CRASH}")),
            errors(1)
        );
        let mut reader = Reader::default();
        let readings: Vec<_> = CRASH.lines().map(|l| reader.read(l)).collect();
        assert_eq!(readings.last().unwrap().kind, Kind::Error);
        assert!(readings.iter().rev().skip(1).all(|r| *r == Reading::TRACE));
    }

    #[test]
    fn the_exception_says_what_kind_of_failure_it_was() {
        let slow = CRASH.replace(
            "RuntimeError: database is locked",
            "requests.exceptions.ReadTimeout: HTTPSConnectionPool(host='a', port=443): Read timed out. (read timeout=30)",
        );
        assert_eq!(count(&slow), timeouts(1));
        // One failure, told three times.
        let chain = format!(
            "{slow}\n\nDuring handling of the above exception, another exception occurred:\n\n{CRASH}"
        );
        assert_eq!(count(&chain), timeouts(1));
        // A name of its own is an exception as well.
        assert_eq!(
            count(&CRASH.replace("RuntimeError: database is locked", "app.errors.QueueEmpty")),
            errors(1)
        );
    }

    #[test]
    fn a_traceback_in_a_log_with_time_stamps_is_one_failure() {
        let log = CRASH
            .lines()
            .enumerate()
            .map(|(i, l)| format!("2026-01-02 10:00:{:02} | {l}", i + 7))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(count(&log), errors(1));
    }

    /// Another program prints into the same file in the middle of it.
    #[test]
    fn a_line_from_elsewhere_does_not_end_a_traceback() {
        let mixed = CRASH.replace("    main()\n", "[31/400] saved\n    main()\n");
        assert_eq!(count(&mixed), errors(1));
    }

    #[test]
    fn stack_frames_are_not_output() {
        for frame in [
            "    at Timeout._onTimeout (/app/job.js:10:5)",
            "    at listOnTimeout (node:internal/timers:581:17)",
            "    at process.processTicksAndRejections (node:internal/process/task_queues:105:5)",
            "\tat java.net.SocketTimeoutException.fail(Socket.java:123)",
            "   at System.Net.Http.HttpClient.HandleFailure(Exception e)",
            "  File \"/app/errors/timeout.py\", line 12, in retry",
            "    + FullyQualifiedErrorId : WebCmdletWebResponseException,Microsoft.PowerShell",
        ] {
            assert_eq!(Reader::default().read(frame), Reading::TRACE, "{frame}");
        }
    }

    #[test]
    fn one_failed_call_with_its_cause_is_not_many() {
        assert_eq!(
            count(
                "TypeError: fetch failed
    at node:internal/deps/undici/undici:13185:13 {
  [cause]: ConnectTimeoutError: Connect Timeout Error (attempted address: api.example.com:443, timeout: 10000ms)
      at onConnectTimeout (node:internal/deps/undici/undici:2331:28)
      at Timeout._onTimeout (/app/job.js:3:1) {
    code: 'UND_ERR_CONNECT_TIMEOUT'
  }
}"
            ),
            Trouble {
                timeouts: 1,
                errors: 1,
                ..Trouble::default()
            }
        );
        assert_eq!(
            count(
                "npm ERR! code ETIMEDOUT
npm ERR! errno ETIMEDOUT
npm ERR! network request to https://registry.example.com/x failed, reason: connect ETIMEDOUT
npm ERR! network In most cases you are behind a proxy."
            ),
            timeouts(1)
        );
        assert_eq!(
            count(
                "java.lang.RuntimeException: could not load
\tat app.Main.main(Main.java:5)
Caused by: java.lang.IllegalStateException: closed
\tat app.Db.open(Db.java:9)
\t... 3 more"
            ),
            errors(1)
        );
    }
}
