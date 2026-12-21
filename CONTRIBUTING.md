# Contributing to Vitals

A good bug report includes the operating system, terminal, agent, Vitals version, expected behavior and a small reproduction. For an inactivity warning, include the expected interval and how the most recent two counters changed. Remove secrets, private paths, prompts and real customer data.

## Local development

Use stable Rust with Cargo. Windows builds work with the MSVC Rust toolchain and Visual Studio C++ build tools. A Windows GNU build needs MinGW's `dlltool`.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo doc --locked --no-deps
cargo run --locked -- demo
```

The [cases](cases) directory contains small examples of common job states. Run deliberate hangs, prompts and stop tests in a disposable environment. The full [smoke test](.github/smoke.sh) observes system processes and exercises setup in a temporary home. Use a clean test runner.

The optional [Codex routing test](tests/isolated_codex.py) requires Python 3.10+ and a Codex CLI with app-server proxy support. Run `python tests/isolated_codex.py` from the repository root. It builds the Rust test, starts a disposable Codex server and uses a simulated model on loopback. It checks both an idle thread and a follow-up during an active turn. Never test delivery against someone's live conversation.

## Where to start

| Change | Files |
| --- | --- |
| Process trees and agent ownership | [processes](src/procs.rs), [agent marks](src/agents.rs), [job discovery](src/monitor/discovery.rs), [Claude Code](src/monitor/discovery/claude_code.rs) |
| Job identity and history across refreshes | [monitor](src/monitor.rs), [merging observations](src/monitor/merge.rs) |
| Activity and warnings | [measurement](src/monitor/measure.rs), [state decisions](src/monitor/verdict.rs), [monitor tests](src/monitor/tests.rs) |
| Measured progress and deliberate waits | [progress](src/progress.rs), [tracking](src/track.rs), [intervals](src/cadence.rs) |
| Terminal behavior | [Sessions](src/tui/sessions.rs), [input](src/tui/mod.rs), [snapshot tests](src/tui/snapshot.rs) |
| Message routing | [ping previews and channels](src/ping.rs), [Codex](src/codex.rs), [optional Claude hook](src/setup.rs) |
| Reference token counts | [savings](src/savings.rs) |

Add a regression test with synthetic data. For UI work, try a narrow terminal, 80×24 and a wide window. Check an empty list, a changing selection and a job ending while a dialog is open.

## Verify a release build

Run the release workflow manually on a branch to build all six archives and test them without publishing. The Intel Mac runner cross-compiles the Apple silicon binary and verifies its architecture and signature. A separate Apple silicon runner executes it.

Pushing a version tag creates a draft after the packages pass their checks. Publishing the draft starts the [installer checks](.github/workflows/verify-install.yml) against the public downloads on all six systems, including Apple silicon.

## Record the README

The recordings come from the real dashboard using `snapshot --demo`. To regenerate them, install Node.js, Playwright Core with Chromium and FFmpeg. Set `FFMPEG` if the executable is outside your PATH. From the repository root run

```sh
cargo build --release --locked
npm install --no-save --package-lock=false playwright-core
npx playwright-core install chromium
node docs/record.cjs
```

Review the generated files in [docs](docs) before committing them. Only use demo data in public examples.
