//! Overview with one row per job. Diagnostics and output stay one Enter away.
use super::{App, Cmd, Filter, Hit, Look, Row, State, paint::*, theme::*, ward::agent_name};
use crate::{ping::Draft, util, view::JobView};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

const TABS: [Filter; 3] = [Filter::Running, Filter::NeedYou, Filter::Ended];

fn unchanged(j: &JobView, now: i64) -> bool {
    Filter::Running.keeps(j)
        && j.next_check.is_none_or(|due| now >= due)
        && !j.needs_you()
        && !j.dismissed
        && j.progress.as_ref().is_some_and(|p| {
            p.percent < 100
                && now - p.changed_at >= j.stuck_after
                && j.last_output.is_some_and(|at| at > p.changed_at)
        })
}

fn ink(c: Color) -> Style {
    Style::new().fg(c)
}
fn strong(c: Color) -> Style {
    ink(c).add_modifier(Modifier::BOLD)
}
fn row(a: Rect, y: u16) -> Rect {
    Rect::new(a.x, y, a.width, 1)
}

fn session_title(s: &crate::monitor::Session) -> &str {
    if s.cwd
        .as_ref()
        .is_some_and(|p| p.to_string_lossy() == s.title)
    {
        s.title
            .rsplit(['/', '\\'])
            .find(|p| !p.is_empty())
            .unwrap_or(&s.title)
    } else {
        &s.title
    }
}

fn diagnosis(j: &JobView, now: i64) -> String {
    if unchanged(j, now) {
        return "Output is still arriving, but the counter has stopped advancing.".into();
    }
    if j.state == State::Stuck && j.looping.is_none() {
        let mut text = if j.last_output.is_none() && j.conns.is_empty() {
            "No visible activity. Check the last checkpoint or set the expected interval with I."
                .into()
        } else {
            format!("No activity detected for {}.", util::dur(j.silence(now)))
        };
        if j.conns.iter().any(|c| !c.local) {
            text.push_str(" A network request may be hanging.");
        }
        return text;
    }
    j.why.clone()
}
pub(super) fn label(j: &JobView) -> String {
    // One meaningful name instead of a chain of parent shells.
    for p in j.tree.iter().rev() {
        if p.name.to_ascii_lowercase().starts_with("python") {
            if let Some(script) = p
                .cmd
                .split_whitespace()
                .map(|s| s.trim_matches(['"', '\'']))
                .find(|s| s.ends_with(".py"))
            {
                return script
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(script)
                    .to_string();
            }
            if let Some((_, rest)) = p.cmd.split_once(" -m ")
                && let Some(module) = rest.split_whitespace().next()
            {
                return format!("python -m {module}");
            }
        }
    }
    util::short_command(&j.title)
}

fn reading(j: &JobView, now: i64) -> String {
    if let Some(p) = &j.progress {
        let gap = (now - p.changed_at).max(0);
        let mut s = p.summary();
        if gap >= 60 && !j.finished() {
            s.push_str(&format!(" · unchanged {}", util::dur(gap)))
        } else if !j.finished()
            && !j.needs_you()
            && let Some(t) = p.eta_seconds
            && t > gap
        {
            s.push_str(&format!(" · ~{} left", util::dur(t - gap)))
        }
        if !j.finished() && gap < 60 && p.eta_seconds.is_none() {
            s.push_str(&format!(" · updated {} ago", util::dur(gap)))
        }
        return s;
    }
    if j.state == State::Quiet {
        if let Some(until) = j.next_check.filter(|at| *at > now) {
            return format!("check in ~{}", util::dur(until - now));
        }
        if let Some(seconds) = j.interval {
            return format!("every {}", util::short_dur(seconds));
        }
    }
    if let Some(port) = j.listens.first() {
        return format!("port {port}");
    }
    if j.cpu >= 1.0 && !j.needs_you() {
        return format!("{:.1} CPU cores", j.cpu / 100.0);
    }
    if let Some(at) = j.last_output
        && !j.needs_you()
    {
        return format!("output {} ago", util::dur(now - at));
    }
    if j.needs_you() {
        return j.why.clone();
    }
    "No counter".into()
}

impl App {
    pub(super) fn matches_filter(&self, filter: Filter, job: &JobView) -> bool {
        filter.keeps(job)
            || (self.look == Look::Sessions
                && filter == Filter::NeedYou
                && unchanged(job, self.snap.at))
    }

    pub(super) fn shown(&self, job: &JobView) -> bool {
        !(self.hide_ended && job.finished()) && self.matches_filter(self.filter, job)
    }

    pub(super) fn priority(&self, job: &JobView) -> u8 {
        if self.look != Look::Sessions {
            return job.state.weight();
        }
        if unchanged(job, self.snap.at) {
            return 5;
        }
        if job.dismissed {
            return 0;
        }
        job.state.weight()
    }

    pub(super) fn rotate_filter(&mut self, reverse: bool) {
        let next = if self.look == Look::Sessions {
            let i = TABS.iter().position(|f| *f == self.filter).unwrap_or(0);
            TABS[(i + if reverse { TABS.len() - 1 } else { 1 }) % TABS.len()]
        } else if reverse {
            self.filter.prev()
        } else {
            self.filter.next()
        };
        self.set_filter(next);
    }

    pub(super) fn next_issue(&mut self) {
        let mut issues: Vec<_> = self
            .snap
            .jobs
            .iter()
            .filter(|j| self.matches_filter(Filter::NeedYou, j))
            .collect();
        issues.sort_by_key(|j| std::cmp::Reverse(self.priority(j)));
        if issues.is_empty() {
            self.say("No jobs need attention.");
            return;
        }
        let next = issues
            .iter()
            .position(|j| Some(&j.key) == self.selected.as_ref())
            .map(|i| (i + 1) % issues.len())
            .unwrap_or(0);
        self.reveal_issue(&issues[next].key.clone());
    }

    pub(super) fn reveal_issue(&mut self, key: &str) {
        let Some(job) = self
            .snap
            .jobs
            .iter()
            .find(|j| j.key == key && self.matches_filter(Filter::NeedYou, j))
        else {
            return;
        };
        if !Filter::Running.keeps(job) || self.filter != Filter::Running {
            self.filter = Filter::NeedYou;
        }
        if let Some(key) = &job.session {
            self.folded.remove(key);
        }
        self.selected = Some(job.key.clone());
        self.bedside = false;
        self.out_scroll = 0;
    }

    pub(super) fn focused_session(&self) -> Option<&crate::monitor::Session> {
        let key = self.selected.as_deref()?.strip_prefix('@')?;
        self.snap.sessions.iter().find(|s| s.key == key)
    }

    pub(super) fn next_session(&mut self, reverse: bool) {
        let ids = self
            .rows()
            .into_iter()
            .filter_map(|row| match row {
                Row::Session(i) => Some(i),
                _ => None,
            })
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return;
        }
        let current = self
            .focused_session()
            .map(|s| &s.key)
            .or_else(|| self.job().and_then(|j| j.session.as_ref()));
        let n = ids.len();
        let index = ids
            .iter()
            .position(|i| Some(&self.snap.sessions[*i].key) == current)
            .map(|at| {
                if reverse {
                    (at + n - 1) % n
                } else {
                    (at + 1) % n
                }
            })
            .unwrap_or(0);
        self.selected = Some(format!("@{}", self.snap.sessions[ids[index]].key));
    }

    pub(super) fn toggle_session(&mut self, key: String) {
        if !self.folded.remove(&key) {
            self.folded.insert(key.clone());
        }
        self.selected = Some(format!("@{key}"));
    }
    // The title pulses independently of the measured activity column.
    fn session_header(&mut self, buf: &mut Buffer, a: Rect, sessions: usize) -> u16 {
        let w = a.width;
        let counts = TABS.map(|f| {
            self.snap
                .jobs
                .iter()
                .filter(|j| self.matches_filter(f, j))
                .count()
        });
        let [running, alerts, _] = counts;
        fill(buf, row(a, 0), PANEL);
        let mut x = 1;
        if w >= 72 {
            let beam = (self.tick / 2) % 18;
            for (i, ch) in "──╱╲╱─".chars().enumerate() {
                let c = if running == 0 {
                    DIM
                } else if beam == i as u64 {
                    TEXT
                } else if beam == i as u64 + 1 {
                    GREEN
                } else {
                    CYAN
                };
                x = put(buf, x, 0, w, &ch.to_string(), strong(c));
            }
            x += 1;
        }
        x = put(buf, x, 0, w, "VITALS", strong(TEXT));
        let compact = w < 62;
        let mut right = w - 1;
        for i in (0..TABS.len()).rev() {
            let f = TABS[i];
            let title = if compact {
                ["Run", "!", "End"][i]
            } else {
                ["Running", "Attention", "Ended"][i]
            };
            let text = format!(" {title} {} ", counts[i]);
            let left = right_of(right, &text);
            if left <= x {
                continue;
            }
            let zone = Rect::new(left, 0, right - left, 1);
            let active = self.filter == f;
            let c = if f == Filter::NeedYou && alerts > 0 {
                ORANGE
            } else {
                CYAN
            };
            let style = if active {
                strong(BG).bg(c)
            } else if self.hovered(zone) {
                strong(TEXT).bg(HOVER)
            } else if f == Filter::NeedYou && alerts > 0 {
                strong(c)
            } else {
                ink(DIM)
            };
            put(buf, left, 0, right, &text, style);
            self.zones.push((zone, Hit::Filter(f)));
            right = left.saturating_sub(1);
        }
        if self.demo && right >= x + 6 {
            x = put(buf, x + 2, 0, right, "DEMO", strong(PURPLE));
        }
        let count = if sessions == 1 {
            "1 session".to_owned()
        } else {
            format!("{sessions} sessions")
        };
        if right >= x + count.len() as u16 + 4 {
            put(buf, x + 3, 0, right, &count, ink(DIM));
        }
        if a.height < 14 {
            return 1;
        }
        if alerts == 0 {
            if running > 0 {
                put(buf, 2, 1, w, "✓  No jobs need attention", ink(GREEN));
            }
            return 2;
        }
        // One compact, clickable summary covers hidden failures as well.
        let mut groups: Vec<(&str, Color, u8, usize, &str)> = Vec::new();
        for j in self
            .snap
            .jobs
            .iter()
            .filter(|j| self.matches_filter(Filter::NeedYou, j))
        {
            let (name, color) = if unchanged(j, self.snap.at) {
                ("unchanged", YELLOW)
            } else {
                (
                    match j.state {
                        State::Stuck => "stuck",
                        State::Ghost => "missing",
                        State::Died => "failed",
                        State::Asking => "waiting for input",
                        State::Over => "over limit",
                        State::Timeouts => "timing out",
                        State::Errors => "with errors",
                        State::Left => "left running",
                        _ => "to check",
                    },
                    classic_color(j.state),
                )
            };
            if let Some(g) = groups.iter_mut().find(|g| g.0 == name) {
                g.3 += 1
            } else {
                groups.push((name, color, self.priority(j), 1, &j.key));
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.2));
        let action = if w >= 62 { "N  Next issue" } else { "N  Next" };
        let edge = right_of(w - 2, action);
        let mut at = 2;
        for (i, (name, c, _, n, key)) in groups.iter().enumerate() {
            let text = format!("{n} {name}");
            if at + text.len() as u16 + 3 >= edge {
                put(buf, at, 1, edge, " …", ink(DIM));
                break;
            }
            if i > 0 {
                at = put(buf, at, 1, edge, " · ", ink(LINE));
            }
            let rect = Rect::new(at, 1, text.len() as u16, 1);
            if self.hovered(rect) {
                fill(buf, rect, HOVER);
            }
            self.zones.push((rect, Hit::Issue(key.to_string())));
            at = put(buf, at, 1, edge, &text, ink(*c));
        }
        let area = Rect::new(edge, 1, action.len() as u16, 1);
        if self.hovered(area) {
            fill(buf, area, HOVER);
        }
        put(buf, edge, 1, w, action, strong(TEXT));
        self.zones.push((area, Hit::Cmd(Cmd::NextIssue)));
        2
    }

    /// Everything about one job, under the same header and with the same
    /// words and colours as the list it was opened from.
    pub(super) fn render_job_page(&mut self, frame: &mut Frame) {
        let a = frame.area();
        fill(frame.buffer_mut(), a, BG);
        if a.width < 70 || a.height < 18 {
            let note = "This page needs a window of 70 × 18. Esc goes back.";
            put_text(frame.buffer_mut(), 1, 0, a.width, note, ink(CYAN));
            return;
        }
        let sessions = self
            .rows()
            .iter()
            .filter(|r| matches!(r, Row::Session(_)))
            .count();
        let top = self.session_header(frame.buffer_mut(), a, sessions) + 1;
        let end = a.bottom();
        let body = Rect::new(1, top, a.width - 2, end - top - 2);
        self.ward_bedside(frame, body);
        super::ward::repaint(frame.buffer_mut(), body);
        let buf = frame.buffer_mut();
        fill(buf, row(a, end - 2), PANEL);
        if let Some((msg, _)) = &self.note {
            put_text(buf, 2, end - 2, a.width, msg, strong(YELLOW));
        } else if self.sending {
            let text = "Waiting for confirmation…";
            put_text(buf, 2, end - 2, a.width, text, ink(CYAN));
        } else {
            let hint = "↑↓ Other jobs   PgUp PgDn Older and newer output   $ Token savings";
            put_text(buf, 2, end - 2, a.width - 1, hint, ink(DIM));
        }
        let job = self.job();
        let running = job.is_some_and(|j| Filter::Running.keeps(j));
        let open = job.is_some_and(|j| j.state.alarming() && !j.dismissed);
        let mut x = 1;
        for (label, key, color, cmd, shown) in [
            ("Back", "Esc", TEXT, Cmd::Back, true),
            ("Ping", "P", CYAN, Cmd::Ping, true),
            ("Interval", "I", BLUE, Cmd::Interval, running),
            ("Time limit", "L", YELLOW, Cmd::Limit, running),
            ("Stop", "S", RED, Cmd::Stop, running),
            ("I know", "D", DIM, Cmd::Dismiss, open),
            ("Help", "?", DIM, Cmd::Help, true),
            ("Quit", "Q", DIM, Cmd::Quit, true),
        ] {
            let width = (label.len() + key.len() + 7) as u16;
            if shown && x + width <= a.width {
                x += self.button(frame, x, end - 1, label, key, color, cmd) + 1;
            }
        }
    }

    pub(super) fn render_sessions(&mut self, frame: &mut Frame) {
        self.bedside = false;
        let a = frame.area();
        let buf = frame.buffer_mut();
        fill(buf, a, BG);
        if a.width < 38 || a.height < 8 {
            put_text(
                buf,
                0,
                0,
                a.width,
                "Vitals · resize to 38 × 8",
                strong(CYAN),
            );
            return;
        }
        let w = a.width;
        let end = a.bottom();
        let now = self.snap.at;
        let rows = self.rows();
        let sessions = rows.iter().filter(|r| matches!(r, Row::Session(_))).count();
        let mut top = self.session_header(buf, a, sessions);
        if a.height >= 23 && rows.len() + 10 <= end as usize {
            top += 1;
        }
        // About the picked job: its name with the progress beside it, then
        // the reason. In a narrow window the progress goes under the name.
        let stacked = w < 62 && end >= 24;
        let about = match () {
            _ if stacked => 5,
            _ if end >= 18 && w >= 62 => 3,
            _ => 2,
        };
        let detail = end - 2 - about;
        let state = w - if w >= 78 { 22 } else { 10 };
        let activity = if w >= 100 {
            ((w - 84) / 2).clamp(12, 24)
        } else {
            0
        };
        let edge = if activity > 0 {
            state - activity - 3
        } else {
            state - 1
        };
        let mid = if w >= 100 {
            w.min(177) * 34 / 100
        } else if w >= 78 {
            w * 40 / 100
        } else {
            w * 43 / 100
        };
        let trace_x = state - activity - 2;
        // The bars leave room for the longest count, so that either every
        // row shows its numbers or none does.
        let longest = rows
            .iter()
            .filter_map(|r| match r {
                Row::Job(i) => self.snap.jobs[*i].progress.as_ref(),
                _ => None,
            })
            .filter_map(|p| p.done.zip(p.total))
            .map(|(n, t)| format!("{n}/{t}").len() as u16)
            .max();
        let beside = longest
            .map(|text| edge.saturating_sub(mid + 7 + text))
            .filter(|bar| *bar >= 8);
        let bar = beside.unwrap_or(edge.saturating_sub(mid + 6)).min(18);
        put(buf, 2, top, mid, "SESSION / JOB", ink(DIM));
        put(buf, mid, top, edge, "PROGRESS", ink(DIM));
        if activity > 0 {
            put(
                buf,
                trace_x,
                top,
                state,
                &format!("LAST {activity}s"),
                ink(DIM),
            );
        }
        put(buf, state, top, w, "STATE", ink(DIM));
        if w >= 78 {
            put(buf, w - 11, top, w, "ELAPSED", ink(DIM));
        }
        top += 1;
        let n = (detail - top) as usize;
        let selected = rows
            .iter()
            .position(|r| match *r {
                Row::Job(i) => self.selected.as_ref() == Some(&self.snap.jobs[i].key),
                Row::Session(i) => self
                    .focused_session()
                    .is_some_and(|s| s.key == self.snap.sessions[i].key),
                Row::Loose => false,
            })
            .unwrap_or(0);
        let start = selected
            .saturating_sub(n / 2)
            .min(rows.len().saturating_sub(n));
        let headers = rows.iter().filter(|r| !matches!(r, Row::Job(_))).count();
        let spacious = rows.len() + headers.saturating_sub(1) <= n;
        // If scrolling cuts off the owner, pin its row above the visible jobs.
        let pinned = if n >= 3
            && selected > start
            && matches!(rows.get(start..start + 2), Some([Row::Job(_), Row::Job(_)]))
        {
            rows[..start]
                .iter()
                .rposition(|r| !matches!(r, Row::Job(_)))
        } else {
            None
        };
        let mut y = top;
        let indices = pinned
            .into_iter()
            .chain(start + usize::from(pinned.is_some())..rows.len());
        for idx in indices {
            let r = &rows[idx];
            if spacious && y > top && !matches!(r, Row::Job(_)) {
                y += 1
            }
            if y >= detail {
                break;
            }
            let rect = row(a, y);
            match *r {
                Row::Session(i) => {
                    let s = &self.snap.sessions[i];
                    let closed = self.folded.contains(&s.key);
                    let agent = agent_name(&s.agent);
                    let c = match s.agent.as_str() {
                        "codex" => CYAN,
                        "claude-code" => ORANGE,
                        _ => PURPLE,
                    };
                    let jobs = self
                        .snap
                        .jobs
                        .iter()
                        .filter(|j| j.session.as_ref() == Some(&s.key) && self.shown(j));
                    let count = jobs.clone().count();
                    let alerts = jobs
                        .filter(|j| self.matches_filter(Filter::NeedYou, j))
                        .count();
                    let status = if closed && alerts > 0 {
                        format!("{count} hidden · ! {alerts}")
                    } else if closed {
                        format!("{count} hidden")
                    } else if count == 1 {
                        "1 job".into()
                    } else {
                        format!("{count} jobs")
                    };
                    let limit = right_of(w - 2, &status);
                    let focused = self
                        .focused_session()
                        .is_some_and(|owner| owner.key == s.key);
                    fill(
                        buf,
                        rect,
                        if focused {
                            SELECT
                        } else if self.hovered(rect) {
                            HOVER
                        } else {
                            PANEL
                        },
                    );
                    let x = put(
                        buf,
                        1,
                        y,
                        w,
                        if focused {
                            " ▶ "
                        } else if closed {
                            " ▸ "
                        } else {
                            " ▾ "
                        },
                        ink(if focused { CYAN } else { DIM }),
                    );
                    let x = put_text(buf, x, y, limit, &agent, strong(c));
                    let title = session_title(s);
                    let duplicate = rows.iter().any(|r| match r {
                        Row::Session(other) if *other != i => {
                            let other = &self.snap.sessions[*other];
                            other.agent == s.agent && session_title(other) == title
                        }
                        _ => false,
                    });
                    let mut right = limit.saturating_sub(1);
                    if duplicate {
                        let identity = s.thread.as_deref().unwrap_or(&s.key);
                        let suffix = identity
                            .get(identity.len().saturating_sub(6)..)
                            .unwrap_or(identity);
                        let edge = right_of(right, suffix);
                        if edge > x + 3 {
                            put(buf, edge, y, right, suffix, ink(DIM));
                            right = edge.saturating_sub(1);
                        }
                    }
                    put_text(buf, x + 2, y, right, title, strong(TEXT));
                    put(
                        buf,
                        limit,
                        y,
                        w,
                        &status,
                        ink(if closed && alerts > 0 { ORANGE } else { DIM }),
                    );
                    self.zones.push((rect, Hit::Fold(s.key.clone())));
                }
                Row::Loose => {
                    put_text(
                        buf,
                        2,
                        y,
                        w,
                        "Detached jobs · session unknown",
                        strong(PURPLE),
                    );
                }
                Row::Job(i) => {
                    let j = &self.snap.jobs[i];
                    let picked = self.selected.as_ref() == Some(&j.key);
                    let flat = unchanged(j, now);
                    let c = if flat { YELLOW } else { classic_color(j.state) };
                    let bg = if picked {
                        SELECT
                    } else if self.hovered(rect) {
                        HOVER
                    } else {
                        BG
                    };
                    if bg != BG {
                        fill(buf, rect, bg);
                    }
                    let branch = if picked {
                        " ▶ "
                    } else if matches!(rows.get(idx + 1), Some(Row::Job(_))) {
                        " ├ "
                    } else {
                        " └ "
                    };
                    put(
                        buf,
                        1,
                        y,
                        mid,
                        branch,
                        ink(if picked { CYAN } else { LINE }),
                    );
                    let name = if self
                        .snap
                        .sessions
                        .iter()
                        .any(|s| Some(&s.key) == j.session.as_ref())
                    {
                        label(j)
                    } else {
                        format!("{} · {}", agent_name(&j.agent), label(j))
                    };
                    put_text(
                        buf,
                        4,
                        y,
                        mid - 1,
                        &name,
                        if picked { strong(TEXT) } else { ink(TEXT) },
                    );
                    if let Some(p) = &j.progress {
                        if bar >= 5 {
                            let size = bar;
                            let full = (size * u16::from(p.percent)) / 100;
                            let tone = if j.needs_you() || flat { c } else { GREEN };
                            put(buf, mid, y, edge, &"━".repeat(size as usize), ink(LINE));
                            put(buf, mid, y, edge, &"━".repeat(full as usize), strong(tone));
                            if p.percent > 0 && p.percent < 100 {
                                put(buf, mid + full, y, edge, "╸", strong(tone));
                            }
                            let at = put(
                                buf,
                                mid + size + 1,
                                y,
                                edge,
                                &format!("{:>3}%", p.percent),
                                strong(TEXT),
                            );
                            if let Some((n, t)) = p.done.zip(p.total)
                                && beside.is_some()
                            {
                                put(buf, at, y, edge, &format!("  {n}/{t}"), ink(DIM));
                            }
                        } else {
                            put(buf, mid, y, edge, &format!("{}%", p.percent), strong(TEXT));
                        }
                    } else {
                        let v = if j.needs_you() || j.finished() {
                            super::classic::reading(j, now).0
                        } else {
                            reading(j, now)
                        };
                        put_text(buf, mid, y, edge, &v, ink(DIM));
                    }
                    if activity > 0 {
                        super::classic::bars(buf, trace_x, y, activity, j, now, bg);
                    }
                    put(
                        buf,
                        state,
                        y,
                        w,
                        if flat { "NO CHANGE" } else { j.state.tag() },
                        strong(c),
                    );
                    if w >= 78 {
                        put_text(buf, w - 11, y, w - 1, &util::dur(j.runtime(now)), ink(DIM));
                    }
                    self.zones.push((rect, Hit::Job(j.key.clone())));
                }
            }
            y += 1;
        }
        if rows.is_empty() {
            let msg = if self.waiting {
                "Looking for running jobs…"
            } else {
                match self.filter {
                    Filter::NeedYou => "No jobs need attention",
                    Filter::Ended => "No jobs have ended yet",
                    _ => "No jobs running",
                }
            };
            let y = top + (detail - top - 1) / 2;
            let center = |s: &str| w.saturating_sub(s.chars().count() as u16) / 2;
            put_text(buf, center(msg), y, w, msg, strong(TEXT));
            if y + 1 < detail && !self.waiting {
                let hint = if self.filter != Filter::Running {
                    "Esc returns to running jobs"
                } else if self
                    .snap
                    .jobs
                    .iter()
                    .any(|j| self.matches_filter(Filter::NeedYou, j))
                {
                    "N reviews outstanding issues"
                } else {
                    "Watching for new work…"
                };
                put_text(buf, center(hint), y + 1, w, hint, ink(DIM));
            }
        }
        if start > 0 {
            put(buf, w - 1, top, w, "↑", strong(CYAN));
        }
        if rows.len() > start + n {
            put(buf, w - 1, detail - 1, w, "↓", strong(CYAN));
        }
        fill(buf, Rect::new(0, detail, w, end - detail - 1), PANEL);
        if let Some(j) = self.job() {
            let tone = if unchanged(j, now) {
                YELLOW
            } else {
                classic_color(j.state)
            };
            let name_end = if stacked { w - 1 } else { w / 2 };
            let x = put_text(buf, 2, detail, name_end, &label(j), strong(CYAN));
            let reading = if j.progress.is_some() {
                reading(j, now)
            } else {
                super::classic::reading(j, now).0
            };
            let reason = if stacked {
                put_text(buf, 2, detail + 1, w - 1, &reading, ink(TEXT));
                detail + 2
            } else {
                put_text(buf, x + 2, detail, w - 1, &reading, ink(TEXT));
                detail + 1
            };
            for y in detail..detail + about {
                put(buf, 0, y, w, "▎", ink(tone));
            }
            let lines = wrap(&diagnosis(j, now), (w - 4) as usize);
            let available = (detail + about - reason) as usize;
            for (i, line) in lines.iter().take(available).enumerate() {
                let line = if i + 1 == available && lines.len() > i + 1 {
                    format!("{line}…")
                } else {
                    line.clone()
                };
                put_text(buf, 2, reason + i as u16, w - 1, &line, ink(TEXT));
            }
        } else if let Some(s) = self.focused_session() {
            put_text(
                buf,
                2,
                detail,
                w,
                &format!("{} · {}", agent_name(&s.agent), s.title),
                strong(CYAN),
            );
            put_text(
                buf,
                2,
                detail + 1,
                w,
                "P checks this session · Space folds or opens its jobs",
                ink(TEXT),
            );
        }
        if let Some((msg, _)) = &self.note {
            put_text(buf, 2, end - 2, w, msg, strong(YELLOW));
        } else if self.sending {
            put_text(buf, 2, end - 2, w, "Waiting for confirmation…", ink(CYAN));
        } else {
            let hint = if self.filter != Filter::Running && w < 70 {
                "Esc Running   ↑↓ Jobs   ←→ Filter"
            } else if self.filter != Filter::Running {
                "Esc Running   ↑↓ Jobs   ←→ Filter   Tab Sessions   Space Fold"
            } else if rows.is_empty() {
                "←→ Filter   V View   ? Help"
            } else if w < 62 {
                "↑↓ Jobs   ←→ Filter   Tab Sessions"
            } else {
                "↑↓ Jobs   Tab Sessions   Space Fold   A Expand   ←→ Filter"
            };
            put_text(buf, 2, end - 2, w - 1, hint, ink(DIM));
        }
        let mut x = 1;
        for (label, k, c, cmd) in [
            ("Ping", "P", CYAN, Cmd::Ping),
            ("Details", "Enter", TEXT, Cmd::Open),
            ("Savings", "$", GREEN, Cmd::Savings),
            ("Interval", "I", BLUE, Cmd::Interval),
            ("View", "V", GREEN, Cmd::Look),
            ("Help", "?", DIM, Cmd::Help),
            ("Quit", "Q", DIM, Cmd::Quit),
        ] {
            if (self.job().is_none() && matches!(cmd, Cmd::Interval | Cmd::Savings))
                || (cmd == Cmd::Interval && !self.job().is_some_and(|j| Filter::Running.keeps(j)))
            {
                continue;
            }
            if self.selected.is_none() && matches!(cmd, Cmd::Ping | Cmd::Open) {
                continue;
            }
            if x + label.len() as u16 + k.len() as u16 + 7 <= w {
                x += self.button(frame, x, end - 1, label, k, c, cmd) + 1
            }
        }
    }

    pub(super) fn open_ping(&mut self) {
        if self.sending {
            self.say("Waiting for the previous request.");
            return;
        }
        let Some(draft) = self
            .selected
            .as_deref()
            .and_then(|k| Draft::new(&self.snap, k))
        else {
            self.say("Select a job first.");
            return;
        };
        self.repair = false;
        self.send_visible = false;
        self.draft = Some(draft);
        self.zones.clear();
    }
    pub(super) fn confirm_ping(&mut self, copy: bool) {
        if !copy && !self.send_visible {
            return;
        }
        let Some(d) = self.draft.take() else { return };
        if self.demo {
            self.say("Demo only · Nothing sent or copied.");
            return;
        }
        if !copy && !d.matches(&self.snap) {
            self.say("Job or session changed. Nothing sent.");
            return;
        }
        if !copy && !d.connected() {
            self.say("No connection. Press P then C to copy the draft.");
            return;
        }
        self.sending = true;
        self.delivery = Some((d, self.repair, copy));
    }
    pub(super) fn render_ping(&mut self, frame: &mut Frame) {
        self.send_visible = false;
        self.zones.clear();
        let Some(d) = self.draft.as_ref() else { return };
        let a = frame.area();
        let w = a.width.min(80);
        let text = wrap(&d.message(self.repair), w.saturating_sub(6) as usize);
        let h = text.len() as u16 + 11;
        let buf = frame.buffer_mut();
        if a.height < h || w < 42 {
            fill(buf, a, PANEL);
            put_text(
                buf,
                0,
                0,
                a.width,
                "Resize to preview ping · Esc cancels",
                ink(YELLOW),
            );
            return;
        }
        let x = (a.width - w) / 2;
        let y = (a.height - h) / 2;
        let right = x + w - 2;
        let live = !self.demo && d.connected() && d.matches(&self.snap);
        self.send_visible = live || self.demo;
        for cell in buf.content.iter_mut() {
            cell.set_style(Style::new().fg(LINE).bg(BG).remove_modifier(Modifier::BOLD));
        }
        let card = Rect::new(x, y, w, h);
        fill(buf, card, PANEL);
        use ratatui::widgets::{Block, Widget};
        Block::bordered()
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(ink(if self.repair { ORANGE } else { CYAN }))
            .render(card, buf);
        let heading = format!("PING  /  {}  /  {}", agent_name(&d.agent), d.title);
        put_text(buf, x + 2, y + 1, right, &heading, strong(CYAN));
        let target = if self.demo {
            "Simulated conversation"
        } else {
            d.thread.as_deref().unwrap_or("No verified conversation")
        };
        put_text(buf, x + 2, y + 2, right, target, ink(DIM));
        for (i, line) in text.iter().enumerate() {
            put_text(buf, x + 2, y + 6 + i as u16, right, line, ink(TEXT));
        }
        let note = if self.demo {
            "Demo only · No messages will be sent"
        } else if !d.matches(&self.snap) && d.agent != "codex" {
            "Target changed · Copy only"
        } else if !live {
            "Draft only · C copies the request"
        } else if self.repair {
            "Requests changes · May use AI credits"
        } else {
            "Read-only request · May use AI credits"
        };
        put_text(buf, x + 2, y + h - 4, right, note, ink(YELLOW));
        let job_action = !d.job.starts_with('@');
        self.focus = Some(if self.repair {
            Cmd::Repair
        } else {
            Cmd::Inspect
        });
        let next = self.button(frame, x + 2, y + 4, "Check", "1", CYAN, Cmd::Inspect) + x + 3;
        if job_action {
            self.button(frame, next, y + 4, "Fix", "2", ORANGE, Cmd::Repair);
        }
        self.focus = None;
        let mut at = x + 2;
        if live || self.demo {
            at += self.button(frame, at, y + h - 2, "Send", "Enter", CYAN, Cmd::Send) + 1;
        }
        if !self.demo {
            at += self.button(frame, at, y + h - 2, "Copy", "C", TEXT, Cmd::Copy) + 1;
        }
        if at + 15 <= right {
            self.button(frame, at, y + h - 2, "Back", "Esc", DIM, Cmd::Close);
        }
    }
}
