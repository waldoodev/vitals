//! Rank Claude Code commands using command words and launch times.
use crate::{claude::Command, util};
use std::collections::HashSet;

/// The command a detached program most likely came from, and its session.
pub(super) fn best_command<'a>(
    cmdline: &str,
    start: i64,
    commands: &[(&'a str, &'a Command)],
) -> Option<(&'a str, &'a Command)> {
    let wanted = words(cmdline);
    if wanted.is_empty() {
        return None;
    }
    let mut best: Option<(f32, &'a str, &'a Command)> = None;
    let mut ambiguous = false;
    for &(session, command) in commands {
        if start < command.at - 5 || start > command.at + 300 {
            continue;
        }
        let have: HashSet<String> = words(&command.command).into_iter().collect();
        let matched: Vec<&String> = wanted.iter().filter(|w| have.contains(*w)).collect();
        let strong = matched
            .iter()
            .any(|w| (w.contains('.') && w.chars().any(|c| c.is_alphabetic())) || w.len() >= 8);
        let score = matched.len() as f32 / wanted.len() as f32;
        if !strong || score < 0.5 {
            continue;
        }
        match best {
            Some((high, _, _)) if score < high => {}
            Some((high, owner, other)) if score == high => {
                ambiguous |= session != owner;
                // The same command once more: it is the one closest in time.
                if start.abs_diff(command.at) < start.abs_diff(other.at) {
                    best = Some((score, session, command));
                }
            }
            _ => {
                best = Some((score, session, command));
                ambiguous = false;
            }
        }
    }
    if ambiguous {
        return None;
    }
    best.map(|b| (b.1, b.2))
}

/// A shell must share at least half the command's distinctive words.
/// Close launch times add a small bonus to that score.
pub(super) fn fit(command: &str, at: i64, start: i64, inside: &str) -> f32 {
    let late = start - at;
    if !(-20..=120).contains(&late) {
        return 0.0;
    }
    let wanted = words(command);
    let have: HashSet<String> = words(inside).into_iter().collect();
    if wanted.is_empty() || have.is_empty() {
        return 0.0;
    }
    let matched = wanted.iter().filter(|w| have.contains(*w)).count() as f32 / wanted.len() as f32;
    if matched < 0.5 {
        return 0.0;
    }
    matched + 0.2 * (1.0 - late.abs() as f32 / 120.0)
}

/// The words of a command that say what it is: file names and arguments,
/// not the interpreter or its switches.
fn words(cmd: &str) -> Vec<String> {
    const COMMON: [&str; 24] = [
        "python",
        "python3",
        "py",
        "bash",
        "sh",
        "node",
        "cmd",
        "powershell",
        "pwsh",
        "uv",
        "run",
        "npx",
        "exec",
        "start",
        "utf8",
        "true",
        "false",
        "nohup",
        "setsid",
        "env",
        "cd",
        "echo",
        "and",
        "the",
    ];
    let mut out = Vec::new();
    for word in util::split_words(
        &cmd.replace("&&", " ")
            .replace(['|', ';', '(', ')', '<', '>'], " "),
    ) {
        let base = util::base_name(&word).to_lowercase();
        let base = base.strip_suffix(".exe").unwrap_or(&base).to_string();
        if base.len() < 3 || base.starts_with('-') || COMMON.contains(&base.as_str()) {
            continue;
        }
        if !out.contains(&base) {
            out.push(base);
        }
    }
    out
}

/// Whitespace squeezed, for comparing commands.
pub fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn command(text: &str, at: i64) -> Command {
        Command {
            id: "t".into(),
            command: text.into(),
            description: "Start q3".into(),
            at,
            background: false,
            answered: false,
            task: None,
        }
    }

    #[test]
    fn a_detached_job_is_traced_to_the_command_that_started_it() {
        let commands = [
            command(
                "cd /d/x && python scripts/jobs.py start q3 --mem-gb 3.2 -- bash D:/x/scripts/r11_rounds.sh q3.txt",
                1000,
            ),
            command("ls -la", 1001),
        ];
        let commands = commands.iter().map(|c| ("claude:1", c)).collect::<Vec<_>>();
        let found = best_command(
            r"D:\venv\Scripts\python.exe -X utf8 D:\data\tools\job_wrapper.py 3.2 -- bash D:/x/scripts/r11_rounds.sh q3.txt",
            1002,
            &commands,
        );
        assert_eq!(found.map(|(_, c)| c.at), Some(1000));
        // Too late to be that command's program.
        assert!(
            best_command(
                r"python job_wrapper.py 3.2 -- bash r11_rounds.sh q3.txt",
                5000,
                &commands
            )
            .is_none()
        );
        // Something else entirely.
        assert!(best_command("chrome.exe --type=renderer", 1002, &commands).is_none());
    }

    #[test]
    fn ambiguous_detached_jobs_do_not_pick_an_arbitrary_session() {
        let c = command("python analyze.py", 100);
        assert!(best_command(&c.command, 101, &[("one", &c), ("two", &c)]).is_none());
        assert!(best_command(&c.command, 101, &[("one", &c), ("one", &c)]).is_some());
    }

    #[test]
    fn of_the_same_command_run_again_the_closest_in_time_counts() {
        let runs = [100, 200, 290].map(|at| command("python analyze.py", at));
        let runs = runs.iter().map(|c| ("one", c)).collect::<Vec<_>>();
        for (start, at) in [(101, 100), (201, 200), (291, 290)] {
            let found = best_command("python analyze.py", start, &runs);
            assert_eq!(found.map(|(_, c)| c.at), Some(at));
        }
    }
}
