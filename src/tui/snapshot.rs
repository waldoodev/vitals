//! Draws the window without a terminal and returns what it would show, as
//! text or as an HTML page. The tests use it, and so do the screenshots.

use super::colors::{Depth, fit, rgb_of};
use super::{App, Look, Pen};
use crate::view::Snapshot;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::style::{Color, Modifier};

/// One frame of the window showing `snap` at `now_ms`, after pressing
/// `keys`: `J`/`K` are down/up, a line break is enter, `\x1b` is escape.
#[allow(clippy::too_many_arguments)]
fn play(
    look: Look,
    pen: Pen,
    snap: Snapshot,
    width: u16,
    height: u16,
    keys: &str,
    now_ms: i64,
    demo: bool,
) -> Buffer {
    let mut app = App::new(look, demo);
    app.pen = pen;
    app.update(snap);
    app.now_ms = now_ms;
    app.tick = 40;
    let mut terminal =
        Terminal::new(TestBackend::new(width, height)).unwrap_or_else(|never| match never {});
    press(&mut app, &mut terminal, keys);
    draw(&mut app, &mut terminal)
}

/// Presses `keys`, drawing before each one as the window would.
fn press(app: &mut App, terminal: &mut Terminal<TestBackend>, keys: &str) {
    for c in keys.chars() {
        terminal
            .draw(|frame| app.render(frame))
            .unwrap_or_else(|never| match never {});
        let code = match c {
            '\n' => KeyCode::Enter,
            '\x1b' => KeyCode::Esc,
            'J' => KeyCode::Down,
            'K' => KeyCode::Up,
            'H' => KeyCode::Left,
            'L' => KeyCode::Right,
            other => KeyCode::Char(other),
        };
        app.key(code, KeyModifiers::NONE);
    }
}

fn draw(app: &mut App, terminal: &mut Terminal<TestBackend>) -> Buffer {
    terminal
        .draw(|frame| app.render(frame))
        .unwrap_or_else(|never| match never {});
    let mut buffer = terminal.backend().buffer().clone();
    if let Some(depth) = Depth::forced() {
        fit(&mut buffer, depth);
    }
    buffer
}

/// A run of frames of the demo, `step_ms` apart, after pressing `keys`: the
/// pictures of an animation. The demo's jobs move on each second, and the
/// window's own movement (the logo, a flashing tag) goes on between.
#[allow(clippy::too_many_arguments)]
pub fn demo_frames_html(
    look: Look,
    pen: Pen,
    width: u16,
    height: u16,
    keys: &str,
    start_ms: i64,
    frames: usize,
    step_ms: i64,
) -> Vec<String> {
    let mut app = App::new(look, true);
    app.pen = pen;
    let mut second = start_ms.div_euclid(1000);
    app.update(crate::demo::snapshot(second));
    app.now_ms = start_ms;
    app.tick = (start_ms / 100) as u64;
    let mut terminal =
        Terminal::new(TestBackend::new(width, height)).unwrap_or_else(|never| match never {});
    press(&mut app, &mut terminal, keys);
    (0..frames)
        .map(|n| {
            let now = start_ms + n as i64 * step_ms;
            if now.div_euclid(1000) != second {
                second = now.div_euclid(1000);
                app.update(crate::demo::snapshot(second));
            }
            app.now_ms = now;
            app.tick = (now / 100) as u64;
            to_html(&draw(&mut app, &mut terminal), look)
        })
        .collect()
}

/// One frame as plain text, a line per row.
#[allow(clippy::too_many_arguments)]
pub fn snapshot_text(
    look: Look,
    pen: Pen,
    snap: Snapshot,
    width: u16,
    height: u16,
    keys: &str,
    now_ms: i64,
    demo: bool,
) -> String {
    let buffer = play(look, pen, snap, width, height, keys, now_ms, demo);
    let area = buffer.area;
    let mut text = String::new();
    for y in area.top()..area.bottom() {
        let mut line = String::new();
        for x in area.left()..area.right() {
            line.push_str(buffer.cell((x, y)).map(|cell| cell.symbol()).unwrap_or(" "));
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text
}

/// One frame as an HTML page.
#[allow(clippy::too_many_arguments)]
pub fn snapshot_html(
    look: Look,
    pen: Pen,
    snap: Snapshot,
    width: u16,
    height: u16,
    keys: &str,
    now_ms: i64,
    demo: bool,
) -> String {
    to_html(
        &play(look, pen, snap, width, height, keys, now_ms, demo),
        look,
    )
}

fn css(color: Color, fallback: &str) -> String {
    let named = |index: u8| {
        let (r, g, b) = rgb_of(index);
        format!("#{r:02x}{g:02x}{b:02x}")
    };
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Indexed(index) => named(index),
        Color::Reset => fallback.to_string(),
        Color::Black => named(0),
        Color::Red => named(1),
        Color::Green => named(2),
        Color::Yellow => named(3),
        Color::Blue => named(4),
        Color::Magenta => named(5),
        Color::Cyan => named(6),
        Color::Gray => named(7),
        Color::DarkGray => named(8),
        Color::LightRed => named(9),
        Color::LightGreen => named(10),
        Color::LightYellow => named(11),
        Color::LightBlue => named(12),
        Color::LightMagenta => named(13),
        Color::LightCyan => named(14),
        Color::White => named(15),
    }
}

fn to_html(buffer: &Buffer, look: Look) -> String {
    let (page, text) = match look {
        Look::Monitor => ("#040706", "#cde4dc"),
        Look::Sessions | Look::Classic => ("#0e1016", "#e2e6ee"),
    };
    let area = buffer.area;
    let mut html = format!(
        "<!doctype html><meta charset=utf-8><body style=\"margin:0;background:{page}\"><pre style=\"margin:0;padding:10px;font:15px/1.17 'Cascadia Mono','DejaVu Sans Mono',Consolas,monospace;color:{text}\">"
    );
    for y in area.top()..area.bottom() {
        // Runs of cells with the same look become one span.
        let mut run = String::new();
        let mut run_style = String::new();
        for x in area.left()..area.right() {
            let Some(cell) = buffer.cell((x, y)) else {
                continue;
            };
            let symbol = match cell.symbol() {
                "<" => "&lt;",
                ">" => "&gt;",
                "&" => "&amp;",
                other => other,
            };
            let bold = if cell.modifier.contains(Modifier::BOLD) {
                "font-weight:bold;"
            } else {
                ""
            };
            let italic = if cell.modifier.contains(Modifier::ITALIC) {
                "font-style:italic;"
            } else {
                ""
            };
            let style = format!(
                "color:{};background:{};{bold}{italic}",
                css(cell.fg, text),
                css(cell.bg, page)
            );
            if style != run_style && !run.is_empty() {
                html.push_str(&format!("<span style=\"{run_style}\">{run}</span>"));
                run.clear();
            }
            run_style = style;
            run.push_str(symbol);
        }
        if !run.is_empty() {
            html.push_str(&format!("<span style=\"{run_style}\">{run}</span>"));
        }
        html.push('\n');
    }
    html.push_str("</pre></body>");
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: i64 = 1_797_618_127;

    fn demo() -> Snapshot {
        crate::demo::snapshot(AT)
    }

    #[test]
    fn running_shows_only_sessions_with_live_jobs_even_when_the_agent_is_idle() {
        let mut s = demo();
        let idle = &s.sessions[1];
        assert_eq!(idle.busy, Some(false));
        let keep = idle.key.clone();
        s.jobs.retain(|j| {
            j.session.as_ref() == Some(&keep) || matches!(j.state, super::super::State::Died)
        });
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            s.clone(),
            112,
            23,
            "",
            AT * 1000,
            true,
        );
        assert!(
            text.contains("1 session ") && text.contains("shop-redesign"),
            "{text}"
        );
        for hidden in ["order-import", "api-server", "GHOST", "pytest"] {
            assert!(!text.contains(hidden), "{text}");
        }
        let history = snapshot_text(Look::Sessions, Pen::Line, s, 112, 23, "H", AT * 1000, true);
        assert!(history.contains("pytest") && history.contains("DIED"));
    }

    #[test]
    fn no_active_jobs_does_not_hide_unresolved_failures() {
        use super::super::{Filter, State};
        let mut app = App::new(Look::Sessions, true);
        let mut s = demo();
        s.jobs
            .retain(|j| matches!(j.state, State::Died | State::Ghost));
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            s.clone(),
            102,
            20,
            "",
            AT * 1000,
            true,
        );
        assert!(text.contains("No jobs running") && text.contains("Attention 2"));
        assert!(!text.contains("Ping (P)") && !text.contains("shop-redesign"));
        app.update(s);
        app.key(KeyCode::Tab, KeyModifiers::NONE);
        assert!(app.selected.is_none() && app.rows().is_empty());
        app.key(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(app.filter, Filter::NeedYou);
        assert_eq!(app.job().unwrap().state, State::Ghost);
        app.key(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(app.job().unwrap().state, State::Died);
        app.key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.filter, Filter::Running);
        assert!(app.selected.is_none());
    }

    #[test]
    fn session_focus_expires_when_its_last_job_ends() {
        use super::super::State;
        let mut app = App::new(Look::Sessions, true);
        app.update(demo());
        let mut terminal = Terminal::new(TestBackend::new(104, 24)).unwrap();
        press(&mut app, &mut terminal, " ");
        let key = app.focused_session().unwrap().key.clone();
        let mut s = demo();
        for j in s
            .jobs
            .iter_mut()
            .filter(|j| j.session.as_ref() == Some(&key))
        {
            j.state = State::Done;
            j.ended = Some(AT);
        }
        app.update(s);
        assert!(app.focused_session().is_none());
        assert_ne!(app.job().unwrap().session.as_ref(), Some(&key));
        app.update(Snapshot::default());
        assert!(app.selected.is_none() && app.folded.is_empty());
        app.update(demo());
        assert_eq!(app.job().unwrap().state, State::Stuck);
    }

    #[test]
    fn issue_summary_opens_the_exact_job_without_sending_or_stopping() {
        use super::super::{Hit, MouseButton, MouseEventKind, State};
        let mut app = App::new(Look::Sessions, true);
        app.update(demo());
        let mut terminal = Terminal::new(TestBackend::new(120, 25)).unwrap();
        press(&mut app, &mut terminal, " ");
        draw(&mut app, &mut terminal);
        let target = app
            .snap
            .jobs
            .iter()
            .find(|j| j.state == State::Timeouts)
            .unwrap();
        let rect = app
            .zones
            .iter()
            .find(|(_, hit)| *hit == Hit::Issue(target.key.clone()))
            .unwrap()
            .0;
        app.mouse(MouseEventKind::Down(MouseButton::Left), rect.x, rect.y);
        assert_eq!(app.job().unwrap().state, State::Timeouts);
        assert!(app.folded.is_empty() && app.asks.is_empty() && app.delivery.is_none());
    }

    #[test]
    fn sessions_counts_and_navigation() {
        let mut app = App::new(Look::Sessions, true);
        app.update(demo());
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            demo(),
            100,
            24,
            "",
            AT * 1000,
            true,
        );
        for label in [
            "SESSION / JOB",
            "Claude Code",
            "Codex",
            "%",
            "Ping (P)",
            "STUCK",
        ] {
            assert!(text.contains(label), "{text}");
        }
        let before = app.job_order().len();
        press(&mut app, &mut terminal, " ");
        assert!(app.job_order().len() < before);
        press(&mut app, &mut terminal, "a");
        assert_eq!(app.job_order().len(), before);
        app.key(KeyCode::Tab, KeyModifiers::NONE);
        assert!(app.focused_session().is_some());
        press(&mut app, &mut terminal, "p2");
        assert!(!app.repair);
        assert!(
            app.draft
                .as_ref()
                .unwrap()
                .message(false)
                .contains("session check")
        );
    }

    #[test]
    fn ping_is_preview_first_and_demo_never_sends() {
        let mut app = App::new(Look::Sessions, true);
        app.update(demo());
        let mut terminal = Terminal::new(TestBackend::new(90, 25)).unwrap();
        press(&mut app, &mut terminal, "p");
        assert!(app.delivery.is_none() && !app.repair);
        assert!(
            app.draft
                .as_ref()
                .unwrap()
                .message(false)
                .contains("Read only")
        );
        press(&mut app, &mut terminal, "2\n");
        assert!(app.repair);
        assert!(app.draft.is_none() && app.delivery.is_none());
        assert!(app.note.unwrap().0.contains("Nothing sent"));
    }

    #[test]
    fn a_detached_claude_job_is_copy_only_even_with_a_matched_title() {
        let mut s = demo();
        let j = s
            .jobs
            .iter_mut()
            .find(|j| j.agent == "claude-code")
            .unwrap();
        j.origin = crate::monitor::Origin::Detached;
        let key = j.key.clone();
        let owner = s
            .sessions
            .iter_mut()
            .find(|x| Some(&x.key) == j.session.as_ref())
            .unwrap();
        owner.thread = Some("00000000-0000-4000-8000-0123456789ab".into());
        let draft = crate::ping::Draft::new(&s, &key).unwrap();
        assert!(draft.thread.is_none());
        assert!(!draft.connected());
    }

    #[test]
    fn ping_never_follows_the_selection_to_a_different_thread() {
        let mut s = demo();
        let j = &s.jobs[0];
        let skey = j.session.clone();
        let d = crate::ping::Draft::new(&s, &j.key).unwrap();
        assert!(d.matches(&s));
        let ended = s.jobs[0].ended;
        s.jobs[0].ended = Some(s.at + 1);
        assert!(!d.matches(&s));
        s.jobs[0].ended = ended;
        s.sessions
            .iter_mut()
            .find(|x| Some(&x.key) == skey.as_ref())
            .unwrap()
            .thread = Some("different".into());
        assert!(!d.matches(&s));
        s.jobs.clear();
        assert!(!d.matches(&s));
    }

    #[test]
    fn a_long_session_keeps_the_owner_and_last_job_in_view() {
        let mut s = demo();
        let template = s.jobs.remove(0);
        s.jobs = (0..20)
            .map(|i| {
                let mut j = template.clone();
                j.key = format!("job-{i}");
                j.tree.clear();
                j.title = format!("worker-{i}");
                j
            })
            .collect();
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            s,
            90,
            14,
            "JJJJJJJJJJJJJJJJJJJJ",
            AT * 1000,
            true,
        );
        assert!(
            text.contains("Claude Code") && text.contains("order-import"),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l.contains("worker-19") && l.contains("▶")),
            "{text}"
        );
    }

    #[test]
    fn stopped_counter_appears_in_attention_until_acknowledged() {
        use super::super::Filter;
        let mut s = demo();
        s.jobs.retain(|j| j.command.contains("analyze.py"));
        let j = s.jobs.first_mut().unwrap();
        j.progress.as_mut().unwrap().changed_at = AT - 1000;
        j.last_output = Some(AT);
        let mut app = App::new(Look::Sessions, true);
        app.update(s.clone());
        app.set_filter(Filter::NeedYou);
        assert_eq!(app.job_order().len(), 1);
        s.jobs[0].dismissed = true;
        app.update(s);
        assert!(app.job_order().is_empty());
        app.set_filter(Filter::Running);
        assert!(app.job().is_some());
    }

    #[test]
    fn interval_is_explicit_bound_to_the_run_and_cannot_stop_it() {
        let mut app = App::new(Look::Sessions, true);
        app.update(demo());
        let mut terminal = Terminal::new(TestBackend::new(110, 25)).unwrap();
        let j = app.job().unwrap();
        let id = j.key.clone();
        let start = j.started;
        press(&mut app, &mut terminal, "iLLLLL\x1b");
        assert!(app.asks.is_empty());
        press(&mut app, &mut terminal, "iLLLLL\n");
        assert!(
            matches!(app.asks.as_slice(), [super::super::Ask::Interval(k,t,Some(3600))] if k==&id && *t==start)
        );
        app.asks.clear();
        press(&mut app, &mut terminal, "iLLLLL");
        let mut s = demo();
        s.jobs.iter_mut().find(|j| j.key == id).unwrap().started += 1;
        app.update(s);
        press(&mut app, &mut terminal, "\n");
        assert!(app.asks.is_empty());
    }

    #[test]
    fn savings_is_a_local_comparison_only() {
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            demo(),
            110,
            22,
            "bLL",
            AT * 1000,
            true,
        );
        assert!(
            text.contains("5 log reads") && text.contains("Actual billing unknown"),
            "{text}"
        );
        let mut s = demo();
        for j in &mut s.jobs {
            j.lines.clear();
        }
        let text = snapshot_text(Look::Sessions, Pen::Line, s, 110, 22, "$", AT * 1000, true);
        assert!(text.contains("Savings unknown") && !text.contains("fewer input tokens"));
    }

    #[test]
    fn the_job_page_has_the_words_and_colours_of_the_list() {
        use super::super::theme::ward;
        // The stuck job, and the missing one from the Attention tab.
        for (keys, words) in [
            ("\n", ["import_orders.py", "SILENT FOR", " STUCK "]),
            ("n\n", ["nothing runs it since", "GONE FOR", " GHOST "]),
        ] {
            let page = play(
                Look::Sessions,
                Pen::Line,
                demo(),
                110,
                40,
                keys,
                AT * 1000,
                true,
            );
            for cell in &page.content {
                for alien in [ward::BG, ward::BAY, ward::TEXT, ward::DIM, ward::RED] {
                    assert!(cell.bg != alien && cell.fg != alien, "{keys:?}: {cell:?}");
                }
            }
            let text = snapshot_text(
                Look::Sessions,
                Pen::Line,
                demo(),
                110,
                40,
                keys,
                AT * 1000,
                true,
            );
            for word in words {
                assert!(text.contains(word), "{word} missing:\n{text}");
            }
            for word in ["Running 8", "Back (Esc)", "PROGRAMS"] {
                assert!(text.contains(word), "{word} missing:\n{text}");
            }
            for word in ["FLATLINE", "NO SIGNAL", "BEDSIDE"] {
                assert!(
                    !text.contains(word),
                    "{word} is the Monitor look's:\n{text}"
                );
            }
        }
    }

    #[test]
    fn a_window_too_small_for_the_job_page_says_how_to_go_back() {
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            demo(),
            60,
            24,
            "\n",
            AT * 1000,
            true,
        );
        assert!(text.contains("70 × 18") && text.contains("Esc"), "{text}");
    }

    #[test]
    fn a_narrow_window_shows_the_progress_and_the_whole_reason() {
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            demo(),
            48,
            27,
            "",
            AT * 1000,
            true,
        );
        let panel: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("▎ "))
            .map(str::trim_end)
            .collect();
        assert_eq!(panel[0], "import_orders.py");
        assert!(panel[1].contains("unchanged 13h"), "{text}");
        assert!(panel[2..].join(" ").ends_with("may be hanging."), "{text}");
    }

    #[test]
    fn every_counter_shows_its_numbers_or_none_does() {
        for width in 62..=150 {
            let text = snapshot_text(
                Look::Sessions,
                Pen::Line,
                demo(),
                width,
                26,
                "",
                AT * 1000,
                true,
            );
            let rows: Vec<&str> = text.lines().filter(|l| l.contains('━')).collect();
            assert!(!rows.is_empty(), "{width} wide:\n{text}");
            let with = rows.iter().filter(|l| l.contains('/')).count();
            assert!(with == 0 || with == rows.len(), "{width} wide:\n{text}");
        }
    }

    #[test]
    fn every_agent_has_a_readable_name() {
        for spec in crate::agents::SPECS {
            let name = super::super::ward::agent_name(spec.name);
            assert!(!name.contains('-'), "{name}");
            assert!(name.starts_with(char::is_uppercase), "{name}");
        }
    }

    #[test]
    fn sessions_fit_narrow_windows() {
        for (w, h) in [(1, 1), (37, 6), (40, 12), (62, 19), (80, 24), (140, 38)] {
            for keys in ["", "p", "p2", "J", " ", "\n", "J\n"] {
                let _ = snapshot_text(
                    Look::Sessions,
                    Pen::Line,
                    demo(),
                    w,
                    h,
                    keys,
                    AT * 1000,
                    true,
                );
            }
        }
    }

    fn app_after(keys: &str) -> App {
        let mut app = App::new(Look::Classic, true);
        app.update(demo());
        app.now_ms = AT * 1000;
        let mut terminal =
            Terminal::new(TestBackend::new(120, 40)).unwrap_or_else(|never| match never {});
        press(&mut app, &mut terminal, keys);
        app
    }

    /// The time limit is picked with the arrows and set with Enter.
    #[test]
    fn the_arrows_pick_a_time_limit() {
        let app = app_after("lLLH \n");
        let Some(super::super::Ask::Limit { seconds, stop, .. }) = app.asks.last() else {
            panic!("no limit was set: {:?}", app.popup);
        };
        // It starts on an hour; two right and one left is two hours.
        assert_eq!(*seconds, Some(2 * 3600));
        assert!(*stop, "Space ticks the stop box");
        assert!(app.popup.is_none());
    }

    /// On the main screen, up and down pick a job, left and right the filter.
    #[test]
    fn left_and_right_switch_the_filter() {
        assert_eq!(app_after("L").filter, super::super::Filter::NeedYou);
        assert_eq!(app_after("LL").filter, super::super::Filter::Running);
        assert_eq!(app_after("H").filter, super::super::Filter::Ended);
        assert_eq!(app_after("HL").filter, super::super::Filter::All);
    }

    /// The stop question: the arrows go to No, and Enter then leaves it.
    #[test]
    fn the_arrows_pick_no_in_the_stop_question() {
        let app = app_after("sL\n");
        assert!(app.popup.is_none());
        assert!(
            !app.asks
                .iter()
                .any(|a| matches!(a, super::super::Ask::Stop(_)))
        );
        let app = app_after("s\n");
        assert!(
            app.asks
                .iter()
                .any(|a| matches!(a, super::super::Ask::Stop(_)))
        );
    }

    #[test]
    fn the_monitor_look_shows_every_kind_of_trouble() {
        let text = snapshot_text(
            Look::Monitor,
            Pen::Line,
            demo(),
            150,
            60,
            "",
            AT * 1000 + 200,
            true,
        );
        for word in [
            "vitals",
            "FLATLINE",
            "NO SIGNAL",
            "TIMEOUTS",
            "OVER TIME",
            "FAILED",
            "Claude Code",
            "Codex",
            "need you",
        ] {
            assert!(text.contains(word), "{word} missing:\n{text}");
        }
        assert!(
            text.contains("FLAT FOR 13h 02m") || text.contains("no disk for 13h 02m"),
            "{text}"
        );
        assert!(text.contains("21h 03m"), "{text}");
    }

    #[test]
    fn a_small_window_still_shows_the_picked_job_in_full() {
        let text = snapshot_text(
            Look::Monitor,
            Pen::Line,
            demo(),
            110,
            34,
            "",
            AT * 1000,
            true,
        );
        assert!(text.contains("FLATLINE"), "{text}");
        assert!(text.contains("more"), "{text}");
    }

    #[test]
    fn enter_opens_the_bedside_view() {
        let text = snapshot_text(
            Look::Monitor,
            Pen::Line,
            demo(),
            150,
            50,
            "\n",
            AT * 1000,
            true,
        );
        assert!(text.contains("BEDSIDE"), "{text}");
        assert!(text.contains("PROGRAMS"), "{text}");
        assert!(text.contains("203.0.113.7:443"), "{text}");
    }

    #[test]
    fn the_classic_look_has_its_panels() {
        let text = snapshot_text(
            Look::Classic,
            Pen::Line,
            demo(),
            150,
            50,
            "",
            AT * 1000,
            true,
        );
        for word in [
            "AGENTS AND JOBS",
            "LOOK AT THESE FIRST",
            "[STUCK  ]",
            "[GHOST  ]",
            "Monitor look (V)",
            "flat for 13h 02m",
            "FLAT FOR 13H 02M",
            "Quit (Q)",
        ] {
            assert!(text.contains(word), "{word} missing:\n{text}");
        }
    }

    #[test]
    fn frames_of_the_demo_move() {
        let pages = demo_frames_html(Look::Classic, Pen::Line, 120, 44, "J", AT * 1000, 8, 150);
        assert_eq!(pages.len(), 8);
        assert!(pages[0].contains("Fetch prices for 40k products"));
        assert_ne!(pages[0], pages[7], "a second later the window has moved on");
    }

    #[test]
    fn the_classic_look_fits_a_small_window() {
        let text = snapshot_text(
            Look::Classic,
            Pen::Line,
            demo(),
            80,
            24,
            "",
            AT * 1000,
            true,
        );
        assert!(text.contains("AGENTS AND JOBS"), "{text}");
        assert!(text.contains("[STUCK  ]"), "{text}");
    }

    #[test]
    fn f_shows_only_the_jobs_that_need_you() {
        let text = snapshot_text(
            Look::Classic,
            Pen::Line,
            demo(),
            150,
            50,
            "f",
            AT * 1000,
            true,
        );
        let list: String = text
            .lines()
            .map(|l| l.chars().take(64).collect::<String>() + "\n")
            .collect();
        assert!(list.contains("[GHOST  ]"), "{text}");
        assert!(!list.contains("[LIVE   ]"), "{text}");
    }

    #[test]
    fn v_switches_the_look() {
        let text = snapshot_text(
            Look::Sessions,
            Pen::Line,
            demo(),
            150,
            50,
            "v",
            AT * 1000,
            true,
        );
        assert!(text.contains("AGENTS AND JOBS"), "{text}");
    }

    #[test]
    fn stop_asks_first() {
        let text = snapshot_text(
            Look::Monitor,
            Pen::Line,
            demo(),
            150,
            50,
            "s",
            AT * 1000,
            true,
        );
        assert!(text.contains("STOP THIS JOB?"), "{text}");
    }
}
