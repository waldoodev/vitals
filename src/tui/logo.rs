//! The VITALS logo, for the classic look, with a heartbeat running under it.

use super::theme::{GREEN, ORANGE, RED};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

const PIECES: [[&str; 6]; 4] = [
    ["__   __", " ___ ", " _____ ", "   _   ", " _    ", " ___ "],
    [
        r"\ \ / /", "|_ _|", "|_   _|", r"  /_\  ", "| |   ", "/ __|",
    ],
    [
        r" \ V / ", " | | ", "  | |  ", r" / _ \ ", "| |__ ", r"\__ \",
    ],
    [
        r"  \_/  ", "|___|", "  |_|  ", r"/_/ \_\", "|____|", "|___/",
    ],
];

pub(super) fn banner(row: usize) -> String {
    PIECES[row].concat()
}

pub(super) const BANNER_ROWS: usize = 4;

pub(super) fn banner_width() -> usize {
    banner(0).chars().count()
}

/// How long the logo takes to come in when the window opens.
pub(super) const INTRO_TICKS: u64 = 14;

fn wave(offset: i64) -> Color {
    const PALETTE: [Color; 6] = [
        Color::Rgb(94, 220, 255),
        Color::Rgb(110, 230, 200),
        Color::Rgb(95, 211, 141),
        Color::Rgb(110, 230, 200),
        Color::Rgb(94, 220, 255),
        Color::Rgb(122, 180, 255),
    ];
    PALETTE[offset.rem_euclid(PALETTE.len() as i64) as usize]
}

/// One row of the logo. It comes in from the left like a trace being
/// drawn, then a colour wave runs through it, as fast as the ward's pulse.
pub(super) fn logo_row(row: usize, tick: u64, alarm: bool) -> Line<'static> {
    let text: Vec<char> = banner(row).chars().collect();
    let t = tick as i64;
    let intro = tick < INTRO_TICKS;
    let edge = t * 3;
    let mut spans = vec![Span::raw("  ")];
    for (x, ch) in text.iter().enumerate() {
        let x = x as i64;
        let style = if intro && x > edge {
            spans.push(Span::raw(" "));
            continue;
        } else if intro && x >= edge - 1 {
            Style::new()
                .fg(Color::Rgb(240, 255, 250))
                .add_modifier(Modifier::BOLD)
        } else if alarm {
            let lit = (x / 3 + t).rem_euclid(8) < 4;
            Style::new()
                .fg(if lit { RED } else { ORANGE })
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new()
                .fg(wave((x - t) / 3))
                .add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(ch.to_string(), style));
    }
    Line::from(spans)
}

/// A heartbeat in plain characters that runs under the logo: it beats
/// while jobs are fine, and goes flat while one is stuck.
pub(super) fn heartbeat(width: usize, tick: u64, flat: bool, alarm: bool) -> Line<'static> {
    const BEAT: &str = "____/\\___/\\/\\_______";
    let pattern: Vec<char> = BEAT.chars().collect();
    let t = tick as usize;
    let mut text = String::new();
    for x in 0..width {
        let ch = if flat {
            '_'
        } else {
            pattern[(x + t) % pattern.len()]
        };
        text.push(ch);
    }
    let color = if flat || alarm { RED } else { GREEN };
    Line::from(vec![
        Span::raw("  "),
        Span::styled(text, Style::new().fg(color)),
    ])
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_banner_rows_line_up() {
        let width = super::banner_width();
        for row in 0..super::BANNER_ROWS {
            assert_eq!(super::banner(row).chars().count(), width, "row {row}");
        }
    }
}
