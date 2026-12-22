//! Words like "timeout" and "error" often report nothing: "0 errors",
//! "timeout=30", "error=None", "writing to error.log". Others are running
//! totals: "ok=786 failed=3". Both are taken out of a line here, so that
//! what is left is about something that happened.
//!
//! When it is not clear, the word stays: it is news until it is certain
//! that it is not.

use super::{HAPPENED, Kind, Trouble, re};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// What a word about trouble does in its line.
enum Says {
    /// Something happened: "fetch failed".
    News,
    /// Nothing did: a setting, a name, "0 errors", "error=None".
    Nothing(Range<usize>),
    /// So many so far: "errors=12".
    Total(u32, Range<usize>),
}

/// The running totals in a line, and the line without them and without the
/// words that report nothing. Spaces stand in for what was taken out.
pub(super) fn take_apart(line: &str) -> (Trouble, String) {
    /// Without one of these there is nothing to take out.
    static STEM: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?i)time|out|err|fail|exception|retr|limit|throttl|429|529|crash|abort|kill|fatal")
    });
    /// A word with everything joined to it: "fetch_error", "error.log",
    /// "net::ERR_FAILED", "12/400".
    static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[\w$]+(?:(?:[-./\\]|::)[\w$]+)*"));
    /// "--timeout 600", "--on-error=stop": what a command was told to do.
    static OPTION: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|\s)--[A-Za-z][\w-]*(?:=\S+|\s+[^-\s]\S*)?"));
    static RATE_SETTING: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?i)\brate[ -]limit(?:er|s)?\s*(?:is|of|at|to|set to|[=:])?\s*\d[\d.,]*")
    });
    /// "jobs/fetch.py:on_error:42", "app.jobs:retry:7": a place in the code,
    /// as profilers and log formats print it.
    static PLACE: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"(?:^|[\s|(\[])(?:[A-Za-z]:)?(?:__main__|[\w-]*(?:[./\\]+[\w-]+)+)",
            r":[A-Za-z_<][\w<>.]*:\d+\b",
        ))
    });

    let mut text = line.to_owned();
    let mut totals = Trouble::default();
    if !STEM.is_match(line) {
        return (totals, text);
    }
    for rule in [&OPTION, &RATE_SETTING, &PLACE] {
        for found in rule.find_iter(line) {
            blank(&mut text, found.range());
        }
    }
    let mut quiet = Vec::new();
    for found in WORD.find_iter(&text) {
        let name = snake(found.as_str());
        let Some(kind) = about(&name) else { continue };
        match Word::new(&text, found.range(), &name, kind).says() {
            Says::News => {}
            Says::Nothing(range) => quiet.push(range),
            Says::Total(n, range) => {
                totals.add(kind, n);
                quiet.push(range);
            }
        }
    }
    for range in quiet {
        blank(&mut text, range);
    }
    (totals, text)
}

fn blank(text: &mut String, range: Range<usize>) {
    let spaces = " ".repeat(range.len());
    text.replace_range(range, &spaces);
}

/// "readTimeout" and "HTTPError" as "read_timeout" and "http_error".
fn snake(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::with_capacity(word.len() + 4);
    for (i, c) in chars.iter().enumerate() {
        let starts_word = c.is_uppercase()
            && i > 0
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_uppercase()
                    && chars.get(i + 1).is_some_and(|next| next.is_lowercase()));
        if starts_word {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// Which trouble a word names, if any.
fn about(name: &str) -> Option<Kind> {
    static RULES: LazyLock<[(Regex, Kind); 4]> = LazyLock::new(|| {
        [
            (r"timeouts?|timed?[-_]?outs?", Kind::Timeout),
            (
                concat!(
                    r"rate[-_]?limit(?:s|ed)?|throttl(?:e[ds]?|er|ing)",
                    r"|(?:http|status|code|err)_?(?:429|529)",
                ),
                Kind::RateLimit,
            ),
            (
                r"err(?:or)?s?|fail(?:s|ed|ures?)?|exceptions?|crash(?:es|ed)?|aborted|killed|fatal",
                Kind::Error,
            ),
            (r"retry|retries|retried", Kind::Retry),
        ]
        .map(|(words, kind)| (re(&format!("(?:^|[^a-z])(?:{words})(?:$|[^a-z])")), kind))
    });
    RULES
        .iter()
        .find(|(rule, _)| rule.is_match(name))
        .map(|(_, kind)| *kind)
}

/// A word about trouble, with what stands around it.
struct Word<'a> {
    text: &'a str,
    at: Range<usize>,
    /// In small letters, its parts apart: "read_timeout".
    name: &'a str,
    kind: Kind,
    quoted: bool,
    /// The name of an exception: "ReadTimeout".
    class: bool,
    /// The line before it and after it, without its quotes.
    lead: &'a str,
    tail: &'a str,
}

impl<'a> Word<'a> {
    fn new(text: &'a str, at: Range<usize>, name: &'a str, kind: Kind) -> Word<'a> {
        let (word, before, after) = (&text[at.clone()], &text[..at.start], &text[at.end..]);
        let quoted = before.ends_with(['\'', '"']) && after.starts_with(['\'', '"']);
        let edge = usize::from(quoted);
        Word {
            text,
            at,
            name,
            kind,
            quoted,
            class: name.contains('_')
                && !word.contains('_')
                && word.starts_with(char::is_uppercase),
            lead: &before[..before.len() - edge],
            tail: &after[edge..],
        }
    }

    fn says(&self) -> Says {
        /// "no errors", "without a timeout", "no fetch error".
        static NEGATED: LazyLock<Regex> = LazyLock::new(|| {
            re(r"(?i)\b(?:no|not an?|without|zero|any|never)\s+(?:[a-z_-]+\s+){0,2}$")
        });
        static MANY: LazyLock<Regex> =
            LazyLock::new(|| re(r"(?i)\b(?:many|more|repeated|multiple|several|of)\s+$"));
        if let Some(says) = self.label_first().or_else(|| self.number_first()) {
            return says;
        }
        if NEGATED.is_match(self.lead)
            || self.is_a_name()
            // "timeouts, errors and the rest": no word on whether any came.
            || self.name == "timeouts" && !MANY.is_match(self.lead)
        {
            return Says::Nothing(self.at.clone());
        }
        Says::News
    }

    /// A file, a test, an argument, one of a list of results: a word joined
    /// to others or in quotes only names something. It is news as a value
    /// ("status=read_timeout") or in front of one ("fetch_error: HTTP 400").
    fn is_a_name(&self) -> bool {
        static FILE: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"[/\\]|\.(?:log|out|output|txt|jsonl?|csv|tsv|parquet|db|sqlite|py|[cm]?[jt]sx?",
                r"|rs|go|java|kt|cs|c|cc|cpp|h|hpp|rb|php|sh|ps1|bat|cmd|html?|css|md|ya?ml|toml|xml)$",
            ))
        });
        /// "error handling", "timeout settings".
        static NOUN: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"^[ -](?:rates?|handl(?:ing|ers?)|logs?|logging|bars?|budgets?|margins?|free|prone",
                r"|boundar(?:y|ies)|checking|correction|recovery|reporting|tolerance|settings?",
                r"|config(?:uration)?|policy|options?|parameters?)\b",
            ))
        });
        static VALUE: LazyLock<Regex> = LazyLock::new(|| {
            re(r"(?:[:=>]|\b(?i:status|state|result|outcome|reason|with|as|is|was|to))\s*$")
        });
        /// One word, or one that is only written in two.
        static SIMPLE: LazyLock<Regex> = LazyLock::new(|| {
            re(r"^(?:[a-z]+|timed?[-_]?outs?|rate[-_]?limit(?:s|ed)?|retry-after)$")
        });
        /// "timeout,error,open": one of a list.
        static LISTED: LazyLock<[Regex; 2]> = LazyLock::new(|| {
            [
                re(r"(?:^|[\s,(\[])[a-z_]+,$"),
                re(r"^,[a-z_]+(?:[,\s)\]]|$)"),
            ]
        });
        if FILE.is_match(self.name) {
            return true;
        }
        let word = &self.text[self.at.clone()];
        if word.contains(char::is_uppercase)
            || VALUE.is_match(self.lead)
            || self.tail.trim_start().starts_with([':', '='])
        {
            return false;
        }
        let joined = match self.kind {
            Kind::Error => self.name.contains(['-', '.', ':']) || self.name.starts_with("test_"),
            // "token_throttle", but "http_429" and "rate_limited" happened.
            Kind::RateLimit => self.name.contains("_throttle") && !self.name.contains("throttled"),
            _ => !SIMPLE.is_match(self.name),
        };
        let argument = self
            .lead
            .strip_suffix('(')
            .is_some_and(|call| call.ends_with(|c: char| c.is_alphanumeric() || c == '_'));
        joined
            || self.quoted
            || argument
            || NOUN.is_match(self.tail)
            || LISTED[0].is_match(self.lead)
            || LISTED[1].is_match(self.tail)
    }

    /// "error", "failure": one of them, not the label of a count. "Error:
    /// 404 not found" is news, "errors: 404" is a total.
    fn is_single(&self) -> bool {
        matches!(self.name, "error" | "exception" | "failure" | "fatal")
    }

    /// "timeout=30", not "timeouts=3" and not "{'ReadTimeout': 3}".
    fn is_timeout_setting(&self) -> bool {
        static COUNTS: LazyLock<Regex> =
            LazyLock::new(|| re(r"s$|timed|(?:^|_)(?:n|nr|num|number|counts?|cnt|total)(?:$|_)"));
        self.kind == Kind::Timeout && !self.class && !COUNTS.is_match(self.name)
    }

    /// A value behind its label: "errors=3", "'fetch_error': 1", "failed
    /// rows: 2", "retries 0", "('timeout', 71)", "error=None".
    fn label_first(&self) -> Option<Says> {
        static COUNTED: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"^\s+(?:counts?|total|so far|rows|items|files|requests|calls|units|pages",
                r"|tests|jobs|tasks|records|batches|chunks|downloads|uploads)\b",
            ))
        });
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| re(r#"^['"]?(\d[\d,]*\d|\d)"#));
        /// "error=None", "failed: , succeeded: a, b", "errors: []".
        static NONE: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r#"^(?:''|""|['"]?(?i:none|null|nil|nan|false|no|n/a|\$?undefined)\b['"]?"#,
                r#"\s*(?:$|[,;|)\]}(]|['"]?[\w-]+['"]?\s*(?:=|:\s*['"]?\d))"#,
                r"|-\s*(?:$|[,;|)\]}])|\[\s*\]|\{\s*\}|\(\s*\)|[,;|)\]}])",
            ))
        });
        static NONE_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:None|null|nil|undefined)\b"));
        /// "3 times", "12:30", "2026-01-02", "30s", "0.4", "2%".
        static NOT_A_COUNT: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"^(?:\.\d|[A-Za-z_]|[:-]\d|\s*%",
                r"|\s+(?i:times?|seconds?|secs?|minutes?|mins?|hours?|days?|ms|s|attempts?|tries|ago)\b)",
            ))
        });
        /// Nothing more to say after the number: "0.02, loss 0.4".
        static ENDS: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"^(?:\.\d+)?(?:[eE][-+]?\d+)?\s*(?:%|[A-Za-z]{1,4}\b)?\s*",
                r"(?:$|[,;|)\]}/]|[\w-]+\s*[=:]|[a-z_]+\s+\d)",
            ))
        });
        /// A label that sets or measures something: "max_errors=5".
        static SETTING: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"(?:^|[^a-z])(?:max|min|limits?|allow(?:ed)?|threshold|budget|tolerance|remaining",
                r"|reset|seconds?|secs?|s|ms|minutes?|mins?|after|delay|interval|wait|size|backoff",
                r"|rate|ratio|pct|percent|fraction|codes?|status|line|at|ts|time|id|idx|index|port",
                r"|pid|margin|eps|mean|avg|std|abs|rel|level|version|in|on|per|until|last|since",
                r"|throttler?)(?:$|[^a-z])|throttling$",
            ))
        });
        /// "{'ok': 2637, 'timeout': 71}".
        static RESULTS: LazyLock<Regex> = LazyLock::new(|| {
            re(r#"['"](?:ok|done|success|succeeded|errors?|failed)['"]\s*:\s*\d"#)
        });

        /// "ok 13, timeout / cap 0, other 0": two labels with one count, in a
        /// row of counts.
        static ROW: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z]\s+\d[\d,]*\s*[,;|]\s*$"));
        static SHARED: LazyLock<Regex> =
            LazyLock::new(|| re(r"^\s*/\s*[A-Za-z]+\s+(\d+)\s*(?:$|[,;|)\]])"));
        if ROW.is_match(self.lead)
            && let Some(digits) = SHARED.captures(self.tail).and_then(|c| c.get(1))
        {
            let range = self.at.start..self.at.end + digits.end();
            return Some(match number(digits.as_str()) {
                0 => Says::Nothing(range),
                n => Says::Total(n, range),
            });
        }

        let noun = COUNTED.find(self.tail).map_or(0, |m| m.end());
        let rest = &self.tail[noun..];
        let trimmed = rest.trim_start();
        let (joint, value) = match trimmed.chars().next()? {
            c @ ('=' | ':') => (c, trimmed[1..].trim_start_matches('>').trim_start()),
            ',' if self.quoted => (',', trimmed[1..].trim_start()),
            _ if trimmed.len() < rest.len() => (' ', trimmed),
            _ => return None,
        };
        // "HTTPError: 404 Client Error" is an exception with its text.
        if self.class && !self.quoted && joint != '=' {
            return None;
        }
        // `value` runs to the end of the line: this is where it starts.
        let start = self.text.len() - value.len();
        let nothing = |end: usize| Some(Says::Nothing(self.at.start..end));

        let empty = match joint {
            ',' => false,
            ' ' => NONE_WORD.is_match(value),
            _ => NONE.is_match(value),
        };
        if empty {
            return nothing(start);
        }

        let digits = NUMBER.captures(value)?;
        let end = start + digits.get(0)?.end();
        let more = &self.text[end..];
        let n = number(&digits[1]);
        let ends = ENDS.is_match(more);
        let result = self.quoted && (joint == ',' || RESULTS.is_match(self.text));
        if self.is_timeout_setting() && !result {
            return if HAPPENED.is_match(self.text) {
                None
            } else {
                nothing(end)
            };
        }
        if NOT_A_COUNT.is_match(more) {
            // "error: 0.02" measures, "failed 3 times" happened.
            return if ends { nothing(end) } else { None };
        }
        if SETTING.is_match(&self.name.replace("rate_limited", "limited")) {
            return nothing(end);
        }
        let among = self.quoted || among_counts(self.lead, more);
        if n == 0 {
            // "error: 0", not "Error: 0 rows came back".
            let is_text = self.is_single() && joint != ' ' && !ends && !among;
            return if is_text { None } else { nothing(end) };
        }
        // "download failed: 503" and "fetch_error: 404" give a status.
        let status = digits[1].len() == 3
            && (400..600).contains(&n)
            && !self.quoted
            && !self.name.ends_with('s');
        let counts = match joint {
            ',' => true,
            // "Error 1", "retry 2".
            ' ' => {
                !status
                    && !self.is_single()
                    && self.name != "retry"
                    // "Printer Offline Errors 2026 Guide": a year.
                    && !(digits[1].len() == 4 && (1990..2100).contains(&n))
                    && (self.number_first().is_none() || number_behind(self.tail))
            }
            _ => !status && (!self.is_single() || among),
        };
        counts.then_some(Says::Total(n, self.at.start..end))
    }

    /// A count in front of its label: "3 errors", "2 rows failed".
    fn number_first(&self) -> Option<Says> {
        static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
            re(r"(?:^|[^\w.,/:#@$-]|[^\d]:)(\d[\d,]*)((?:\s+[A-Za-z][A-Za-z-]*){0,2})\s+$")
        });
        /// "after 30 seconds timeout", "3 of the failed".
        static APART: LazyLock<Regex> = LazyLock::new(|| {
            re(concat!(
                r"(?i)\b(?:of|after|in|to|and|or|with|without|on|at|by|from|for|until|than|no|x|ms",
                r"|s|secs?|seconds?|minutes?|mins?|hours?|days?|times?|percent|per)\b",
            ))
        });
        if self.quoted {
            return None;
        }
        let found = BEFORE.captures(self.lead)?;
        let digits = found.get(1)?;
        let n = number(digits.as_str());
        // "2 rows failed" and "3 fetch errors", not "55 rows read_timeout".
        let fits = n == 1 || self.name.ends_with('s') || self.name.ends_with("ed");
        if APART.is_match(&found[2]) || !found[2].is_empty() && !fits {
            return None;
        }
        let range = digits.start()..self.at.end;
        if n == 0 {
            return Some(Says::Nothing(range));
        }
        // "HTTP 500 error".
        let status = digits.len() == 3 && (400..600).contains(&n) && self.is_single();
        if status || !is_a_count(&self.lead[..digits.start()]) {
            return None;
        }
        Some(Says::Total(n, range))
    }
}

/// Whether the number after `lead` counts something: "41 passed, 3 failed"
/// does. In "batch 12 failed" and "port 5432 failed" it is a name.
fn is_a_count(lead: &str) -> bool {
    static LEADS: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"(?i)(?:\b(?:with|found|had|has|have|got|and|were|was|are|is|only|but|total|saw|hit",
            r"|still|now|so|far|plus|reported|encountered|collected|all|another|these|those|the)",
            r"|\d\s+(?:passed|ok|okay|good|done|succeeded|successful|success|skipped|ignored",
            r"|warnings?|errors?|failed|failures?|timeouts?|saved|completed|total|rows|items|units",
            r"|files|tests|requests|pending|new|fetched|processed|found|added|updated|unchanged",
            r"|missing|empty|left))$",
        ))
    });
    let lead = lead.trim_end();
    match lead.chars().next_back() {
        None => true,
        Some('#' | '@' | '$') => false,
        Some(c) if !c.is_alphanumeric() && c != '_' => true,
        _ => LEADS.is_match(lead),
    }
}

/// "ok 97 failed 3" has the numbers behind the words, "97 ok 3 failed 2
/// skipped" in front of them: the end of the row tells which.
fn number_behind(tail: &str) -> bool {
    static PAIRS: LazyLock<Regex> =
        LazyLock::new(|| re(r"^(?:\s+(?:\d[\d.,]*)?\d\s+[A-Za-z_][\w-]*)*"));
    let end = PAIRS.find(tail).map_or(0, |m| m.end());
    tail[end..]
        .trim_start()
        .starts_with(|c: char| c.is_ascii_digit())
}

/// "ok: 786, error: 5": a count among other counts.
fn among_counts(lead: &str, more: &str) -> bool {
    static BEFORE: LazyLock<Regex> =
        LazyLock::new(|| re(r#"[A-Za-z_'"]\s*[=:]\s*['"]?\d[\d.,]*%?['"]?\s*[,;|/]?\s*$"#));
    static AFTER: LazyLock<Regex> =
        LazyLock::new(|| re(r#"^['"]?\s*[,;|/]?\s*['"]?[A-Za-z_][\w-]*['"]?\s*[=:]\s*['"]?\d"#));
    BEFORE.is_match(lead) || AFTER.is_match(more)
}

fn number(digits: &str) -> u32 {
    digits.replace(',', "").parse().unwrap_or(u32::MAX)
}
