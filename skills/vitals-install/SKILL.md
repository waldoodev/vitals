---
name: vitals-install
description: Use when asked to install, update, set up or remove Vitals (the live monitor for the programs AI agents start, github.com/waldoodev/vitals), or when a `vitals` command is not found.
---

# Install Vitals

Check first: `vitals --version`. If it prints a version, it is installed; skip to "Set it up".

## Install or update

The installers take the program for this computer from the project's releases, check it against the published checksum, and put it on the PATH. Running one again updates Vitals, also while it runs, and the Vitals skills that are already there. After an update with `cargo`, run `vitals setup --refresh` for the skills.

- Windows, in PowerShell: `irm https://raw.githubusercontent.com/waldoodev/vitals/main/install.ps1 | iex`
- macOS and Linux: `curl -fsSL https://raw.githubusercontent.com/waldoodev/vitals/main/install.sh | sh`
- From source, with Rust: `cargo install --git https://github.com/waldoodev/vitals --locked`

On Windows a new terminal finds `vitals` by itself; in the terminal the installer ran in, it works at once. On macOS and Linux the installer says if `~/.local/bin` still has to be added to the PATH.

## Set it up

`vitals setup` gives the Vitals skills to Claude Code and to the agents that read `~/.agents/skills` (Codex, Antigravity, Kimi Code, Gemini CLI, Cursor and others), and Claude Code a hook (in `~/.claude/settings.json`) that wakes it when a background job hangs, asks for input, keeps timing out or runs over its limit. It changes what the user's agents read and do, so ask the user first. `vitals setup --print` shows the skills. Agents other than Claude Code need a restart to see new skills.

Then make sure it works: `vitals list` shows every agent and job on this computer.

Tell the user: type `vitals` in a terminal to open the live window (`?` in it explains every state).

## Remove

`vitals setup --undo` takes the skills out again and leaves every other file as it was. Then delete the program: `%LOCALAPPDATA%\Programs\Vitals\vitals.exe` on Windows, `~/.local/bin/vitals` on macOS and Linux.
