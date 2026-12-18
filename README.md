# Vitals

See every program your AI agents started, live: what is working, what is stuck, what keeps timing out, and what the agent only thinks is still running.

![Vitals: the agents and their jobs on the left, each with a bar a second; on top, the jobs that need you; on the right, a job that has been flat for 13 hours](docs/vitals.png)

Claude Code and Codex start long jobs in the background, and then you mostly can't see them. You get "running" and "no output yet", and that's it. I had long Python jobs time out again and again and only found out much later. Others have reported the same kind of thing about Claude Code: a background job that stalled for 13 hours with no notice, background tasks with no timeout at all, and a finished subagent shown as "waiting on 2 shells" for 21 hours.

So I wrote Vitals. It finds the AI agents running on your computer and every job each one started, and shows them moving, a bar a second.

## What it tells you

- **STUCK**: no output, no processor, no disk for far longer than the job ever rests. It says so after 10 minutes, or later for jobs that normally go quiet for a while. If the job holds a network connection that sends nothing, it tells you that too: most likely a call with no timeout.
- **TIMEOUT** and **ERRORS**: timeouts or errors keep coming in what it prints.
- **OVER**: it runs longer than the time limit you gave it. Background jobs have none of their own, so you can give them one.
- **GHOST**: the agent still counts it as running, but nothing runs it anymore.
- **LIVE**, **BUSY**, **WAIT**, **QUIET**: it prints; it works without printing; it waits on the network; it has been quiet, not long enough to worry.
- **DONE** and **DIED**: it ended, and how.

The jobs that need you are listed on top, worst first. Pick a job to see a chart of its last minute, a bar a minute for the last hours, the programs it runs, its network connections, the files it writes, and its output.

![A job that keeps timing out: its chart, with the timeouts in orange](docs/timeouts.png)

## Using it

```
vitals            opens the window
vitals demo       the window with made-up jobs, to look around
vitals list       every agent and job, once, as text (--json too)
vitals limit "fetch_trades" 2h --stop
                  stop that job when it runs past 2 hours
                  (while the window or `vitals wait` runs)
vitals wait <job> waits until a job ends or goes bad, then says how
```

`vitals wait` is also for the agents themselves: run in the background next to a long job, it wakes the agent when the job ends, hangs or keeps timing out, instead of the agent waiting on it for hours.

In the window: up/down picks a job, Enter shows its output, `s` stops it (it asks first), `l` gives it a time limit, `f` shows only the jobs that need you, `?` explains every state. The mouse works too.

Vitals only watches. It never stops anything unless you ask it to.

## Install

From source, with Rust installed:

```
cargo install --git https://github.com/waldoodev/Vitals
```

> **This is early.** I build it and test it on Windows. The Linux code is there but I haven't tried it on Linux yet. On macOS it can't see network connections or the files a job writes yet.

## License

MIT
