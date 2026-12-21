# Contributing to Vitals

A good bug report includes the operating system, terminal, agent, Vitals version, expected behavior and a small reproduction. For an inactivity warning, include the expected interval and how the most recent two counters changed. Remove secrets, private paths, prompts and real customer data.

## Local development

Use stable Rust with Cargo. Windows builds work with the MSVC Rust toolchain and Visual Studio C++ build tools. A Windows GNU build needs MinGW's `dlltool`.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked -- demo
```

The [cases](cases) directory contains small examples of common job states. Run deliberate hangs, prompts and stop tests in a disposable environment. The full [smoke test](.github/smoke.sh) observes system processes and exercises setup in a temporary home. Use a clean test runner.

The ignored Codex integration check requires an isolated, credential-free app server with an artificial local model endpoint. Keep it separate from normal test runs. Never test ping delivery against someone's live conversation.

## Where to start

| Change | Files |
| --- | --- |
| Discovering jobs and agent ownership | [agents](src/agents.rs), [monitor](src/monitor.rs), [platform readers](src/sys) |
| Measured progress and deliberate waits | [progress](src/progress.rs), [tracking](src/track.rs), [intervals](src/cadence.rs) |
| Terminal behavior | [Sessions](src/tui/sessions.rs), [input](src/tui/mod.rs), [snapshot tests](src/tui/snapshot.rs) |
| Message routing | [ping previews and channels](src/ping.rs), [Codex](src/codex.rs) |
| Reference token counts | [savings](src/savings.rs) |

Add a regression test with synthetic data. For UI work, try a narrow terminal, 80×24 and a wide window. Check an empty list, a changing selection and a job ending while a dialog is open.

## Record the README

The recordings come from the real dashboard using `snapshot --demo`. To regenerate them, install Node.js, Playwright Core with Chromium and FFmpeg. Set `FFMPEG` if the executable is outside your PATH. From the repository root run

```sh
cargo build --release --locked
npm install --no-save --package-lock=false playwright-core
npx playwright-core install chromium
node docs/record.cjs
```

Review the generated files in [docs](docs) before committing them. Only use demo data in public examples.
