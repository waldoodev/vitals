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

An agent with a long job usually checks on it again and again: sleep, read the output, sleep, read. Every check is a paid turn, and it still misses a job that hangs quietly.

`vitals setup` adds a few lines to the instructions Claude Code and Codex read at every start (`~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`; the rest of the file stays as it was). From then on the agent starts `vitals wait <job>` next to its long job and stops checking. Vitals wakes it once, when the job is done, died, hangs, asks a question or keeps timing out, with a line that says why. `vitals status <job>` gives the same in one line when it wants to look.

I tried it with two Claude agents and the same job, one that hangs halfway. The one that checked on it the usual way needed 17 turns and 3m 45s to see it hung and stop it. The one with `vitals wait` needed 4 turns and 2m 26s, and got the reason with it: "STUCK: no output, no processor, no disk for 2m 00s". Every turn sends the whole conversation to the model again, so fewer turns cost less.

Vitals only watches. It never stops anything unless you ask it to.

## Tested on real jobs

The [cases](cases) folder has one small script for each thing that goes wrong: the three Claude Code reports above, a job that says "Done!" while half its calls timed out, a question nobody can answer, a crash, and jobs that look stuck but are fine (a server, hard work without output, a watcher that rests, a pause on purpose). I had Claude Code run them all in the background and wrote down what it showed and what Vitals said. Ask your own agent to run them and see for yourself.

## Install

From source, with Rust installed:

```
cargo install --git https://github.com/waldoodev/vitals
```

Then type `vitals` in any new terminal.

On Windows that wants Rust's usual setup (the one rustup installs by default, with the Visual Studio build tools). If you use the GNU toolchain instead, you also need MinGW, because one of the Windows crates calls its `dlltool`.

> **This is early.** I build it and test it on Windows. The Linux code is there but I haven't tried it on Linux yet. On macOS it can't see network connections or the files a job writes yet.

## License

MIT
