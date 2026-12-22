//! The classic look, in the style of Undone: the logo and what needs a look
//! on top, the agents and their jobs on the left, the picked job on the
//! right, buttons below.
//!
//! Every job in the list has a bar a second that moves as it works, and a
//! short reading ("flat for 13h 02m", "13 timeouts in 5 min"). The picked
//! job has a live chart with its scale, a bar a minute for the last hours,
//! and what runs it.

use super::logo::{BANNER_ROWS, banner_width, heartbeat, logo_row};
use super::paint::{fill, put, put_cut, right_of, wrap};
use super::theme::{
    ASCII, BG, BLUE, CYAN, DIM, GREEN, HOVER, LINE, ORANGE, PANEL, PURPLE, RED, SELECT, TEXT,
    YELLOW, alarming, classic_color,
};
use super::trace::{self, EIGHTHS, Tick};
use super::ward::{agent_name, sentence};
use super::{App, Cmd, Filter, Hit, Row};
use crate::classify::{Kind, Trouble};
use crate::monitor::{Origin, Second, State};
use crate::util;
use crate::view::JobView;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Widget};
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;

fn kind_color(kind: Kind) -> Color {
    match kind {
        Kind::Timeout | Kind::RateLimit => ORANGE,
        Kind::Retry | Kind::Warn => YELLOW,
        Kind::Error => RED,
        Kind::Plain => TEXT,
    }
}

/// The mark in front of a line of output that is not plain.
fn kind_mark(kind: Kind) -> &'static str {
    match kind {
        Kind::Timeout | Kind::RateLimit => "!",
        Kind::Error => "x",
        Kind::Retry | Kind::Warn => "~",
        Kind::Plain => " ",
    }
}

/// The state as a fixed-width tag: `[STUCK  ]`.
fn tag(state: State) -> String {
    format!("[{:<7}]", state.tag())
}

fn on(color: Color) -> Style {
    Style::new().fg(color).bg(PANEL)
}

/// A job in a few words, for the list and the box on top.
pub(super) fn reading(job: &JobView, now: i64) -> (String, Color) {
    let silent = job.silence(now);
    let five = job.recent(300);
    match job.state {
        State::Stuck => (format!("flat for {}", util::dur(silent)), RED),
        State::Ghost => (format!("nothing runs it, {}", util::dur(silent)), PURPLE),
        State::Timeouts => (format!("{} timeouts in 5 min", five.timeouts), ORANGE),
        State::Errors => (format!("{} errors in 5 min", five.errors), RED),
        State::Over => {
            let over = job
                .limit
                .as_ref()
                .map(|l| job.runtime(now) - l.seconds)
                .unwrap_or(0);
            (format!("over its limit by {}", util::dur(over)), YELLOW)
        }
        State::Died => match job.exit_code {
            Some(code) => (format!("failed, exit code {code}"), RED),
            None => ("failed".into(), RED),
        },
        State::Done => (
            format!("finished fine, {}", util::dur(job.runtime(now))),
            GREEN,
        ),
        State::Stopped => {
            let by = [
                "from vitals",
                "by the agent",
                "by its time limit",
                "in Claude Code",
            ]
            .into_iter()
            .find(|by| job.why.contains(by))
            .unwrap_or("on purpose");
            (format!("stopped {by}"), DIM)
        }
        State::Ended => ("ended, how is not known".into(), DIM),
        State::Live => (format!("{} lines/min", job.recent(60).lines), GREEN),
        State::Busy => (format!("working, cpu {:.0}%", job.cpu), CYAN),
        State::Wait => (
            format!("waiting on the network, {}", util::dur(silent)),
            BLUE,
        ),
        State::Quiet => match &job.looping {
            Some(l) if !l.command.is_empty() => {
                (format!("loops on {}", util::fit(&l.command, 24)), YELLOW)
            }
            _ => (format!("quiet for {}", util::dur(silent)), YELLOW),
        },
        State::New => ("just started".into(), DIM),
        State::Asking => (
            format!(
                "asks: {}",
                util::fit(job.prompt.as_deref().unwrap_or("a question"), 32)
            ),
            YELLOW,
        ),
        State::Left => (
            format!(
                "left running {}",
                util::dur(now - job.agent_done.unwrap_or(now))
            ),
            PURPLE,
        ),
        State::Flawed => {
            let mut trouble = Trouble::NONE;
            for line in &job.lines {
                trouble += line.trouble;
            }
            let timeouts = trouble.timeouts;
            let errors = trouble.errors.saturating_add(trouble.ratelimits);
            let text = match (timeouts, errors) {
                (0, 0) => "says done: check it".to_string(),
                (n, 0) => format!("says done, {n} timeout{}", if n == 1 { "" } else { "s" }),
                (0, n) => format!("says done, {n} error{}", if n == 1 { "" } else { "s" }),
                (a, b) => format!("says done, {a} timeouts {b} err"),
            };
            (text, ORANGE)
        }
        State::Serving => match job.listens.first() {
            Some(port) => (format!("serving on port {port}"), BLUE),
            None => ("serving".into(), BLUE),
        },
    }
}

/// Where a job came from, in a word or two.
fn origin_short(job: &JobView) -> String {
    match &job.origin {
        Origin::Task {
            kind: crate::claude::TaskKind::Agent,
            ..
        } => "subagent".into(),
        Origin::Task { id, .. } => format!("shell {id}"),
        Origin::Command => "command".into(),
        Origin::Detached => "on its own".into(),
        Origin::Child => "program".into(),
    }
}

/// A panel in Undone's style: `+[ 2 JOB ]- in: order-import ---+`.
fn frame_block(
    chip: Option<(&str, Color)>,
    title: &str,
    border: Color,
    extra: Option<(String, Color)>,
) -> Block<'static> {
    let mut spans = vec![Span::styled("[ ", Style::new().fg(border))];
    if let Some((text, color)) = chip {
        spans.push(Span::styled(
            format!(" {text} "),
            Style::new().fg(BG).bg(color).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(
        title.to_string(),
        Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(" ]", Style::new().fg(border)));
    if let Some((text, color)) = extra {
        spans.push(Span::styled("- ", Style::new().fg(border)));
        spans.push(Span::styled(text, Style::new().fg(color)));
        spans.push(Span::styled(" ", Style::new().fg(border)));
    }
    Block::bordered()
        .border_set(ASCII)
        .border_style(Style::new().fg(border))
        .title(Line::from(spans))
        .style(Style::new().bg(PANEL))
}

/// A section heading: a coloured chip and a note after it.
fn section(buf: &mut Buffer, x: u16, y: u16, right: u16, label: &str, color: Color, note: &str) {
    let end = put(
        buf,
        x,
        y,
        right,
        &format!(" {label} "),
        Style::new().fg(BG).bg(color).add_modifier(Modifier::BOLD),
    );
    put_cut(buf, end + 1, y, right, note, on(DIM), "...");
}

/// The bars of a job's last seconds, one a column, oldest on the left.
pub(super) fn bars(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    job: &JobView,
    now: i64,
    bg: Color,
) {
    let end = job.ended.unwrap_or(now);
    let ended = job.ended.is_some();
    for (i, tick) in trace::ticks(&job.seconds, end, width as usize)
        .into_iter()
        .enumerate()
    {
        let (ch, color) = if job.state == State::Ghost {
            (if i % 2 == 0 { '-' } else { ' ' }, PURPLE)
        } else {
            match tick {
                Tick::Unknown => (' ', LINE),
                Tick::Nothing => ('▁', if job.state == State::Stuck { RED } else { LINE }),
                Tick::Busy => ('▁', if ended { DIM } else { CYAN }),
                Tick::Lines(n) => (
                    EIGHTHS[trace::eighths(n) - 1],
                    if ended { DIM } else { GREEN },
                ),
                Tick::Trouble => ('▆', ORANGE),
            }
        };
        put(
            buf,
            x + i as u16,
            y,
            x + width,
            &ch.to_string(),
            Style::new().fg(color).bg(bg),
        );
    }
}

/// A round number at least `top`, for the top of a chart.
fn nice(top: u32) -> u32 {
    let mut step = 1;
    loop {
        for m in [1, 2, 5] {
            if m * step >= top {
                return m * step;
            }
        }
        step *= 10;
    }
}

/// The live chart: a bar a second, as high as what the job printed, with
/// its scale on the left and the time under it. Timeouts are orange and
/// marked `!` on the line under the bars.
#[allow(clippy::too_many_arguments)]
fn chart(buf: &mut Buffer, x: u16, y: u16, width: u16, rows: u16, job: &JobView, now: i64) {
    const LABEL: u16 = 7;
    let cx = x + LABEL + 1;
    let cw = width.saturating_sub(LABEL + 2) as i64;
    if cw < 8 || rows == 0 {
        return;
    }
    let end = job.ended.unwrap_or(now);
    let by_at: HashMap<i64, &Second> = job.seconds.iter().map(|s| (s.at, s)).collect();
    let cols: Vec<Option<&Second>> = (0..cw)
        .map(|i| by_at.get(&(end - (cw - 1 - i))).copied())
        .collect();
    let top = nice(
        cols.iter()
            .flatten()
            .map(|s| s.lines)
            .max()
            .unwrap_or(0)
            .max(1),
    );
    let ended = job.ended.is_some();
    let axis_color = match job.state {
        State::Stuck => RED,
        State::Ghost => PURPLE,
        _ => LINE,
    };
    put(
        buf,
        x,
        y,
        cx,
        &format!("{:>6}", format!("{top}/s")),
        on(DIM),
    );
    put(buf, x, y + rows, cx, &format!("{:>6}", "0"), on(DIM));
    for r in 0..rows {
        put(buf, x + LABEL, y + r, cx, "|", on(LINE));
    }
    put(buf, x + LABEL, y + rows, cx, "+", on(axis_color));
    for (i, col) in cols.iter().enumerate() {
        let at = cx + i as u16;
        let mut axis = ('-', axis_color);
        if let Some(s) = col {
            let trouble = s.timeouts > 0 || s.errors > 0;
            let color = if trouble {
                ORANGE
            } else if ended {
                DIM
            } else {
                GREEN
            };
            let height = if s.lines > 0 {
                ((s.lines as f32 / top as f32) * f32::from(rows) * 8.0)
                    .ceil()
                    .max(1.0) as u16
            } else {
                0
            };
            for r in 0..rows {
                let fill = height.saturating_sub(r * 8).min(8);
                if fill > 0 {
                    put(
                        buf,
                        at,
                        y + rows - 1 - r,
                        at + 1,
                        &EIGHTHS[fill as usize - 1].to_string(),
                        on(color),
                    );
                }
            }
            if height == 0 && (s.cpu >= 1.0 || s.io >= 16 * 1024) {
                put(
                    buf,
                    at,
                    y + rows - 1,
                    at + 1,
                    "▁",
                    on(if ended { DIM } else { CYAN }),
                );
            }
            if trouble {
                axis = ('!', ORANGE);
            }
        }
        put(
            buf,
            at,
            y + rows,
            at + 1,
            &axis.0.to_string(),
            on(axis.1).add_modifier(if axis.0 == '!' {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
        );
    }
    // The time under it.
    let right = cx + cw as u16;
    let labels_y = y + rows + 1;
    put(
        buf,
        cx,
        labels_y,
        right,
        &format!("-{}", util::dur(cw)),
        on(DIM),
    );
    let middle = format!("-{}", util::dur(cw / 2));
    put(
        buf,
        cx + (cw as u16 / 2).saturating_sub(middle.len() as u16 / 2),
        labels_y,
        right,
        &middle,
        on(DIM),
    );
    let last = if ended {
        util::clock(end)
    } else {
        "now".into()
    };
    put(buf, right_of(right, &last), labels_y, right, &last, on(DIM));
    // What the chart cannot show by itself.
    let overlay = match job.state {
        State::Stuck => Some((
            format!(" FLAT FOR {} ", util::dur(job.silence(now)).to_uppercase()),
            RED,
        )),
        State::Ghost => Some((" NO PROGRAM RUNS IT ".to_string(), PURPLE)),
        State::Died => Some((format!(" FAILED AT {} ", util::clock(end)), RED)),
        State::Done => Some((format!(" FINISHED FINE AT {} ", util::clock(end)), GREEN)),
        State::Stopped => Some((format!(" STOPPED AT {} ", util::clock(end)), DIM)),
        State::Ended => Some((format!(" ENDED AT {} ", util::clock(end)), DIM)),
        _ => None,
    };
    if let Some((text, color)) = overlay {
        let w = text.width() as u16;
        let ox = cx + (cw as u16).saturating_sub(w) / 2;
        put(
            buf,
            ox,
            y + rows / 2,
            right,
            &text,
            Style::new().fg(BG).bg(color).add_modifier(Modifier::BOLD),
        );
    }
}

/// The numbers of a job in one row, after its state: Undone's chips row.
fn numbers(buf: &mut Buffer, x: u16, y: u16, right: u16, job: &JobView, now: i64) {
    let five = job.recent(300);
    let per_min = job.recent(60).lines;
    let quiet = job.silence(now);
    let chip = format!(" {} ", job.state.tag());
    let mut x = put(
        buf,
        x,
        y,
        right,
        &chip,
        Style::new()
            .fg(BG)
            .bg(classic_color(job.state))
            .add_modifier(Modifier::BOLD),
    );
    let mut items: Vec<(String, Color)> = vec![
        (
            format!("{per_min} lines/min"),
            if per_min > 0 { GREEN } else { DIM },
        ),
        (
            format!("cpu {:.0}%", job.cpu),
            if job.cpu >= 1.0 { CYAN } else { DIM },
        ),
        (
            format!("quiet {}", util::dur(quiet)),
            if job.state == State::Stuck {
                RED
            } else if quiet >= 60 {
                YELLOW
            } else {
                DIM
            },
        ),
        (
            format!("! {} timeouts", five.timeouts),
            if five.timeouts > 0 { ORANGE } else { DIM },
        ),
        (
            format!("x {} errors", five.errors),
            if five.errors > 0 { RED } else { DIM },
        ),
        (
            format!("~ {} retries", five.retries),
            if five.retries > 0 { YELLOW } else { DIM },
        ),
        ("in 5 min".into(), DIM),
    ];
    if job.memory > 0 {
        items.push((format!("mem {}", util::bytes(job.memory)), DIM));
    }
    for (n, (text, color)) in items.into_iter().enumerate() {
        let gap = if n == 6 { 1 } else { 2 };
        if x + gap + text.width() as u16 > right {
            break;
        }
        x = put(buf, x + gap, y, right, &text, on(color));
    }
}

/// What to do about a job in trouble.
fn advice(job: &JobView) -> Option<&'static str> {
    Some(match job.state {
        State::Stuck => {
            "Check the last checkpoint and expected pause. I sets the interval. P asks the agent to investigate."
        }
        State::Ghost => {
            "No worker found. Check the latest checkpoint and look for detached work before retrying."
        }
        State::Timeouts => {
            "The service it calls is slow or refusing. The output says which calls fail (Enter)."
        }
        State::Errors => "The output says what fails (Enter).",
        State::Over => "Stop it (S), or give it more time (L).",
        State::Died => "It ended with an error: the last lines of output say why (Enter).",
        State::Asking => {
            "Review the prompt in the original terminal. Confirm what it will do before answering."
        }
        State::Left => {
            "The subagent that started it is done, so nobody reads it. Stop it (S) if nothing needs it."
        }
        State::Flawed => {
            "Do not trust \"done\" yet: the output shows what failed on the way (Enter). Check its results."
        }
        _ => return None,
    })
}

impl App {
    pub(super) fn render_classic(&mut self, frame: &mut Frame) {
        let area = frame.area();
        fill(frame.buffer_mut(), area, BG);
        if area.width < 80 || area.height < 24 {
            let buf = frame.buffer_mut();
            put(
                buf,
                2,
                1,
                area.right(),
                "VITALS needs a bigger window",
                Style::new().fg(CYAN).add_modifier(Modifier::BOLD),
            );
            put(
                buf,
                2,
                2,
                area.right(),
                &format!("at least 80 x 24 (now {} x {})", area.width, area.height),
                Style::new().fg(DIM),
            );
            return;
        }
        let buttons = self.classic_buttons();
        let button_rows = place_buttons(&buttons, area.x + 1, area.right().saturating_sub(1))
            .last()
            .map(|p| p.1 + 1)
            .unwrap_or(1);
        let header_height = BANNER_ROWS as u16 + 3;
        let bar_height = button_rows + 1;
        let header = Rect {
            height: header_height,
            ..area
        };
        let main = Rect {
            y: area.y + header_height,
            height: area.height - header_height - bar_height,
            ..area
        };
        let bar = Rect {
            y: area.bottom() - bar_height,
            height: bar_height,
            ..area
        };
        self.classic_header(frame, header);
        let left_width = (area.width * 45 / 100).clamp(44, 70);
        let left = Rect {
            width: left_width,
            ..main
        };
        let right = Rect {
            x: main.x + left_width,
            width: main.width - left_width,
            ..main
        };
        self.classic_list(frame, left);
        if self.waiting {
            let block = frame_block(Some(("2", CYAN)), "JOB", CYAN, None);
            let inner = block.inner(right);
            block.render(right, frame.buffer_mut());
            put(
                frame.buffer_mut(),
                inner.x + 1,
                inner.y + 1,
                inner.right(),
                "Looking for AI agents and their jobs...",
                on(DIM),
            );
        } else if self.bedside && self.job().is_some() {
            self.classic_output(frame, right);
        } else {
            self.bedside = false;
            self.classic_job(frame, right);
        }
        self.classic_bar(frame, bar, &buttons);
    }

    /// Jobs that need a look, the worst first.
    fn alarms(&self) -> Vec<usize> {
        let mut alarms: Vec<usize> = (0..self.snap.jobs.len())
            .filter(|i| self.snap.jobs[*i].needs_you())
            .collect();
        alarms.sort_by_key(|i| std::cmp::Reverse(self.snap.jobs[*i].state.weight()));
        alarms
    }

    fn classic_header(&mut self, frame: &mut Frame, area: Rect) {
        let alarms = self.alarms();
        let stuck = self.snap.jobs.iter().any(|j| j.state == State::Stuck);
        let logo_width = banner_width() as u16 + 6;
        let now = self.now_ms.div_euclid(1000);
        let buf = frame.buffer_mut();
        for row in 0..BANNER_ROWS {
            let line = logo_row(row, self.tick, !alarms.is_empty());
            buf.set_line(area.x, area.y + 1 + row as u16, &line, logo_width);
        }
        let tagline = Style::new().fg(DIM).add_modifier(Modifier::ITALIC);
        put(
            buf,
            area.x + 2,
            area.y + 1 + BANNER_ROWS as u16,
            area.x + logo_width,
            "every job your AI starts, live",
            tagline,
        );
        // The status line, with a heartbeat that goes flat while a job is stuck.
        let y = area.y + 2 + BANNER_ROWS as u16;
        buf.set_line(
            area.x,
            y,
            &heartbeat(7, self.tick / 2, stuck, !alarms.is_empty()),
            9,
        );
        let agents = self.snap.sessions.len();
        let running = self
            .snap
            .jobs
            .iter()
            .filter(|j| j.ended.is_none() && j.state != State::Ghost)
            .count();
        // It stays under the logo: the box on the right goes down to here.
        let edge = area.x + logo_width;
        let mut x = put(
            buf,
            area.x + 10,
            y,
            edge,
            "watching ",
            Style::new().fg(GREEN),
        );
        x = put(
            buf,
            x,
            y,
            edge,
            &format!("{agents} agent{}", if agents == 1 { "" } else { "s" }),
            Style::new().fg(TEXT),
        );
        x = put(buf, x, y, edge, "  |  ", Style::new().fg(LINE));
        put(
            buf,
            x,
            y,
            edge,
            &format!("{running} running"),
            Style::new().fg(TEXT),
        );
        // On the right: what to look at first.
        let tip = Rect {
            x: area.x + logo_width,
            y: area.y,
            width: (area.width - logo_width).min(100),
            height: area.height,
        };
        let block = if alarms.is_empty() {
            frame_block(Some(("*", GREEN)), "ALL GOOD", LINE, None)
        } else {
            frame_block(
                Some(("!", ORANGE)),
                "LOOK AT THESE FIRST",
                ORANGE,
                Some((format!("{}", alarms.len()), ORANGE)),
            )
        };
        let inner = block.inner(tip);
        block.render(tip, buf);
        let right = inner.right().saturating_sub(1);
        if alarms.is_empty() {
            let text = if self.snap.jobs.is_empty() {
                "No jobs right now. Jobs your agents start show up below.".to_string()
            } else {
                format!(
                    "I'm watching {running} job{}. Every one shows signs of life.",
                    if running == 1 { "" } else { "s" }
                )
            };
            put(
                buf,
                inner.x + 1,
                inner.y + 1,
                right,
                &text,
                on(GREEN).add_modifier(Modifier::BOLD),
            );
            put(
                buf,
                inner.x + 1,
                inner.y + 3,
                right,
                "I warn here when a job hangs, times out, runs over its time",
                on(DIM),
            );
            put(
                buf,
                inner.x + 1,
                inner.y + 4,
                right,
                "limit, or is a ghost its agent still waits for.",
                on(DIM),
            );
            return;
        }
        let room = inner.height as usize;
        let shown = if alarms.len() > room {
            room - 1
        } else {
            alarms.len()
        };
        let mut zones = Vec::new();
        for (n, i) in alarms.iter().take(shown).enumerate() {
            let job = &self.snap.jobs[*i];
            let y = inner.y + n as u16;
            let line = Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            };
            let bg = if self.hovered(line) { HOVER } else { PANEL };
            fill(buf, line, bg);
            let x = put(
                buf,
                inner.x + 1,
                y,
                right,
                &tag(job.state),
                Style::new()
                    .fg(BG)
                    .bg(classic_color(job.state))
                    .add_modifier(Modifier::BOLD),
            );
            let (text, color) = reading(job, now);
            let reading_x = right_of(right, &text);
            put(
                buf,
                reading_x,
                y,
                right,
                &text,
                Style::new().fg(color).bg(bg).add_modifier(Modifier::BOLD),
            );
            let title_end = put_cut(
                buf,
                x + 1,
                y,
                reading_x.saturating_sub(3),
                &job.title,
                Style::new().fg(TEXT).bg(bg),
                "...",
            );
            for dot in title_end + 1..reading_x.saturating_sub(1) {
                put(buf, dot, y, right, ".", Style::new().fg(LINE).bg(bg));
            }
            zones.push((line, Hit::Job(job.key.clone())));
        }
        if shown < alarms.len() {
            let more = format!(
                "+ {} more: F lists only the jobs that need you",
                alarms.len() - shown
            );
            put(
                buf,
                inner.x + 1,
                inner.y + shown as u16,
                right,
                &more,
                on(DIM),
            );
            zones.push((
                Rect {
                    x: inner.x,
                    y: inner.y + shown as u16,
                    width: inner.width,
                    height: 1,
                },
                Hit::Filter(Filter::NeedYou),
            ));
        }
        self.zones.extend(zones);
    }

    fn classic_list(&mut self, frame: &mut Frame, area: Rect) {
        let agents = self.snap.sessions.len();
        let extra = Some((
            format!("{agents} agent{}", if agents == 1 { "" } else { "s" }),
            CYAN,
        ));
        let border = if self.bedside { LINE } else { CYAN };
        let block = frame_block(
            Some(("1", if self.bedside { DIM } else { CYAN })),
            "AGENTS AND JOBS",
            border,
            extra,
        );
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        let right = inner.right().saturating_sub(1);
        // The filters, like Undone's "All 2  ! 2  ~ 2".
        let mut x = inner.x + 1;
        for filter in Filter::ALL {
            let count = self.snap.jobs.iter().filter(|j| filter.keeps(j)).count();
            let label = match filter {
                Filter::NeedYou => format!(" ! {} {count} ", filter.name()),
                _ => format!(" {} {count} ", filter.name()),
            };
            let w = label.width() as u16;
            if x + w > right {
                break;
            }
            let rect = Rect {
                x,
                y: inner.y,
                width: w,
                height: 1,
            };
            let style = if self.filter == filter {
                Style::new().fg(BG).bg(CYAN).add_modifier(Modifier::BOLD)
            } else {
                let color = match filter {
                    Filter::All => TEXT,
                    Filter::NeedYou if count > 0 => ORANGE,
                    Filter::Running => GREEN,
                    _ => DIM,
                };
                Style::new()
                    .fg(color)
                    .bg(if self.hovered(rect) { HOVER } else { PANEL })
                    .add_modifier(Modifier::BOLD)
            };
            put(frame.buffer_mut(), x, inner.y, right, &label, style);
            self.zones.push((rect, Hit::Filter(filter)));
            x += w + 1;
        }
        let rule_y = inner.y + 1;
        put(
            frame.buffer_mut(),
            inner.x,
            rule_y,
            inner.right(),
            &"-".repeat(inner.width as usize),
            on(LINE),
        );
        let list = Rect {
            y: inner.y + 2,
            height: inner.height.saturating_sub(2),
            ..inner
        };
        let rows = self.rows();
        if rows.is_empty() {
            let buf = frame.buffer_mut();
            let text = if self.waiting {
                "Looking..."
            } else if self.filter != Filter::All {
                "No jobs here. F shows the others."
            } else {
                "No jobs running."
            };
            put(buf, inner.x + 1, list.y, right, text, on(DIM));
            return;
        }
        // Where each row goes: a job takes two lines. With room, a blank
        // line goes between them.
        let place = |airy: bool| {
            let mut at = 0u16;
            let mut placed = Vec::new();
            for (n, row) in rows.iter().enumerate() {
                let gap = match row {
                    _ if n == 0 => 0,
                    Row::Session(_) | Row::Loose => 1,
                    Row::Job(_) => {
                        u16::from(airy && !matches!(rows[n - 1], Row::Session(_) | Row::Loose))
                    }
                };
                at += gap;
                let height = if matches!(row, Row::Job(_)) { 2 } else { 1 };
                placed.push((*row, at, height));
                at += height;
            }
            (placed, at)
        };
        let (airy, total) = place(true);
        let placed = if total <= list.height {
            airy
        } else {
            place(false).0
        };
        let selected = placed.iter().find(|(r, _, _)| matches!(r, Row::Job(i) if self.selected.as_ref() == Some(&self.snap.jobs[*i].key)));
        let mut first = 0;
        if let Some((_, top, height)) = selected
            && top + height > list.height
        {
            first = top + height - list.height;
        }
        let now = self.now_ms.div_euclid(1000);
        let mut hidden_below = false;
        for (row, top, height) in placed {
            if top < first {
                continue;
            }
            if top + height > first + list.height {
                hidden_below = true;
                continue;
            }
            let y = list.y + top - first;
            match row {
                Row::Session(si) => {
                    let s = self.snap.sessions[si].clone();
                    let buf = frame.buffer_mut();
                    let (status, color) = match s.busy {
                        Some(true) => ("(*) working", GREEN),
                        Some(false) => ("idle", DIM),
                        None => ("", DIM),
                    };
                    let status_x = right_of(right, status);
                    put(buf, status_x, y, right, status, on(color));
                    let mut x = put(
                        buf,
                        inner.x + 1,
                        y,
                        status_x,
                        &agent_name(&s.agent),
                        on(CYAN).add_modifier(Modifier::BOLD),
                    );
                    x = put_cut(
                        buf,
                        x + 2,
                        y,
                        status_x.saturating_sub(2),
                        &s.title,
                        on(TEXT).add_modifier(Modifier::BOLD),
                        "...",
                    );
                    if let Some(cwd) = &s.cwd {
                        let cwd = cwd.display().to_string();
                        if cwd != s.title && x + 4 + (cwd.width() as u16).min(12) < status_x {
                            x = put_cut(
                                buf,
                                x + 2,
                                y,
                                status_x.saturating_sub(2),
                                &cwd,
                                on(DIM),
                                "...",
                            );
                        }
                    }
                    for dash in x + 1..status_x.saturating_sub(1) {
                        put(buf, dash, y, right, "-", on(LINE));
                    }
                }
                Row::Loose => {
                    put(
                        frame.buffer_mut(),
                        inner.x + 1,
                        y,
                        right,
                        "Agent gone",
                        on(ORANGE).add_modifier(Modifier::BOLD),
                    );
                }
                Row::Job(i) => {
                    let job = self.snap.jobs[i].clone();
                    self.classic_entry(
                        frame,
                        &job,
                        Rect {
                            x: inner.x,
                            y,
                            width: inner.width,
                            height: 2,
                        },
                        now,
                    );
                }
            }
        }
        let buf = frame.buffer_mut();
        if first > 0 {
            put(
                buf,
                right_of(inner.right(), "[ ^ more ]"),
                rule_y,
                inner.right(),
                "[ ^ more ]",
                on(CYAN),
            );
        }
        if hidden_below {
            let y = area.bottom() - 1;
            put(
                buf,
                right_of(area.right().saturating_sub(2), "[ v more ]"),
                y,
                area.right(),
                "[ v more ]",
                Style::new().fg(CYAN).bg(PANEL),
            );
        }
    }

    /// One job of the list, on two lines: its state, title and age, then its
    /// bars and a short reading.
    fn classic_entry(&mut self, frame: &mut Frame, job: &JobView, rect: Rect, now: i64) {
        let selected = self.selected.as_ref() == Some(&job.key);
        let bg = if selected {
            SELECT
        } else if self.hovered(rect) {
            HOVER
        } else {
            PANEL
        };
        let ended = matches!(
            job.state,
            State::Done | State::Stopped | State::Ended | State::Died
        );
        let buf = frame.buffer_mut();
        fill(buf, rect, bg);
        let right = rect.right().saturating_sub(1);
        let (y, y2) = (rect.y, rect.y + 1);
        if selected {
            put(
                buf,
                rect.x + 1,
                y,
                right,
                ">",
                Style::new().fg(CYAN).bg(bg).add_modifier(Modifier::BOLD),
            );
        }
        let flash = (self.now_ms / 500) % 2 == 0;
        let tag_style = if job.state == State::Stuck && !flash {
            Style::new().fg(RED).bg(bg).add_modifier(Modifier::BOLD)
        } else {
            Style::new()
                .fg(BG)
                .bg(classic_color(job.state))
                .add_modifier(Modifier::BOLD)
        };
        let tag_x = rect.x + 3;
        let x = put(buf, tag_x, y, right, &tag(job.state), tag_style);
        let age = util::dur(job.runtime(now));
        let age_x = right_of(right, &age);
        put(
            buf,
            age_x,
            y,
            right,
            &age,
            Style::new().fg(if selected { TEXT } else { DIM }).bg(bg),
        );
        let mut title = Style::new().fg(if ended { DIM } else { TEXT }).bg(bg);
        if selected {
            title = title.add_modifier(Modifier::BOLD);
        }
        put_cut(
            buf,
            x + 1,
            y,
            age_x.saturating_sub(2),
            &job.title,
            title,
            "...",
        );
        // Second line: the last seconds, then what they mean.
        let width = ((rect.width as i32 - 6) * 2 / 5).clamp(8, 20) as u16;
        bars(buf, tag_x, y2, width, job, now, bg);
        let (text, color) = reading(job, now);
        let x = put_cut(
            buf,
            tag_x + width + 2,
            y2,
            right,
            &text,
            Style::new().fg(color).bg(bg).add_modifier(Modifier::BOLD),
            "...",
        );
        let origin = origin_short(job);
        if x + 2 + origin.width() as u16 <= right {
            put(
                buf,
                right_of(right, &origin),
                y2,
                right,
                &origin,
                Style::new().fg(DIM).bg(bg),
            );
        }
        self.zones.push((rect, Hit::Job(job.key.clone())));
    }

    fn session_name(&self, job: &JobView) -> String {
        job.session
            .as_ref()
            .and_then(|k| self.snap.sessions.iter().find(|x| &x.key == k))
            .map(|x| format!("{} ({})", x.title, agent_name(&x.agent)))
            .unwrap_or_else(|| "agent gone".into())
    }

    fn classic_job(&mut self, frame: &mut Frame, area: Rect) {
        let Some(job) = self.job().cloned() else {
            let block = frame_block(Some(("2", CYAN)), "JOB", CYAN, None);
            let inner = block.inner(area);
            block.render(area, frame.buffer_mut());
            put(
                frame.buffer_mut(),
                inner.x + 1,
                inner.y,
                inner.right(),
                "Pick a job on the left.",
                on(DIM),
            );
            return;
        };
        let now = self.now_ms.div_euclid(1000);
        let block = frame_block(
            Some(("2", CYAN)),
            "JOB",
            CYAN,
            Some((format!("in: {}", self.session_name(&job)), CYAN)),
        );
        let inner = block.inner(area);
        let buf = frame.buffer_mut();
        block.render(area, buf);
        let x0 = inner.x + 1;
        let right = inner.right().saturating_sub(1);
        let width = right.saturating_sub(x0) as usize;
        let bottom = inner.bottom();
        // What goes in, and how much room each part takes.
        let why = wrap(&sentence(&job.why), width.saturating_sub(1));
        let why: Vec<String> = why.into_iter().take(3).collect();
        let tip: Vec<String> = advice(&job)
            .map(|a| {
                wrap(&format!("-> {a}"), width.saturating_sub(1))
                    .into_iter()
                    .take(2)
                    .collect()
            })
            .unwrap_or_default();
        let minutes: Vec<&crate::monitor::Minute> = {
            let all: Vec<&crate::monitor::Minute> = job.minutes.iter().collect();
            let keep = all.len().min(width.saturating_sub(9));
            all[all.len() - keep..].to_vec()
        };
        let programs = job.tree.len().min(4) as u16;
        // One row per address, with how many connections go there.
        let mut addresses: Vec<(String, bool, usize)> = Vec::new();
        for conn in &job.conns {
            let remote = conn.remote.to_string();
            match addresses.iter_mut().find(|a| a.0 == remote) {
                Some(a) => a.2 += 1,
                None => addresses.push((remote, conn.local, 1)),
            }
        }
        let conns = addresses.len().min(2) as u16;
        let files = job.files.len().min(2) as u16;
        let hours = if minutes.len() >= 2 { 3 } else { 0 };
        let runs = 1 + 1 + programs + conns + files + 1;
        let fixed = 3 + 1 + why.len() as u16 + tip.len() as u16 + 3 + hours + runs;
        let mut gaps = 4u16;
        let mut rows = 6u16;
        while fixed + rows + gaps > inner.height && rows > 3 {
            rows -= 1;
        }
        while fixed + rows + gaps > inner.height && gaps > 0 {
            gaps -= 1;
        }
        let mut gap = |y: &mut u16| {
            if gaps > 0 {
                gaps -= 1;
                *y += 1;
            }
        };
        // Title, numbers, rule.
        let mut y = inner.y;
        let since = format!("since {}", util::clock(job.started));
        let since_x = right_of(right, &since);
        put(buf, since_x, y, right, &since, on(DIM));
        put_cut(
            buf,
            x0,
            y,
            since_x.saturating_sub(2),
            &job.title,
            on(TEXT).add_modifier(Modifier::BOLD),
            "...",
        );
        y += 1;
        numbers(buf, x0, y, right, &job, now);
        y += 1;
        put(
            buf,
            inner.x,
            y,
            inner.right(),
            &"-".repeat(inner.width as usize),
            on(LINE),
        );
        y += 1;
        gap(&mut y);
        // What is wrong, or how it is, and what to do.
        let color = classic_color(job.state);
        let label = if alarming(job.state) {
            "WHAT'S WRONG"
        } else {
            "HOW IT IS"
        };
        section(
            buf,
            x0,
            y,
            right,
            label,
            if job.state == State::Done {
                GREEN
            } else {
                color
            },
            job.origin.label(),
        );
        y += 1;
        for line in &why {
            put(buf, x0 + 1, y, right, line, on(TEXT));
            y += 1;
        }
        for line in &tip {
            put(buf, x0 + 1, y, right, line, on(CYAN));
            y += 1;
        }
        gap(&mut y);
        // The live chart.
        if y + rows + 3 > bottom {
            return;
        }
        let seconds = right.saturating_sub(x0 + 9);
        let note = if job.ended.is_some() {
            format!("its last {}, a bar a second", util::dur(i64::from(seconds)))
        } else {
            format!("the last {}, a bar a second", util::dur(i64::from(seconds)))
        };
        section(
            buf,
            x0,
            y,
            right,
            if job.ended.is_some() {
                "LAST SECONDS"
            } else {
                "LIVE"
            },
            if job.ended.is_some() { DIM } else { color },
            &note,
        );
        y += 1;
        chart(buf, x0, y, right - x0, rows, &job, now);
        y += rows + 2;
        gap(&mut y);
        // A bar a minute for the last hours.
        if hours > 0 && y + 3 <= bottom {
            section(
                buf,
                x0,
                y,
                right,
                "LAST HOURS",
                BLUE,
                "a bar a minute: orange had timeouts",
            );
            y += 1;
            let bars = trace::bars(&minutes.iter().map(|m| m.lines).collect::<Vec<_>>());
            let bx = x0 + 8;
            for (k, ch) in bars.chars().enumerate() {
                let m = minutes[k];
                let (shown, c) = if ch != ' ' {
                    (ch, if m.timeouts > 0 { ORANGE } else { GREEN })
                } else if m.lively > 0 {
                    ('_', CYAN)
                } else {
                    ('.', if job.state == State::Stuck { RED } else { LINE })
                };
                put(buf, bx + k as u16, y, right, &shown.to_string(), on(c));
            }
            y += 1;
            let first = util::clock(minutes[0].at);
            put(buf, bx, y, right, &first, on(DIM));
            let span = format!("{} in all", util::dur(minutes.len() as i64 * 60));
            let end_x = bx + minutes.len() as u16;
            put(buf, right_of(end_x, &span), y, end_x, &span, on(DIM));
            y += 1;
            gap(&mut y);
        }
        // What runs it.
        if y + 2 > bottom {
            return;
        }
        section(
            buf,
            x0,
            y,
            right,
            "WHAT RUNS",
            CYAN,
            &format!(
                "{} program{}",
                job.tree.len(),
                if job.tree.len() == 1 { "" } else { "s" }
            ),
        );
        y += 1;
        let label = |buf: &mut Buffer, y: u16, text: &str| {
            put(buf, x0 + 1, y, right, text, on(DIM));
        };
        let vx = x0 + 11;
        label(buf, y, "command");
        put_cut(buf, vx, y, right, &job.command, on(TEXT), "...");
        y += 1;
        for (n, row) in job.tree.iter().take(programs as usize).enumerate() {
            if y >= bottom {
                return;
            }
            if n == 0 {
                label(buf, y, "programs");
            }
            let branch = if row.depth == 0 {
                String::new()
            } else {
                format!("{}`- ", "  ".repeat(row.depth.min(5) - 1))
            };
            let cpu = format!("{:.0}%", row.cpu);
            let cpu_x = right_of(right, &cpu);
            put(
                buf,
                cpu_x,
                y,
                right,
                &cpu,
                on(if row.cpu >= 1.0 { CYAN } else { DIM }),
            );
            let x = put(buf, vx, y, cpu_x, &branch, on(LINE));
            let x = put(buf, x, y, cpu_x, &row.pid.to_string(), on(DIM));
            put_cut(
                buf,
                x + 2,
                y,
                cpu_x.saturating_sub(2),
                &row.short(),
                on(TEXT),
                "...",
            );
            y += 1;
        }
        for (remote, local, count) in addresses.iter().take(conns as usize) {
            if y >= bottom {
                return;
            }
            label(buf, y, "network");
            let note = match (local, count) {
                (true, _) => "  (this computer)".to_string(),
                (false, 1) => "  open".to_string(),
                (false, n) => format!("  {n} open"),
            };
            let color = if job.state == State::Stuck && !local {
                RED
            } else {
                TEXT
            };
            put(buf, vx, y, right, &format!("{remote}{note}"), on(color));
            y += 1;
        }
        for file in job.files.iter().take(files as usize) {
            if y >= bottom {
                return;
            }
            label(buf, y, "writes");
            let when = file
                .modified
                .map(|m| format!("  {} ago", util::short_dur(now - m)))
                .unwrap_or_default();
            put_cut(
                buf,
                vx,
                y,
                right,
                &format!("{}  {}{when}", file.name, util::bytes(file.size)),
                on(TEXT),
                "...",
            );
            y += 1;
        }
        if y < bottom {
            label(buf, y, "limit");
            match &job.limit {
                Some(limit) => {
                    let then = if limit.stop {
                        ", then stopped"
                    } else {
                        ", then flagged"
                    };
                    put(
                        buf,
                        vx,
                        y,
                        right,
                        &format!("{}{then}", util::dur(limit.seconds)),
                        on(YELLOW),
                    );
                }
                None => {
                    put(buf, vx, y, right, "none: L gives it one", on(DIM));
                }
            }
            y += 1;
        }
        // The last lines of output, if there is room.
        if y + 3 < bottom {
            y += 1;
            let rule = format!(
                "-- output (Enter shows all) {}",
                "-".repeat(width.saturating_sub(28))
            );
            put(buf, x0, y, right, &rule, on(LINE));
            y += 1;
            let room = (bottom - y) as usize;
            let start = job.lines.len().saturating_sub(room);
            for line in &job.lines[start..] {
                let x = put(buf, x0, y, right, &util::clock_secs(line.at), on(DIM));
                let x = put(
                    buf,
                    x + 1,
                    y,
                    right,
                    kind_mark(line.kind),
                    on(kind_color(line.kind)).add_modifier(Modifier::BOLD),
                );
                put_cut(
                    buf,
                    x + 1,
                    y,
                    right,
                    &line.text,
                    on(kind_color(line.kind)),
                    "...",
                );
                y += 1;
            }
        }
    }

    fn classic_output(&mut self, frame: &mut Frame, area: Rect) {
        let Some(job) = self.job().cloned() else {
            return;
        };
        let now = self.now_ms.div_euclid(1000);
        let source = job
            .files
            .iter()
            .find(|f| !f.transcript)
            .or(job.files.first())
            .map(|f| f.name.clone());
        let block = frame_block(Some(("2", CYAN)), "OUTPUT", CYAN, source.map(|s| (s, CYAN)));
        let inner = block.inner(area);
        let buf = frame.buffer_mut();
        block.render(area, buf);
        let x0 = inner.x + 1;
        let right = inner.right().saturating_sub(1);
        put_cut(
            buf,
            x0,
            inner.y,
            right,
            &job.title,
            on(TEXT).add_modifier(Modifier::BOLD),
            "...",
        );
        numbers(buf, x0, inner.y + 1, right, &job, now);
        put(
            buf,
            inner.x,
            inner.y + 2,
            inner.right(),
            &"-".repeat(inner.width as usize),
            on(LINE),
        );
        let top = inner.y + 3;
        let height = inner.bottom().saturating_sub(top) as usize;
        let total = job.lines.len();
        if total == 0 {
            put(buf, x0, top, right, "No output yet.", on(DIM));
            put(
                buf,
                x0,
                top + 1,
                right,
                "It prints nothing, or prints where vitals cannot see.",
                on(DIM),
            );
            return;
        }
        self.out_scroll = self.out_scroll.min(total.saturating_sub(height));
        let end = total - self.out_scroll;
        let start = end.saturating_sub(height);
        for (i, line) in job.lines[start..end].iter().enumerate() {
            let y = top + i as u16;
            let x = put(buf, x0, y, right, &util::clock_secs(line.at), on(DIM));
            let x = put(
                buf,
                x + 1,
                y,
                right,
                kind_mark(line.kind),
                on(kind_color(line.kind)).add_modifier(Modifier::BOLD),
            );
            put_cut(
                buf,
                x + 1,
                y,
                right,
                &line.text,
                on(kind_color(line.kind)),
                "...",
            );
        }
        let place = format!("[ lines {}-{} of {} ]", start + 1, end, total);
        put(
            buf,
            area.x + 2,
            area.bottom() - 1,
            area.right(),
            &place,
            Style::new().fg(CYAN).bg(PANEL),
        );
    }

    /// The buttons of the bar, in order.
    fn classic_buttons(&self) -> Vec<(String, &'static str, Color, Cmd)> {
        let mut buttons = Vec::new();
        if self.bedside {
            buttons.push(("< Back".to_string(), "Esc", CYAN, Cmd::Back));
        } else {
            buttons.push(("Output".to_string(), "Enter", CYAN, Cmd::Open));
        }
        buttons.push(("Ping".to_string(), "P", CYAN, Cmd::Ping));
        buttons.push(("Stop".to_string(), "S", RED, Cmd::Stop));
        buttons.push(("Time limit".to_string(), "L", YELLOW, Cmd::Limit));
        if self.job().is_some_and(|j| alarming(j.state)) {
            buttons.push(("I know".to_string(), "D", PURPLE, Cmd::Dismiss));
        }
        buttons.push((
            format!("Show: {}", self.filter.name()),
            "←/→",
            BLUE,
            Cmd::Filter,
        ));
        buttons.push(("Monitor look".to_string(), "V", GREEN, Cmd::Look));
        buttons.push(("Help".to_string(), "?", TEXT, Cmd::Help));
        buttons.push(("Quit".to_string(), "Q", TEXT, Cmd::Quit));
        buttons
    }

    fn classic_bar(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        buttons: &[(String, &'static str, Color, Cmd)],
    ) {
        let spots = place_buttons(buttons, area.x + 1, area.right().saturating_sub(1));
        for ((label, key, color, cmd), (x, row)) in buttons.iter().zip(spots) {
            self.button(frame, x, area.y + row, label, key, *color, *cmd);
        }
        let y = area.bottom() - 1;
        let (text, color) = match &self.note {
            Some((note, _)) => (note.clone(), CYAN),
            None if self.bedside => ("Scroll with the wheel or PgUp/PgDn.   (Esc) back to the job".to_string(), DIM),
            None => ("Click anything, or use the keys in (brackets). vitals only watches: nothing is stopped unless you press Stop.".to_string(), DIM),
        };
        put_cut(
            frame.buffer_mut(),
            area.x + 1,
            y,
            area.right(),
            &text,
            Style::new().fg(color).bg(BG),
            "...",
        );
    }
}

/// Where each button goes: `(x, row)`, wrapping onto a new row like Undone.
fn place_buttons(
    buttons: &[(String, &'static str, Color, Cmd)],
    left: u16,
    right: u16,
) -> Vec<(u16, u16)> {
    let mut spots = Vec::new();
    let (mut x, mut row) = (left, 0u16);
    for (label, key, _, _) in buttons {
        let width = format!("[ {label} ({key}) ]").width() as u16;
        if x > left && x + width > right {
            x = left;
            row += 1;
        }
        spots.push((x, row));
        x += width + 1;
    }
    spots
}
