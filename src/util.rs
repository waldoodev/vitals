//! Small helpers: time, sizes and short forms of long commands.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970.
pub fn now() -> i64 {
    unix_of(SystemTime::now())
}

/// Milliseconds since 1970.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn unix_of(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// "2026-12-18T17:31:12.814Z" as seconds since 1970.
pub fn parse_time(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.timestamp())
}

/// How long, the way a person says it: "45s", "52m 36s", "13h 02m", "2d 04h".
pub fn dur(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else if s < 86_400 {
        format!("{}h {:02}m", s / 3600, s % 3600 / 60)
    } else {
        format!("{}d {:02}h", s / 86_400, s % 86_400 / 3600)
    }
}

/// The short form, for narrow columns: "45s", "52m", "13h", "2d".
pub fn short_dur(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        let h = s / 3600;
        let m = s % 3600 / 60;
        if h < 10 {
            format!("{h}h{m:02}")
        } else {
            format!("{h}h")
        }
    } else {
        format!("{}d", s / 86_400)
    }
}

/// The time of day, on this computer's clock: "18:31".
pub fn clock(secs: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(secs, 0) {
        chrono::LocalResult::Single(t) => t.format("%H:%M").to_string(),
        _ => "--:--".into(),
    }
}

/// The time of day with seconds: "18:31:12".
pub fn clock_secs(secs: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(secs, 0) {
        chrono::LocalResult::Single(t) => t.format("%H:%M:%S").to_string(),
        _ => "--:--:--".into(),
    }
}

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// Cuts text to `width` characters, ending in "..." when it was longer.
pub fn fit(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width <= 3 {
        return text.chars().take(width).collect();
    }
    let mut out: String = text.chars().take(width - 3).collect();
    out.push_str("...");
    out
}

/// A number that stands for a long text. Only good for this run.
pub fn hash(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The last part of a path, whichever way its slashes lean.
pub fn base_name(path: &str) -> &str {
    let trimmed = path.trim_matches(|c| c == '"' || c == '\'');
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

/// Programs that only start other programs: a job is named after what
/// they run, not after them.
pub fn is_shell(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.strip_suffix(".exe").unwrap_or(&n);
    matches!(
        n,
        "bash"
            | "sh"
            | "zsh"
            | "fish"
            | "dash"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "conhost"
            | "env"
            | "timeout"
            | "nohup"
            | "setsid"
            | "time"
            | "winpty"
            | "start"
    )
}

/// What a shell line runs: `powershell -NoProfile -Command "x"`, `bash -lc 'x'`
/// and `cmd /c x` give `x`. Codex and Antigravity put a step that sets the
/// output to UTF-8 before each command; that step is left out, and so is
/// PowerShell's `&` in front of a program. None when it is no such line.
pub fn inner_command(cmd: &str) -> Option<String> {
    let mut text = cmd.trim().to_string();
    let mut found = false;
    for _ in 0..3 {
        let Some(body) = shell_body(&text) else { break };
        let body = match body.find("catch {}") {
            Some(end) if body.starts_with("try {") && body.contains("OutputEncoding") => {
                body[end + "catch {}".len()..].trim_start_matches([';', ' ', '\r', '\n'])
            }
            _ => body.as_str(),
        };
        let body = body.strip_prefix("& ").unwrap_or(body).trim();
        if body.is_empty() {
            break;
        }
        text = body.to_string();
        found = true;
    }
    found.then_some(text)
}

/// The text after a shell's run-this flag, read from the raw line so quotes
/// inside it stay as they were: `"C:\Program Files\Git\bin\bash.exe" -c 'x'`.
fn shell_body(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let mut i = 0;
    let mut first = true;
    let mut powershell = false;
    let mut previous = String::new();
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        if i < b.len() && b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            i = (i + 1).min(b.len());
        } else {
            while i < b.len() && !b[i].is_ascii_whitespace() {
                i += 1;
            }
        }
        let word = text[start..i].trim_matches('"').to_ascii_lowercase();
        if first {
            let name = base_name(&word);
            if !is_shell(name) {
                return None;
            }
            powershell = name.starts_with("powershell") || name.starts_with("pwsh");
            first = false;
            continue;
        }
        if powershell && matches!(word.as_str(), "-encodedcommand" | "-enc" | "-ec" | "-e") {
            return decode_command(text[i..].split_whitespace().next()?);
        }
        if matches!(
            word.as_str(),
            "-c" | "-lc" | "-ic" | "/c" | "-command" | "-cmd"
        ) {
            return Some(unquote(text[i..].trim()));
        }
        // Options before the flag, and the values of the few that take one.
        let value = matches!(
            previous.as_str(),
            "-executionpolicy" | "-ep" | "-windowstyle" | "-outputformat" | "-inputformat"
        );
        if !(word.starts_with('-') || word.starts_with('/') || value) {
            return None;
        }
        previous = word;
    }
    None
}

/// What PowerShell's `-EncodedCommand` runs: base64 of UTF-16 text.
fn decode_command(text: &str) -> Option<String> {
    let (mut bits, mut have) = (0u32, 0);
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.trim_matches('"').trim_end_matches('=').bytes() {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(six);
        have += 6;
        if have >= 8 {
            have -= 8;
            bytes.push((bits >> have) as u8);
            bits &= (1 << have) - 1;
        }
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|b| u16::from_le_bytes(*b)).collect();
    String::from_utf16(&units)
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// The single commands of a shell line: `a && b; c | d` gives `a`, `b` and
/// `c`. What a pipe feeds is left out, and quotes hold together.
pub fn statements(cmd: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut piped) = (0, false);
    let mut quote: Option<char> = None;
    let mut before = ' ';
    let mut chars = cmd.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|n| n.1);
        let last = std::mem::replace(&mut before, c);
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            // `2>&1` and `&>` redirect.
            '&' if last == '>' || next == Some('>') => {}
            ';' | '\n' | '&' | '|' => {
                if !piped {
                    out.push(cmd[start..i].trim());
                }
                piped = c == '|' && next != Some('|');
                if next == Some(c) || (piped && next == Some('&')) {
                    chars.next();
                }
                start = chars.peek().map_or(cmd.len(), |n| n.0);
            }
            _ => {}
        }
    }
    if !piped {
        out.push(cmd[start..].trim());
    }
    out.retain(|s| !s.is_empty());
    out
}

/// Whether a shell line may leave a program running when it ends: `run &`.
pub fn leaves_a_program(cmd: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    static QUOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""[^"]*"|'[^']*'"#).expect("valid"));
    // Not `a && b` or `2>&1`, and not PowerShell's `& "C:\a b\run.exe"`.
    static ALONE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)[^&>|;{(\s][ \t]*&(?:[^&>]|$)",
            r"|\b(?:nohup|setsid|start-process)\b"
        ))
        .expect("valid")
    });
    ALONE.is_match(&QUOTED.replace_all(cmd, "_"))
}

/// The program a single command runs: `X=1 timeout 60 "C:\a b\run.exe" -v`
/// gives `run`.
pub fn program_of(statement: &str) -> Option<String> {
    let mut wrapped = false;
    for word in split_words(statement) {
        let name = base_name(&word).to_ascii_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        let setting = word
            .split_once('=')
            .is_some_and(|(k, _)| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        let option = wrapped && word.starts_with(|c: char| c == '-' || c.is_ascii_digit());
        if setting || option {
            continue;
        }
        if matches!(
            name,
            "timeout" | "time" | "nohup" | "env" | "exec" | "command"
        ) {
            wrapped = true;
            continue;
        }
        return Some(name.to_owned());
    }
    None
}

/// One layer of quotes taken off: `"a \"b\""` gives `a "b"`, `'a b'` gives `a b`.
fn unquote(text: &str) -> String {
    let t = text.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return t[1..t.len() - 1].replace("\\\"", "\"").trim().to_string();
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].trim().to_string();
    }
    t.to_string()
}

/// A long command line made readable: the last step of a chain, with every
/// path cut to its file name. `cd /d/x && /d/venv/python.exe -u a/b/run.py q3`
/// becomes `python -u run.py q3`.
pub fn short_command(cmd: &str) -> String {
    let last = cmd
        .split("&&")
        .flat_map(|part| part.split(';'))
        .map(str::trim)
        .filter(|part| !part.is_empty() && !part.starts_with("cd ") && !part.starts_with("export "))
        .last()
        .unwrap_or(cmd.trim());
    let mut words = Vec::new();
    for (i, word) in split_words(last).into_iter().enumerate() {
        let shown = if word.contains('/') || word.contains('\\') {
            base_name(&word).to_string()
        } else {
            word
        };
        let shown = if i == 0 {
            shown
                .strip_suffix(".exe")
                .or_else(|| shown.strip_suffix(".EXE"))
                .unwrap_or(&shown)
                .to_string()
        } else {
            shown
        };
        words.push(shown);
    }
    let out = words.join(" ");
    if out.is_empty() {
        cmd.trim().to_string()
    } else {
        out
    }
}

/// Splits a command into words, keeping quoted parts together and dropping
/// the quotes.
pub fn split_words(cmd: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    for c in cmd.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            None => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// Text with the colour codes and cursor moves of a terminal taken out.
pub fn strip_ansi(text: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[@-Z\\-_]")
            .expect("valid")
    });
    if !text.contains('\x1b') {
        return text.to_string();
    }
    ANSI.replace_all(text, "").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_a_person_says_them() {
        assert_eq!(dur(45), "45s");
        assert_eq!(dur(52 * 60 + 36), "52m 36s");
        assert_eq!(dur(13 * 3600 + 2 * 60), "13h 02m");
        assert_eq!(dur(2 * 86_400 + 4 * 3600), "2d 04h");
        assert_eq!(short_dur(13 * 3600 + 2 * 60), "13h");
        assert_eq!(short_dur(3 * 3600 + 7 * 60), "3h07");
    }

    #[test]
    fn long_commands_are_made_short() {
        assert_eq!(
            short_command(
                "cd /d/research && /d/data/.venv/Scripts/python.exe -u scripts/a/watch_queue.py q3 600"
            ),
            "python -u watch_queue.py q3 600"
        );
        assert_eq!(short_command("npm test"), "npm test");
        assert_eq!(
            short_command("\"C:\\Program Files\\Git\\usr\\bin\\bash.exe\" D:/x/r11_round.sh hs1"),
            "bash r11_round.sh hs1"
        );
    }

    #[test]
    fn colour_codes_are_taken_out() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m done"), "red done");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn text_is_cut_with_dots() {
        assert_eq!(fit("abcdef", 6), "abcdef");
        assert_eq!(fit("abcdefg", 6), "abc...");
    }

    #[test]
    fn an_encoded_powershell_line_can_be_read() {
        let line = "powershell.exe -NoProfile -EncodedCommand cAB5AHQAaABvAG4AIABqAG8AYgAuAHAAeQAgAC0ALQBuAGEAbQBlACAAIgBhACAAYgAiAA==";
        assert_eq!(
            inner_command(line).as_deref(),
            Some("python job.py --name \"a b\"")
        );
        assert_eq!(inner_command("powershell -enc not*base64").as_deref(), None);
        // For bash, -e means something else.
        assert_eq!(inner_command("bash -e build.sh"), None);
    }

    #[test]
    fn a_shell_line_is_taken_apart_into_commands() {
        let s = |cmd| statements(cmd);
        assert_eq!(s("a && b; c | d || e"), ["a", "b", "c", "e"]);
        assert_eq!(s("make 2>&1 | tee x.log &> y"), ["make 2>&1"]);
        assert_eq!(s("make |& tail -5; ls"), ["make", "ls"]);
        assert_eq!(
            s("echo 'a; b' && c \"d && e\""),
            ["echo 'a; b'", "c \"d && e\""]
        );
        assert_eq!(s("a &\nb"), ["a", "b"]);
        assert_eq!(s(" ; "), [""; 0]);
        let p = |cmd| program_of(cmd);
        assert_eq!(
            p(r#""C:\Program Files\x\Run.exe" -v"#).as_deref(),
            Some("run")
        );
        assert_eq!(
            p("A=1 timeout -k 5 60 /usr/bin/make all").as_deref(),
            Some("make")
        );
        assert_eq!(p("./train.sh lr=0.1").as_deref(), Some("train.sh"));
        assert_eq!(p("A=1"), None);
    }

    #[test]
    fn a_command_that_leaves_something_running_is_told_from_others() {
        for cmd in [
            "python job.py &",
            "cd /d/x && python -u job.py > job.log 2>&1 &",
            "(python job.py & )",
            "nohup ./sync.sh",
            "Start-Process python job.py",
        ] {
            assert!(leaves_a_program(cmd), "{cmd}");
        }
        for cmd in [
            "cd /d/x && python job.py",
            "make > make.log 2>&1",
            "make &> make.log",
            "make |& tail -5",
            "curl \"http://localhost/?a=1&b=2\"",
            "& \"C:\\a b\\run.exe\" job",
            "cd x; & 'C:\\a b\\run.exe' job",
        ] {
            assert!(!leaves_a_program(cmd), "{cmd}");
        }
    }

    #[test]
    fn a_shell_line_gives_what_it_runs() {
        // The line Codex's sandbox runs on Windows, as read on this computer.
        let codex = "C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe -NoProfile -Command \"try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\nbash ./slow-sync.sh\"";
        assert_eq!(inner_command(codex).as_deref(), Some("bash ./slow-sync.sh"));
        let nested = "powershell.exe -NoProfile -Command \"try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\nbash -c 'sleep 70; echo hi'\"";
        assert_eq!(inner_command(nested).as_deref(), Some("sleep 70; echo hi"));
        assert_eq!(
            inner_command("/bin/zsh -lc 'npm test'").as_deref(),
            Some("npm test")
        );
        assert_eq!(
            inner_command("cmd.exe /c build.bat").as_deref(),
            Some("build.bat")
        );
        assert_eq!(inner_command("python run.py"), None);
        assert_eq!(inner_command("bash ./x.sh"), None);
        assert_eq!(inner_command("bash ./x.sh -c y"), None);
        // Antigravity's line, as read on this computer.
        let agy = "C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe -Command \"try { $OutputEncoding = [System.Text.UTF8Encoding]::new($false); [Console]::OutputEncoding = $OutputEncoding } catch {}; & \\\"C:\\Program Files\\Git\\bin\\bash.exe\\\" ./slow-sync.sh\"";
        let inner = inner_command(agy).unwrap();
        assert_eq!(
            inner,
            "\"C:\\Program Files\\Git\\bin\\bash.exe\" ./slow-sync.sh"
        );
        assert_eq!(short_command(&inner), "bash slow-sync.sh");
        let with_options =
            "powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"npm test\"";
        assert_eq!(inner_command(with_options).as_deref(), Some("npm test"));
        let quoted_shell = "\"C:\\Program Files\\Git\\bin\\bash.exe\" -lc 'make all'";
        assert_eq!(inner_command(quoted_shell).as_deref(), Some("make all"));
    }
}
