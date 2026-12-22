# Field guide

[Back to the README](../README.md) · [Examples to try](https://github.com/waldoodev/vitals/tree/main/cases) · [Agent skills](../skills)

[The window](#the-window) · [What the words mean](#what-the-words-mean) · [Quiet jobs](#quiet-jobs) · [Progress](#progress) · [Agents and pings](#agents-and-pings) · [Commands](#commands) · [What setup changes](#what-setup-changes) · [Counting tokens](#how-the-comparison-works) · [Systems](#windows-linux-and-macos) · [Your data](#your-data) · [If something is off](#if-something-is-off)

## The window

`vitals` opens it. `vitals demo` opens it with demo jobs, where nothing is ever sent or stopped.

**Running** shows the sessions that have something running. **Attention** collects the jobs that want a look, also the ones that already failed. Press <kbd>D</kbd> on a job when you know about it, and it leaves the list. **Ended** shows what ended lately. A window you just opened doesn't know every earlier job.

In a wide window each job has a strip with one column per second. Green means it printed something, cyan means it worked without printing, orange means a timeout or an error.

### Keys

| Key | What it does |
| --- | --- |
| <kbd>↑</kbd> <kbd>↓</kbd> · <kbd>Tab</kbd> | the next job · the next session |
| <kbd>←</kbd> <kbd>→</kbd> | Running, Attention, Ended |
| <kbd>Enter</kbd> · <kbd>Esc</kbd> | open a job · go back |
| <kbd>PgUp</kbd> <kbd>PgDn</kbd> | older and newer output, on the page of a job |
| <kbd>N</kbd> | the next problem |
| <kbd>P</kbd> | write to the agent that started it |
| <kbd>I</kbd> | how long it may be quiet |
| <kbd>L</kbd> | a time limit |
| <kbd>S</kbd> | stop it, after a question |
| <kbd>D</kbd> | "I know": no more alerts for this job |
| <kbd>$</kbd> or <kbd>B</kbd> | what reading its log costs in tokens |
| <kbd>Space</kbd> · <kbd>A</kbd> | fold a session · open all of them |
| <kbd>V</kbd> | another look. `vitals --look classic` and `vitals --look monitor` open it right away |
| <kbd>?</kbd> · <kbd>Q</kbd> | help · quit |

## What the words mean

| State | What it means |
| --- | --- |
| LIVE · BUSY | It prints · it works without printing. |
| WAIT · QUIET | Nothing for a while. WAIT has a network connection open. |
| SERVING | A server. Being quiet is normal for it. |
| NO CHANGE | It still prints, but its counter has stopped moving. Maybe a new stage began. |
| STUCK | No sign of life for too long, or it runs the same check over and over. |
| TIMEOUT · ERRORS | Its output shows timeouts or errors again and again. |
| ASKING | Its last line looks like a question, and then nothing happened. |
| LEFT | The subagent that started it is finished, the job still runs. |
| GHOST | The agent counts it as running, but no program for it can be found. |
| OVER | It runs longer than the limit you gave it. |
| DONE · CHECK | It ended well · it says so, but there was trouble on the way. |
| DIED | It ended with an error, or was killed. |
| STOPPED · ENDED | Somebody stopped it · it ended, and nobody knows how. |

None of these words can tell you if the result is right. Look at the result before you build on it, and look twice before you start a LEFT or GHOST job again: the first one may have done the work.

## Quiet jobs

A job is called STUCK after ten minutes without a sign of life. A sign of life is:

- New output, or a data file that grows.
- Reading or writing files.
- Processor time. A burst counts at once, small steady work is added up. A script that asks a web service every few seconds and prints nothing is not called stuck. The line is 100 ms in ten minutes. A program that hangs stays below it, and so does one that asks only every ten seconds or less often. Set <kbd>I</kbd> for those.

A loop that starts the same short commands again and again, like `sleep 5` and `curl localhost:3000`, shows no sign of life by that. If it starts something new each time, it works through a list and is fine. If it waits for a program it started itself, that program is what counts.

A subagent is silent while it waits for a job it started, so then the job is what counts. If you pause a subagent and let it go on later, it counts as running again, and so do its jobs.

Only silence that Vitals has watched can make a job STUCK. If a job has been quiet for long already, the first `vitals list` or `vitals status` only says `no output for 1h 15m. One short look cannot tell if it works.` Ask again some minutes later. Within an hour the next look goes on from the first one, and so do the window and the hook. If the job started something in between, Vitals says so and starts over, because nobody saw what that did. Time the computer was asleep doesn't count.

### Jobs that rest on purpose

- Vitals remembers the longest rest after which a job went on. Later it may rest three times as long, up to four hours, before it is called stuck. The same goes for a shell loop with long pauses, like `sleep 1800` again and again.
- It reads lines like `next poll in 15 minutes` or `sleeping for 1 hour` when they are printed.
- If you know better, press <kbd>I</kbd> and pick a time. Vitals adds a tenth of it, at least one and at most five minutes, so an hour becomes 65 minutes. **Auto** takes it back. This only changes the warning, never the job.
- `vitals --stuck-after 30m` changes the ten minutes for every job.

## Progress

Vitals reads the numbers a job prints: `6400/10000`, `6400 of 10000`, `64%`, tqdm bars, pytest. A counter may be about one stage only. If a job prints no total, you see its activity instead.

The output of some scripts stays inside the agent's own terminal, where Vitals can't read it. Have the agent start such a script like this:

```sh
vitals track -- python -u analyze.py
```

`track` passes the output through and returns the script's exit code. It shares only the numbers. The script still has to print them. Don't restart a running job for this.

## Agents and pings

Vitals knows Claude Code, Codex, Gemini CLI, Cursor's agent, Antigravity, Aider, OpenCode, Goose, Amp, Qwen Code, Copilot, Kimi and Crush by their programs and by the marks they leave in the environment. A job that can't be connected to a session for sure is shown as detached.

<kbd>P</kbd> writes a message about the job and shows it to you. **1 Check** asks the agent to look and only read. **2 Fix** asks it to find and repair the problem, and to ask you before it stops, restarts or deletes anything. <kbd>Enter</kbd> sends it if there is a connection, <kbd>C</kbd> copies it, <kbd>Esc</kbd> cancels.

| Agent | How the message gets there |
| --- | --- |
| Codex | Through a [local app server](https://learn.chatgpt.com/docs/app-server) that is already running, with the conversation loaded. Vitals checks the conversation before it sends. `vitals codex-sessions` lists the loaded ones. |
| Claude Code | Through a [channel](https://code.claude.com/docs/en/channels-reference) of that very window. A job that was only matched by its command can be copied, not sent. |
| All others | You copy the message and paste it. |

For Claude Code, register the channel in a project you trust with `claude mcp add --scope local --transport stdio vitals -- vitals channel`. Then follow Claude's instructions for local development channels in a new session. `vitals setup` doesn't do this for you.

A ping can use up AI credits, and the agent keeps the permissions it has. "Sent" doesn't mean "answered", so look into the conversation before you send it again.

## Commands

```sh
vitals list                          # every agent and job, once
vitals status analyze.py             # one line about one job
vitals wait analyze.py --timeout 2h  # one answer when it ends or goes wrong
vitals watch                         # a line whenever a job changes
vitals limit analyze.py 2h           # flag it after two hours
vitals stop analyze.py               # stop it, after a question
vitals why-not 12345                 # why this process is not in the list
```

You can name a job by words from its command, its task id, its process number, or its key from `vitals list`. If two running jobs match, Vitals shows both keys and asks for one. `list`, `status` and `watch` can print `--json`.

- `wait` and `status` follow a job to its real end. For a command like `python job.py &`, that is the script it left running.
- `watch` keeps quiet about jobs that work, rest and work again. A change between two healthy states is printed once it has lasted a minute.
- `limit` only flags a job, unless you add `--stop`. Then every program of the job is ended, while the window, `wait`, `watch` or the Claude Code hook runs. Use the full key, so the limit can't hit another job later. `vitals limit` lists them, and `off` instead of a time takes one away.

## What setup changes

<a name="optional-agent-setup"></a>

You only need `vitals setup` if your agents should use Vitals too. The window works without it.

It copies four [skills](../skills) into the folders your agents read, like `~/.claude/skills` and `~/.agents/skills`. For Claude Code it also adds a hook to `~/.claude/settings.json`, which wakes Claude when a background job gets into trouble. Waking it can cost a paid turn.

The hook tells Claude the state, the task id, the process number and the measured progress, and asks for a look without changes. It leaves out commands, prompts and output. Versions before v0.3.1 could include titles, error texts and the last line of output.

`vitals setup --print` shows the skills without installing anything. `vitals setup --undo` takes everything out. When you update with an installer, it also updates the skills that are there, over your own changes. If you change a skill, give it a name of its own. After any other kind of update, run `vitals setup --refresh`.

## How the comparison works

<kbd>$</kbd> compares two texts an agent could read: the last lines of a job's log, and the one line `vitals status` prints about it.

```sh
vitals savings --demo
vitals savings --demo --checks 12 --usd-per-million 2.50 --json
vitals savings analyze.py
```

1. The log is the last 100 lines Vitals has, at most 64 KiB.
2. The status line is exactly what `vitals status` would print at that moment.
3. Both are counted on your computer with [tiktoken-rs](https://docs.rs/tiktoken-rs/latest/tiktoken_rs/) and `o200k_base`, for every agent the same. Other models count a little differently.
4. For several reads, the log is multiplied and the status counted once. If the log is shorter than the status, you get a negative number.

This compares two texts and nothing else. It doesn't know what your agent would have read, what the provider charges, or what caching saves. If there is no log to count, it says so. A price is only used if you give one, here or with `VITALS_INPUT_USD_PER_MILLION`.

## Windows, Linux and macOS

| System | What Vitals can see |
| --- | --- |
| Windows | Processes, files they write, network connections, and the exit codes of processes it watched. |
| Linux | Processes, and files and connections where `/proc` allows it. |
| macOS | Processes, the output of known agents, and tracked counters. No open files or connections. |

Vitals sees the computer it runs on. For jobs in WSL, install it inside WSL. For jobs on a server, run it there over SSH.

## Your data

Vitals reads processes, the records your agents keep, and output files on this computer. It sends nothing anywhere, apart from a ping you send yourself. Commands, paths and output can be private, so use `vitals demo` for screenshots.

It keeps limits, intervals and its last measurements in one folder: `%LOCALAPPDATA%\vitals` on Windows, `~/Library/Application Support/vitals` on macOS, `$XDG_DATA_HOME/vitals` or `~/.local/share/vitals` on Linux. `VITALS_HOME` picks another one. The measurements in `seen.json` are times, process numbers and counters, without commands or output. A note goes away when its job ends, or after a day.

## If something is off

- **The terminal can't find `vitals`.** Open a new window first. On macOS and Linux it is in `~/.local/bin`, on Windows in `%LOCALAPPDATA%\Programs\Vitals`.
- **A job is missing.** Look at the other tabs with <kbd>←</kbd> <kbd>→</kbd>, and check that it runs on the same computer and under your user. `vitals why-not` with its process number says what Vitals thinks of it. `vitals --helpers` also shows the agents' own helpers.
- **There is no progress.** The script may print nothing, or keep its output back. `python -u` stops Python from doing that.
- **The colours look wrong.** Set `VITALS_COLORS` to `16`, `256` or `truecolor`.
- **Lines are broken.** Use a terminal with UTF-8 and a monospaced font.
