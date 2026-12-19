# Test cases

Each script here is one thing that goes wrong with a job an AI agent runs in the background, or one thing that looks wrong but is fine. I run them to check Vitals, and you can run them to see what it does before you trust it with real work.

## Run them yourself

Open Claude Code (or Codex) in this folder and paste this:

> Run every script in the cases folder as its own background task: bash for .sh, python for .py, `powershell -File` for .ps1, `cmd /c` for .cmd. Start waitloop.sh from a subagent that runs it in the background and then finishes right away. Don't wait for them, don't read their output and don't stop them.

Then, in another terminal:

```
vitals
```

or, for a line each time a job changes:

```
vitals watch --stuck-after 2m
```

`--stuck-after 2m` calls a job stuck after 2 quiet minutes instead of 10, so you don't have to wait as long.

Some of them run for ever on purpose (stall, timeouts, fine-rests, fine-server, waitloop, asks-blocked). Stop them when you're done: pick one in the window and press `s`, or run `vitals stop "<part of its name>"`.

## What each one shows

| Case | What's wrong | What Claude Code showed | What Vitals says |
|---|---|---|---|
| `stall.py` | Prints for 20 seconds, then waits for ever on a call with no timeout ([#105706](https://github.com/anthropics/claude-code/issues/105706): stalled 13 hours) | "running", for as long as it lasts | **STUCK**: "no output, no processor, no disk for 2m 00s" |
| `waitloop.sh` | A subagent starts a wait loop that can never end, then finishes ([#117681](https://github.com/anthropics/claude-code/issues/117681): "waiting on 2 shells" for 21 hours) | the subagent "is waiting on its own background work" | **LEFT**: "its subagent finished 1m 00s ago, but this still runs, and nobody reads it", then **STUCK**: "it only runs `sleep 5` again and again (23 times in the last 2 minutes). A wait loop" |
| `timeouts.sh` | Every call times out and it tries again for ever | "running" | **TIMEOUT** within seconds: "28 timeouts in the last 2m 29s, and rising" |
| `lies.sh` | Half its calls time out, then it prints "Done! All items processed." and exits 0 | "completed (exit code 0)" | **DONE?**: "That looks like a success, but its output says otherwise: 5 timeouts on the way (first: curl: (28) Connection timed out…)" |
| `asks-blocked.py` | Asks "Delete them too? [y/N]" and waits for an answer nobody can give | after a while: "appears to be waiting for interactive input" | **ASKING** after 10 seconds, with the question |
| `asks.py` | Asks a question; in the background the answer is end of input | "failed with exit code 1" | **DIED**: "Last error: EOFError: EOF when reading a line. It wanted someone to type an answer…" |
| `editor.sh` | `git commit` with no message opens an editor nobody can type in | "completed (exit code 0)" | **DONE?**: "1 error on the way (first: Aborting commit due to empty commit message.)… It wanted someone to type an answer" |
| `crash.py` | Crashes halfway with a traceback | "failed with exit code 1" | **DIED**: "Last error: RuntimeError: database is locked" |
| `stdin.sh` | The exact repro from [#79175](https://github.com/anthropics/claude-code/issues/79175) (`cat` waiting on the keyboard, 17 hours) | "completed": this Claude Code closes the input, so it no longer hangs | **DONE** (right: it didn't hang) |
| `asks.ps1` | `Read-Host` in the background | "completed (exit code 0)": it got an empty answer | **DONE**: PowerShell doesn't put the question in the output, so Vitals can't see it |
| `pause.cmd` | `pause` in a batch file | "completed (exit code 0)" | **DONE** (fine: only a pause) |
| `fine-busy.py` | Fine: 4 minutes of hard work without printing | "running" | **BUSY**: "processor 100%", then **DONE**. Never stuck |
| `fine-rests.sh` | Fine: looks, then rests a minute | "running" | **QUIET**: "sleeps on purpose (`sleep 60`), 49s left". Never stuck |
| `fine-server.py` | Fine: a local web server waiting for visitors | "running" | **SERVING**: "a server on port 51213, waiting for visitors". Never stuck |
| `fine-sleeps.sh` | Fine: a 3-minute pause the agent asked for | "running" | **QUIET**: "sleeps on purpose (`sleep 180`), 2m 48s left", then **DONE** |

## Where I ran them

19 December 2026, on Windows 11 with Claude Code 2.1.352, Git Bash 5.2 and Python 3.12. The quotes above are copied from `vitals watch` and from Claude Code's own notices in those runs.

Not tried yet: Linux and macOS, and agents other than Claude Code. Codex and others may hand background jobs an input that stays open, and then `stdin.sh`, `asks.py` and `asks.ps1` would hang instead of ending. `asks-blocked.py` is there to show what Vitals does when that happens.
