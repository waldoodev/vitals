//! The jobs of `vitals demo` and of the pictures in the README: three agents
//! and the kinds of jobs they leave behind, from healthy to stuck for 13
//! hours. None of them is real. They are worked out from the time alone, so
//! the same moment always looks the same, and asking every second makes them
//! move like real ones.

use crate::classify::{Kind, Trouble, classify};
use crate::claude::TaskKind;
use crate::limits::Rule;
use crate::monitor::{Counts, Minute, Origin, OutLine, Second, Session, State};
use crate::sys::Conn;
use crate::util;
use crate::view::{FileView, JobView, ProcRow, Snapshot};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// A dev server: a line now and then.
    Server,
    /// A watcher: a look every ten minutes, and rest in between.
    Rounds,
    /// Hung on a network call 13 hours ago.
    Hung,
    /// Prints all the time, more and more of it timeouts.
    Timeouts,
    /// A subagent at work: a step every few seconds.
    Subagent,
    /// Compiles: all processor, no output.
    Compiler,
    /// Analysis with counters that advance at a steady rate.
    Analysis,
    /// Running past the limit it was given.
    Overtime,
    /// Nothing runs it; the agent thinks something does.
    Ghost,
    /// Ended with exit code 1.
    Crashed,
    /// Ended well.
    Finished,
}

struct Spec {
    act: Act,
    key: &'static str,
    session: &'static str,
    agent: &'static str,
    origin: Origin,
    title: &'static str,
    command: &'static str,
    /// Seconds before now it started.
    age: i64,
    /// Seconds before now it ended.
    ended_ago: Option<i64>,
    tree: &'static [(u32, usize, &'static str, &'static str)],
    file: &'static str,
}

fn hash(a: i64, b: i64) -> u64 {
    let mut x = (a as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (b as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    x
}

fn chance(a: i64, b: i64) -> f32 {
    (hash(a, b) % 10_000) as f32 / 10_000.0
}

const HUNG_FOR: i64 = 13 * 3600 + 2 * 60 + 11;
const GHOST_FOR: i64 = 21 * 3600 + 3 * 60 + 40;
/// The watcher looks every ten minutes, prints a line in each of the first
/// three seconds and rests until the next look.
const REST: i64 = 600;
const LAST_LINE: i64 = 2;

/// When the watcher last printed something.
fn last_look(now: i64) -> i64 {
    now - (now.rem_euclid(REST) - LAST_LINE).max(0)
}

/// What the import printed until the call it never came back from.
fn before_it_hung(last: i64) -> Vec<OutLine> {
    let line = |at: i64, text: String| OutLine {
        at,
        kind: Kind::Plain,
        trouble: Trouble::NONE,
        text,
        source: 0,
    };
    let mut lines = Vec::new();
    for back in (0..20).rev() {
        let file = 568 - back;
        let at = last - 2 - back * 7;
        let orders = 200 + hash(2, file) % 700;
        lines.push(line(
            at - 1,
            format!("orders-{file:04}.csv: {orders} orders saved"),
        ));
        lines.push(line(at, format!("imported {file}/2310 files")));
    }
    lines.push(line(
        last,
        "POST https://api.example.com/v1/orders (orders-0569.csv)".into(),
    ));
    lines
}

/// One second of a job's life.
fn second(act: Act, id: i64, t: i64, start: i64) -> Second {
    let mut s = Second {
        at: t,
        alive: true,
        ..Second::default()
    };
    let r = chance(id, t);
    match act {
        Act::Server => {
            if r < 0.16 {
                s.lines = 1 + (hash(id, t + 7) % 2) as u32;
            }
            s.cpu = 2.0 + r * 5.0;
        }
        Act::Rounds => {
            if t.rem_euclid(REST) <= LAST_LINE {
                s.lines = 1;
                s.cpu = 25.0 + r * 20.0;
            }
        }
        Act::Hung => {}
        Act::Timeouts => {
            let running = (t - start).max(0) as f32;
            let rate = (0.015 + running / 4300.0 * 0.06).min(0.09);
            s.lines = 1 + (hash(id, t) % 4) as u32;
            if r < rate {
                s.timeouts = 1;
                s.retries = 1;
            }
            s.cpu = 6.0 + r * 10.0;
        }
        Act::Subagent => {
            if r < 0.3 {
                s.lines = 1;
            }
        }
        Act::Compiler => {
            s.cpu = 280.0 + r * 110.0;
            s.io = 200_000 + (r * 900_000.0) as u64;
        }
        Act::Analysis => {
            s.cpu = 60.0 + r * 35.0;
            s.lines = 1 + (hash(id, t) % 4) as u32;
        }
        Act::Overtime => {
            if r < 0.4 {
                s.lines = 1 + (hash(id, t) % 3) as u32;
            }
            s.cpu = 70.0 + r * 40.0;
        }
        Act::Ghost | Act::Crashed | Act::Finished => {}
    }
    s
}

fn text_of(act: Act, id: i64, t: i64, n: u32) -> String {
    let h = hash(id, t * 31 + i64::from(n));
    match act {
        Act::Server => match h % 4 {
            0 => format!("[vite] hmr update /src/checkout/Cart.tsx ({} ms)", 20 + h % 90),
            1 => "[vite] page reload src/pages/index.astro".into(),
            2 => format!("GET /products?page={} 200 in {}ms", 1 + h % 9, 30 + h % 200),
            _ => format!("compiled in {}ms", 120 + h % 300),
        },
        Act::Rounds => match t.rem_euclid(REST) {
            0 => format!("looked at the inbox: {} new files", h % 9),
            1 => format!("{} files wait for the import", 20 + h % 60),
            _ => "next look in 10m".into(),
        },
        Act::Timeouts => {
            // Three products a second, one a line.
            let line = if n >= 98 { 0 } else { i64::from(n.min(2)) };
            let product = 18_000 + (t * 3 + line) % 9000;
            if n == 99 {
                format!("product {product}: ReadTimeout after 30s: https://api.example.com/v1/prices")
            } else if n == 98 {
                format!("product {product}: retrying in 4s (attempt {}/5)", 2 + h % 3)
            } else {
                format!("product {product}/40000: {} prices saved", 1 + h % 40)
            }
        }
        Act::Subagent => match h % 5 {
            0 => "Read: src/checkout/cart.ts".into(),
            1 => "Grep: applyDiscount".into(),
            2 => "says: The discount is applied twice when a coupon and a gift card are used together.".into(),
            3 => "Bash: npm test -- cart".into(),
            _ => "Read: src/checkout/totals.ts".into(),
        },
        Act::Compiler => format!("Compiling crate-{} v0.{}.0", h % 300, h % 9),
        Act::Analysis => format!("Processed {} of 10000 records", 20 * t.rem_euclid(500) + 5 * i64::from(n)),
        Act::Overtime => {
            let image = 400 + t % 800;
            match n {
                0 => format!("image {image}/1200 rendered (1024x1024)"),
                1 => format!("saved product-{image:04}.webp, {} KB", 200 + h % 300),
                _ => format!("saved product-{image:04}-small.webp, {} KB", 20 + h % 30),
            }
        }
        // What the hung import printed is told by `before_it_hung`.
        Act::Ghost | Act::Hung => "watching for file changes...".into(),
        Act::Crashed => match n % 4 {
            0 => "FAILED tests/test_orders.py::test_refund_partial - AssertionError: 49.99 != 50.0".into(),
            1 => "E       assert 49.99 == 50.0".into(),
            2 => "tests/test_orders.py::test_refund_full PASSED".into(),
            _ => "=========== 1 failed, 212 passed in 161.4s ===========".into(),
        },
        Act::Finished => match n % 3 {
            0 => "wrote prices.csv (41,207 rows)".into(),
            1 => "merging 12 parts...".into(),
            _ => "done in 4m 12s".into(),
        },
    }
}

fn specs() -> Vec<Spec> {
    let shell = |id: &str| Origin::Task {
        id: id.to_string(),
        kind: TaskKind::Shell,
    };
    vec![
        Spec {
            act: Act::Rounds,
            key: "task:b3fq81x2c",
            session: "claude:6120",
            agent: "claude-code",
            origin: shell("b3fq81x2c"),
            title: "Look for new order files every 10 minutes",
            command: "python -u scripts/watch_inbox.py --every 10m",
            age: 52 * 60 + 36,
            ended_ago: None,
            tree: &[
                (15880, 0, "bash.exe", "bash -c watch_inbox.py --every 10m"),
                (
                    21344,
                    1,
                    "python.exe",
                    "python -u scripts/watch_inbox.py --every 10m",
                ),
            ],
            file: "b3fq81x2c.output",
        },
        Spec {
            act: Act::Hung,
            key: "pid:36952:1797564000",
            session: "claude:6120",
            agent: "claude-code",
            origin: Origin::Detached,
            title: "Import last year's orders",
            command: "bash scripts/import_all.sh 2025",
            age: HUNG_FOR + 3 * 3600,
            ended_ago: None,
            tree: &[
                (36952, 0, "bash.exe", "bash scripts/import_all.sh 2025"),
                (
                    18472,
                    1,
                    "python.exe",
                    "python scripts/import_orders.py --workers 2",
                ),
                (
                    32692,
                    2,
                    "python.exe",
                    "python scripts/import_orders.py --worker 2",
                ),
            ],
            file: "import_orders.log",
        },
        Spec {
            act: Act::Timeouts,
            key: "task:bk2w9d0aa",
            session: "claude:6120",
            agent: "claude-code",
            origin: shell("bk2w9d0aa"),
            title: "Fetch prices for 40k products",
            command: "python -u scripts/fetch_prices.py --products products.txt --workers 8",
            age: 72 * 60 + 5,
            ended_ago: None,
            tree: &[
                (27104, 0, "bash.exe", "bash -c fetch_prices.py"),
                (
                    27311,
                    1,
                    "python.exe",
                    "python -u scripts/fetch_prices.py --workers 8",
                ),
            ],
            file: "bk2w9d0aa.output",
        },
        Spec {
            act: Act::Finished,
            key: "task:b0aa13mzq",
            session: "claude:6120",
            agent: "claude-code",
            origin: shell("b0aa13mzq"),
            title: "Export the prices to CSV",
            command: "python scripts/export_prices.py --out prices.csv",
            age: 16 * 60 + 12,
            ended_ago: Some(12 * 60),
            tree: &[],
            file: "b0aa13mzq.output",
        },
        Spec {
            act: Act::Server,
            key: "task:bn7t2kq4e",
            session: "claude:9408",
            agent: "claude-code",
            origin: shell("bn7t2kq4e"),
            title: "Start the dev server",
            command: "npm run dev",
            age: 3 * 3600 + 11 * 60,
            ended_ago: None,
            tree: &[
                (9920, 0, "node.exe", "node node_modules/.bin/vite"),
                (10112, 1, "esbuild.exe", "esbuild --service=0.24.0"),
            ],
            file: "bn7t2kq4e.output",
        },
        Spec {
            act: Act::Ghost,
            key: "task:bx0p4m1rz",
            session: "claude:9408",
            agent: "claude-code",
            origin: shell("bx0p4m1rz"),
            title: "Run the test suite in watch mode",
            command: "npx vitest --watch",
            age: GHOST_FOR + 40,
            ended_ago: None,
            tree: &[],
            file: "bx0p4m1rz.output",
        },
        Spec {
            act: Act::Subagent,
            key: "task:a7d21c9e0b4f3e2a1",
            session: "claude:9408",
            agent: "claude-code",
            origin: Origin::Task {
                id: "a7d21c9e0b4f3e2a1".into(),
                kind: TaskKind::Agent,
            },
            title: "Audit the checkout flow for bugs",
            command: "subagent: general-purpose",
            age: 6 * 60 + 2,
            ended_ago: None,
            tree: &[],
            file: "agent-a7d21c9e0b4f3e2a1.jsonl",
        },
        Spec {
            act: Act::Overtime,
            key: "task:bq5r8w2nd",
            session: "claude:9408",
            agent: "claude-code",
            origin: shell("bq5r8w2nd"),
            title: "Generate the product images",
            command: "python tools/render_images.py --all --size 1024",
            age: 47 * 60 + 12,
            ended_ago: None,
            tree: &[(
                30144,
                0,
                "python.exe",
                "python tools/render_images.py --all --size 1024",
            )],
            file: "bq5r8w2nd.output",
        },
        Spec {
            act: Act::Compiler,
            key: "pid:22140:1797616000",
            session: "codex:11872",
            agent: "codex",
            origin: Origin::Child,
            title: "cargo build --release",
            command: "cargo build --release",
            age: 3 * 60 + 40,
            ended_ago: None,
            tree: &[
                (22140, 0, "cargo.exe", "cargo build --release"),
                (
                    22377,
                    1,
                    "rustc.exe",
                    "rustc --crate-name api_server --edition=2024 src/main.rs",
                ),
            ],
            file: "",
        },
        Spec {
            act: Act::Analysis,
            key: "pid:27014:1797617990",
            session: "codex:11872",
            agent: "codex",
            origin: Origin::Child,
            title: "Analyze request timings",
            command: "python -u analyze.py",
            age: 6 * 60,
            ended_ago: None,
            tree: &[(27014, 0, "python.exe", "python -u analyze.py")],
            file: "analysis.log",
        },
        Spec {
            act: Act::Crashed,
            key: "pid:20996:1797617600",
            session: "codex:11872",
            agent: "codex",
            origin: Origin::Child,
            title: "pytest -x tests/",
            command: "python -m pytest -x tests/",
            age: 6 * 60 + 50,
            ended_ago: Some(4 * 60 + 9),
            tree: &[],
            file: "",
        },
    ]
}

/// The ward as it stands at `now`.
pub fn snapshot(now: i64) -> Snapshot {
    let sessions = vec![
        Session {
            thread: None,
            key: "claude:6120".into(),
            agent: "claude-code".into(),
            pid: Some(6120),
            title: "order-import".into(),
            cwd: Some(PathBuf::from(r"D:\code\order-import")),
            busy: Some(true),
            started: Some(now - 5 * 3600),
            last_activity: Some(now - 41),
        },
        Session {
            thread: None,
            key: "claude:9408".into(),
            agent: "claude-code".into(),
            pid: Some(9408),
            title: "shop-redesign".into(),
            cwd: Some(PathBuf::from(r"C:\code\shop")),
            busy: Some(false),
            started: Some(now - 26 * 3600),
            last_activity: Some(now - 5 * 60),
        },
        Session {
            thread: None,
            key: "codex:11872".into(),
            agent: "codex".into(),
            pid: Some(11872),
            title: r"C:\code\api-server".into(),
            cwd: Some(PathBuf::from(r"C:\code\api-server")),
            busy: None,
            started: Some(now - 2 * 3600),
            last_activity: None,
        },
    ];
    let jobs = specs()
        .into_iter()
        .enumerate()
        .map(|(i, spec)| job(&spec, i as i64 + 1, now))
        .collect();
    Snapshot {
        at: now,
        sessions,
        jobs,
        alerts: Vec::new(),
        sees_files: true,
        looks: 1,
        notes: Vec::new(),
    }
}

fn job(spec: &Spec, id: i64, now: i64) -> JobView {
    let started = now - spec.age;
    let ended = spec.ended_ago.map(|a| now - a);
    let last_alive = ended.unwrap_or(now);
    let quiet_from = match spec.act {
        Act::Hung => Some(now - HUNG_FOR),
        Act::Ghost => Some(now - GHOST_FOR),
        _ => None,
    };
    // The seconds kept: the last four minutes it was watched.
    let mut seconds = Vec::new();
    if spec.act != Act::Ghost {
        for t in (last_alive - 239)..=last_alive {
            if t < started {
                continue;
            }
            let mut s = second(spec.act, id, t, started);
            if quiet_from.is_some_and(|q| t >= q) {
                s = Second {
                    at: t,
                    alive: true,
                    ..Second::default()
                };
            }
            if matches!(spec.act, Act::Crashed | Act::Finished) {
                s = Second {
                    at: t,
                    alive: true,
                    lines: u32::from(chance(id, t) < 0.5) * 3,
                    cpu: 60.0,
                    ..Second::default()
                };
            }
            seconds.push(s);
        }
    }
    // Minutes for the hours view.
    let mut minutes = Vec::new();
    let this_minute = now - now.rem_euclid(60);
    for m in 0..240 {
        let at = this_minute - (239 - m) * 60;
        if at + 60 < started || ended.is_some_and(|e| at > e) {
            continue;
        }
        let mut sum = Minute {
            at,
            ..Minute::default()
        };
        if quiet_from.is_none_or(|q| at + 60 < q) && spec.act != Act::Ghost {
            for t in (at..at + 60).step_by(3) {
                let s = second(spec.act, id, t, started);
                sum.lines += s.lines * 3;
                sum.timeouts += s.timeouts * 3;
                sum.retries += s.retries * 3;
                if s.lines > 0 || s.cpu >= 1.0 {
                    sum.lively += 3;
                }
            }
        }
        minutes.push(sum);
    }
    // The last lines it printed.
    let mut lines = Vec::new();
    let last_print = quiet_from.unwrap_or(last_alive);
    let mut t = last_print;
    while spec.act != Act::Hung && lines.len() < 60 && t > last_print - 3 * 3600 && t > started {
        let s = match spec.act {
            Act::Ghost => Second {
                at: t,
                lines: u32::from(chance(id, t) < 0.4),
                ..Second::default()
            },
            Act::Crashed | Act::Finished => Second {
                at: t,
                lines: u32::from(chance(id, t) < 0.5),
                ..Second::default()
            },
            _ => second(spec.act, id, t, started),
        };
        for n in (0..s.lines.min(3)).rev() {
            // The newest line goes in first: the retry, then the timeout
            // it follows.
            if s.timeouts > 0 && n == 0 {
                lines.push(out(spec.act, id, t, 98));
                lines.push(out(spec.act, id, t, 99));
            } else {
                lines.push(out(spec.act, id, t, n));
            }
        }
        t -= 1;
    }
    lines.reverse();
    if spec.act == Act::Hung {
        lines = before_it_hung(last_print);
    }
    if spec.act == Act::Crashed {
        lines = [2u32, 0, 1, 3]
            .iter()
            .enumerate()
            .map(|(i, n)| out(spec.act, id, last_alive - 3 + i as i64, *n))
            .collect();
    }
    let mut totals = Counts::default();
    for s in &seconds {
        totals.lines += u64::from(s.lines);
        totals.timeouts += u64::from(s.timeouts);
        totals.retries += u64::from(s.retries);
    }
    for m in &minutes {
        totals.lines += u64::from(m.lines);
        totals.timeouts += u64::from(m.timeouts);
    }
    let last_output = seconds
        .iter()
        .rev()
        .find(|s| s.lines > 0)
        .map(|s| s.at)
        .or(quiet_from)
        .or((spec.act == Act::Rounds).then(|| last_look(now)));
    let last_life = seconds
        .iter()
        .rev()
        .find(|s| s.lines > 0 || s.cpu >= 1.0 || s.io >= 16 * 1024)
        .map(|s| s.at)
        .or(last_output)
        .or(Some(started));
    let recent = |secs: i64| Minute::window(seconds.iter(), now, secs, 0);
    let silence = now - last_life.unwrap_or(now);
    let (state, why, limit, conns, orphan, ghost_since, exit_code, end_note) = match spec.act {
        Act::Hung => (
            State::Stuck,
            format!(
                "no output, no processor, no disk for {}. Open connection to 203.0.113.7:443. Check for a call with no timeout.",
                util::dur(HUNG_FOR)
            ),
            None,
            vec![Conn {
                remote: "203.0.113.7:443".into(),
                local: false,
            }],
            false,
            None,
            None,
            None,
        ),
        Act::Ghost => (
            State::Ghost,
            format!(
                "Its subagent finished, but Claude still counts this shell as running. No matching worker found for {} (since {}).",
                util::dur(GHOST_FOR),
                util::clock(now - GHOST_FOR)
            ),
            None,
            Vec::new(),
            true,
            Some(now - GHOST_FOR),
            None,
            None,
        ),
        Act::Timeouts => {
            let five = recent(300);
            (
                State::Timeouts,
                format!(
                    "{} timeouts in the last 5 minutes, and rising, {} retries.",
                    five.timeouts.max(3),
                    five.retries.max(3)
                ),
                None,
                vec![
                    Conn {
                        remote: "198.51.100.8:443".into(),
                        local: false,
                    },
                    Conn {
                        remote: "198.51.100.8:443".into(),
                        local: false,
                    },
                ],
                false,
                None,
                None,
                None,
            )
        }
        Act::Overtime => (
            State::Over,
            format!("running {}, over its 30m 00s limit.", util::dur(spec.age)),
            Some(Rule {
                matches: spec.key.into(),
                seconds: 1800,
                stop: false,
            }),
            Vec::new(),
            false,
            None,
            None,
            None,
        ),
        Act::Compiler => (
            State::Busy,
            format!(
                "working without printing: processor {:.0}%.",
                seconds.last().map(|s| s.cpu).unwrap_or(300.0)
            ),
            None,
            Vec::new(),
            false,
            None,
            None,
            None,
        ),
        Act::Crashed => (
            State::Died,
            format!(
                "ended at {} (exit code 1), after {}",
                util::clock(now - 249),
                util::dur(spec.age - 249)
            ),
            None,
            Vec::new(),
            false,
            None,
            Some(1),
            None,
        ),
        Act::Finished => (
            State::Done,
            format!(
                "ended at {} (exit code 0), after {}",
                util::clock(now - 720),
                util::dur(spec.age - 720)
            ),
            None,
            Vec::new(),
            false,
            None,
            Some(0),
            Some("completed".to_string()),
        ),
        Act::Rounds if silence > 30 => (
            State::Quiet,
            format!(
                "Expected pause up to {}. Inactivity warning in {} if still quiet.",
                util::short_dur(REST),
                util::dur(REST + crate::cadence::grace(REST) - silence)
            ),
            None,
            Vec::new(),
            false,
            None,
            None,
            None,
        ),
        _ => (
            State::Live,
            format!("printing: {} lines in the last minute.", recent(60).lines),
            None,
            if spec.act == Act::Server {
                vec![Conn {
                    remote: "127.0.0.1:5173".into(),
                    local: true,
                }]
            } else {
                Vec::new()
            },
            false,
            None,
            None,
            None,
        ),
    };
    let cpu = if ended.is_some() || matches!(spec.act, Act::Hung | Act::Ghost) {
        0.0
    } else {
        seconds.last().map(|s| s.cpu).unwrap_or(0.0)
    };
    let tree: Vec<ProcRow> = spec
        .tree
        .iter()
        .map(|(pid, depth, name, cmd)| ProcRow {
            pid: *pid,
            depth: *depth,
            name: name.to_string(),
            cmd: cmd.to_string(),
            cpu: if *depth == spec.tree.len().saturating_sub(1) {
                cpu
            } else {
                0.0
            },
            memory: 18_000_000 + u64::from(*pid) * 2048,
        })
        .collect();
    let files = if spec.file.is_empty() {
        Vec::new()
    } else {
        vec![FileView {
            path: PathBuf::from(spec.file),
            name: spec.file.to_string(),
            size: 40_000 + (hash(id, 3) % 2_000_000),
            binary: false,
            modified: last_output,
            transcript: spec.act == Act::Subagent,
        }]
    };
    let mut progress = None;
    let mut counters = crate::progress::Counters::default();
    for line in &lines {
        counters.read(&mut progress, &line.text, line.at, 0);
    }
    JobView {
        progress,
        key: spec.key.into(),
        session: Some(spec.session.into()),
        agent: spec.agent.into(),
        origin: spec.origin.clone(),
        title: spec.title.into(),
        command: spec.command.into(),
        pids: spec.tree.iter().map(|t| t.0).collect(),
        main_pid: spec.tree.last().map(|t| t.0),
        started,
        ended: if spec.act == Act::Ghost { None } else { ended },
        exit_code,
        end_note,
        believed_running: ended.is_none(),
        by_agent: if spec.act == Act::Ghost {
            Some("a91c04d7e2b8f6a35".into())
        } else {
            None
        },
        files,
        lines,
        seconds,
        minutes,
        totals,
        last_output,
        last_life,
        longest_gap: if spec.act == Act::Rounds { REST } else { 0 },
        interval: (spec.act == Act::Rounds).then_some(REST),
        next_check: None,
        stuck_after: if spec.act == Act::Rounds {
            REST + crate::cadence::grace(REST)
        } else {
            600
        },
        state,
        why,
        cpu,
        memory: tree_memory(spec),
        io: 0,
        conns,
        limit,
        orphan,
        ghost_since,
        listens: if spec.act == Act::Server {
            vec![5173]
        } else {
            Vec::new()
        },
        agent_done: None,
        shells_left: 0,
        prompt: None,
        looping: None,
        dismissed: false,
        tree,
    }
}

fn tree_memory(spec: &Spec) -> u64 {
    spec.tree
        .iter()
        .map(|t| 18_000_000 + u64::from(t.0) * 2048)
        .sum()
}

fn out(act: Act, id: i64, t: i64, n: u32) -> OutLine {
    let text = text_of(act, id, t, n);
    let kind = if act == Act::Subagent {
        Kind::Plain
    } else {
        classify(&text)
    };
    OutLine {
        at: t,
        kind,
        trouble: Trouble::of(kind),
        text,
        source: 0,
    }
}
