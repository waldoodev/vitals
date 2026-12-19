//! The window: every agent and the jobs it started, moving live.
//!
//! Two looks show the same things. The classic look (the default) has the
//! panels of Undone: the agents and their jobs on the left, each with a bar
//! a second that moves as it works, and the picked job on the right with a
//! live chart. The monitor look is built like a bedside monitor: a trace
//! per job and big numbers. `v` switches.
//!
//! The monitor works on its own thread and hands over a copy of what it
//! found once a second, so the window never waits and keeps moving.

mod classic;
mod colors;
mod logo;
mod paint;
mod snapshot;
mod theme;
mod trace;
mod ward;

pub use snapshot::{demo_frames_html, snapshot_html, snapshot_text};
pub use trace::Pen;

use crate::monitor::{Monitor, Settings, State};
use crate::util;
use crate::view::{JobView, Snapshot};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::{Frame, crossterm};
use std::io::IsTerminal;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How the window looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Look {
    /// Like a bedside monitor: a moving trace and big numbers per job.
    Monitor,
    /// Two panels, like Undone.
    Classic,
}

/// What the window asks the monitor to do.
#[derive(Clone, Debug)]
pub enum Ask {
    Stop(String),
    Limit {
        matches: String,
        seconds: Option<i64>,
        stop: bool,
    },
    Dismiss(String),
}

#[derive(Clone, PartialEq, Debug)]
enum Popup {
    Help,
    Stop(String),
    Limit(String),
}

#[derive(Clone, PartialEq, Debug)]
enum Hit {
    Job(String),
    Cmd(Cmd),
    Step(Option<i64>),
    Filter(Filter),
}

/// Which jobs the list shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filter {
    All,
    /// Jobs that need a look: stuck, ghosts, timeouts, errors, over time, failed.
    NeedYou,
    Running,
    Ended,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::NeedYou, Filter::Running, Filter::Ended];

    fn prev(self) -> Filter {
        match self {
            Filter::All => Filter::Ended,
            Filter::NeedYou => Filter::All,
            Filter::Running => Filter::NeedYou,
            Filter::Ended => Filter::Running,
        }
    }

    fn next(self) -> Filter {
        match self {
            Filter::All => Filter::NeedYou,
            Filter::NeedYou => Filter::Running,
            Filter::Running => Filter::Ended,
            Filter::Ended => Filter::All,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedYou => "Need you",
            Filter::Running => "Running",
            Filter::Ended => "Ended",
        }
    }

    fn keeps(self, job: &JobView) -> bool {
        if job.spent() {
            return false;
        }
        match self {
            // What runs, and what still needs you. What ended is in Ended.
            Filter::All => !job.finished() || job.needs_you(),
            Filter::NeedYou => job.needs_you(),
            Filter::Running => job.ended.is_none() && job.state != State::Ghost,
            Filter::Ended => job.finished(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cmd {
    Open,
    Back,
    Stop,
    StopYes,
    Limit,
    LimitStop,
    HideEnded,
    Look,
    Help,
    Quit,
    Close,
    Dismiss,
    Pen,
    Filter,
}

/// A line of the list: an agent, or one of its jobs.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Session(usize),
    /// Jobs whose agent has gone.
    Loose,
    Job(usize),
}

pub struct App {
    look: Look,
    snap: Snapshot,
    /// Frames drawn, ten a second.
    tick: u64,
    /// The moment the frame stands for, in milliseconds.
    now_ms: i64,
    selected: Option<String>,
    bedside: bool,
    hide_ended: bool,
    /// Lines of output scrolled up from the newest.
    out_scroll: usize,
    popup: Option<Popup>,
    limit_stop: bool,
    mouse: Option<(u16, u16)>,
    zones: Vec<(Rect, Hit)>,
    note: Option<(String, u64)>,
    asks: Vec<Ask>,
    quit: bool,
    demo: bool,
    /// The first look has not come yet.
    waiting: bool,
    /// What the traces are drawn with.
    pen: Pen,
    filter: Filter,
    /// The choice the arrow keys are on in a popup.
    pick: usize,
    /// The button drawn as picked.
    focus: Option<Cmd>,
}

impl App {
    pub fn new(look: Look, demo: bool) -> App {
        App {
            pen: Pen::Line,
            filter: Filter::All,
            pick: 0,
            focus: None,
            look,
            snap: Snapshot::default(),
            tick: 0,
            now_ms: util::now() * 1000,
            selected: None,
            bedside: false,
            hide_ended: false,
            out_scroll: 0,
            popup: None,
            limit_stop: false,
            mouse: None,
            zones: Vec::new(),
            note: None,
            asks: Vec::new(),
            quit: false,
            demo,
            waiting: true,
        }
    }

    /// A new look from the monitor.
    pub fn update(&mut self, mut snap: Snapshot) {
        for note in snap.notes.drain(..) {
            self.note = Some((note, self.tick + 60));
        }
        self.snap = snap;
        self.waiting = false;
        // Keep the selection on a job that is still there; start on the
        // one that most needs a look.
        let keys = self.job_order();
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|k| keys.iter().any(|i| &self.snap.jobs[*i].key == k));
        if !still_there {
            let worst = keys.iter().copied().max_by_key(|i| {
                let j = &self.snap.jobs[*i];
                (j.state.weight(), std::cmp::Reverse(*i))
            });
            self.selected = worst.map(|i| self.snap.jobs[i].key.clone());
            self.out_scroll = 0;
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let shown = |j: &JobView| !(self.hide_ended && j.finished()) && self.filter.keeps(j);
        for (si, session) in self.snap.sessions.iter().enumerate() {
            let jobs: Vec<usize> = (0..self.snap.jobs.len())
                .filter(|ji| {
                    let job = &self.snap.jobs[*ji];
                    job.session.as_deref() == Some(session.key.as_str()) && shown(job)
                })
                .collect();
            // With a filter on, an agent without such jobs is left out.
            if jobs.is_empty() && self.filter != Filter::All {
                continue;
            }
            rows.push(Row::Session(si));
            rows.extend(jobs.into_iter().map(Row::Job));
        }
        let loose: Vec<usize> = self
            .snap
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| {
                shown(j)
                    && j.session
                        .as_ref()
                        .is_none_or(|s| !self.snap.sessions.iter().any(|x| &x.key == s))
            })
            .map(|(i, _)| i)
            .collect();
        if !loose.is_empty() {
            rows.push(Row::Loose);
            rows.extend(loose.into_iter().map(Row::Job));
        }
        rows
    }

    /// Jobs in the order they are shown.
    fn job_order(&self) -> Vec<usize> {
        self.rows()
            .into_iter()
            .filter_map(|r| match r {
                Row::Job(i) => Some(i),
                _ => None,
            })
            .collect()
    }

    fn job(&self) -> Option<&JobView> {
        let key = self.selected.as_ref()?;
        self.snap.jobs.iter().find(|j| &j.key == key)
    }

    fn move_selection(&mut self, by: i64) {
        let order = self.job_order();
        if order.is_empty() {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|k| order.iter().position(|i| &self.snap.jobs[*i].key == k))
            .unwrap_or(0) as i64;
        let next = (at + by).clamp(0, order.len() as i64 - 1) as usize;
        self.selected = Some(self.snap.jobs[order[next]].key.clone());
        self.out_scroll = 0;
    }

    fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), self.tick + 50));
    }

    fn run(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Filter => self.set_filter(self.filter.next()),
            Cmd::Pen => {
                self.pen = self.pen.next();
                self.say(format!(
                    "Traces drawn with {} (t changes it).",
                    self.pen.name()
                ));
            }
            Cmd::Open => {
                if self.job().is_some() {
                    self.bedside = true;
                    self.out_scroll = 0;
                }
            }
            Cmd::Back => {
                if self.popup.is_some() {
                    self.popup = None;
                } else {
                    self.bedside = false;
                }
            }
            Cmd::Close => self.popup = None,
            Cmd::Stop => {
                let Some(job) = self.job() else { return };
                if job.pids.is_empty() {
                    let text = if job.state == State::Ghost {
                        "Nothing runs it, so there is nothing to stop. Tell the agent the task is gone."
                    } else {
                        "It is not running."
                    };
                    self.say(text);
                    return;
                }
                let key = job.key.clone();
                self.pick = 0;
                self.popup = Some(Popup::Stop(key));
            }
            Cmd::StopYes => {
                if let Some(Popup::Stop(key)) = self.popup.take() {
                    self.asks.push(Ask::Stop(key));
                    self.say("Stopping it...");
                }
            }
            Cmd::Limit => {
                let Some(job) = self.job() else { return };
                let (stop, key) = (job.limit.as_ref().is_some_and(|l| l.stop), job.key.clone());
                let current = job.limit.as_ref().map(|l| l.seconds);
                self.limit_stop = stop;
                // Start on its limit, or on an hour.
                self.pick = crate::limits::STEPS
                    .iter()
                    .position(|s| current.is_some() && *s == current)
                    .unwrap_or(3);
                self.popup = Some(Popup::Limit(key));
            }
            Cmd::LimitStop => self.limit_stop = !self.limit_stop,
            Cmd::HideEnded => {
                self.hide_ended = !self.hide_ended;
                self.say(if self.hide_ended {
                    "Ended jobs hidden (h shows them)."
                } else {
                    "Ended jobs shown."
                });
            }
            Cmd::Look => {
                self.look = match self.look {
                    Look::Monitor => Look::Classic,
                    Look::Classic => Look::Monitor,
                };
            }
            Cmd::Help => self.popup = Some(Popup::Help),
            Cmd::Quit => self.quit = true,
            Cmd::Dismiss => {
                if let Some(job) = self.job() {
                    let key = job.key.clone();
                    self.asks.push(Ask::Dismiss(key));
                    self.say("Got it: no more alerts for this one.");
                }
            }
        }
    }

    /// Shows only some jobs, and keeps a shown job picked.
    fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        let order = self.job_order();
        let kept = self
            .selected
            .as_ref()
            .is_some_and(|k| order.iter().any(|i| &self.snap.jobs[*i].key == k));
        if !kept {
            self.selected = order.first().map(|i| self.snap.jobs[*i].key.clone());
            self.out_scroll = 0;
            self.bedside = false;
        }
        let count = order.len();
        self.say(format!(
            "Showing: {} ({count} job{}). Left/right change it.",
            filter.name(),
            if count == 1 { "" } else { "s" }
        ));
    }

    fn pick_limit(&mut self, seconds: Option<i64>) {
        if let Some(Popup::Limit(key)) = self.popup.take() {
            let stop = self.limit_stop && seconds.is_some();
            self.asks.push(Ask::Limit {
                matches: key,
                seconds,
                stop,
            });
            let text = match seconds {
                None => "Time limit taken off.".to_string(),
                Some(s) if stop => format!(
                    "Time limit {}: it will be stopped when it goes over.",
                    util::dur(s)
                ),
                Some(s) => format!(
                    "Time limit {}: it will be flagged when it goes over.",
                    util::dur(s)
                ),
            };
            self.say(text);
        }
    }

    pub fn key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if let Some(popup) = self.popup.clone() {
            match (popup, code) {
                (_, KeyCode::Esc) => self.popup = None,
                (Popup::Help, _) => self.popup = None,
                // Yes or No: the arrows pick, Enter does it.
                (
                    Popup::Stop(_),
                    KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Tab
                    | KeyCode::BackTab,
                ) => self.pick = 1 - self.pick.min(1),
                (Popup::Stop(_), KeyCode::Enter) => {
                    if self.pick == 0 {
                        self.run(Cmd::StopYes)
                    } else {
                        self.popup = None
                    }
                }
                (Popup::Stop(_), KeyCode::Char('y') | KeyCode::Char('Y')) => self.run(Cmd::StopYes),
                (Popup::Stop(_), _) => self.popup = None,
                // The limits: the arrows pick, Enter sets it.
                (Popup::Limit(_), KeyCode::Left | KeyCode::Up | KeyCode::BackTab) => {
                    self.pick = self.pick.saturating_sub(1)
                }
                (Popup::Limit(_), KeyCode::Right | KeyCode::Down | KeyCode::Tab) => {
                    self.pick = (self.pick + 1).min(crate::limits::STEPS.len() - 1)
                }
                (Popup::Limit(_), KeyCode::Home) => self.pick = 0,
                (Popup::Limit(_), KeyCode::End) => self.pick = crate::limits::STEPS.len() - 1,
                (Popup::Limit(_), KeyCode::Enter) => {
                    if let Some(step) = crate::limits::STEPS.get(self.pick) {
                        self.pick_limit(*step);
                    }
                }
                (Popup::Limit(_), KeyCode::Char(' ') | KeyCode::Char('s') | KeyCode::Char('S')) => {
                    self.run(Cmd::LimitStop)
                }
                (Popup::Limit(_), KeyCode::Char(c)) if c.is_ascii_digit() => {
                    let index = c as usize - '0' as usize;
                    if let Some(step) = crate::limits::STEPS.get(index) {
                        self.pick_limit(*step);
                    }
                }
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => self.quit = true,
            KeyCode::Esc => self.run(Cmd::Back),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            // Up and down pick a job; left and right pick what is shown.
            KeyCode::Left if !self.bedside => self.set_filter(self.filter.prev()),
            KeyCode::Right if !self.bedside => self.set_filter(self.filter.next()),
            KeyCode::Home => self.move_selection(-10_000),
            KeyCode::End => self.move_selection(10_000),
            KeyCode::PageUp => {
                if self.bedside {
                    self.out_scroll += 10;
                } else {
                    self.move_selection(-5);
                }
            }
            KeyCode::PageDown => {
                if self.bedside {
                    self.out_scroll = self.out_scroll.saturating_sub(10);
                } else {
                    self.move_selection(5);
                }
            }
            KeyCode::Enter => {
                if self.bedside {
                    self.bedside = false;
                } else {
                    self.run(Cmd::Open);
                }
            }
            KeyCode::Char('s') | KeyCode::Char('S') => self.run(Cmd::Stop),
            KeyCode::Char('l') | KeyCode::Char('L') => self.run(Cmd::Limit),
            KeyCode::Char('h') | KeyCode::Char('H') => self.run(Cmd::HideEnded),
            KeyCode::Char('v') | KeyCode::Char('V') => self.run(Cmd::Look),
            KeyCode::Char('d') | KeyCode::Char('D') => self.run(Cmd::Dismiss),
            KeyCode::Char('t') | KeyCode::Char('T') => self.run(Cmd::Pen),
            KeyCode::Char('f') | KeyCode::Char('F') => self.run(Cmd::Filter),
            KeyCode::Char('?') => self.run(Cmd::Help),
            _ => {}
        }
    }

    pub fn mouse(&mut self, kind: MouseEventKind, x: u16, y: u16) {
        self.mouse = Some((x, y));
        let hit = self
            .zones
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(Position { x, y }))
            .map(|(_, hit)| hit.clone());
        match kind {
            MouseEventKind::Down(MouseButton::Left) => match hit {
                Some(Hit::Cmd(cmd)) => self.run(cmd),
                Some(Hit::Step(step)) => self.pick_limit(step),
                Some(Hit::Filter(filter)) => self.set_filter(filter),
                Some(Hit::Job(key)) => {
                    if self.popup.is_some() {
                        return;
                    }
                    if self.selected.as_ref() == Some(&key) {
                        self.run(Cmd::Open);
                    } else {
                        self.selected = Some(key);
                        self.out_scroll = 0;
                    }
                }
                None => {
                    if matches!(self.popup, Some(Popup::Help)) {
                        self.popup = None;
                    }
                }
            },
            MouseEventKind::ScrollUp => {
                if self.bedside {
                    self.out_scroll += 3;
                } else {
                    self.move_selection(-1);
                }
            }
            MouseEventKind::ScrollDown => {
                if self.bedside {
                    self.out_scroll = self.out_scroll.saturating_sub(3);
                } else {
                    self.move_selection(1);
                }
            }
            _ => {}
        }
    }

    fn hovered(&self, rect: Rect) -> bool {
        self.mouse
            .is_some_and(|(x, y)| rect.contains(Position { x, y }))
    }

    /// Draws a button and remembers where it is. Returns its width.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        frame: &mut Frame,
        x: u16,
        y: u16,
        label: &str,
        key: &str,
        color: Color,
        cmd: Cmd,
    ) -> u16 {
        let text = if key.is_empty() {
            format!("[ {label} ]")
        } else {
            format!("[ {label} ({key}) ]")
        };
        let width = text.chars().count() as u16;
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
        let lit = self.hovered(rect) || self.focus == Some(cmd);
        let (fg, bg) = match (self.look, lit) {
            (Look::Classic, false) => (color, theme::BUTTON),
            (Look::Monitor, false) => (color, theme::ward::BAY),
            (_, true) => (theme::BG, color),
        };
        frame.buffer_mut().set_stringn(
            x,
            y,
            &text,
            rect.width as usize,
            Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
        );
        self.zones.push((rect, Hit::Cmd(cmd)));
        width
    }

    pub fn render(&mut self, frame: &mut Frame) {
        self.zones.clear();
        if self
            .note
            .as_ref()
            .is_some_and(|(_, until)| *until < self.tick)
        {
            self.note = None;
        }
        match self.look {
            Look::Monitor => self.render_ward(frame),
            Look::Classic => self.render_classic(frame),
        }
        self.render_popup(frame);
    }

    fn render_popup(&mut self, frame: &mut Frame) {
        let Some(popup) = self.popup.clone() else {
            return;
        };
        let area = frame.area();
        let (bg, line, text, dim, accent) = match self.look {
            Look::Monitor => (
                theme::ward::BAY_SELECTED,
                theme::ward::FRAME_LIT,
                theme::ward::TEXT,
                theme::ward::DIM,
                theme::ward::GREEN,
            ),
            Look::Classic => (
                theme::PANEL,
                theme::CYAN,
                theme::TEXT,
                theme::DIM,
                theme::CYAN,
            ),
        };
        let mut lines: Vec<(String, Style)> = Vec::new();
        let title;
        match &popup {
            Popup::Help => {
                title = "HELP";
                for l in HELP.lines() {
                    let style = if l.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && l == l.to_uppercase()
                    {
                        Style::new().fg(accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(text)
                    };
                    lines.push((l.to_string(), style));
                }
            }
            Popup::Stop(key) => {
                title = "STOP THIS JOB?";
                let job = self.snap.jobs.iter().find(|j| &j.key == key);
                let name = job.map(|j| j.title.clone()).unwrap_or_default();
                let count = job.map(|j| j.pids.len()).unwrap_or(0);
                lines.push((
                    util::fit(&name, 56),
                    Style::new().fg(text).add_modifier(Modifier::BOLD),
                ));
                lines.push((String::new(), Style::new()));
                lines.push((
                    format!(
                        "Its {count} program{} will be ended.",
                        if count == 1 { "" } else { "s" }
                    ),
                    Style::new().fg(text),
                ));
                lines.push((
                    "The agent that started it is not told: tell it yourself.".into(),
                    Style::new().fg(dim),
                ));
                lines.push((String::new(), Style::new()));
            }
            Popup::Limit(key) => {
                title = "TIME LIMIT";
                let job = self.snap.jobs.iter().find(|j| &j.key == key);
                let name = job.map(|j| j.title.clone()).unwrap_or_default();
                lines.push((
                    util::fit(&name, 56),
                    Style::new().fg(text).add_modifier(Modifier::BOLD),
                ));
                lines.push((
                    "Background jobs have no time limit of their own.".into(),
                    Style::new().fg(dim),
                ));
                lines.push((
                    "Give this one a limit: past it, it is flagged.".into(),
                    Style::new().fg(dim),
                ));
                lines.push((String::new(), Style::new()));
            }
        }
        let width = 62u16.min(area.width.saturating_sub(4));
        let extra = match popup {
            Popup::Help => 0,
            Popup::Stop(_) => 1,
            Popup::Limit(_) => 5,
        };
        let height = (lines.len() as u16 + 2 + extra).min(area.height.saturating_sub(2));
        let rect = Rect {
            x: area.x + (area.width.saturating_sub(width)) / 2,
            y: area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        };
        let buf = frame.buffer_mut();
        paint::fill(buf, rect, bg);
        let border = match self.look {
            Look::Monitor => ratatui::symbols::border::ROUNDED,
            Look::Classic => theme::ASCII,
        };
        let title = match self.look {
            Look::Monitor => format!(" {title} "),
            Look::Classic => format!("[ {title} ]"),
        };
        let block = ratatui::widgets::Block::bordered()
            .border_set(border)
            .border_style(Style::new().fg(line).bg(bg))
            .title(title)
            .title_style(Style::new().fg(accent).add_modifier(Modifier::BOLD));
        use ratatui::widgets::Widget;
        block.render(rect, buf);
        let inner_right = rect.right().saturating_sub(2);
        for (i, (l, style)) in lines.iter().enumerate() {
            let y = rect.y + 1 + i as u16;
            if y >= rect.bottom() - 1 {
                break;
            }
            paint::put(buf, rect.x + 2, y, inner_right, l, style.bg(bg));
        }
        let base_y = rect.y + 1 + lines.len() as u16;
        match popup {
            Popup::Stop(_) => {
                let mut x = rect.x + 2;
                let red = if self.look == Look::Monitor {
                    theme::ward::RED
                } else {
                    theme::RED
                };
                self.focus = Some(if self.pick == 0 {
                    Cmd::StopYes
                } else {
                    Cmd::Close
                });
                x += self.button(frame, x, base_y, "Yes, stop it", "Y", red, Cmd::StopYes) + 2;
                self.button(frame, x, base_y, "No", "Esc", dim, Cmd::Close);
                self.focus = None;
            }
            Popup::Limit(key) => {
                let current = self
                    .snap
                    .jobs
                    .iter()
                    .find(|j| j.key == key)
                    .and_then(|j| j.limit.as_ref())
                    .map(|l| l.seconds);
                let mut x = rect.x + 2;
                let mut y = base_y;
                for (i, step) in crate::limits::STEPS.iter().enumerate() {
                    let label = match step {
                        None => format!("{i} none"),
                        Some(s) => format!("{i} {}", util::short_dur(*s)),
                    };
                    // Its limit now is marked with a star.
                    let now = current == *step || (current.is_none() && step.is_none());
                    let text = format!("[ {label}{} ]", if now { " *" } else { "" });
                    let w = text.chars().count() as u16;
                    if x + w > rect.right() - 2 {
                        x = rect.x + 2;
                        y += 1;
                    }
                    let r = Rect {
                        x,
                        y,
                        width: w,
                        height: 1,
                    };
                    let (fg, bg2) = if self.hovered(r) || i == self.pick {
                        (theme::BG, accent)
                    } else {
                        (text_color(self.look), bg)
                    };
                    frame.buffer_mut().set_stringn(
                        x,
                        y,
                        &text,
                        w as usize,
                        Style::new().fg(fg).bg(bg2).add_modifier(Modifier::BOLD),
                    );
                    self.zones.push((r, Hit::Step(*step)));
                    x += w + 1;
                }
                let mark = if self.limit_stop { "[x]" } else { "[ ]" };
                let r = Rect {
                    x: rect.x + 2,
                    y: y + 2,
                    width: 40,
                    height: 1,
                };
                let style = Style::new()
                    .fg(if self.limit_stop { accent } else { dim })
                    .bg(bg);
                frame.buffer_mut().set_stringn(
                    r.x,
                    r.y,
                    format!("{mark} stop it when it goes over (Space)"),
                    40,
                    style,
                );
                self.zones.push((r, Hit::Cmd(Cmd::LimitStop)));
                frame.buffer_mut().set_stringn(
                    rect.x + 2,
                    y + 3,
                    "Arrows pick, Enter sets it, Esc leaves it as it is.",
                    (rect.width as usize).saturating_sub(4),
                    Style::new().fg(dim).bg(bg),
                );
            }
            Popup::Help => {}
        }
    }
}

fn text_color(look: Look) -> Color {
    match look {
        Look::Monitor => theme::ward::TEXT,
        Look::Classic => theme::TEXT,
    }
}

const HELP: &str = "WHAT THE STATES MEAN
  LIVE / BUSY  prints / works without printing
  QUIET / WAIT quiet a while / a network call is open
  SERVING      a server: quiet is fine
  TIMEOUT      timeouts keep coming (ERRORS: errors)
  OVER         past the time limit you gave it
  STUCK        no life for too long, or an endless loop
  ASKING       waits at a question nobody can answer
  LEFT         its subagent is done, it still runs
  GHOST        agent thinks it runs, nothing runs it
  CHECK        says done, but had trouble: check it
  DONE         finished fine, for sure
  STOPPED      on purpose: from vitals, the agent, a limit
  DIED / ENDED failed / ended, how is not known

KEYS (the mouse works too: click, click again to open)
  up/down  pick a job    left/right  which jobs to show
  enter  output   esc  back   s  stop it   l  time limit
  d  I know: no more alerts   f  next filter too
  v  switch look   t  trace pen (monitor)   q  quit";

/// Runs the window until the person quits.
pub fn run(settings: Settings, look: Look, pen: Pen, demo: bool) -> std::io::Result<()> {
    if !std::io::stdout().is_terminal() {
        return Err(std::io::Error::other(
            "the window needs a terminal. For text, use `vitals list` (or `vitals list --json`).",
        ));
    }
    let (snap_tx, snap_rx) = mpsc::channel::<Snapshot>();
    let (ask_tx, ask_rx) = mpsc::channel::<Ask>();
    std::thread::Builder::new()
        .name("vitals-monitor".into())
        .spawn(move || {
            if demo {
                loop {
                    let mut snap = crate::demo::snapshot(util::now());
                    while let Ok(ask) = ask_rx.try_recv() {
                        snap.notes.push(match ask {
                            Ask::Stop(_) => "This is the demo: nothing was stopped.".into(),
                            Ask::Limit { .. } => "This is the demo: no limit was saved.".into(),
                            Ask::Dismiss(_) => "Got it.".into(),
                        });
                    }
                    if snap_tx.send(snap).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(
                        1000 - (util::now_ms() % 1000) as u64,
                    ));
                }
            }
            let mut monitor = Monitor::new(settings);
            loop {
                let began = Instant::now();
                let mut notes = Vec::new();
                while let Ok(ask) = ask_rx.try_recv() {
                    match ask {
                        Ask::Stop(key) => {
                            let n = monitor.stop_job(&key);
                            notes.push(format!(
                                "Stopped {n} program{}.",
                                if n == 1 { "" } else { "s" }
                            ));
                        }
                        Ask::Limit {
                            matches,
                            seconds,
                            stop,
                        } => {
                            if let Err(e) = monitor.set_limit(&matches, seconds, stop) {
                                notes.push(format!("The limit could not be saved: {e}"));
                            }
                        }
                        Ask::Dismiss(key) => monitor.dismiss(&key),
                    }
                }
                monitor.tick();
                let mut snap = monitor.view(util::now());
                snap.notes = notes;
                if snap_tx.send(snap).is_err() {
                    return;
                }
                let spent = began.elapsed();
                if spent < Duration::from_secs(1) {
                    std::thread::sleep(Duration::from_secs(1) - spent);
                }
            }
        })?;

    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    let depth = colors::Depth::detect();
    let mut app = App::new(look, demo);
    app.pen = pen;
    let frame_time = Duration::from_millis(100);
    let mut last_frame = Instant::now() - frame_time;
    let result = loop {
        while let Ok(snap) = snap_rx.try_recv() {
            app.update(snap);
        }
        for ask in app.asks.drain(..) {
            let _ = ask_tx.send(ask);
        }
        if last_frame.elapsed() >= frame_time {
            last_frame = Instant::now();
            app.tick += 1;
            app.now_ms = util::now_ms();
            if let Err(e) = terminal.draw(|frame| {
                app.render(frame);
                colors::fit(frame.buffer_mut(), depth);
            }) {
                break Err(e);
            }
        }
        if app.quit {
            break Ok(());
        }
        let wait = frame_time
            .saturating_sub(last_frame.elapsed())
            .max(Duration::from_millis(5));
        match event::poll(wait) {
            Ok(true) => match event::read() {
                Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                    app.key(key.code, key.modifiers)
                }
                Ok(Event::Mouse(m)) => app.mouse(m.kind, m.column, m.row),
                Ok(_) => {}
                Err(e) => break Err(e),
            },
            Ok(false) => {}
            Err(e) => break Err(e),
        }
    };
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}
