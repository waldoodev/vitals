<p align="center">
  <picture>
    <source media="(max-width: 600px) and (prefers-color-scheme: dark)" srcset="docs/logo-phone-dark.svg">
    <source media="(max-width: 600px)" srcset="docs/logo-phone-light.svg">
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo-light.svg" alt="Vitals">
  </picture>
</p>

<h3 align="center">See what your AI agents are running, and what got stuck</h3>

<p align="center">
  Vitals runs in a terminal and shows every job that Claude Code, Codex and other agents
  have started on your computer: how far it is, what it printed last, and whether it is still doing anything.
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="https://github.com/waldoodev/vitals/releases/latest">Latest release</a> ·
  <a href="docs/guide.md">Field guide</a>
</p>

<p align="center">
  <picture>
    <source media="(max-width: 600px)" srcset="docs/vitals-phone.svg">
    <img src="docs/vitals.svg" alt="The Vitals window. An import has been silent for 13 hours, and its page shows a flat line and an open connection. Another job runs, but its calls time out. Then a message to its agent, ready to send.">
  </picture>
  <br>
  <sub>The real window, showing the jobs of <code>vitals demo</code></sub>
</p>

I work with large databases and usually have a few AI agents running Python scripts at the same time. Some of those scripts take hours, some take days.

When I came back, the agent only said "running". Sometimes the script had been repeating the same failed request for an hour. Sometimes it was fine and just waiting for its next check. To find out I had to ask the agent, and every question costs tokens.

So I built this, and now it stays open in a second terminal. If the numbers move, I leave the job alone. If something looks wrong, I open it, read the last lines and ask the right agent to take a look.

<a name="quick-start"></a>

## Install

Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/waldoodev/vitals/main/install.ps1 | iex
```

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/waldoodev/vitals/main/install.sh | sh
```

Look around with demo jobs first. Nothing in there is real, so you can press everything:

```sh
vitals demo
```

Then run `vitals`. There is nothing to set up. It finds Claude Code, Codex, Gemini CLI, Cursor, Copilot, Aider, OpenCode, Goose, Amp, Qwen Code, Kimi, Crush and Antigravity by itself. To update, run the install line again.

You can read the installers before you run them ([Windows](https://github.com/waldoodev/vitals/blob/main/install.ps1), [macOS and Linux](https://github.com/waldoodev/vitals/blob/main/install.sh)). They install one program and check it against the checksums of the release. Or take the file from [the latest release](https://github.com/waldoodev/vitals/releases/latest) yourself, or build it with Rust: `cargo install --git https://github.com/waldoodev/vitals --locked`

## What it tells you

A job that says `LIVE`, `BUSY`, `WAIT` or `QUIET` can be left alone, and so can a server (`SERVING`). These want a look:

| &nbsp;&nbsp;&nbsp;&nbsp;State&nbsp;&nbsp;&nbsp;&nbsp; | What happened |
| :-: | --- |
| <img src="docs/states/stuck.svg" alt="STUCK"> | It stopped doing anything: no output, no processor, no disk for ten minutes. Often it waits for an answer from the network that never comes. |
| <img src="docs/states/timeout.svg" alt="TIMEOUT"> | It still runs, but its requests keep timing out. |
| <img src="docs/states/errors.svg" alt="ERRORS"> | It still runs, but it prints one error after another. |
| <img src="docs/states/asking.svg" alt="ASKING"> | It asks a question and nobody is there to answer. |
| <img src="docs/states/ghost.svg" alt="GHOST"> | The agent thinks it is running, but there is no such program any more. |
| <img src="docs/states/left.svg" alt="LEFT"> | The subagent that started it is finished. The job still runs and nobody reads it. |
| <img src="docs/states/over.svg" alt="OVER"> | It runs longer than the limit you gave it. |
| <img src="docs/states/check.svg" alt="CHECK"> | It says it is done, but there were errors on the way. |
| <img src="docs/states/died.svg" alt="DIED"> | It ended with an error, or something killed it. |

A script that sleeps for an hour between two checks is not stuck. Vitals learns how long a job usually rests, and with <kbd>I</kbd> you can tell it.

## In the window

Pick a job with <kbd>↑</kbd> <kbd>↓</kbd> and press <kbd>Enter</kbd> to see its output, its programs, its connections and how busy it was. <kbd>N</kbd> takes you to the next problem. <kbd>L</kbd> gives a job a time limit, <kbd>S</kbd> stops it (it asks first), and <kbd>?</kbd> shows the other keys. The mouse works too.

<kbd>P</kbd> asks the agent that started the job to look at it. Vitals writes the message, and you read it before anything is sent. It can go straight into a Codex or Claude Code conversation once you [connect them](docs/guide.md#agents-and-pings). For every other agent, <kbd>C</kbd> copies it.

## Let the agent wait

An agent that waits for a long job reads the log, sleeps, reads the log again, and every round costs tokens. With `vitals wait` it runs one command and gets one answer, when the job is done or when something is wrong:

```console
$ vitals wait import_orders.py
STUCK: Import the old orders — no output, no processor, no disk for 10m 01s.
last line: POST /v1/orders (orders-0569.csv)
```

`vitals status` gives one line about a job without waiting, and `vitals list` shows all of them. Both can print JSON.

`vitals setup` teaches this to your agents. It adds four short [skills](skills), and for Claude Code a hook that wakes it when a background job gets into trouble. `vitals setup --undo` takes everything out again.

I tried it with [a job that hangs halfway](https://github.com/waldoodev/vitals/blob/main/cases/stall.py). On its own, Claude needed 17 turns to find out. With `vitals wait` it needed 4. That was one run each, so take it as an example. For your own jobs, press <kbd>$</kbd> in the window: it compares what reading the log costs with what one status line costs.

## Good to know

- It sees the computer it runs on. If your agents work in WSL or on a server, install it there.
- It shows progress when a script prints some: `12/300`, `4%`, tqdm and pytest all work.
- It can tell you that a job still works. It can't tell you if the result is right.
- On macOS it can't see open files and connections, so it knows less about why a job is stuck.
- Nothing leaves your computer unless you send a message with <kbd>P</kbd>. The window does show commands, paths and output, so take your screenshots with `vitals demo`.

The [field guide](docs/guide.md) has the details. In [cases](https://github.com/waldoodev/vitals/tree/main/cases) there are small scripts that hang, ask or time out on purpose, if you want to watch Vitals catch one. And if it gets one of your jobs wrong, please [tell me](https://github.com/waldoodev/vitals/issues).

[Contributing](https://github.com/waldoodev/vitals/blob/main/CONTRIBUTING.md) · [MIT license](LICENSE)
