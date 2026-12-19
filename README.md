<p align="center">
  <img src="docs/logo.svg" alt="Vitals: every job your AI starts, live" width="451">
</p>

<p align="center">
  <b>See what the jobs your AI agents started are really doing.</b><br>
  Which one is working, which one is stuck, which one keeps timing out, and which one the agent only thinks is still running.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/runs%20on-Windows-2f81f7" alt="runs on Windows">
  <img src="https://img.shields.io/badge/made%20for-Claude%20Code%20%7C%20Codex%20%7C%20Gemini%20CLI%20%7C%20Cursor%20%7C%20Aider%20%7C%20more-8957e5" alt="made for Claude Code, Codex, Gemini CLI, Cursor, Aider and more">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3fb950" alt="MIT license"></a>
</p>

![Vitals running: the jobs that need you on top, every job moving on the left, a stuck job, a job that keeps timing out, its output, a ghost, and the stop and time limit questions](docs/demo.gif)

Claude Code and Codex start long jobs in the background, and then you mostly can't see them. You get "running" and "no output yet", and that's it. I had long Python jobs time out again and again and only found out much later. Others have reported the same kind of thing about Claude Code: a background job that stalled for 13 hours with no notice, background tasks with no timeout at all, and a finished subagent shown as "waiting on 2 shells" for 21 hours.

So I wrote Vitals. It finds the AI agents running on your computer and every job each one started, and shows them moving, a bar a second.

## What it tells you

- **STUCK**: no output, no processor, no disk for far longer than the job ever rests. It says so after 10 minutes, or later for jobs that normally go quiet for a while. If the job holds a network connection that sends nothing, it tells you that too: most likely a call with no timeout. A loop that only runs `sleep` and checks again, for ever, is stuck too. A `sleep 300` the agent asked for is not.
- **ASKING**: it printed a question, like `[y/N]` or `Password:`, and waits for an answer nobody can give in the background.
- **LEFT**: the subagent that started it has finished, but it still runs and nobody reads it. That's the "waiting on 2 shells" case.
- **CHECK**: it ended with exit code 0, so it looks fine, but its output had timeouts or errors on the way, or it asked a question nobody answered. The agent reads the last line ("Done!") and reports success. This tells you to check.
- **TIMEOUT** and **ERRORS**: timeouts or errors keep coming in what it prints.
- **OVER**: it runs longer than the time limit you gave it. Background jobs have none of their own, so you can give them one.
- **GHOST**: the agent still counts it as running, but nothing runs it anymore.
- **SERVING**: a server waiting for visitors, like a dev server. Quiet is normal for a server, so it's never called stuck.
- **LIVE**, **BUSY**, **WAIT**, **QUIET**: it prints; it works without printing; it waits on the network; it has been quiet, not long enough to worry.
- **DONE**: it finished fine, for sure: exit code 0 or the agent's "completed", and nothing went wrong on the way. Anything less isn't called done.
- **DIED**: it failed. The last error is right there.
- **STOPPED**: someone stopped it on purpose: you (from vitals), the agent, or its time limit.
- **ENDED**: it ended and there's no way to tell how. Rare, but it's not called done when that isn't known.

The jobs that need you are listed on top, worst first. Jobs that ended go to **Ended**, so the list shows what runs and what needs you. A failed one stays until you press `d` ("I know"). Pick a job to see a chart of its last minute, a bar a minute for the last hours, the programs it runs, its network connections, the files it writes, and its output.

![A job that keeps timing out: its chart moves a bar a second, the timeouts in orange](docs/timeouts.gif)

## Using it

```
vitals            opens the window
vitals demo       the window with made-up jobs, to look around
vitals list       every agent and job, once, as text (--json too)
vitals limit "fetch_trades" 2h --stop
                  stop that job when it runs past 2 hours
                  (while the window or `vitals wait` runs)
vitals wait <job> waits until a job ends or goes bad, then says how
vitals status <job>
                  how a job is doing, in one line (--json too)
vitals watch      prints a line each time a job changes, as it happens
vitals stop <job> stops a job and every program it runs (asks first)
vitals setup      tells your AI agents to use vitals (--undo takes it out)
```

In the window: up/down picks a job, Enter shows its output, `s` stops it (it asks first), `l` gives it a time limit (arrows pick, Enter sets it), `f` switches between All, Need you, Running and Ended, `?` explains every state. The mouse works too.

## For your AI too

Claude Code tells the agent when a background job ends. It never tells it when a job hangs, waits for an answer nobody can type, or keeps timing out, because the job hasn't ended. So the agent either checks on it again and again (sleep, read the output, sleep, read: every check is a paid turn), or it waits for a notice that never comes.

`vitals setup` gives Claude Code a hook for that. After a command goes to the background, Vitals watches it quietly and wakes the agent only if the job goes bad, with a line that says what happened and what to do:

```
Vitals: your background job b05l0rmib ("Wait for render.py to finish and show its output")
is STUCK: no output for 3m 07s: it only runs `sleep 5` again and again (24 times in the
last 2 minutes). A wait loop: what it waits for has not happened, and may never.
```

A healthy job costs the agent nothing. In my test a fresh agent was left waiting on a wait loop that would never finish; the hook woke it after 2 minutes, it said "The wait loop I started is stuck, so I'm stopping it", stopped it and went on.

Vitals also comes with four [skills](skills), for Claude Code, Codex and any agent that reads Agent Skills:

- **vitals-wait**: after it starts a long job, the agent starts `vitals wait <job>` next to it and stops checking. Vitals wakes it once, when the job is done, died, hangs, asks a question or keeps timing out, with a line that says why.
- **vitals-check**: `vitals status <job>` gives how a job is doing in one line, instead of the agent reading its whole output. It also checks a job really is DONE before the agent says so.
- **vitals-fix**: what to do when a job is STUCK, ASKING, TIMEOUT, LEFT, GHOST, CHECK or DIED.
- **vitals-install**: how to install, update or remove Vitals.

`vitals setup` puts them in `~/.claude/skills` and in `~/.agents/skills`, the folder most other agents share, and the hook into `~/.claude/settings.json` (next to whatever is there; a copy of the file as it was is kept). `vitals setup --undo` takes it all out. A skill costs the agent one line until it's needed.

Which agents, and how far I got with each:

| Agent | What it gets | Tried |
|---|---|---|
| Claude Code | the hook and the skills | yes: woken on a job stuck in a wait loop and on one asking "Delete them too? [y/N]", stopped both |
| Codex | the skills | yes: found its job with `vitals list`, waited on it with `vitals wait`, got DONE |
| Antigravity (`agy`) | the skills | yes: ran `vitals wait slow-sync.sh` by itself, got DONE with the exit code |
| Kimi Code, Gemini CLI, Cursor, Copilot CLI, OpenCode, Goose | the skills (their docs say they read `~/.agents/skills`) | not yet |
| Qwen Code | the skills, in `~/.qwen/skills` | not yet |

Vitals sees the jobs of all of them, with or without the skills. Every agent leaves a mark in the environment of what it starts (Claude Code `CLAUDECODE`, Codex `CODEX_THREAD_ID`, Antigravity `ANTIGRAVITY_AGENT`), and the mark stays with the job however it was started: `nohup … &`, `Start-Process`, `start`, or after the agent has quit. I tried it with Codex: it started a job with `Start-Process` and quit, and Vitals still listed the job as Codex's, under "jobs whose agent has gone".

Only Claude Code can be woken later by a hook, so it's the only one Vitals can call when a job goes bad. The others call Vitals themselves through the skills. An agent that runs its commands on someone else's computer (Grok Bot's cloud computer, cloud agents) can't be seen from yours.

I tried it with two Claude agents and the same job, one that hangs halfway. The one that checked on it the usual way needed 17 turns and 3m 45s to see it hung and stop it. The one with `vitals wait` needed 4 turns and 2m 26s, and got the reason with it: "STUCK: no output, no processor, no disk for 2m 00s". Every turn sends the whole conversation to the model again, so fewer turns cost less.

Vitals only watches. It never stops anything unless you ask it to.

## Tested on real jobs

The [cases](cases) folder has one small script for each thing that goes wrong: the three Claude Code reports above, a job that says "Done!" while half its calls timed out, a question nobody can answer, a crash, and jobs that look stuck but are fine (a server, hard work without output, a watcher that rests, a pause on purpose). I had Claude Code run them all in the background and wrote down what it showed and what Vitals said. Ask your own agent to run them and see for yourself.

## Install

The easy way: tell your AI agent "install Vitals from github.com/waldoodev/vitals and set it up". It finds the steps below.

Windows (PowerShell):

```
irm https://raw.githubusercontent.com/waldoodev/vitals/main/install.ps1 | iex
```

macOS and Linux:

```
curl -fsSL https://raw.githubusercontent.com/waldoodev/vitals/main/install.sh | sh
```

They download the program for your computer, check it against the published checksum, and put it on your PATH. Run one again to update. Then:

```
vitals setup     gives your AI agents the skills
vitals           opens the window
```

Only the skills, as a Claude Code plugin:

```
/plugin install vitals --marketplace waldoodev/vitals
```

From source, with Rust installed: `cargo install --git https://github.com/waldoodev/vitals --locked`. On Windows that wants Rust's usual setup (the one rustup installs by default, with the Visual Studio build tools). If you use the GNU toolchain instead, you also need MinGW, because one of the Windows crates calls its `dlltool`.

> **This is early.** I build it and test it on Windows. The Linux code is there but I haven't tried it on Linux yet. On macOS it can't see network connections or the files a job writes yet.

## License

MIT
