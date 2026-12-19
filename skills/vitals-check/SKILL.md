---
name: vitals-check
description: Use when you or the user want to know how a running job is doing, what programs the AI agents on this computer are running, or whether a job is still alive, stuck, timing out or waiting for input, and before you report a long job as finished. One `vitals status` line instead of reading the job's whole output.
---

# Check on jobs with Vitals

Vitals finds the AI agents on this computer (Claude Code, Codex and others) and every program each one started, and judges each one from its output, processor, disk and network.

## Commands

- `vitals status <job>`: one line, `STATE: title - why`, and the job's last line of output. `--json` for fields (state, why, running_for, lines, timeouts, errors, last_line).
- `vitals list`: every agent and every job, as text. `--json` for scripts. Jobs that ended stay listed for 30 minutes.
- `vitals watch --for 10m`: a line each time a job changes state. `--only <words>` for some jobs, `--json` for one object a line.
- `vitals wait <job>`: waits until the job ends or goes wrong. See the vitals-wait skill.
- `vitals stop <job> --yes`: stops the job and every program it started.

`<job>` is a Claude Code task id, words from the job's command or title, a process number, or a key from `vitals list`.

## Before you say a job finished

Run `vitals status <job>`. Only `DONE` means it finished fine for sure. `CHECK` means it says it finished but had timeouts or errors on the way: look at its results first, and tell the user. `ENDED` means how it ended is not known.

## States

Fine: `NEW`, `LIVE` (printing), `BUSY` (working without printing), `WAIT` (quiet, holding a network call), `QUIET` (quiet, not long enough to be stuck), `SERVING` (a server).
Needs a look: `STUCK`, `ASKING`, `TIMEOUT`, `ERRORS`, `OVER`, `LEFT`, `GHOST`, `CHECK`, `DIED`. The vitals-fix skill says what to do about each.
Ended: `DONE`, `STOPPED`, `ENDED`.

## The window

Plain `vitals` opens a live window. It needs a terminal, so don't run it yourself; tell the user they can type `vitals` to watch every job move, a bar a second.
