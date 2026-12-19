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
        Look::Classic => ("#0e1016", "#e2e6ee"),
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
        assert!(text.contains("104.18.12.5:443"), "{text}");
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
        assert!(pages[0].contains("Fetch trades for 40k wallets"));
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
            Look::Monitor,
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
