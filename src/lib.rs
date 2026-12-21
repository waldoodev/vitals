//! vitals: a live view of the programs AI agents start.
//!
//! An agent (Claude Code, Codex, Gemini CLI, ...) starts programs: a test
//! run, a build, a script that runs for hours. This library finds them,
//! follows what they print, and says for each one whether it is moving,
//! quietly working, waiting on the network, timing out again and again, or
//! stuck. It also checks what the agent believes against what is really
//! running, so a task the agent still waits for that ended long ago shows up.
//!
//! Everything here only looks. Nothing is stopped or changed unless the
//! person asks for it by name (`vitals stop`, or a time limit they set with
//! `--stop`).

pub mod agents;
pub mod cadence;
pub mod classify;
pub mod claude;
pub mod cli;
pub mod codex;
pub mod demo;
pub mod fake;
pub mod follow;
pub mod limits;
pub mod monitor;
pub mod ping;
pub mod procs;
pub mod progress;
pub mod savings;
pub mod setup;
pub mod store;
pub mod sys;
pub mod track;
pub mod tui;
pub mod util;
pub mod view;
