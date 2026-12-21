# Vitals field guide

[Back to the dashboard](../README.md) · [Examples](https://github.com/waldoodev/vitals/tree/main/cases) · [Agent skills](../skills)

## Choose a job

```sh
vitals list
vitals list --json
vitals status analyze.py
vitals status analyze.py --json
vitals watch --json
```

Use a unique part of the command, a task ID, a process ID or the full job key. If two running jobs match, use the exact key from `list --json`. A process ID can be reused. Confirm the session and start time for important work.

The **Running** tab omits empty sessions, finished jobs and ghosts. **Attention** includes unresolved failures. Select a row and press **D** to acknowledge it. **Ended** is recent history in this Vitals process. A new window cannot reconstruct every earlier job.

## Read the signals

| Signal | What to check |
| --- | --- |
| LIVE · BUSY | Output is arriving or the process is active. Either can happen without the task making progress. |
| QUIET · WAIT | Check the normal interval, last output, and network activity. |
| SERVING | A server is listening. Idle periods are expected. |
| NO CHANGE | Output continues but the observed counter has stopped moving. Check whether a new stage has begun. |
| STUCK | Vitals has seen too little activity for its threshold. Check for deliberate sleeps, retries or an external dependency. |
| TIMEOUT · ERRORS | Recent output contains repeated failures. Verify that expected results were saved. |
| ASKING | A program may be waiting for input. Inspect its prompt before responding. |
| LEFT · GHOST | A parent agent finished or a reported task has no visible process. Confirm ownership and results before starting another copy. |
| OVER | The configured runtime limit was exceeded. |
| DONE · CHECK | The agent or program reported success. CHECK means Vitals also detected trouble. Verify results whenever output is incomplete. |
| DIED · STOPPED · ENDED | Failure, a known stop or termination with an unknown outcome. |

Wide terminals show one second per column in the activity strip. Green bars indicate output, cyan marks work without output and orange marks errors or timeouts. Press **Enter** for a longer view. Use `vitals --look classic` or `vitals --look monitor` for alternative layouts.

## Scheduled jobs

**I** sets an expected check interval for the selected run. Use the arrows, then **Enter**. Choose **Auto** to remove the override. These settings are keyed by job identity and start time. They never write to the job or change a scheduler.

- The default inactivity threshold is ten minutes. For automatic detection, the longest observed idle period that ended in renewed activity can increase the threshold.
- An explicit interval adds 10% grace, bounded between one and five minutes. The base threshold still applies. An hour between reports therefore allows 65 minutes of silence at the default setting.
- Vitals also recognizes new output such as `next poll in 15 minutes` or `sleeping for 1 hour`. A historical line without a trustworthy timestamp cannot establish the next check.
- A quiet script may sleep internally without exposing its next wake time. If you know the cadence, set **I**. A process that exists can still be stalled. Check its checkpoint timestamp and whether the count changed.
- `vitals --stuck-after 30m` changes the base threshold for that invocation. **L** sets a separate runtime limit, which can include a stop action. **I** never sets a stop action.

### Waiting without repeated AI turns

```sh
vitals wait analyze.py --timeout 2h
vitals watch --only analyze.py --json
```

`wait` checks locally and returns one outcome. A wait timeout ends the wait itself. The dashboard, `wait`, `watch` and Claude background hook can enforce previously configured automatic stop limits. Only use `vitals limit JOB 2h --stop` if you intend to terminate the entire matching job. Use an exact job key to avoid applying a limit to unrelated future runs.

## Agents and pings

Vitals recognizes process and environment markers for Claude Code, Codex, Gemini CLI, Cursor Agent, Antigravity, Aider, OpenCode, Goose, Amp, Qwen Code, Copilot, Kimi and Crush. Detection depends on the launcher and what the operating system exposes. A job that cannot be linked confidently may appear as detached.

| Destination | Delivery |
| --- | --- |
| Codex | An existing [local app server](https://learn.chatgpt.com/docs/app-server) and a loaded thread are required. Vitals checks the thread ID and active turn before sending. It can start a turn in an idle loaded thread or send a follow-up to an active turn. |
| Claude Code | Direct delivery needs a [Claude channel](https://code.claude.com/docs/en/channels-reference) for that exact window. Detached jobs inferred from command history are copy-only. |
| Other or ambiguous | Copy the draft and paste it into the intended conversation. |

`vitals codex-sessions` explicitly lists loaded Codex conversations. It does not resume a thread. For Claude Code, the optional stdio server is `vitals channel`. In a trusted project, register it with `claude mcp add --scope local --transport stdio vitals -- vitals channel`, then follow Claude's instructions for enabling a local development channel in a new session. Setup does not enable channels.

A ping previews structured job observations and a fixed request. Check requests ask the agent to read only. Fix requests ask for confirmation before stopping, restarting or deleting. The agent's existing permissions apply. Acceptance by the server or forwarding by a channel does not guarantee a reply. Check the original conversation before retrying an unconfirmed request.

## How the comparison works

```sh
vitals savings --demo
vitals savings --demo --checks 12 --usd-per-million 2.50 --json
vitals savings analyze.py
```

The example price is hypothetical. Use your own input rate or leave it out. Set `VITALS_INPUT_USD_PER_MILLION` to supply a rate for both the dashboard and CLI.

1. Vitals takes the last 100 available output lines at most, bounded to 64 KiB of complete lines. It joins them with line feeds and includes a final newline.
2. It builds the compact text that `vitals status` would produce for the same observation, including progress and the shortened last line when available.
3. It counts both locally with [tiktoken-rs](https://docs.rs/tiktoken-rs/latest/tiktoken_rs/) using `o200k_base` as a reference encoding for every agent. Other models can tokenize the same text differently.
4. For **N** hypothetical reads of the same sample, the input difference is `N × log tokens − status tokens`. Divide by one million and multiply by the supplied input price for the estimated cost difference. A negative result means the compact status costs more.

The default is one read. No historical polling rate is assumed. The calculation does not measure invoices, actual avoided calls, cache discounts, conversation context, tool overhead or generated replies. The panel takes a snapshot when opened. Reopen it for a fresh comparison.

## Optional agent setup

`vitals setup` installs the bundled skills into the relevant agent folders, including `~/.claude/skills` and `~/.agents/skills`. It can add a Claude Code background hook to `~/.claude/settings.json`. Inspect the skill text with `vitals setup --print`. Use `vitals setup --undo` to remove the integration.

Use the dashboard on its own if you only want visibility. The optional hook can alert Claude when a background job needs attention. Agent responses may use paid AI turns.

The **v0.3.0 release** can include job titles, diagnostic text and the last output line in hook alerts. On the **main branch**, the hook requests a read-only check using the state, task ID, PID and measured progress when available. It omits commands, prompts and raw output. Claude can still inspect the job using its existing permissions.

## Local data and troubleshooting

- Vitals reads local process metadata, supported agent records and accessible output. Titles, commands, file paths and output may be sensitive. Use `vitals demo` for screenshots.
- `VITALS_HOME` overrides local state storage. The defaults are `%LOCALAPPDATA%\vitals` on Windows, `~/Library/Application Support/vitals` on macOS and `$XDG_DATA_HOME/vitals` or `~/.local/share/vitals` on Linux. State includes limits, interval overrides and any active tracking or channel files.
- If counters are unavailable, check output visibility and buffering. For new Python batches use `vitals track -- python -u script.py`. The wrapper passes through both streams and stores the latest numeric observation temporarily. Do not restart a live job just to enable tracking.
- If colors look wrong, set `VITALS_COLORS` to `16`, `256` or `truecolor`. Use a UTF-8 terminal with a monospaced font. Mouse support depends on the terminal.
- If a job is missing, check the host, user permissions and the active filter. Use `vitals --helpers` to include process helpers. A local dashboard cannot inspect a remote container or machine it cannot access.
