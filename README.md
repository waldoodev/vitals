<p align="center">
  <img src="docs/logo.svg" width="360" alt="Vitals">
</p>

<h3 align="center">See what your AI agents are running.</h3>

<p align="center">
  Is that Python job still making progress, waiting for its next check or stuck?<br>
  Follow your jobs in one terminal without spending tokens on status checks.
</p>

<p align="center">
  <a href="https://github.com/waldoodev/vitals/releases/latest">Download</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#when-a-job-goes-quiet">Quiet jobs</a> ·
  <a href="#token-savings">Token savings</a> ·
  <a href="docs/guide.md">Field guide</a> ·
  <a href="https://github.com/waldoodev/vitals/blob/main/CONTRIBUTING.md">Contribute</a>
</p>

![Vitals groups running jobs by session, shows live activity and opens a ping preview for a selected job](docs/demo.gif)

<p align="center"><sub>Recorded in demo mode with simulated jobs. <a href="docs/sessions.png">View a still screenshot</a></sub></p>

I built Vitals for myself. I work with large databases and usually have a few AI agents running Python scripts at the same time. One might be collecting data, another building a database and a third analyzing the results. Some of these jobs take hours or even days.

I'd come back, see “running” and still have to ask the agent how far it got. Sometimes the script had been retrying the same request for an hour. Other times it was just waiting for its next scheduled check. I got tired of spending tokens to find out which.

Now I keep Vitals open in another terminal. If the counter has moved, I can leave the job alone. If something looks off, I can see the last few lines of output and ask the right agent to take a look.

**Running** shows only sessions with active work. **Attention** keeps failed jobs, missing processes and repeated errors easy to find. **Ended** shows recent results. Vitals follows local jobs started by Codex, Claude Code, Gemini CLI, Cursor, Aider and [other agents](docs/guide.md#agents-and-pings).

## Quick start

[Download the latest release](https://github.com/waldoodev/vitals/releases/latest) and extract the archive, or use an installer below. Both installers check the download against the release's SHA-256 checksums. Run the same command again to update.

**Windows x64 or ARM64** · [Review the PowerShell installer](https://github.com/waldoodev/vitals/blob/main/install.ps1)

```powershell
irm https://raw.githubusercontent.com/waldoodev/vitals/main/install.ps1 | iex
```

**macOS (Apple silicon or Intel) and Linux (x64 or ARM64)** · [Review the shell installer](https://github.com/waldoodev/vitals/blob/main/install.sh)

```sh
curl -fsSL https://raw.githubusercontent.com/waldoodev/vitals/main/install.sh | sh
```

Run `vitals demo` to try the controls with simulated sessions. Press **Q** to exit, then run `vitals` on the machine running your jobs. The demo never sends a ping or stops a program. No agent setup is required to open the dashboard.

If your terminal can't find `vitals`, open a new PowerShell window on Windows or run `~/.local/bin/vitals demo` on macOS and Linux. For jobs running inside WSL or on a remote server, run the Linux installer inside that environment.

<details>
<summary>Build from source with Rust and Git</summary>

Install [Rust](https://rustup.rs/) and run

```sh
cargo install --git https://github.com/waldoodev/vitals --locked
```

</details>

### Keyboard shortcuts

| Key | Action |
| --- | --- |
| **↑ ↓** · **Tab** | Pick a job or jump between sessions |
| **Enter** · **Esc** | Inspect output, activity and processes, then return |
| **N** · **← →** | Jump to the next issue or switch tabs |
| **P** | Preview a progress check or repair request |
| **I** | Tell Vitals how long this job normally sleeps |
| **$** or **B** | Compare log and status token counts |
| **Space** · **A** | Fold a session or expand all |
| **V** · **?** | Switch layouts or open help |

## When a job goes quiet

A monitor that sleeps for an hour can look like a stalled worker. Select it, press **I**, choose **60 min** with the arrow keys and press **Enter**. Vitals allows a five-minute grace period for that interval. Only the inactivity warning changes. The program and its schedule keep running as before.

Vitals can also recognize explicit messages such as `next check in 1 hour` in newly observed output. A **STUCK** warning is a reason to check the latest checkpoint. Confirm the expected pause and recent activity before restarting anything.

<details>
<summary>Watch Vitals inspect timeouts and set an expected interval</summary>

![The detail view shows timeouts and job output, followed by the expected interval controls](docs/timeouts.gif)

</details>

### Track a Python job

If a job already writes readable progress, leave it running. Vitals looks for counters such as `6400/10000`, `6400 of 10000`, tqdm output and pytest percentages. A counter may describe just one stage. When the total is unknown, the dashboard shows activity.

For a **new** script whose output would otherwise stay inside the agent's terminal, have the agent start it with

```sh
vitals track -- python -u analyze.py
```

The wrapper forwards stdout and stderr, shares numeric progress locally and returns the child’s exit code. The script still needs to print progress.

### Ask the owner

Press **P** and review the destination and message. **1 Check** requests a read-only update. **2 Fix** asks the agent to diagnose and repair the selected job, with approval before stopping, restarting or deleting anything. **Enter** sends when a connection is verified. **C** copies a draft. **Esc** cancels.

Direct delivery requires a loaded Codex conversation or an explicitly enabled Claude Code channel. Check the original chat for the reply. A ping may consume AI credits and the agent retains its existing permissions. [How routing works →](docs/guide.md#agents-and-pings)

## Token savings

Press **$** on a job to compare its recent log with the compact response from `vitals status`. Move **← →** to model reading the same sample repeatedly versus asking for one status.

![Token savings panel comparing repeated reads with one compact status](docs/savings.gif)

Try the reproducible example locally.

```sh
vitals savings --demo
```

| Simulated input | Reference tokens |
| --- | ---: |
| 60 lines of job output | 600 |
| One compact status | 43 |
| Difference for one check | **557 fewer** |

The counts use the [o200k_base tokenizer](https://docs.rs/tiktoken-rs/latest/tiktoken_rs/) locally. **This is a comparison of input text.** It cannot establish what an agent would have read or what a provider actually billed. Vitals shows unknown when there is no usable sample and reports when the summary is longer. [Method, limits and optional pricing →](docs/guide.md#how-the-comparison-works)

## Let an agent wait

```sh
vitals list
vitals status analyze.py
vitals wait analyze.py --timeout 2h
```

The wait runs locally and returns when the job ends, needs attention or reaches the requested wait timeout. An agent can use it in place of a loop that repeatedly reads logs. `vitals setup` optionally installs [agent skills](skills) and a Claude Code background hook. Review [what setup changes](docs/guide.md#optional-agent-setup) first.

## Platform support

| Platform | Visibility |
| --- | --- |
| Windows | Processes, writable files, network sockets and observed process exit codes |
| Linux | Processes, writable files and sockets where `/proc` permissions allow |
| macOS | Processes, supported agent output and tracked counters. Open-file and socket inspection is limited |

Run Vitals on the same host as the jobs. The terminal supports true color, 256 colors and 16 colors. For remote work, run it inside the SSH session. See the [field guide](docs/guide.md) for permissions, visibility limits, alerts, commands and troubleshooting.

## License

[MIT](LICENSE)
