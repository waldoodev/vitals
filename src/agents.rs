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
    if matches!(name.as_str(), "conhost" | "openconsole" | "csrss") {
        return true;
    }
    is_helper_line(&proc.cmd.to_ascii_lowercase().replace('\\', "/"))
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
