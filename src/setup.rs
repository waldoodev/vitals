//! `vitals setup`: tells the AI agents on this computer about vitals, in the
//! files they read their standing instructions from, so they let vitals
//! watch their long jobs instead of checking on them turn after turn.

use std::path::{Path, PathBuf};

const START: &str = "<!-- vitals: start -->";
const END: &str = "<!-- vitals: end -->";

/// What the agents are told. Short: they read it on every start.
pub const TEXT: &str = "## Long jobs: let Vitals watch them

`vitals` watches the programs you start. Use it instead of checking on a long job yourself: every check costs a turn.

- After you start a job in the background that may take more than a minute, also start `vitals wait <task id>` in the background (the id you were given for the job, or words from its command). Then go on with other work, or end your turn. Do not sleep and read the job's output to see how it is going.
- Where you cannot run things in the background, run `vitals wait <job> --timeout 10m` instead: it returns as soon as something happens, or after 10 minutes with how the job is doing.
- `vitals wait` returns when the job ends or goes wrong. Its first line says which, and why:
  - DONE: it finished fine, for sure.
  - CHECK: exit code 0, but its output had timeouts or errors. Look before you call it a success.
  - DIED: it failed; the last error is in the line.
  - STUCK, ASKING, TIMEOUT, LEFT, OVER: act now. Stop it with `vitals stop <task id> --yes` and fix the cause (a call with no timeout, a question that wants --yes, a server that does not answer).
- To see how a job is doing, run `vitals status <task id>`: one line, instead of reading its output.
- To give a job a time limit: `vitals limit <task id> 2h --stop`.";

/// The files the agents read, under a home folder.
pub fn files(home: &Path) -> Vec<(&'static str, PathBuf)> {
    vec![
        ("Claude Code", home.join(".claude").join("CLAUDE.md")),
        ("Codex", home.join(".codex").join("AGENTS.md")),
    ]
}

/// Puts the block in (or takes it out), keeping everything else in the
/// file as it was. Only agents that are installed (their folder is there)
/// get it. Says, per agent, what it did.
pub fn apply(home: &Path, undo: bool) -> Vec<String> {
    let mut said = Vec::new();
    for (agent, path) in files(home) {
        let Some(dir) = path.parent() else { continue };
        if !dir.is_dir() {
            continue;
        }
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let without = remove_block(&old);
        let new = if undo {
            without.clone()
        } else {
            let mut text = without.trim_end().to_string();
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&format!("{START}\n{TEXT}\n{END}\n"));
            text
        };
        if new == old {
            said.push(format!("{agent}: nothing to change ({})", path.display()));
            continue;
        }
        match std::fs::write(&path, &new) {
            Ok(()) if undo => said.push(format!("{agent}: taken out of {}", path.display())),
            Ok(()) => said.push(format!("{agent}: added to {}", path.display())),
            Err(e) => said.push(format!("{agent}: could not write {}: {e}", path.display())),
        }
    }
    said
}

/// The file without the vitals block.
fn remove_block(text: &str) -> String {
    let (Some(start), Some(end)) = (text.find(START), text.find(END)) else {
        return text.to_string();
    };
    if end < start {
        return text.to_string();
    }
    let before = text[..start].trim_end();
    let after = text[end + END.len()..].trim_start_matches(['\r', '\n']);
    match (before.is_empty(), after.is_empty()) {
        (true, _) => after.to_string(),
        (false, true) => format!("{before}\n"),
        (false, false) => format!("{before}\n\n{after}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_adds_once_and_undo_leaves_the_file_as_it_was() {
        let home = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        let file = home.path().join(".claude").join("CLAUDE.md");
        let mine = "# My rules\n\nAlways answer in Polish.\n";
        std::fs::write(&file, mine).unwrap();
        let said = apply(home.path(), false);
        assert!(said[0].starts_with("Claude Code: added"), "{said:?}");
        // Codex is not installed here: left alone.
        assert_eq!(said.len(), 1, "{said:?}");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(mine.trim_end()));
        assert!(text.contains("vitals wait <task id>"));
        // A second time changes nothing.
        let said = apply(home.path(), false);
        assert!(said[0].contains("nothing to change"), "{said:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        // Undo gives back exactly what was there.
        apply(home.path(), true);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), mine);
    }

    #[test]
    fn setup_makes_the_file_when_there_is_none() {
        let home = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(home.path().join(".codex")).unwrap();
        apply(home.path(), false);
        let file = home.path().join(".codex").join("AGENTS.md");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(START), "{text}");
        apply(home.path(), true);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
    }
}
