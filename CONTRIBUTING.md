# Contributing

## Report a problem

If Vitals gets a job wrong, please [open an issue](https://github.com/waldoodev/vitals/issues) and tell me:

- your system, terminal, agent, and what `vitals --version` says
- what Vitals showed and what was really going on
- what `vitals why-not` says about the process, if a job is missing or shown twice
- a small script that does the same, if you can make one

Take out private paths, prompts, keys and customer data first.

## Work on the code

You need stable Rust. On Windows that means Rust for MSVC with the Visual Studio C++ build tools. The GNU build also works, with `dlltool` from MinGW.

```sh
cargo run --locked -- demo
cargo test --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo doc --locked --no-deps
```

| What you want to change | Where it is |
| --- | --- |
| Which programs belong to a job, and to which agent | [processes](src/procs.rs), [agents](src/agents.rs), [finding jobs](src/monitor/discovery.rs), [Claude Code](src/monitor/discovery/claude_code.rs) |
| How a job stays the same job from one look to the next | [monitor](src/monitor.rs), [merging](src/monitor/merge.rs) |
| Activity and warnings | [measuring](src/monitor/measure.rs), [signs of life](src/monitor/signs.rs), [pauses and wait loops](src/monitor/pauses.rs), [the state](src/monitor/verdict.rs), [tests](src/monitor/tests.rs) |
| Timeouts and errors in the output | [one line](src/classify.rs), [words that report nothing](src/classify/words.rs), [line after line](src/classify/reader.rs) |
| Progress and planned pauses | [progress](src/progress.rs), [tracking](src/track.rs), [intervals](src/cadence.rs) |
| The window | [main look](src/tui/sessions.rs), [keys](src/tui/mod.rs), [tests that draw it](src/tui/snapshot.rs) |
| Messages to agents | [pings and channels](src/ping.rs), [Codex](src/codex.rs), [Claude hook and skills](src/setup.rs) |
| Token counts | [savings](src/savings.rs) |

Please add a test that fails without your change. If you change the window, look at it narrow, at 80×24 and wide, with an empty list, and with a job that ends while a dialog is open.

In [cases](cases) there are small scripts that hang, ask, crash or time out. The [smoke test](.github/smoke.sh) runs the finished program and looks at the processes of the whole computer, so it is best left to a clean test machine.

The [Codex test](tests/isolated_codex.py) needs Python 3.10 and a Codex CLI with app-server support. `python tests/isolated_codex.py` starts its own Codex server with a stand-in for the model, and sends a message to an idle conversation and to a busy one. Never try this on somebody's real conversation.

## The pictures

They are drawn from the real window with demo jobs:

```sh
cargo build --release --locked
python docs/record/record.py
```

This needs nothing but Python. [record.py](docs/record/record.py) also holds the scenes: which keys are pressed, and how long each one stays. Look at the result in a dark and a light browser before you commit it, and only ever use demo jobs.

## Make a release

1. Raise the version in `Cargo.toml`, `Cargo.lock` and the two files in `.claude-plugin`.
2. If you want to try the six downloads first, run the release workflow by hand on a branch. It builds and tests them and publishes nothing.
3. Push a tag like `v0.3.2`. When everything passes, the workflow leaves a draft with the downloads.
4. Publish the draft. That starts the [installer checks](.github/workflows/verify-install.yml), which install the public download on every system.
