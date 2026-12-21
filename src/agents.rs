//! Telling AI agents apart from other programs, and an agent's own helpers
//! apart from the jobs it started.

use crate::procs::Proc;

/// An AI coding agent that runs as a program on this computer.
pub struct Spec {
    pub name: &'static str,
    /// Program names, without `.exe`.
    programs: &'static [&'static str],
    /// Words in the command line of an agent that runs inside node, python
    /// or bun.
    markers: &'static [&'static str],
}

pub const SPECS: &[Spec] = &[
    Spec {
        name: "claude-code",
        programs: &["claude"],
        markers: &["@anthropic-ai/claude-code", "claude-code/cli.js"],
    },
    Spec {
        name: "codex",
        programs: &["codex"],
        markers: &["@openai/codex", "codex-cli"],
    },
    Spec {
        name: "gemini",
        programs: &["gemini"],
        markers: &["@google/gemini-cli", "gemini-cli"],
    },
    Spec {
        // Google Antigravity's command line (the editor itself is not one).
        name: "antigravity",
        programs: &["agy"],
        markers: &[],
    },
    Spec {
        name: "cursor-agent",
        programs: &["cursor-agent"],
        markers: &["cursor-agent"],
    },
    Spec {
        name: "aider",
        programs: &["aider"],
        markers: &["-m aider", "aider/__main__", "\\aider\\", "/bin/aider"],
    },
    Spec {
        name: "opencode",
        programs: &["opencode"],
        markers: &["opencode-ai", "/opencode "],
    },
    Spec {
        name: "goose",
        programs: &["goose"],
        markers: &[],
    },
    Spec {
        name: "amp",
        programs: &["amp"],
        markers: &["@sourcegraph/amp"],
    },
    Spec {
        name: "qwen-code",
        programs: &["qwen"],
        markers: &["@qwen-code/qwen-code"],
    },
    Spec {
        name: "copilot",
        programs: &["copilot"],
        markers: &["@github/copilot"],
    },
    Spec {
        name: "kimi",
        programs: &["kimi"],
        markers: &["kimi-cli", "kimi_cli"],
    },
    Spec {
        name: "crush",
        programs: &["crush"],
        markers: &[],
    },
];

fn program(proc: &Proc) -> String {
    let name = proc.name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Which agent a program is, if it is one.
pub fn agent_of(proc: &Proc) -> Option<&'static str> {
    let name = program(proc);
    if name == "codex" && proc.cmd.contains("app-server proxy") {
        return None;
    }
    let cmd = proc.cmd.to_ascii_lowercase().replace('\\', "/");
    for spec in SPECS {
        if spec.programs.contains(&name.as_str()) {
            if is_helper_line(&cmd) {
                return None;
            }
            return Some(spec.name);
        }
        let runtime = matches!(
            name.as_str(),
            "node" | "bun" | "deno" | "python" | "python3" | "pythonw" | "uv" | "npx" | "pnpm"
        );
        if runtime && spec.markers.iter().any(|m| cmd.contains(m)) {
            return Some(spec.name);
        }
    }
    None
}

/// The agent's own machinery: its code search, its tool servers, the
/// console window Windows adds. Not jobs it was asked to run.
pub fn is_helper(proc: &Proc) -> bool {
    let name = program(proc);
    // Windows console hosts; Undone, whose hooks and file watcher an agent
    // starts as its own machinery (a watcher waits for changes for days).
    if matches!(
        name.as_str(),
        "conhost" | "openconsole" | "csrss" | "undone" | "codex-code-mode-host"
    ) {
        return true;
    }
    is_helper_line(&proc.cmd.to_ascii_lowercase().replace('\\', "/"))
}

/// The mark an AI agent leaves in the environment of every program it
/// starts. It stays with the program however it was started (`nohup ... &`,
/// `start`, `setsid`) and after the agent has quit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub agent: &'static str,
    pub thread: Option<String>,
    /// The agent's own process number, where the mark gives it.
    pub agent_pid: Option<u32>,
}

/// The mark in an environment, if an agent left one. An agent started by
/// another agent inherits the outer one's variables too, so the inner
/// agents are asked first and Claude Code last. Read on this computer
/// (December 2026): CODEX_THREAD_ID (Codex), ANTIGRAVITY_AGENT
/// (Antigravity), CLAUDECODE, AI_AGENT and CLAUDE_PID (Claude Code).
/// GEMINI_CLI (Gemini CLI) is from its docs.
pub fn mark_of<S: AsRef<std::ffi::OsStr>>(env: &[S]) -> Option<Mark> {
    let mut vars: Vec<(String, String)> = Vec::new();
    for item in env {
        let text = item.as_ref().to_string_lossy();
        if let Some((name, value)) = text.split_once('=') {
            let name = name.to_ascii_uppercase();
            let wanted = name.starts_with("CODEX_")
                || name.starts_with("ANTIGRAVITY_")
                || matches!(
                    name.as_str(),
                    "GEMINI_CLI" | "CLAUDECODE" | "CLAUDE_PID" | "AI_AGENT"
                );
            if wanted {
                vars.push((name, value.to_string()));
            }
        }
    }
    let get = |name: &str| {
        vars.iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    };
    let mark = |agent| {
        Some(Mark {
            agent,
            thread: None,
            agent_pid: None,
        })
    };
    if let Some(id) = get("CODEX_THREAD_ID").or_else(|| get("CODEX_SESSION_ID")) {
        return Some(Mark {
            agent: "codex",
            agent_pid: None,
            thread: crate::codex::valid_id(id).then(|| id.to_owned()),
        });
    }
    if get("ANTIGRAVITY_AGENT").is_some() || get("ANTIGRAVITY_CONVERSATION_ID").is_some() {
        return mark("antigravity");
    }
    if get("GEMINI_CLI").is_some() {
        return mark("gemini");
    }
    let named = get("AI_AGENT").map(|v| v.to_ascii_lowercase());
    if get("CLAUDECODE").is_some() || named.as_deref().is_some_and(|v| v.starts_with("claude")) {
        return Some(Mark {
            agent: "claude-code",
            thread: None,
            agent_pid: get("CLAUDE_PID").and_then(|p| p.parse().ok()),
        });
    }
    // Another agent that names itself: AI_AGENT=<name>_<version>...
    let name = named?;
    let first = name.split(['_', ' ', '/']).next().unwrap_or("");
    SPECS.iter().find(|s| s.name == first).map(|s| Mark {
        agent: s.name,
        thread: None,
        agent_pid: None,
    })
}

/// A program an agent starts its commands in to keep them in a sandbox
/// (Codex on Windows, Mac and Linux): the job is what runs inside it.
pub fn is_sandbox_runner(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.strip_suffix(".exe").unwrap_or(&n);
    n.starts_with("codex-command-runner")
        || n.starts_with("codex-linux-sandbox")
        || n == "sandbox-exec"
}

/// `cmd` in lower case, with forward slashes.
fn is_helper_line(cmd: &str) -> bool {
    cmd.contains("--ant-search-server")
        || cmd.contains("--ripgrep")
        || cmd.starts_with("rg ")
        || cmd.contains("mcp-server")
        || cmd.contains("server-mcp")
        || cmd.contains("@modelcontextprotocol")
        || cmd.contains("-mcp/")
        || cmd.contains("_mcp")
        || cmd.contains("mcp_")
        || cmd.contains(" mcp ")
        || cmd.ends_with(" mcp")
        || cmd.contains("/mcp/")
        || cmd.contains("language-server")
        || cmd.contains("typescript-language")
        || cmd.contains("--stdio")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::fake;

    #[test]
    fn each_agent_is_known_by_its_mark() {
        let codex_in_claude = [
            "PATH=x",
            "CLAUDECODE=1",
            "CLAUDE_PID=6392",
            "AI_AGENT=claude-code_2-1-349_agent",
            "CODEX_THREAD_ID=abc",
        ];
        assert_eq!(mark_of(&codex_in_claude).unwrap().agent, "codex");
        let claude = [
            "CLAUDECODE=1",
            "CLAUDE_PID=6392",
            "AI_AGENT=claude-code_2-1-349_agent",
        ];
        let mark = mark_of(&claude).unwrap();
        assert_eq!((mark.agent, mark.agent_pid), ("claude-code", Some(6392)));
        assert_eq!(
            mark_of(&["ANTIGRAVITY_AGENT=1", "ANTIGRAVITY_CONVERSATION_ID=b4"])
                .unwrap()
                .agent,
            "antigravity"
        );
        assert_eq!(mark_of(&["AI_AGENT=kimi_1.2"]).unwrap().agent, "kimi");
        assert_eq!(mark_of(&["PATH=x", "HOME=y", "AI_AGENT="]), None);
        assert_eq!(mark_of(&["AI_AGENT=someone-new"]), None);
    }

    #[test]
    fn agents_are_known_by_name_or_by_package() {
        let claude = fake(
            1,
            None,
            "claude.exe",
            "claude.exe --dangerously-skip-permissions",
            0,
        );
        assert_eq!(agent_of(&claude), Some("claude-code"));
        let gemini = fake(
            2,
            None,
            "node.exe",
            "node C:\\npm\\node_modules\\@google\\gemini-cli\\dist\\index.js",
            0,
        );
        assert_eq!(agent_of(&gemini), Some("gemini"));
        let gemini = fake(
            2,
            None,
            "node",
            "node /usr/lib/node_modules/@google/gemini-cli/dist/index.js",
            0,
        );
        assert_eq!(agent_of(&gemini), Some("gemini"));
        let python = fake(3, None, "python.exe", "python job.py", 0);
        assert_eq!(agent_of(&python), None);
    }

    #[test]
    fn an_agents_own_helpers_are_not_jobs() {
        let search = fake(4, Some(1), "claude.exe", "rg --ant-search-server", 0);
        assert_eq!(agent_of(&search), None);
        assert!(is_helper(&search));
        let mcp = fake(
            5,
            Some(1),
            "node.exe",
            "node C:\\npm\\premiere-pro-mcp\\dist\\index.js",
            0,
        );
        assert!(is_helper(&mcp));
        let job = fake(6, Some(1), "python.exe", "python -u train.py --epochs 3", 0);
        assert!(!is_helper(&job));
    }
}
