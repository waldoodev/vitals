//! The monitor look: the ward. Each job is a bay with a trace that sweeps
//! along and beats when the job prints, and big numbers beside it. A job
//! that goes flat sets off the alarm at the top, and Enter opens the
//! bedside view with everything known about it.

use super::paint::{fill, put, put_text, right_of, wrap};
use super::theme::{self, alarming, classic_color, ward as W, ward_color, ward_word};
use super::trace::{self, Pulse};
use super::{App, Cmd, Hit, Look, Row};
use crate::classify::Kind;
use crate::monitor::{Origin, Second, State};
use crate::util;
use crate::view::JobView;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

/// The column the state word takes, before the title.
const WORD: u16 = 11;
/// Rows of trace for the picked job.
const BIG_TRACE: u16 = 4;

/// `text` with a capital first letter.
pub(super) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// An agent's name as people write it.
pub(super) fn agent_name(agent: &str) -> String {
    match agent {
        "claude-code" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "gemini" => "Gemini CLI".into(),
        "cursor-agent" => "Cursor".into(),
        "qwen-code" => "Qwen Code".into(),
        "aider" => "Aider".into(),
        "opencode" => "OpenCode".into(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

/// A job's numbers in words: each a few styled pieces, like "153" in
/// green and " lines/min" in grey.
fn numbers(job: &JobView, now: i64) -> Vec<Vec<(String, Style)>> {
    let value =
        |text: String, color: Color| (text, Style::new().fg(color).add_modifier(Modifier::BOLD));
    let label = |text: &str| (text.to_string(), Style::new().fg(W::DIM));
    if job.state == State::Ghost {
        return vec![vec![label("no program running")]];
    }
    let per_minute = job.recent(60).lines;
    let five = job.recent(300);
    let silence = job.silence(now);
    let third = match job.state {
        State::Stuck => vec![label("flat for "), value(util::dur(silence), W::RED)],
        State::Over => {
            let over = job
                .limit
                .as_ref()
                .map(|l| job.runtime(now) - l.seconds)
                .unwrap_or(0);
            vec![label("over by "), value(util::dur(over), W::YELLOW)]
        }
        State::Errors => vec![
            value(five.errors.to_string(), W::RED),
            label(" errors in 5 min"),
        ],
        _ if five.timeouts > 0 || job.state == State::Timeouts => {
            vec![
                value(five.timeouts.to_string(), W::ORANGE),
                label(" timeouts in 5 min"),
            ]
        }
        _ => vec![
            label("quiet "),
            value(
                util::short_dur(silence),
                if silence > 60 { W::YELLOW } else { W::SOFT },
            ),
        ],
    };
    vec![
        vec![
            value(
                per_minute.to_string(),
                if per_minute > 0 { W::GREEN } else { W::SOFT },
            ),
            label(" lines/min"),
        ],
        vec![
            value(
                format!("{:.0}%", job.cpu),
                if job.cpu >= 1.0 { W::CYAN } else { W::SOFT },
            ),
            label(" cpu"),
        ],
        third,
    ]
}

/// Writes styled pieces so they end at `right`. Returns where they start.
fn spans_right(buf: &mut Buffer, right: u16, y: u16, spans: &[(String, Style)], bg: Color) -> u16 {
    let width: u16 = spans.iter().map(|(t, _)| t.chars().count() as u16).sum();
    let mut x = right.saturating_sub(width);
    let start = x;
    for (text, style) in spans {
        x = put(buf, x, y, right, text, style.bg(bg));
    }
    start
}

/// A reading on the right of a bay: a label, a big number, a unit.
struct Reading {
    label: &'static str,
    value: String,
    unit: &'static str,
    color: Color,
}

fn big_duration(secs: i64) -> (String, &'static str) {
    let s = secs.max(0);
    if s < 60 {
        (s.to_string(), "s")
    } else if s < 3600 {
        ((s / 60).to_string(), "m")
    } else if s < 86_400 {
        ((s / 3600).to_string(), "h")
    } else {
        ((s / 86_400).to_string(), "d")
    }
}

fn readings(job: &JobView, now: i64, flash: bool) -> Vec<Reading> {
    let ended = job.ended.is_some() || job.state == State::Ghost;
    let per_minute = job.recent(60).lines.min(9999);
    let lines = Reading {
        label: "LINES/MIN",
        value: if ended {
            "--".into()
        } else {
            per_minute.to_string()
        },
        unit: "",
        color: if per_minute > 0 { W::GREEN } else { W::DIM },
    };
    let cpu = Reading {
        label: "CPU %",
        value: if ended {
            "--".into()
        } else {
            (job.cpu.round() as i64).min(999).to_string()
        },
        unit: "",
        color: if job.cpu >= 1.0 { W::CYAN } else { W::DIM },
    };
    let five = job.recent(300);
    let third = match job.state {
        State::Ghost => {
            let (v, u) = big_duration(job.silence(now));
            Reading {
                label: "NO SIGNAL",
                value: v,
                unit: u,
                color: W::PURPLE,
            }
        }
        State::Done | State::Stopped | State::Ended | State::Died => Reading {
            label: "EXIT CODE",
            value: job
                .exit_code
                .map(|c| c.clamp(-99, 999).to_string())
                .unwrap_or_else(|| "--".into()),
            unit: "",
            color: if job.state == State::Died {
                W::RED
            } else {
                W::GREEN_DIM
            },
        },
        State::Over => {
            let (v, u) = big_duration(job.runtime(now));
            Reading {
                label: "RUNNING",
                value: v,
                unit: u,
                color: W::YELLOW,
            }
        }
        _ if five.timeouts > 0 || job.state == State::Timeouts => Reading {
            label: "T/O 5 MIN",
            value: five.timeouts.min(999).to_string(),
            unit: "",
            color: W::ORANGE,
        },
        State::Stuck => {
            let (v, u) = big_duration(job.silence(now));
            Reading {
                label: "FLAT FOR",
                value: v,
                unit: u,
                color: if flash { W::RED } else { W::RED_DARK },
            }
        }
        _ => {
            let silence = job.silence(now);
            let (v, u) = big_duration(silence);
            Reading {
                label: "QUIET",
                value: v,
                unit: u,
                color: if silence > 60 { W::YELLOW } else { W::DIM },
            }
        }
    };
    vec![lines, cpu, third]
}

/// What a reading is called outside the Monitor look.
fn plain_label(label: &str) -> &str {
    match label {
        "FLAT FOR" => "SILENT FOR",
        "NO SIGNAL" => "GONE FOR",
        "T/O 5 MIN" => "TIMEOUTS, 5 MIN",
        other => other,
    }
}

/// The page of one job in the colours of the other looks: it is drawn in
/// the Monitor look's, and each of those has its match there.
pub(super) fn repaint(buf: &mut Buffer, area: Rect) {
    let plain = |color: Color| match color {
        W::BG => theme::BG,
        W::BAY => theme::PANEL,
        W::GRID => theme::HOVER,
        W::FRAME => theme::LINE,
        W::TEXT | W::WHITE => theme::TEXT,
        W::DIM | W::SOFT => theme::DIM,
        W::FAINT => Color::Rgb(100, 109, 131),
        W::GREEN => theme::GREEN,
        W::GREEN_DIM => Color::Rgb(58, 128, 88),
        W::CYAN => theme::CYAN,
        W::YELLOW => theme::YELLOW,
        W::ORANGE => theme::ORANGE,
        W::RED => theme::RED,
        W::RED_DARK => Color::Rgb(92, 36, 44),
        W::PURPLE => theme::PURPLE,
        other => other,
    };
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.fg = plain(cell.fg);
                cell.bg = plain(cell.bg);
            }
        }
    }
}

fn kind_color(kind: Kind) -> Color {
    match kind {
        Kind::Timeout | Kind::RateLimit => W::ORANGE,
        Kind::Retry | Kind::Warn => W::YELLOW,
        Kind::Error => W::RED,
        Kind::Plain => W::TEXT,
    }
}

fn origin_short(job: &JobView) -> String {
    match &job.origin {
        Origin::Task {
            id,
            kind: crate::claude::TaskKind::Shell,
        } => format!("shell {id}"),
        Origin::Task {
            kind: crate::claude::TaskKind::Agent,
            ..
        } => "subagent".into(),
        Origin::Command => "command".into(),
        Origin::Detached => "on its own".into(),
        Origin::Child => "child".into(),
    }
}

/// Advice for the person, by state.
fn advice(job: &JobView) -> Option<String> {
    Some(match job.state {
        State::Stuck if !job.conns.iter().all(|c| c.local) => {
            "Check the last checkpoint and any expected wait. A network request may be hanging. P asks the agent to investigate.".into()
        }
        State::Stuck => "Check its schedule and latest checkpoint. Use I for an expected pause or P to ask the agent.".into(),
        State::Ghost => format!(
            "No worker found for task {}. Check the latest checkpoint and look for detached work before retrying.",
            job.task_id().unwrap_or("?")
        ),
        State::Timeouts => "The service it calls is slow or refusing. Its output says which calls fail; a time limit (L) stops it running on for ever.".into(),
        State::Errors => "It keeps hitting errors: the output says which.".into(),
        State::Over => "Stop it (S), or give it more time (L).".into(),
        State::Died => "It ended with an error: the last lines of its output say why.".into(),
        State::Asking => "Review the prompt in the original terminal. Confirm what it will do before answering.".into(),
        State::Left => "The subagent that started it is done, so nobody reads it. Stop it (s) if nothing needs it.".into(),
        State::Flawed => "Do not trust \"done\" yet: its output shows what failed on the way. Check its results.".into(),
        State::Quiet | State::Wait if job.longest_gap > 0 => format!(
            "Quiet is normal for it: it has rested up to {} before. Called stuck only after {}.",
            util::dur(job.longest_gap),
            util::dur(job.stuck_after)
        ),
        _ => return None,
    })
}

impl App {
    fn flash(&self) -> bool {
        (self.now_ms / 500) % 2 == 0
    }

    pub(super) fn render_ward(&mut self, frame: &mut Frame) {
        let area = frame.area();
        fill(frame.buffer_mut(), area, W::BG);
        if area.width < 70 || area.height < 18 {
            let buf = frame.buffer_mut();
            put(
                buf,
                2,
                1,
                area.right(),
                "VITALS needs a bigger window",
                Style::new().fg(W::GREEN).add_modifier(Modifier::BOLD),
            );
            put(
                buf,
                2,
                2,
                area.right(),
                &format!("at least 70 x 18 (now {} x {})", area.width, area.height),
                Style::new().fg(W::DIM),
            );
            return;
        }
        let top = Rect { height: 1, ..area };
        let band = Rect {
            y: area.y + 1,
            height: 1,
            ..area
        };
        let bottom = Rect {
            y: area.bottom() - 1,
            height: 1,
            ..area
        };
        let body = Rect {
            x: area.x + 1,
            y: area.y + 3,
            width: area.width - 2,
            height: area.height - 4,
        };
        self.ward_top(frame, top);
        self.ward_band(frame, band);
        if self.waiting {
            self.ward_splash(frame, body);
        } else if self.bedside && self.job().is_some() {
            self.ward_bedside(frame, body);
        } else {
            self.bedside = false;
            self.ward_list(frame, body);
        }
        self.ward_bottom(frame, bottom);
    }

    fn alarm_jobs(&self) -> Vec<usize> {
        let mut list: Vec<usize> = self
            .job_order()
            .into_iter()
            .filter(|i| {
                let s = self.snap.jobs[*i].state;
                self.snap.jobs[*i].needs_you() && !matches!(s, State::Died | State::Flawed)
            })
            .collect();
        list.sort_by_key(|i| std::cmp::Reverse(self.snap.jobs[*i].state.weight()));
        list
    }

    /// The top line: the heart, how many agents and jobs, the clock.
    fn ward_top(&mut self, frame: &mut Frame, area: Rect) {
        let worst = self.alarm_jobs().first().map(|i| self.snap.jobs[*i].state);
        let buf = frame.buffer_mut();
        fill(buf, area, W::BAY);
        let red = worst.is_some_and(|s| matches!(s, State::Stuck | State::Ghost));
        let period = if worst.is_some() { 600 } else { 1000 };
        let lit = self.now_ms.rem_euclid(period) < 180;
        let heart = if red { W::RED } else { W::GREEN };
        let mut x = put(
            buf,
            area.x + 1,
            area.y,
            area.right(),
            "♥",
            Style::new()
                .fg(if lit { W::WHITE } else { heart })
                .bg(W::BAY)
                .add_modifier(Modifier::BOLD),
        );
        x = put(
            buf,
            x + 1,
            area.y,
            area.right(),
            "vitals",
            Style::new()
                .fg(W::WHITE)
                .bg(W::BAY)
                .add_modifier(Modifier::BOLD),
        );
        let now = self.now_ms.div_euclid(1000);
        x += 3;
        let agents = self.snap.sessions.len();
        let running = self
            .snap
            .jobs
            .iter()
            .filter(|j| j.ended.is_none() && j.state != State::Ghost)
            .count();
        let summary = format!(
            "{agents} agent{} · {running} job{} running",
            if agents == 1 { "" } else { "s" },
            if running == 1 { "" } else { "s" }
        );
        x = put(
            buf,
            x,
            area.y,
            area.right(),
            &summary,
            Style::new().fg(W::SOFT).bg(W::BAY),
        );
        let clock = util::clock_secs(now);
        let mut right = area.right() - 1;
        if self.demo {
            let tag = " DEMO ";
            right = right_of(right, tag);
            put(
                buf,
                right,
                area.y,
                area.right(),
                tag,
                Style::new()
                    .fg(W::BG)
                    .bg(W::YELLOW)
                    .add_modifier(Modifier::BOLD),
            );
            right -= 1;
        }
        let at = right_of(right, &clock);
        if at > x + 1 {
            put(
                buf,
                at,
                area.y,
                area.right(),
                &clock,
                Style::new()
                    .fg(W::TEXT)
                    .bg(W::BAY)
                    .add_modifier(Modifier::BOLD),
            );
        }
    }

    /// The second line: what needs the person, each kind clickable, or a
    /// note after a key.
    fn ward_band(&mut self, frame: &mut Frame, area: Rect) {
        let buf = frame.buffer_mut();
        fill(buf, area, W::BG);
        if let Some((note, _)) = self.note.clone() {
            put_text(
                buf,
                area.x + 1,
                area.y,
                area.right(),
                &format!("» {note}"),
                Style::new().fg(W::CYAN).add_modifier(Modifier::BOLD),
            );
            return;
        }
        if self.waiting || self.snap.jobs.is_empty() {
            return;
        }
        let kinds = [
            State::Stuck,
            State::Ghost,
            State::Timeouts,
            State::Errors,
            State::Over,
            State::Died,
        ];
        let counts: Vec<(State, usize, String)> = kinds
            .iter()
            .filter_map(|s| {
                let jobs: Vec<&JobView> = self
                    .snap
                    .jobs
                    .iter()
                    .filter(|j| j.state == *s && !(self.hide_ended && *s == State::Died))
                    .collect();
                jobs.first().map(|j| (*s, jobs.len(), j.key.clone()))
            })
            .collect();
        if counts.is_empty() {
            put(
                buf,
                area.x + 1,
                area.y,
                area.right(),
                "✓ Every running job shows signs of life.",
                Style::new().fg(W::GREEN),
            );
            return;
        }
        let total: usize = counts.iter().map(|c| c.1).sum();
        let lead = format!("{total} need{} you:", if total == 1 { "s" } else { "" });
        let mut x = put(
            buf,
            area.x + 1,
            area.y,
            area.right(),
            &lead,
            Style::new().fg(W::WHITE).add_modifier(Modifier::BOLD),
        );
        let mut zones = Vec::new();
        for (state, n, key) in counts {
            let text = format!("{n} {}", ward_word(state));
            let start = x + 3;
            x = put(
                buf,
                start,
                area.y,
                area.right(),
                &text,
                Style::new()
                    .fg(ward_color(state))
                    .add_modifier(Modifier::BOLD),
            );
            zones.push((
                Rect {
                    x: start,
                    y: area.y,
                    width: x.saturating_sub(start),
                    height: 1,
                },
                Hit::Job(key),
            ));
        }
        self.zones.extend(zones);
    }

    fn ward_splash(&mut self, frame: &mut Frame, area: Rect) {
        let buf = frame.buffer_mut();
        let y = area.y + area.height / 2 - 2;
        let width = 40.min(area.width - 4);
        let x = area.x + (area.width - width) / 2;
        let now = self.now_ms.div_euclid(1000);
        let seconds: Vec<Second> = (now - 60..=now)
            .map(|t| Second {
                at: t,
                lines: if t % 2 == 0 { 9 } else { 0 },
                alive: true,
                ..Second::default()
            })
            .collect();
        trace::sweep(
            buf,
            x,
            y,
            width,
            3,
            &Pulse::new(&seconds),
            self.now_ms,
            true,
            W::GREEN,
            W::BG,
            self.pen,
        );
        let text = "Looking for AI agents and the jobs they started...";
        put(
            buf,
            area.x + (area.width.saturating_sub(text.len() as u16)) / 2,
            y + 4,
            area.right(),
            text,
            Style::new().fg(W::SOFT),
        );
    }

    /// Every agent and its jobs, a card a job. The picked job gets a big
    /// trace; the others a one-line one.
    fn ward_list(&mut self, frame: &mut Frame, area: Rect) {
        let rows = self.rows();
        if rows.is_empty() {
            let buf = frame.buffer_mut();
            let y = area.y + area.height / 3;
            let lines = [
                (
                    "No jobs in this view.",
                    Style::new().fg(W::WHITE).add_modifier(Modifier::BOLD),
                ),
                ("", Style::new()),
                (
                    "vitals watches Claude Code, Codex, Gemini CLI, Cursor, Aider, OpenCode,",
                    Style::new().fg(W::SOFT),
                ),
                (
                    "Goose, Amp, Qwen Code, Copilot CLI, Kimi and Crush.",
                    Style::new().fg(W::SOFT),
                ),
                (
                    "Start one: its programs show up here the moment it runs them.",
                    Style::new().fg(W::SOFT),
                ),
            ];
            for (i, (text, style)) in lines.iter().enumerate() {
                let x = area.x + area.width.saturating_sub(text.chars().count() as u16) / 2;
                put(buf, x, y + i as u16, area.right(), text, *style);
            }
            return;
        }
        let selected = self.selected.clone();
        let big = if area.height >= 30 { BIG_TRACE } else { 2 };
        let heights: Vec<u16> = rows
            .iter()
            .enumerate()
            .map(|(n, r)| match r {
                Row::Session(_) | Row::Loose => {
                    if n == 0 {
                        1
                    } else {
                        2
                    }
                }
                Row::Job(i) => {
                    let job = &self.snap.jobs[*i];
                    if matches!(
                        job.state,
                        State::Done | State::Stopped | State::Ended | State::Died
                    ) {
                        1
                    } else if selected.as_ref() == Some(&job.key) {
                        2 + big + 1
                    } else {
                        4
                    }
                }
            })
            .collect();
        let total: u16 = heights.iter().sum();
        // Scroll so the picked job is in view, with its agent if it fits.
        let header = |r: &Row| matches!(r, Row::Session(_) | Row::Loose);
        let mut top = 0u16;
        if total > area.height {
            let mut y = 0u16;
            let mut header_y = 0u16;
            for (r, h) in rows.iter().zip(&heights) {
                if header(r) {
                    header_y = y;
                }
                if let Row::Job(i) = r
                    && selected.as_ref() == Some(&self.snap.jobs[*i].key)
                {
                    let end = y + h;
                    top = if end - header_y <= area.height {
                        header_y
                    } else {
                        end.saturating_sub(area.height)
                    };
                    top = top.min(total - area.height);
                    break;
                }
                y += h;
            }
        }
        let mut y = 0u16;
        let mut hidden_above = false;
        let mut hidden_below = false;
        for (r, h) in rows.iter().zip(&heights) {
            let start = y;
            y += h;
            if start < top {
                hidden_above = true;
                continue;
            }
            if start + h > top + area.height {
                hidden_below = true;
                continue;
            }
            let rect = Rect {
                x: area.x,
                y: area.y + start - top,
                width: area.width,
                height: *h,
            };
            match r {
                Row::Session(si) => self.ward_session(frame, rect, *si),
                Row::Loose => self.ward_loose(frame, rect),
                Row::Job(i) => {
                    if matches!(
                        self.snap.jobs[*i].state,
                        State::Done | State::Stopped | State::Ended | State::Died
                    ) {
                        self.ward_ended(frame, rect, *i);
                    } else {
                        self.ward_card(frame, rect, *i);
                    }
                }
            }
        }
        let buf = frame.buffer_mut();
        if hidden_above {
            put(
                buf,
                area.right() - 10,
                area.y,
                area.right(),
                " ▲ more ",
                Style::new().fg(W::BG).bg(W::SOFT),
            );
        }
        if hidden_below {
            put(
                buf,
                area.right() - 10,
                area.bottom() - 1,
                area.right(),
                " ▼ more ",
                Style::new().fg(W::BG).bg(W::SOFT),
            );
        }
    }

    /// An agent's line, on the last row of `area`: its name, what it is
    /// working on, a rule, how many jobs.
    fn ward_session(&mut self, frame: &mut Frame, area: Rect, index: usize) {
        let session = self.snap.sessions[index].clone();
        let count = self
            .snap
            .jobs
            .iter()
            .filter(|j| j.session.as_deref() == Some(session.key.as_str()))
            .count();
        let buf = frame.buffer_mut();
        let right = area.right() - 1;
        let y = area.bottom() - 1;
        let mut x = put(
            buf,
            area.x,
            y,
            right,
            &agent_name(&session.agent),
            Style::new().fg(W::CYAN).add_modifier(Modifier::BOLD),
        );
        x = put_text(
            buf,
            x + 2,
            y,
            right.saturating_sub(30),
            &session.title,
            Style::new().fg(W::WHITE).add_modifier(Modifier::BOLD),
        );
        if let Some(cwd) = &session.cwd {
            let cwd = cwd.to_string_lossy();
            if cwd != session.title {
                x = put_text(
                    buf,
                    x + 2,
                    y,
                    right.saturating_sub(24),
                    &cwd,
                    Style::new().fg(W::SOFT),
                );
            }
        }
        match session.busy {
            Some(true) => x = put(buf, x + 2, y, right, "● working", Style::new().fg(W::GREEN)),
            Some(false) => x = put(buf, x + 2, y, right, "○ idle", Style::new().fg(W::SOFT)),
            None => {}
        }
        let tail = format!("{count} job{}", if count == 1 { "" } else { "s" });
        let tail_x = right_of(right, &tail);
        if tail_x > x + 3 {
            let rule = "─".repeat((tail_x - x - 3) as usize);
            put(buf, x + 2, y, tail_x - 1, &rule, Style::new().fg(W::FRAME));
        }
        put(buf, tail_x, y, right, &tail, Style::new().fg(W::SOFT));
    }

    fn ward_loose(&mut self, frame: &mut Frame, area: Rect) {
        let buf = frame.buffer_mut();
        let y = area.bottom() - 1;
        let x = put(
            buf,
            area.x,
            y,
            area.right(),
            "No agent",
            Style::new().fg(W::ORANGE).add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            x + 2,
            y,
            area.right(),
            "jobs whose agent has gone: nobody is waiting for them",
            Style::new().fg(W::SOFT),
        );
    }

    /// A running job: its state and title, one sentence on how it is, and
    /// its trace with the numbers beside it.
    fn ward_card(&mut self, frame: &mut Frame, area: Rect, index: usize) {
        let job = self.snap.jobs[index].clone();
        let now = self.now_ms.div_euclid(1000);
        let flash = self.flash();
        let selected = self.selected.as_ref() == Some(&job.key);
        let card = Rect {
            height: area.height - 1,
            ..area
        };
        let hovered = self.hovered(card);
        let bg = if selected {
            W::BAY_SELECTED
        } else if hovered {
            W::BAY
        } else {
            W::BG
        };
        let color = ward_color(job.state);
        let buf = frame.buffer_mut();
        fill(buf, card, bg);
        let bar = if job.state == State::Stuck && !flash {
            W::RED_DARK
        } else {
            color
        };
        for y in card.y..card.bottom() {
            put(buf, card.x, y, card.x + 1, "▌", Style::new().fg(bar).bg(bg));
        }
        let left = card.x + 2;
        let text_x = left + WORD;
        let right = card.right() - 1;
        // The state and the title.
        put(
            buf,
            left,
            card.y,
            text_x,
            ward_word(job.state),
            Style::new().fg(color).bg(bg).add_modifier(Modifier::BOLD),
        );
        let info = format!("{} · {}", origin_short(&job), util::dur(job.runtime(now)));
        let info_x = right_of(right, &info);
        put_text(
            buf,
            text_x,
            card.y,
            info_x.saturating_sub(2),
            &job.title,
            Style::new()
                .fg(W::WHITE)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            info_x,
            card.y,
            right,
            &info,
            Style::new().fg(W::DIM).bg(bg),
        );
        // How it is, in one sentence.
        let why = if alarming(job.state) {
            W::TEXT
        } else {
            W::SOFT
        };
        put_text(
            buf,
            text_x,
            card.y + 1,
            right,
            &sentence(&job.why),
            Style::new().fg(why).bg(bg),
        );
        // The trace, and the numbers on its right: side by side on one
        // row, one under the other beside a big trace.
        let rows = card.height - 2;
        let numbers = numbers(&job, now);
        let y0 = card.y + 2;
        let numbers_left = if rows == 1 {
            let joined: Vec<(String, Style)> = numbers
                .iter()
                .enumerate()
                .flat_map(|(i, n)| {
                    let gap = if i == 0 {
                        vec![]
                    } else {
                        vec![("    ".to_string(), Style::new())]
                    };
                    gap.into_iter().chain(n.iter().cloned())
                })
                .collect();
            spans_right(buf, right, y0, &joined, bg)
        } else {
            let mut leftmost = right;
            for (i, n) in numbers.iter().enumerate().take(rows as usize) {
                leftmost = leftmost.min(spans_right(buf, right, y0 + i as u16, n, bg));
            }
            leftmost
        };
        let width = numbers_left.saturating_sub(text_x + 3);
        self.draw_trace(buf, &job, text_x, y0, width, rows, bg);
        self.zones.push((card, Hit::Job(job.key.clone())));
    }

    /// A job that has ended: one line.
    fn ward_ended(&mut self, frame: &mut Frame, area: Rect, index: usize) {
        let job = self.snap.jobs[index].clone();
        let now = self.now_ms.div_euclid(1000);
        let selected = self.selected.as_ref() == Some(&job.key);
        let line = Rect { height: 1, ..area };
        let bg = if selected {
            W::BAY_SELECTED
        } else if self.hovered(line) {
            W::BAY
        } else {
            W::BG
        };
        let color = ward_color(job.state);
        let buf = frame.buffer_mut();
        fill(buf, line, bg);
        put(
            buf,
            line.x,
            line.y,
            line.x + 1,
            "▌",
            Style::new().fg(color).bg(bg),
        );
        let left = line.x + 2;
        let text_x = left + WORD;
        let right = line.right() - 1;
        put(
            buf,
            left,
            line.y,
            text_x,
            ward_word(job.state),
            Style::new().fg(color).bg(bg).add_modifier(Modifier::BOLD),
        );
        let info = format!("{} · {}", origin_short(&job), util::dur(job.runtime(now)));
        let info_x = right_of(right, &info);
        let x = put_text(
            buf,
            text_x,
            line.y,
            info_x.saturating_sub(2),
            &job.title,
            Style::new().fg(W::TEXT).bg(bg),
        );
        put_text(
            buf,
            x + 3,
            line.y,
            info_x.saturating_sub(2),
            &sentence(&job.why),
            Style::new().fg(W::SOFT).bg(bg),
        );
        put(
            buf,
            info_x,
            line.y,
            right,
            &info,
            Style::new().fg(W::DIM).bg(bg),
        );
        self.zones.push((line, Hit::Job(job.key.clone())));
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_trace(
        &self,
        buf: &mut Buffer,
        job: &JobView,
        x: u16,
        y: u16,
        width: u16,
        rows: u16,
        bg: Color,
    ) {
        if width < 6 {
            return;
        }
        let color = self.state_color(job.state);
        if job.state == State::Ghost {
            // No signal: a broken line and what it means.
            let mid = y + rows / 2;
            let mut line = String::new();
            for i in 0..width {
                line.push(if (i / 2) % 2 == 0 { '╌' } else { ' ' });
            }
            put(
                buf,
                x,
                mid,
                x + width,
                &line,
                Style::new().fg(Color::Rgb(90, 60, 130)).bg(bg),
            );
            let since = job.ghost_since.map(util::clock).unwrap_or_default();
            let label = if self.look == Look::Monitor {
                format!(" NO SIGNAL · nothing runs it since {since} ")
            } else {
                format!(" nothing runs it since {since} ")
            };
            let lx = x + width.saturating_sub(label.chars().count() as u16) / 2;
            put(
                buf,
                lx,
                mid,
                x + width,
                &label,
                Style::new()
                    .fg(W::PURPLE)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            );
            return;
        }
        let pulse = Pulse::new(&job.seconds);
        let live = job.ended.is_none();
        let now_ms = if live {
            self.now_ms
        } else {
            job.ended.unwrap_or(0) * 1000 + 999
        };
        trace::sweep(
            buf, x, y, width, rows, &pulse, now_ms, live, color, bg, self.pen,
        );
    }

    /// The keys, each one a button.
    fn ward_bottom(&mut self, frame: &mut Frame, area: Rect) {
        fill(frame.buffer_mut(), area, W::BAY);
        let y = area.y;
        let mut hints: Vec<(&str, &str, Cmd)> = Vec::new();
        if self.bedside {
            hints.push(("esc", "back", Cmd::Back));
        } else {
            hints.push(("enter", "open", Cmd::Open));
        }
        hints.push(("p", "ping", Cmd::Ping));
        hints.push(("s", "stop", Cmd::Stop));
        hints.push(("l", "time limit", Cmd::Limit));
        if self.job().is_some_and(|j| alarming(j.state)) {
            hints.push(("d", "I know", Cmd::Dismiss));
        }
        hints.push((
            "h",
            if self.hide_ended {
                "show ended"
            } else {
                "hide ended"
            },
            Cmd::HideEnded,
        ));
        hints.push(("v", "view", Cmd::Look));
        hints.push(("t", "pen", Cmd::Pen));
        hints.push(("?", "help", Cmd::Help));
        hints.push(("q", "quit", Cmd::Quit));
        let mut x = area.x + 1;
        for (key, label, cmd) in hints {
            x += self.hint(frame, x, y, key, label, cmd) + 2;
        }
        if !self.snap.sees_files {
            let text = "files: not visible on this system ";
            let at = right_of(area.right(), text);
            if at > x {
                put(
                    frame.buffer_mut(),
                    at,
                    y,
                    area.right(),
                    text,
                    Style::new().fg(W::DIM).bg(W::BAY),
                );
            }
        }
    }

    /// One key and what it does, clickable. Returns its width.
    fn hint(&mut self, frame: &mut Frame, x: u16, y: u16, key: &str, label: &str, cmd: Cmd) -> u16 {
        let key_text = format!(" {key} ");
        let width = (key_text.chars().count() + 1 + label.chars().count()) as u16;
        let rect = Rect {
            x,
            y,
            width,
            height: 1,
        }
        .intersection(frame.area());
        if rect.width == 0 {
            return width;
        }
        let hovered = self.hovered(rect);
        let buf = frame.buffer_mut();
        let end = put(
            buf,
            x,
            y,
            rect.right(),
            &key_text,
            Style::new()
                .fg(W::BG)
                .bg(if hovered { W::WHITE } else { W::SOFT })
                .add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            end + 1,
            y,
            rect.right(),
            label,
            Style::new()
                .fg(if hovered { W::WHITE } else { W::TEXT })
                .bg(W::BAY),
        );
        self.zones.push((rect, Hit::Cmd(cmd)));
        width
    }
    /// A state's word on the page of one job: the Monitor look has its own.
    fn state_word(&self, state: State) -> &'static str {
        match self.look {
            Look::Monitor => ward_word(state),
            Look::Sessions | Look::Classic => state.tag(),
        }
    }

    fn state_color(&self, state: State) -> Color {
        match self.look {
            Look::Monitor => ward_color(state),
            Look::Sessions | Look::Classic => classic_color(state),
        }
    }

    /// Everything about one job.
    pub(super) fn ward_bedside(&mut self, frame: &mut Frame, area: Rect) {
        let Some(job) = self.job().cloned() else {
            return;
        };
        let monitor_look = self.look == Look::Monitor;
        let now = self.now_ms.div_euclid(1000);
        let flash = self.flash();
        let color = self.state_color(job.state);
        let session_title = job
            .session
            .as_ref()
            .and_then(|k| self.snap.sessions.iter().find(|s| &s.key == k))
            .map(|s| format!("{} · {}", agent_name(&s.agent), s.title))
            .unwrap_or_else(|| "agent gone".into());
        let buf = frame.buffer_mut();
        // Header.
        let word = self.state_word(job.state);
        let (bfg, bbg) = if job.state == State::Stuck && !flash {
            (W::RED, W::RED_DARK)
        } else {
            (W::BG, color)
        };
        let mut x = area.x;
        if monitor_look {
            x = put(
                buf,
                x,
                area.y,
                area.right(),
                "BEDSIDE ",
                Style::new().fg(W::DIM).add_modifier(Modifier::BOLD),
            );
        }
        x = put(
            buf,
            x,
            area.y,
            area.right(),
            &format!(" {word} "),
            Style::new().fg(bfg).bg(bbg).add_modifier(Modifier::BOLD),
        );
        let mut info = format!("{session_title} · {} ", job.origin.label());
        let mut name = job.title.clone();
        if !monitor_look {
            // The name it has in the list comes first, and matters more
            // than how the job was started.
            let short = super::sessions::label(&job);
            if !name.contains(&short) {
                name = format!("{short}  {name}");
            }
            let taken = x + 3 + name.chars().count() as u16;
            if taken > right_of(area.right(), &info) {
                info = format!("{session_title} ");
            }
        }
        let info_x = right_of(area.right(), &info);
        put_text(
            buf,
            x + 1,
            area.y,
            info_x.saturating_sub(2),
            &name,
            Style::new().fg(W::WHITE).add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            info_x,
            area.y,
            area.right(),
            &info,
            Style::new().fg(W::DIM),
        );
        // The big trace and the numbers.
        let trace_rows = (area.height / 4).clamp(5, 9);
        let monitor = Rect {
            x: area.x,
            y: area.y + 1,
            width: area.width,
            height: trace_rows + 2,
        };
        fill(buf, monitor, W::BAY);
        draw_box(
            buf,
            monitor,
            if alarming(job.state) { color } else { W::FRAME },
            W::BAY,
        );
        let panel_width = 52u16.min(area.width / 2);
        let panel_x = monitor.right() - 1 - panel_width;
        for y in monitor.y + 1..monitor.bottom() - 1 {
            put(
                buf,
                panel_x,
                y,
                panel_x + 1,
                "│",
                Style::new().fg(W::GRID).bg(W::BAY),
            );
        }
        self.draw_trace(
            buf,
            &job,
            monitor.x + 2,
            monitor.y + 1,
            panel_x - monitor.x - 3,
            trace_rows,
            W::BAY,
        );
        let mut list = readings(&job, now, flash || !monitor_look);
        if !monitor_look && alarming(job.state) {
            // A small window has room for two numbers, and the last of these
            // is the one that tells what is wrong.
            list.rotate_right(1);
        }
        let mut extra: Vec<Reading> = Vec::new();
        let five = job.recent(300);
        if !list.iter().any(|r| r.label.starts_with("T/O")) {
            extra.push(Reading {
                label: "T/O 5 MIN",
                value: five.timeouts.min(999).to_string(),
                unit: "",
                color: if five.timeouts > 0 { W::ORANGE } else { W::DIM },
            });
        } else {
            let (v, u) = big_duration(job.silence(now));
            extra.push(Reading {
                label: "QUIET",
                value: v,
                unit: u,
                color: W::DIM,
            });
        }
        let all: Vec<&Reading> = list.iter().chain(extra.iter()).collect();
        let cell = (panel_width - 2) / 2;
        for (n, reading) in all.iter().enumerate() {
            let col = (n % 2) as u16;
            let row = (n / 2) as u16;
            let rx = panel_x + 2 + col * cell;
            let ry = monitor.y + 1 + row * 4;
            if ry + 3 >= monitor.bottom() {
                break;
            }
            put(
                buf,
                rx,
                ry,
                rx + cell,
                if monitor_look {
                    reading.label
                } else {
                    plain_label(reading.label)
                },
                Style::new()
                    .fg(W::DIM)
                    .bg(W::BAY)
                    .add_modifier(Modifier::BOLD),
            );
            for (i, text) in trace::big(&reading.value).iter().enumerate() {
                put(
                    buf,
                    rx,
                    ry + 1 + i as u16,
                    rx + cell,
                    text,
                    Style::new().fg(reading.color).bg(W::BAY),
                );
            }
            if !reading.unit.is_empty() {
                let ux = rx + trace::big_width(&reading.value) as u16 + 1;
                put(
                    buf,
                    ux,
                    ry + 3,
                    rx + cell,
                    reading.unit,
                    Style::new()
                        .fg(reading.color)
                        .bg(W::BAY)
                        .add_modifier(Modifier::BOLD),
                );
            }
        }
        // Small facts under the numbers, if there is room.
        let facts_y = monitor.y + 1 + 8;
        if facts_y + 1 < monitor.bottom() {
            let mem = format!(
                "memory {}  ·  ran {}  ·  {} lines",
                util::bytes(job.memory),
                util::dur(job.runtime(now)),
                job.totals.lines
            );
            put(
                buf,
                panel_x + 2,
                facts_y,
                monitor.right() - 1,
                &mem,
                Style::new().fg(W::DIM).bg(W::BAY),
            );
        }
        // The verdict and what to do.
        let mut y = monitor.bottom();
        let text_width = area.width.saturating_sub(4) as usize;
        let x = put(
            buf,
            area.x + 1,
            y,
            area.right(),
            word,
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        );
        let first = wrap(
            &sentence(&job.why),
            text_width.saturating_sub(word.len() + 2),
        );
        for (i, l) in first.iter().take(2).enumerate() {
            put(
                buf,
                if i == 0 { x + 2 } else { area.x + 1 },
                y,
                area.right(),
                l,
                Style::new().fg(W::TEXT),
            );
            y += 1;
        }
        if let Some(advice) = advice(&job) {
            for l in wrap(&advice, text_width).iter().take(2) {
                put(
                    buf,
                    area.x + 1,
                    y,
                    area.right(),
                    l,
                    Style::new().fg(W::CYAN),
                );
                y += 1;
            }
        }
        // The last hours, a bar a minute.
        y += 1;
        let width = area.width.saturating_sub(2) as usize;
        let minutes: Vec<&crate::monitor::Minute> = job
            .minutes
            .iter()
            .rev()
            .take(width.saturating_sub(16))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let label = format!("LAST {} ", util::dur(minutes.len() as i64 * 60));
        let x = put(
            buf,
            area.x + 1,
            y,
            area.right(),
            &label,
            Style::new().fg(W::DIM).add_modifier(Modifier::BOLD),
        );
        let values: Vec<u32> = minutes.iter().map(|m| m.lines).collect();
        let bars = trace::bars(&values);
        let bx = x + 1;
        for (i, ch) in bars.chars().enumerate() {
            let m = minutes[i];
            let c = if m.timeouts > 0 {
                W::ORANGE
            } else if m.lively > 0 {
                W::GREEN_DIM
            } else {
                W::GRID
            };
            let shown = if ch == ' ' {
                if m.lively > 0 { '▁' } else { '·' }
            } else {
                ch
            };
            put(
                buf,
                bx + i as u16,
                y,
                area.right(),
                &shown.to_string(),
                Style::new().fg(c),
            );
        }
        if let Some(first) = minutes.first() {
            put(
                buf,
                bx,
                y + 1,
                area.right(),
                &util::clock(first.at),
                Style::new().fg(W::FAINT),
            );
            let now_label = "now";
            put(
                buf,
                (bx + minutes.len() as u16).saturating_sub(3),
                y + 1,
                area.right(),
                now_label,
                Style::new().fg(W::FAINT),
            );
        }
        y += 3;
        // Output on the left, the programs and files on the right.
        if y + 3 >= area.bottom() {
            return;
        }
        let rest = Rect {
            x: area.x,
            y,
            width: area.width,
            height: area.bottom() - y,
        };
        let side = 50u16.min(rest.width / 2);
        let out_rect = Rect {
            width: rest.width - side - 1,
            ..rest
        };
        let side_rect = Rect {
            x: rest.right() - side,
            width: side,
            ..rest
        };
        self.ward_output(frame.buffer_mut(), out_rect, &job);
        self.ward_facts(frame.buffer_mut(), side_rect, &job, now);
    }

    fn ward_output(&mut self, buf: &mut Buffer, area: Rect, job: &JobView) {
        let source = job
            .files
            .first()
            .map(|f| f.name.clone())
            .unwrap_or_default();
        let title = if job.is_subagent() {
            "WHAT IT DOES"
        } else {
            "OUTPUT"
        };
        let x = put(
            buf,
            area.x + 1,
            area.y,
            area.right(),
            title,
            Style::new().fg(W::DIM).add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            x + 2,
            area.y,
            area.right(),
            &source,
            Style::new().fg(W::FAINT),
        );
        let height = area.height.saturating_sub(1) as usize;
        let total = job.lines.len();
        self.out_scroll = self.out_scroll.min(total.saturating_sub(height));
        let end = total - self.out_scroll;
        let start = end.saturating_sub(height);
        if total == 0 {
            let text = if job.files.is_empty() {
                "It writes no file vitals can follow."
            } else {
                "Nothing printed yet."
            };
            put(
                buf,
                area.x + 1,
                area.y + 1,
                area.right(),
                text,
                Style::new().fg(W::FAINT),
            );
        }
        for (i, line) in job.lines[start..end].iter().enumerate() {
            let y = area.y + 1 + i as u16;
            let x = put(
                buf,
                area.x + 1,
                y,
                area.right(),
                &util::clock_secs(line.at),
                Style::new().fg(W::FAINT),
            );
            put_text(
                buf,
                x + 1,
                y,
                area.right().saturating_sub(2),
                &line.text,
                Style::new().fg(kind_color(line.kind)),
            );
        }
        if self.out_scroll > 0 {
            let tag = format!(" ▼ {} newer ", self.out_scroll);
            put(
                buf,
                right_of(area.right(), &tag),
                area.y,
                area.right(),
                &tag,
                Style::new().fg(W::BG).bg(W::DIM),
            );
        }
    }

    fn ward_facts(&self, buf: &mut Buffer, area: Rect, job: &JobView, now: i64) {
        let mut y = area.y;
        let right = area.right();
        let head = |buf: &mut Buffer, y: u16, text: &str| {
            put(
                buf,
                area.x,
                y,
                right,
                text,
                Style::new().fg(W::DIM).add_modifier(Modifier::BOLD),
            );
        };
        let bottom = area.bottom();
        head(buf, y, "PROGRAMS");
        y += 1;
        if job.tree.is_empty() {
            let text = if job.is_subagent() {
                "runs inside the agent"
            } else {
                "none running"
            };
            put(buf, area.x + 1, y, right, text, Style::new().fg(W::FAINT));
            y += 1;
        }
        for row in &job.tree {
            if y >= bottom {
                return;
            }
            let indent = "  ".repeat(row.depth.min(6));
            let branch = if row.depth > 0 { "└ " } else { "" };
            let cpu = format!(" {:>3.0}%", row.cpu);
            let left = format!("{indent}{branch}{} ", row.pid);
            let x = put(buf, area.x + 1, y, right, &left, Style::new().fg(W::FAINT));
            let cpu_x = right_of(right, &cpu);
            put_text(buf, x, y, cpu_x, &row.short(), Style::new().fg(W::TEXT));
            put(
                buf,
                cpu_x,
                y,
                right,
                &cpu,
                Style::new().fg(if row.cpu >= 1.0 { W::CYAN } else { W::FAINT }),
            );
            y += 1;
        }
        y += 1;
        if y + 1 < bottom && !job.conns.is_empty() {
            head(buf, y, "NETWORK");
            y += 1;
            for conn in job.conns.iter().take(4) {
                if y >= bottom {
                    return;
                }
                let quiet = job.silence(now);
                let (text, c) = if conn.local {
                    (format!("{} (this computer)", conn.remote), W::DIM)
                } else if job.state == State::Stuck {
                    (
                        format!("{}  open, silent {}", conn.remote, util::short_dur(quiet)),
                        W::RED,
                    )
                } else {
                    (format!("{}  open", conn.remote), W::TEXT)
                };
                put_text(buf, area.x + 1, y, right, &text, Style::new().fg(c));
                y += 1;
            }
            y += 1;
        }
        if y + 1 < bottom && !job.files.is_empty() {
            head(buf, y, "FILES IT WRITES");
            y += 1;
            for file in job.files.iter().take(4) {
                if y >= bottom {
                    return;
                }
                let when = file
                    .modified
                    .map(|m| format!("{} ago", util::short_dur(now - m)))
                    .unwrap_or_default();
                let size = util::bytes(file.size);
                let text = format!("{}  {size}  {when}", file.name);
                put_text(buf, area.x + 1, y, right, &text, Style::new().fg(W::TEXT));
                y += 1;
            }
            y += 1;
        }
        if y < bottom {
            head(buf, y, "TIME LIMIT");
            y += 1;
            let text = match &job.limit {
                None => ("none (L gives it one)".to_string(), W::FAINT),
                Some(l) => (
                    format!(
                        "{}{}",
                        util::dur(l.seconds),
                        if l.stop {
                            ", then stopped"
                        } else {
                            ", then flagged"
                        }
                    ),
                    W::YELLOW,
                ),
            };
            if y < bottom {
                put(buf, area.x + 1, y, right, &text.0, Style::new().fg(text.1));
            }
        }
    }
}

/// A box with rounded corners.
fn draw_box(buf: &mut Buffer, area: Rect, color: Color, bg: Color) {
    if area.width < 2 || area.height < 2 {
        return;
    }
    let (h, v, tl, tr, bl, br) = ("─", "│", "╭", "╮", "╰", "╯");
    let style = Style::new().fg(color).bg(bg);
    for x in area.x + 1..area.right() - 1 {
        put(buf, x, area.y, x + 1, h, style);
        put(buf, x, area.bottom() - 1, x + 1, h, style);
    }
    for y in area.y + 1..area.bottom() - 1 {
        put(buf, area.x, y, area.x + 1, v, style);
        put(buf, area.right() - 1, y, area.right(), v, style);
    }
    put(buf, area.x, area.y, area.x + 1, tl, style);
    put(buf, area.right() - 1, area.y, area.right(), tr, style);
    put(buf, area.x, area.bottom() - 1, area.x + 1, bl, style);
    put(
        buf,
        area.right() - 1,
        area.bottom() - 1,
        area.right(),
        br,
        style,
    );
}
