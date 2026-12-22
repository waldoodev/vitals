---
name: vitals-wait
description: Use right after you start anything in the background that may run longer than a minute (a build, tests, a download, a data job, training, a server), and whenever you are about to sleep and re-read a job's output to see how it is going. Vitals waits for you and wakes you once, with the reason - done, died, stuck, asking a question or timing out - so checking on the job costs no turns.
---

# Wait with Vitals instead of checking

Checking on a job yourself (sleep, read its output, again) costs a turn each time, and it still misses a job that hangs without a word. `vitals wait` watches the job's output, processor, disk and network, and returns once, when it matters.

## Steps

For a new long batch job that prints counters only to the console, use `vitals track -- python -u analyze.py` in place of the plain Python launch. This passes stdout and stderr through and shares numeric progress locally. If the job already has readable progress logs, launch it normally. Never rerun an existing job just to add tracking.

1. Start the job in the background as usual and note its task id (Claude Code says "Command running in background with ID: b...").
2. Start `vitals wait <task id>` in the background too (Claude Code: Bash with `run_in_background`). Then go on with other work, or end your turn. You get one notice when it returns.
   - Where you cannot run things in the background: `vitals wait <job> --timeout 10m` in the foreground. It returns as soon as something happens, or after 10 minutes with how the job is doing. If it is still fine, run it again.
   - Started with `&` or `nohup`? The task ends at once, but `vitals wait <task id>` follows the job it left running.
   - No task id? Use words from the job's command or title, or its process number: `vitals wait slow-sync.sh`. A "session ID" from Codex or another agent's own terminal is not one Vitals knows. `vitals list` shows the keys it does know.
3. Read the first line it prints, `STATE: title - why`, and act:
   - `DONE` means a successful exit or a reported completion with no known issue in available output. Check the actual result if output was hidden.
   - `CHECK`: says it finished, but its output had timeouts or errors. Look at the results before you call it a success.
   - `DIED`: failed. The line holds the last error.
   - For `STUCK`, `ASKING`, `TIMEOUT`, `OVER`, `LEFT` or `GHOST`, investigate first. Check for scheduled pauses and moving checkpoints. Use the vitals-fix skill.
   - `STOPPED`: stopped on purpose (from vitals, by an agent, by its time limit). `ENDED`: ended, how is not known: look at its output once.

Exit codes: 0 DONE, 1 any other state it woke for, 3 no job matches (it waits 20 s for a new job to show up), 4 `--timeout` reached while the job still runs.

## Options

- `--stuck-after 30m`: how long with no sign of life (no output, no disk, next to no processor) before a job counts as stuck. The default is 10 minutes. Give jobs that rest on purpose a longer one.
- `--until done,died,stuck,timeouts,asking`: what wakes you. The default is all of the states above.
- A hard time limit: `vitals limit <job> 2h --stop` stops the job when it runs past 2 hours (while a `vitals wait` or the Vitals window runs).

## Don't

- Don't loop `sleep` + read the output. One `vitals wait` replaces all of it.
- Don't stop a job only because it is quiet: `QUIET`, `WAIT` (holding a network call) and `SERVING` (a server) are fine.
- Don't run plain `vitals`: it opens the window, which needs a terminal. Tell the user they can type `vitals` to watch the jobs live.
