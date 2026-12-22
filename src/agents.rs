//! Telling AI agents apart from other programs, and an agent's own helpers
//! apart from the jobs it started.

use crate::{claude, procs::Proc, util};
use regex::Regex;
use std::sync::LazyLock;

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
            let words = util::split_words(&cmd);
            return (!searches(&words) && !serves(&words)).then_some(spec.name);
        }
        let runtime = matches!(
            name.as_str(),
            "node" | "bun" | "deno" | "python" | "python3" | "pythonw" | "uv" | "npx" | "pnpm"
        );
        if runtime && spec.markers.iter().any(|m| cmd.contains(m)) {
            let words = util::split_words(&cmd);
            return (!serves(words.get(1..)?)).then_some(spec.name);
        }
    }
    None
}

/// A part of an agent that waits in the background and has no window:
/// Codex's app server and its updater. Commands may run under it.
pub fn is_server(proc: &Proc) -> bool {
    program(proc) == "codex" && proc.cmd.split_whitespace().any(|w| w == "app-server")
}

/// Whether a program is part of an agent, or one of its tool servers. Those
/// are not jobs it was asked to run. `under` is the agent the program runs
/// under, if that is still there: its process number and name.
pub fn is_helper(proc: &Proc, under: Option<(u32, &str)>) -> bool {
    if is_machinery(proc) {
        return true;
    }
    let (pid, agent) = under.unzip();
    let mark = proc.mark.as_ref();
    // Codex puts its conversation into the commands it runs and not into its
    // tool servers. An agent inside Codex hands it on to its own.
    if agent.is_none_or(|a| a == "codex") && mark.is_some_and(|m| m.thread.is_some()) {
        return false;
    }
    // Claude Code runs every command in a shell, with its process number in
    // the mark. What it starts without either is its own.
    let own = agent == Some("claude-code")
        && proc.parent == pid
        && !runs_commands(proc)
        && mark.is_none_or(|m| m.agent_pid != pid);
    own || is_tool_server(proc)
}

/// The shell an agent runs its commands in, or the sandbox around it.
fn runs_commands(proc: &Proc) -> bool {
    util::is_shell(&proc.name) || claude::is_wrapper(&proc.cmd) || is_sandbox_runner(&proc.name)
}

/// What every agent starts for itself: its code search, the console window
/// Windows adds.
pub fn is_machinery(proc: &Proc) -> bool {
    let name = program(proc);
    // Windows console hosts; Undone, whose hooks and file watcher an agent
    // starts as its own machinery (a watcher waits for changes for days).
    if matches!(
        name.as_str(),
        "conhost" | "openconsole" | "csrss" | "undone" | "codex-code-mode-host"
    ) {
        return true;
    }
    // Claude Code keeps a PowerShell ready that only checks the grammar of
    // the next command.
    if matches!(name.as_str(), "powershell" | "pwsh")
        && util::inner_command(&proc.cmd)
            .is_some_and(|script| script.contains("Language.Parser]::ParseInput"))
    {
        return true;
    }
    searches(&util::split_words(&proc.cmd))
}

/// The names tool servers and language servers go by.
static SERVER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:^|[^a-z0-9])mcp(?:[^a-z0-9]|$)|mcp-?server|modelcontextprotocol",
        r"|language-?server|langserver|^(?:rust-analyzer|gopls|clangd|pylsp)$",
    ))
    .expect("valid")
});

/// A server that gives an agent tools or knows a programming language. It
/// waits for the agent all day. Only what the line starts counts: a command
/// may well be about such a server, like `pytest tests/test_mcp.py`.
fn is_tool_server(proc: &Proc) -> bool {
    if claude::is_wrapper(&proc.cmd) || is_sandbox_runner(&proc.name) {
        return false;
    }
    let commands = util::inner_command(&proc.cmd);
    let line = match &commands {
        Some(commands) => util::statements(commands).pop().unwrap_or_default(),
        // npm calls its process `npm exec files-mcp`, all in one word.
        None if proc.cmd.starts_with("\"npm ") => proc.cmd.trim_matches('"'),
        None => &proc.cmd,
    };
    // `cmd /c` has a ^ before some characters.
    let words = util::split_words(&line.replace('^', "").to_ascii_lowercase());
    let has = |option: &str| words.iter().any(|w| w == option);
    let mut plain = words
        .iter()
        .map(String::as_str)
        .filter(|w| !w.starts_with('-'));
    let program = util::base_name(plain.next().unwrap_or_default());
    let program = [".exe", ".cmd"]
        .iter()
        .find_map(|end| program.strip_suffix(end))
        .unwrap_or(program);
    if SERVER.is_match(program) {
        return true;
    }
    let mut started = plain.next();
    match (program, started) {
        ("npx" | "bunx" | "uvx" | "pnpx", _) => {}
        ("npm" | "pnpm" | "yarn" | "bun", Some("exec" | "x" | "dlx")) => started = plain.next(),
        // Agents start the rest without a shell. In one it is a command.
        _ if commands.is_some() => return false,
        _ if has("--stdio") || matches!(started, Some("mcp" | "mcp-server")) => return true,
        ("docker" | "podman", Some("run")) => {
            return has("-i") && plain.any(|w| SERVER.is_match(w));
        }
        ("uv" | "deno" | "pipx", Some("run")) => started = plain.next(),
        ("node" | "bun" | "deno" | "uv" | "java" | "dotnet", _) => {}
        _ if program.starts_with("python") => {}
        _ => return false,
    }
    started.is_some_and(|s| SERVER.is_match(s))
        || matches!(plain.next(), Some("mcp" | "mcp-server"))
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

/// An agent's code search: `rg`, or the agent's own program doing its work.
fn searches(words: &[String]) -> bool {
    let option = |w: &String| w == "--ripgrep" || w == "--ant-search-server";
    words.first().is_some_and(|w| w == "rg") || words.get(1).is_some_and(option)
}

/// An agent's program that only serves another one: `claude mcp serve`,
/// `codex mcp-server`, Copilot's language server. Not `claude -p "fix the
/// mcp server"`.
fn serves(words: &[String]) -> bool {
    let mut plain = words.iter().filter(|w| !w.starts_with('-'));
    plain.next().is_some_and(|w| w.contains("language-server"))
        || plain.next().is_some_and(|w| w == "mcp")
        || words.iter().any(|w| w == "mcp-server")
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
    fn an_agent_that_works_on_a_tool_server_is_still_an_agent() {
        let claude = |cmd: &str| agent_of(&fake(1, None, "claude.exe", cmd, 0));
        for cmd in [
            "claude --mcp-config C:\\me\\mcp\\servers.json",
            "claude -p \"fix the mcp server\"",
        ] {
            assert_eq!(claude(cmd), Some("claude-code"), "{cmd}");
        }
        assert_eq!(claude("claude mcp serve"), None);
        assert_eq!(claude("claude.exe --ripgrep --files"), None);
        let node = |line: &str| agent_of(&fake(2, None, "node", &format!("node {line}"), 0));
        // An editor talks to this one, and it runs commands.
        let editors = "/npm/@github/copilot/index.js --acp --stdio";
        assert_eq!(node(editors), Some("copilot"));
        // This one only completes code.
        let server = "/npm/@github/copilot-language-server/dist/main.js --stdio";
        assert_eq!(node(server), None);
        assert_eq!(node("/npm/@openai/codex/bin/codex.js mcp-server"), None);
    }

    #[test]
    fn tool_servers_are_told_from_commands_about_them() {
        // An agent without a mark of its own.
        let agent = Some((1, "opencode"));
        let server = |cmd: &str| is_helper(&fake(5, Some(1), "", cmd, 0), agent);
        for cmd in [
            "\"C:\\Program Files\\nodejs\\node.exe\" C:\\npm\\files-mcp\\dist\\index.js",
            "npx -y @modelcontextprotocol/server-files C:/x",
            "\"npm exec @browser/mcp@latest\"",
            "uvx mcp-server-git",
            "uv --directory C:/work/weather-mcp run server.py",
            "python3.12 -m mcp_server_git",
            "docker run -i --rm mcp/fetch",
            "files mcp",
            "typescript-language-server --stdio",
            "node /npm/eslint/server.js --stdio",
            "gopls",
            "cmd /c npx -y files-mcp",
            "cmd.exe /d /s /c \"npx.cmd ^\"-y^\" ^\"@browser/mcp@latest^\"\"",
            "cmd.exe /d /s /c \"C:\\npm\\files-mcp.cmd ^\"C:/x^\"\"",
            "bash -c \". ~/.nvm/nvm.sh && npx files@latest mcp\"",
        ] {
            assert!(server(cmd), "{cmd}");
        }
        for cmd in [
            "python -m pytest tests/test_mcp.py",
            "node /npm/vitest/vitest.mjs run tests/mcp.test.ts",
            "cargo test mcp",
            "docker build -t my-mcp .",
            "\"npm run build:mcp\"",
            "bash -lc 'python build_mcp.py'",
            "bash -lc 'cd ~/work/my-mcp && npm run build'",
            "zsh -lc 'npx vitest run tests/mcp.test.ts'",
            "powershell.exe -NoProfile -Command \"python build_mcp.py\"",
        ] {
            assert!(!server(cmd), "{cmd}");
        }
    }

    /// Where the agent itself shows what it was asked to run, names do not
    /// matter.
    #[test]
    fn claude_code_and_codex_show_which_programs_are_commands() {
        let proc = |name: &str, cmd: &str| {
            let mut proc = fake(5, Some(1), name, cmd, 0);
            proc.parent = Some(1);
            proc
        };
        let (claude, codex) = (Some((1, "claude-code")), Some((1, "codex")));
        // Nothing in this line says that it is a tool server.
        let mut weather = proc("uv.exe", "uv --directory C:/work/weather run weather.py");
        assert!(is_helper(&weather, claude));
        assert!(!is_helper(&weather, Some((1, "opencode"))));
        // A command that outlived its shell.
        weather.parent = Some(4);
        assert!(!is_helper(&weather, claude));
        let shell = proc("bash.exe", "bash.exe -c \"python tidy_up.py\"");
        assert!(!is_helper(&shell, claude));
        // On Linux and Mac a shell becomes the one program it runs.
        let mut build = proc("python3", "python3 build_mcp.py");
        assert!(is_helper(&build, codex));
        let mark = |agent, thread: Option<&str>, agent_pid| {
            let thread = thread.map(str::to_owned);
            Some(Mark {
                agent,
                thread,
                agent_pid,
            })
        };
        build.mark = mark("codex", Some("0199"), None);
        assert!(!is_helper(&build, codex));
        assert!(!is_helper(&build, None));
        // An agent inside another one hands the outer one's mark on.
        assert!(is_helper(&build, claude));
        weather.parent = Some(1);
        weather.mark = mark("claude-code", None, Some(9));
        assert!(is_helper(&weather, claude));
        weather.mark = mark("claude-code", None, Some(1));
        assert!(!is_helper(&weather, claude));
    }

    #[test]
    fn an_agents_own_helpers_are_not_jobs() {
        let search = fake(4, Some(1), "claude.exe", "rg --ant-search-server", 0);
        assert_eq!(agent_of(&search), None);
        assert!(is_helper(&search, None));
        let mcp = fake(
            5,
            Some(1),
            "node.exe",
            "node C:\\npm\\premiere-pro-mcp\\dist\\index.js",
            0,
        );
        assert!(is_helper(&mcp, None));
        let job = fake(6, Some(1), "python.exe", "python -u train.py --epochs 3", 0);
        assert!(!is_helper(&job, None));
        // Claude Code keeps one of these ready between two commands.
        let grammar = fake(
            7,
            Some(1),
            "powershell.exe",
            "powershell.exe -NoProfile -NonInteractive -NoLogo -EncodedCommand JAB4ACAAPQAgAFsAUwB5AHMAdABlAG0ALgBNAGEAbgBhAGcAZQBtAGUAbgB0AC4AQQB1AHQAbwBtAGEAdABpAG8AbgAuAEwAYQBuAGcAdQBhAGcAZQAuAFAAYQByAHMAZQByAF0AOgA6AFAAYQByAHMAZQBJAG4AcAB1AHQAKAAkAEMAbwBtAG0AYQBuAGQALAAgAFsAcgBlAGYAXQAkAHQALAAgAFsAcgBlAGYAXQAkAGUAKQA=",
            0,
        );
        assert!(is_helper(&grammar, Some((1, "claude-code"))));
        let work = fake(
            8,
            Some(1),
            "powershell.exe",
            "powershell.exe -EncodedCommand cAB5AHQAaABvAG4AIABqAG8AYgAuAHAAeQAgAC0ALQBuAGEAbQBlACAAIgBhACAAYgAiAA==",
            0,
        );
        assert!(!is_helper(&work, Some((1, "claude-code"))));
    }
}
