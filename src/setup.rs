//! `vitals setup`: gives the AI agents on this computer the Vitals skills, so
//! they let vitals watch their long jobs instead of checking on them turn
//! after turn. A skill costs an agent one line until it is needed.
//!
//! Claude Code reads skills from `~/.claude/skills`, Codex (and other agents
//! that follow the Agent Skills standard) from `~/.agents/skills`.

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The skills, as the repository's `skills/` folder holds them.
pub const SKILLS: [(&str, &str); 4] = [
    (
        "vitals-wait",
        include_str!("../skills/vitals-wait/SKILL.md"),
    ),
    (
        "vitals-check",
        include_str!("../skills/vitals-check/SKILL.md"),
    ),
    ("vitals-fix", include_str!("../skills/vitals-fix/SKILL.md")),
    (
        "vitals-install",
        include_str!("../skills/vitals-install/SKILL.md"),
    ),
];

/// The block an earlier version wrote into CLAUDE.md and AGENTS.md. Taken
/// out again: the skills do its work.
const START: &str = "<!-- vitals: start -->";
const END: &str = "<!-- vitals: end -->";

/// Where each installed agent reads its skills.
pub fn places(home: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    if home.join(".claude").is_dir() {
        out.push((
            "Claude Code".to_string(),
            home.join(".claude").join("skills"),
        ));
    }
    // One shared folder, read by all of these (their docs, December 2026).
    let shared: Vec<&str> = [
        (".codex", "Codex"),
        (".kimi-code", "Kimi Code"),
        (".kimi", "Kimi"),
        (".gemini", "Gemini and Antigravity"),
        (".cursor", "Cursor"),
        (".copilot", "Copilot"),
        (".config/opencode", "OpenCode"),
        (".config/goose", "Goose"),
    ]
    .into_iter()
    .filter(|(dir, _)| home.join(dir).is_dir())
    .map(|(_, name)| name)
    .collect();
    if !shared.is_empty() || home.join(".agents").is_dir() {
        let name = if shared.is_empty() {
            "Agents that read ~/.agents".to_string()
        } else {
            shared.join(", ")
        };
        out.push((name, home.join(".agents").join("skills")));
    }
    if home.join(".qwen").is_dir() {
        out.push(("Qwen Code".to_string(), home.join(".qwen").join("skills")));
    }
    out
}

/// Puts the skills in (or takes them out). Says, per agent, what it did.
pub fn apply(home: &Path, undo: bool) -> Vec<String> {
    let mut said = Vec::new();
    for (agent, dir) in places(home) {
        let mut changed = 0;
        let mut failed = None;
        for (name, text) in SKILLS {
            let folder = dir.join(name);
            let file = folder.join("SKILL.md");
            let old = std::fs::read_to_string(&file).ok();
            if undo {
                // Only a skill vitals wrote: its own name in its first lines.
                if old.as_deref().is_some_and(|o| is_ours(o, name)) {
                    let _ = std::fs::remove_file(&file);
                    let _ = std::fs::remove_dir(&folder);
                    changed += 1;
                }
                continue;
            }
            if old.as_deref() == Some(text) {
                continue;
            }
            match std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, text)) {
                Ok(()) => changed += 1,
                Err(e) => failed = Some(format!("{}: {e}", file.display())),
            }
        }
        let line = match (failed, undo, changed) {
            (Some(e), _, _) => format!("{agent}: could not write {e}"),
            (None, true, 0) => format!("{agent}: no Vitals skills to take out"),
            (None, true, n) => format!("{agent}: took out {n} skills from {}", dir.display()),
            (None, false, 0) => format!("{agent}: has the skills already ({})", dir.display()),
            (None, false, _) => {
                format!("{agent}: added the skills {} to {}", names(), dir.display())
            }
        };
        said.push(line);
    }
    // Claude Code also gets the hook that wakes it when a background job
    // goes bad.
    if home.join(".claude").is_dir() {
        let file = claude_settings(home);
        match set_hook(&file, &hook_command(), !undo) {
            Ok(true) if undo => said.push(format!("Claude Code: took the Vitals hook out of {}", file.display())),
            Ok(true) => said.push(format!(
                "Claude Code: added a hook to {}: after a command goes to the background, Vitals watches it and wakes Claude only if it hangs, asks, keeps timing out or runs over its limit",
                file.display()
            )),
            Ok(false) if undo => {}
            Ok(false) => said.push(format!("Claude Code: has the Vitals hook already ({})", file.display())),
            Err(e) => said.push(format!("Claude Code: {e}")),
        }
    }
    // The block of an earlier version, if there is one.
    for file in [
        home.join(".claude").join("CLAUDE.md"),
        home.join(".codex").join("AGENTS.md"),
    ] {
        if let Ok(old) = std::fs::read_to_string(&file) {
            let new = remove_block(&old);
            if new != old && std::fs::write(&file, &new).is_ok() {
                said.push(format!(
                    "Took the older Vitals note out of {}",
                    file.display()
                ));
            }
        }
    }
    said
}

/// Brings the skills that are there up to date, after an update of vitals.
/// It adds none, and leaves the hook and all other files alone.
pub fn refresh(home: &Path) -> Vec<String> {
    let mut said = Vec::new();
    for (agent, dir) in places(home) {
        let mut changed = Vec::new();
        for (name, text) in SKILLS {
            let file = dir.join(name).join("SKILL.md");
            let old = std::fs::read_to_string(&file).unwrap_or_default();
            if is_ours(&old, name) && old != text && std::fs::write(&file, text).is_ok() {
                changed.push(name);
            }
        }
        if !changed.is_empty() {
            said.push(format!(
                "{agent}: brought {} up to date in {}",
                changed.join(", "),
                dir.display()
            ));
        }
    }
    said
}

/// The task id of a command Claude Code sent to the background, from what a
/// PostToolUse hook is given: asked for with `run_in_background`, or moved
/// there because it took too long.
pub fn background_task(event: &Value) -> Option<String> {
    let tool = event["tool_name"].as_str().unwrap_or("");
    if tool != "Bash" && tool != "PowerShell" {
        return None;
    }
    let response = &event["tool_response"];
    for key in ["backgroundTaskId", "background_task_id", "shell_id"] {
        if let Some(id) = response[key].as_str().filter(|id| !id.is_empty()) {
            return Some(id.to_string());
        }
    }
    // "Command running in background with ID: b1x2" or "(ID: b1x2)", as
    // Claude Code's own words. A command can print the same words about
    // another session's task, from a log for example.
    let text = response
        .as_str()
        .or_else(|| response[0]["text"].as_str())
        .filter(|text| text.starts_with("Command "))?;
    let at = text
        .find("with ID: ")
        .map(|i| i + 9)
        .or_else(|| text.find("(ID: ").map(|i| i + 5))?;
    let id: String = text[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    (!id.is_empty()).then_some(id)
}

/// The optional hook shares the same read-only facts as a manual check.
/// Raw output, prompts and command text stay in the local dashboard.
pub fn wake_text(id: &str, job: &crate::monitor::Job) -> String {
    use crate::monitor::State;
    let facts = crate::ping::Facts::for_job(
        Some(id),
        job.main_pid,
        &job.pids,
        job.state,
        job.progress.as_ref(),
        crate::util::now(),
    );
    let hint = match job.state {
        State::Stuck => {
            "Check the schedule, latest checkpoint and activity before diagnosing a hang."
        }
        State::Asking => "Report that input may be needed. Leave the decision to the user.",
        State::Timeouts => "Check which operations timed out and whether results are missing.",
        State::Over => "Report the time limit and elapsed time.",
        State::Ghost => "Verify the original worker has exited. Do not start a duplicate.",
        State::Left => "Check whether the worker is still needed after its subagent finished.",
        _ => return facts.message(false),
    };
    format!("{} {hint}", facts.message(false))
}

/// Claude Code's settings file, where the hook goes.
fn claude_settings(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

/// The hook's command: this program, by its full path.
pub fn hook_command() -> String {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| "vitals".into());
    format!("\"{exe}\" hook claude-code")
}

/// The hook as it goes into the settings.
pub fn hook_entry(command: &str) -> Value {
    json!({
        "matcher": "Bash|PowerShell",
        "hooks": [{
            "type": "command",
            "command": command,
            "async": true,
            "asyncRewake": true,
            "timeout": 86400
        }]
    })
}

fn is_our_hook(handler: &Value) -> bool {
    handler["command"].as_str().is_some_and(|c| {
        c.to_ascii_lowercase().contains("vitals") && c.ends_with(" hook claude-code")
    })
}

/// Puts the hook into Claude Code's settings (on) or takes it out (off),
/// leaving everything else as it was. True when the file changed.
pub fn set_hook(file: &Path, command: &str, on: bool) -> Result<bool, String> {
    let shown = file.display();
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {shown}: {e}")),
    };
    let mut root: Map<String, Value> = if text.trim().is_empty() {
        Map::new()
    } else {
        match serde_json::from_str(&text) {
            Ok(Value::Object(object)) => object,
            _ => return Err(format!("{shown} is not valid JSON, so it was left alone")),
        }
    };
    // What of ours is there now.
    let mut ours = Vec::new();
    if let Some(groups) = root.get("hooks").and_then(|h| h["PostToolUse"].as_array()) {
        for group in groups {
            for handler in group["hooks"].as_array().into_iter().flatten() {
                if is_our_hook(handler) {
                    ours.push(handler["command"].as_str().unwrap_or("").to_string());
                }
            }
        }
    }
    if on && ours == [command] {
        return Ok(false);
    }
    if !on && ours.is_empty() {
        return Ok(false);
    }
    if !ours.is_empty()
        && let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut)
    {
        if let Some(groups) = hooks.get_mut("PostToolUse").and_then(Value::as_array_mut) {
            for group in groups.iter_mut() {
                if let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                    handlers.retain(|h| !is_our_hook(h));
                }
            }
            groups.retain(|g| g["hooks"].as_array().is_none_or(|h| !h.is_empty()));
            if groups.is_empty() {
                hooks.shift_remove("PostToolUse");
            }
        }
        if hooks.is_empty() {
            root.shift_remove("hooks");
        }
    }
    if on {
        let hooks = root.entry("hooks").or_insert_with(|| json!({}));
        let Some(hooks) = hooks.as_object_mut() else {
            return Err(format!(
                "\"hooks\" in {shown} is not an object, so it was left alone"
            ));
        };
        let groups = hooks.entry("PostToolUse").or_insert_with(|| json!([]));
        let Some(groups) = groups.as_array_mut() else {
            return Err(format!(
                "\"PostToolUse\" in {shown} is not a list, so it was left alone"
            ));
        };
        groups.push(hook_entry(command));
    }
    // A copy of the file as it was, the first time vitals changes it.
    let backup = file.with_extension("json.before-vitals");
    if !text.is_empty() && !backup.exists() {
        let _ = std::fs::write(&backup, &text);
    }
    let mut new = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    new.push('\n');
    let tmp = file.with_extension("json.vitals-tmp");
    std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))
        .and_then(|()| std::fs::write(&tmp, new))
        .and_then(|()| std::fs::rename(&tmp, file))
        .map_err(|e| format!("cannot write {shown}: {e}"))?;
    Ok(true)
}

/// The skills' names, for people.
pub fn names() -> String {
    SKILLS.map(|(name, _)| name).join(", ")
}

fn is_ours(text: &str, name: &str) -> bool {
    text.lines()
        .take(5)
        .any(|l| l.trim() == format!("name: {name}"))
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

    /// Every skill is a valid Agent Skill: the frontmatter on the first line,
    /// a name that is its folder's, a description an agent can go by.
    #[test]
    fn the_skills_are_well_formed() {
        for (name, text) in SKILLS {
            let text = text.replace("\r\n", "\n");
            assert!(text.starts_with("---\n"), "{name}");
            let front = text[4..].split("\n---\n").next().unwrap();
            assert!(front.contains(&format!("name: {name}\n")), "{name}");
            let description = front
                .lines()
                .find_map(|l| l.strip_prefix("description: "))
                .unwrap_or_else(|| panic!("{name} has no description"));
            assert!((100..1024).contains(&description.len()), "{name}");
            // A colon and a space would make the YAML line something else.
            assert!(!description.contains(": "), "{name}");
            assert!(name.len() <= 64 && name.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
        }
    }

    #[test]
    fn setup_adds_the_skills_once_and_undo_takes_only_them_out() {
        let home = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(home.path().join(".claude").join("skills").join("mine")).unwrap();
        let mine = home.path().join(".claude/skills/mine/SKILL.md");
        std::fs::write(&mine, "---\nname: mine\ndescription: x\n---\n").unwrap();
        let said = apply(home.path(), false);
        assert!(
            !said.iter().any(|s| s.starts_with("Codex")),
            "Codex is not installed here: {said:?}"
        );
        assert!(said[0].starts_with("Claude Code: added"), "{said:?}");
        let wait = home.path().join(".claude/skills/vitals-wait/SKILL.md");
        assert!(
            std::fs::read_to_string(&wait)
                .unwrap()
                .contains("vitals wait")
        );
        // A second time changes nothing.
        let said = apply(home.path(), false);
        assert!(said[0].contains("already"), "{said:?}");
        // Undo takes out the four, and leaves the user's own skill.
        let said = apply(home.path(), true);
        assert!(said[0].contains("took out 4"), "{said:?}");
        assert!(!wait.exists());
        assert!(mine.exists());
    }

    /// What an installer does after an update. Only skills that vitals wrote
    /// and that are still there change.
    #[test]
    fn refresh_updates_the_skills_that_are_there_and_adds_nothing() {
        let home = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        assert!(refresh(home.path()).is_empty());
        assert!(!home.path().join(".claude/skills").exists());
        let skill = |name: &str| home.path().join(format!(".claude/skills/{name}/SKILL.md"));
        for name in ["vitals-wait", "vitals-fix"] {
            std::fs::create_dir_all(skill(name).parent().unwrap()).unwrap();
        }
        let old = "---\nname: vitals-wait\ndescription: from an older version\n---\n";
        std::fs::write(skill("vitals-wait"), old).unwrap();
        // Somebody's own skill that only has the same folder name.
        let own = "---\nname: my-fix\ndescription: mine\n---\n";
        std::fs::write(skill("vitals-fix"), own).unwrap();
        let said = refresh(home.path());
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("vitals-wait up to date"), "{said:?}");
        let now = |name: &str| std::fs::read_to_string(skill(name)).unwrap();
        assert_eq!(now("vitals-wait"), SKILLS[0].1);
        assert_eq!(now("vitals-fix"), own);
        assert!(!skill("vitals-check").exists());
        assert!(!home.path().join(".claude/settings.json").exists());
        assert!(refresh(home.path()).is_empty());
    }

    #[test]
    fn codex_gets_them_in_the_agents_folder_and_the_old_note_goes() {
        let home = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(home.path().join(".codex")).unwrap();
        let agents = home.path().join(".codex").join("AGENTS.md");
        std::fs::write(
            &agents,
            format!("# Mine\n\nKeep this.\n\n{START}\nold text\n{END}\n"),
        )
        .unwrap();
        let said = apply(home.path(), false);
        assert!(
            said.iter().any(|s| s.starts_with("Codex: added")),
            "{said:?}"
        );
        assert!(
            home.path()
                .join(".agents/skills/vitals-fix/SKILL.md")
                .exists()
        );
        assert_eq!(
            std::fs::read_to_string(&agents).unwrap(),
            "# Mine\n\nKeep this.\n"
        );
    }

    #[test]
    fn the_shared_folder_names_every_agent_that_reads_it() {
        let home = tempfile::tempdir().expect("temp dir");
        for dir in [".codex", ".kimi-code", ".gemini", ".qwen"] {
            std::fs::create_dir_all(home.path().join(dir)).unwrap();
        }
        let said = apply(home.path(), false);
        assert!(
            said.iter()
                .any(|s| s.starts_with("Codex, Kimi Code, Gemini and Antigravity: added")),
            "{said:?}"
        );
        assert!(
            said.iter().any(|s| s.starts_with("Qwen Code: added")),
            "{said:?}"
        );
        assert!(
            home.path()
                .join(".qwen/skills/vitals-wait/SKILL.md")
                .exists()
        );
        // One copy in the shared folder, not one per agent.
        assert_eq!(said.len(), 2, "{said:?}");
    }

    /// The hook goes next to the user's own settings and hooks (Undone's
    /// here), once, and comes out leaving the file as it was.
    #[test]
    fn the_hook_keeps_everything_else_in_the_settings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("settings.json");
        let mine = r#"{
  "model": "opus",
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit",
        "hooks": [
          {
            "type": "command",
            "command": "undone hook claude-code"
          }
        ]
      }
    ]
  },
  "theme": "dark"
}
"#;
        std::fs::write(&file, mine).unwrap();
        let command = "\"C:/x/vitals.exe\" hook claude-code";
        assert_eq!(set_hook(&file, command, true), Ok(true));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("undone hook claude-code"), "{text}");
        assert!(text.contains("\"asyncRewake\": true"), "{text}");
        // The order of the settings stays.
        assert!(text.find("\"model\"") < text.find("\"theme\""), "{text}");
        // Once is enough.
        assert_eq!(set_hook(&file, command, true), Ok(false));
        // Out again: the file as it was.
        assert_eq!(set_hook(&file, command, false), Ok(true));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), mine);
        assert_eq!(set_hook(&file, command, false), Ok(false));
        // A broken file is left alone.
        std::fs::write(&file, "{ not json").unwrap();
        assert!(set_hook(&file, command, true).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
    }

    #[test]
    fn the_hook_knows_a_command_that_went_to_the_background() {
        let asked = json!({
            "tool_name": "Bash",
            "tool_input": {"command": "python sync.py", "run_in_background": true},
            "tool_response": {"stdout": "", "backgroundTaskId": "bz2b9br58"}
        });
        assert_eq!(background_task(&asked).as_deref(), Some("bz2b9br58"));
        let moved = json!({
            "tool_name": "PowerShell",
            "tool_response": "Command was moved to the background (ID: bxf7h02ui) so that a message can reach you"
        });
        assert_eq!(background_task(&moved).as_deref(), Some("bxf7h02ui"));
        let foreground = json!({
            "tool_name": "Bash",
            "tool_response": {"stdout": "ok", "stderr": ""}
        });
        assert_eq!(background_task(&foreground), None);
        // Seen on 2026-12-22: a search through another session's log woke
        // this session for a job that was not its own.
        let quoted = "Command running in background with ID: bwpfl27c3";
        for printed in [
            json!({"stdout": quoted, "stderr": ""}),
            json!(format!("=== log\n{quoted}")),
        ] {
            let search = json!({"tool_name": "Bash", "tool_response": printed});
            assert_eq!(background_task(&search), None);
        }
        let text =
            json!({"tool_name": "Bash", "tool_response": [{"type": "text", "text": quoted}]});
        assert_eq!(background_task(&text).as_deref(), Some("bwpfl27c3"));
        let edit = json!({"tool_name": "Edit", "tool_response": "with ID: x1"});
        assert_eq!(background_task(&edit), None);
    }
}
