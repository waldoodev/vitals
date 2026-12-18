//! The moving pictures: a heart-monitor trace of a job's activity, big
//! digits for its numbers, and the small strips of the classic look.
//!
//! The trace is drawn like a bedside monitor's: a beam sweeps from left to
//! right and writes over the last sweep, with a short gap in front of it.
//! The line is as high as how much the job prints; work without printing
//! is a low line; nothing at all is a flat line, so a stuck job is a flat
//! line, as it should be. A second with a timeout or an error drops below
//! the line.

use crate::monitor::Second;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Style};
use std::collections::HashMap;

/// What the trace is drawn with.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Pen {
    /// Box-drawing lines: `─╭╮╰╯│`. Sharp in every terminal.
    #[value(name = "lines")]
    Line,
    /// Quarter blocks: a solid, pixel look.
    Blocks,
    /// Braille dots: the finest, but thin in many fonts.
    Dots,
}

impl Pen {
    pub fn next(self) -> Pen {
        match self {
            Pen::Line => Pen::Blocks,
            Pen::Blocks => Pen::Dots,
            Pen::Dots => Pen::Line,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Pen::Line => "lines",
            Pen::Blocks => "blocks",
            Pen::Dots => "dots",
        }
    }
}

/// What happened in one second, as the trace needs it.
#[derive(Clone, Copy, Default)]
pub(super) struct Beat {
    lines: u32,
    timeouts: u16,
    errors: u16,
    busy: f32,
    known: bool,
}

/// A job's seconds by time, for quick lookup.
pub(super) struct Pulse {
    beats: HashMap<i64, Beat>,
    /// No seconds before this are known.
    pub first: i64,
}

impl Pulse {
    pub fn new(seconds: &[Second]) -> Pulse {
        let mut beats = HashMap::new();
        let mut first = i64::MAX;
        for s in seconds {
            first = first.min(s.at);
            let busy = if s.cpu >= 1.0 || s.io >= 16 * 1024 {
                (s.cpu / 100.0).clamp(0.25, 1.0)
            } else {
                0.0
            };
            beats.insert(
                s.at,
                Beat {
                    lines: s.lines,
                    timeouts: s.timeouts,
                    errors: s.errors,
                    busy,
                    known: true,
                },
            );
        }
        Pulse { beats, first }
    }

    fn at(&self, second: i64) -> Beat {
        self.beats.get(&second).copied().unwrap_or_default()
    }
}

impl Beat {
    fn trouble(&self) -> bool {
        self.timeouts > 0 || self.errors > 0
    }
}

/// How busy the job was around one second, from 0 to 1: how much it
/// printed, averaged over the last three seconds so a steady job is a
/// steady line, not a comb. Work without printing is a low line.
fn level(pulse: &Pulse, second: i64) -> f32 {
    let lines: f32 = (0..3)
        .map(|k| pulse.at(second - k).lines as f32)
        .sum::<f32>()
        / 3.0;
    if lines > 0.0 {
        return (0.25 + 0.2 * (lines + 1.0).log2()).min(1.0);
    }
    let busy = pulse.at(second).busy;
    if busy > 0.0 { 0.15 + 0.1 * busy } else { 0.0 }
}

/// The height of the beam at one half-second, from -0.5 to 1. A second
/// with a timeout or an error drops below the flat line.
fn height(pulse: &Pulse, second: i64, half: i64) -> f32 {
    if pulse.at(second).trouble() {
        return -0.5;
    }
    let now = level(pulse, second);
    if half == 0 {
        (level(pulse, second - 1) + now) / 2.0
    } else {
        now
    }
}

/// How a column is coloured.
#[derive(Clone, Copy, PartialEq)]
enum Ink {
    Old,
    Normal,
    Fresh,
    Head,
    Trouble,
}

/// One point of the beam: which half-second, and how high.
#[derive(Clone, Copy)]
struct Point {
    half: i64,
    y: f32,
}

/// Draws a sweeping trace. `now_ms` is the moment the frame stands for;
/// with `live` false the beam stands still (an ended job).
#[allow(clippy::too_many_arguments)]
pub(super) fn sweep(
    buffer: &mut Buffer,
    x0: u16,
    y0: u16,
    width: u16,
    rows: u16,
    pulse: &Pulse,
    now_ms: i64,
    live: bool,
    color: Color,
    bg: Color,
    pen: Pen,
) {
    if width < 4 || rows == 0 {
        return;
    }
    let cols = width as i64;
    // Half-seconds per column: lines and bars draw one point a column (two
    // columns a second), blocks and dots draw two points in each column.
    let per_cell: i64 = if pen == Pen::Line || rows == 1 && pen == Pen::Blocks {
        1
    } else {
        2
    };
    let gap = 3;
    let now_half = now_ms.div_euclid(500);
    let head_cell = (now_half / per_cell).rem_euclid(cols);
    let shown = (cols - gap) * per_cell;
    // Each column shows the same moment for a whole sweep, so the picture
    // stands still while the beam moves over it.
    let mut points: Vec<Option<Point>> = vec![None; (cols * per_cell) as usize];
    let mut inks = vec![Ink::Normal; cols as usize];
    let first_half = now_half - shown + 1;
    for half in first_half..=now_half {
        let second = half.div_euclid(2);
        if second < pulse.first || (live && !pulse.at(second).known) {
            continue;
        }
        let cell = (half / per_cell).rem_euclid(cols);
        let sub = half.rem_euclid(per_cell);
        let y = height(pulse, second, half.rem_euclid(2));
        points[(cell * per_cell + sub) as usize] = Some(Point { half, y });
        let back = now_half - half;
        let beat = pulse.at(second);
        inks[cell as usize] = if beat.trouble() {
            Ink::Trouble
        } else if live && cell == head_cell {
            Ink::Head
        } else if !live || back <= 8 {
            Ink::Fresh
        } else if back > shown / 2 {
            Ink::Old
        } else {
            Ink::Normal
        };
    }
    let fade = |c: Color, keep: u16| match c {
        Color::Rgb(r, g, b) => Color::Rgb(
            (u16::from(r) * keep / 100) as u8,
            (u16::from(g) * keep / 100) as u8,
            (u16::from(b) * keep / 100) as u8,
        ),
        other => other,
    };
    let ink_color = |ink: Ink| match ink {
        Ink::Head => super::theme::ward::WHITE,
        Ink::Fresh => color,
        Ink::Normal => fade(color, 85),
        Ink::Old => fade(color, 55),
        Ink::Trouble => super::theme::ward::ORANGE,
    };
    // Clear the area first.
    for row in 0..rows {
        for col in 0..width {
            if let Some(cell) = buffer.cell_mut((x0 + col, y0 + row)) {
                cell.set_symbol(" ");
                cell.set_style(Style::new().fg(color).bg(bg));
            }
        }
    }
    let mut put = |col: i64, row: i64, ch: char| {
        if let Some(cell) = buffer.cell_mut((x0 + col as u16, y0 + row as u16)) {
            cell.set_char(ch);
            cell.set_style(Style::new().fg(ink_color(inks[col as usize])).bg(bg));
        }
    };
    if rows == 1 && pen != Pen::Dots {
        // One row: a bar a point, from a thin floor to a full block.
        const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        for (i, point) in points.iter().enumerate() {
            let Some(p) = point else { continue };
            let level = if p.y > 0.0 {
                ((p.y * 7.0).round() as usize).min(7)
            } else {
                0
            };
            put(i as i64 / per_cell, 0, BARS[level]);
        }
        return;
    }
    match pen {
        Pen::Line => {
            // One level a row. The flat line sits two thirds of the way down.
            let last = rows as i64 - 1;
            let base = ((last as f32) * 0.67).round() as i64;
            let level = |y: f32| -> i64 {
                if y >= 0.0 {
                    base - (y * base as f32).round() as i64
                } else {
                    base + (-y * 2.0 * (last - base) as f32).round() as i64
                }
                .clamp(0, last)
            };
            let mut previous: Option<(i64, i64)> = None;
            for (col, point) in points.iter().enumerate() {
                let col = col as i64;
                let Some(p) = point else {
                    previous = None;
                    continue;
                };
                let v = level(p.y);
                match previous {
                    Some((half, prev)) if half + 1 == p.half && prev != v => {
                        let (from, to) = (prev, v);
                        if to < from {
                            // Up.
                            put(col, from, '╯');
                            for r in to + 1..from {
                                put(col, r, '│');
                            }
                            put(col, to, '╭');
                        } else {
                            // Down.
                            put(col, from, '╮');
                            for r in from + 1..to {
                                put(col, r, '│');
                            }
                            put(col, to, '╰');
                        }
                    }
                    _ => put(col, v, '─'),
                }
                previous = Some((p.half, v));
            }
        }
        Pen::Blocks | Pen::Dots => {
            let (per_row, cell_bits): (i64, fn(i64, i64) -> u8) = if pen == Pen::Dots {
                (4, |sub, d| match (sub, d) {
                    (0, 0) => 0x01,
                    (0, 1) => 0x02,
                    (0, 2) => 0x04,
                    (0, _) => 0x40,
                    (_, 0) => 0x08,
                    (_, 1) => 0x10,
                    (_, 2) => 0x20,
                    _ => 0x80,
                })
            } else {
                (2, |sub, d| match (sub, d) {
                    (0, 0) => 1,
                    (_, 0) => 2,
                    (0, _) => 4,
                    _ => 8,
                })
            };
            let high = rows as i64 * per_row;
            let base = (high as f32 * 0.68).round();
            let scale = high as f32 * 0.62;
            let mut grid = vec![0u8; (cols * rows as i64) as usize];
            let dot = |y: f32| (base - y * scale).round().clamp(0.0, (high - 1) as f32) as i64;
            let base_dot = base as i64;
            let mut set = |sample: usize, from: i64, to: i64| {
                let col = sample as i64 / per_cell;
                let sub = sample as i64 % per_cell;
                for d in from.min(to)..=from.max(to) {
                    grid[((d / per_row) * cols + col) as usize] |= cell_bits(sub, d % per_row);
                }
            };
            for i in 0..points.len() {
                let Some(p) = points[i] else { continue };
                let here = dot(p.y);
                set(i, here, here);
                if let Some(Some(prev)) = i.checked_sub(1).map(|j| points[j])
                    && prev.half + 1 == p.half
                {
                    let before = dot(prev.y);
                    // Draw the step in the column farther from the flat
                    // line, so a beat is a thin spike, not a block.
                    if (before - base_dot).abs() > (here - base_dot).abs() {
                        set(i - 1, before, here);
                    } else {
                        set(i, before, here);
                    }
                }
            }
            const QUADRANTS: [char; 16] = [
                ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
            ];
            for row in 0..rows as i64 {
                for col in 0..cols {
                    let bits = grid[(row * cols + col) as usize];
                    if bits == 0 {
                        continue;
                    }
                    let ch = if pen == Pen::Dots {
                        char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
                    } else {
                        QUADRANTS[bits as usize & 15]
                    };
                    put(col, row, ch);
                }
            }
        }
    }
}

/// What one second of a job was, for the classic look's bars.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Tick {
    /// Not watched then.
    Unknown,
    /// No sign of life.
    Nothing,
    /// Worked (processor, disk) without printing.
    Busy,
    /// Printed this many lines.
    Lines(u32),
    /// A timeout or an error.
    Trouble,
}

/// The seconds of a job up to `end`, oldest first, one per column.
pub(super) fn ticks(seconds: &[Second], end: i64, width: usize) -> Vec<Tick> {
    let pulse = Pulse::new(seconds);
    (0..width)
        .map(|i| {
            let b = pulse.at(end - (width - 1 - i) as i64);
            if !b.known {
                Tick::Unknown
            } else if b.trouble() {
                Tick::Trouble
            } else if b.lines > 0 {
                Tick::Lines(b.lines)
            } else if b.busy > 0.0 {
                Tick::Busy
            } else {
                Tick::Nothing
            }
        })
        .collect()
}

/// A bar from 1 to 8 eighths for a number of lines in a second: one line is
/// a third of a cell, 32 or more a full one, so a steady job is a steady row.
pub(super) fn eighths(lines: u32) -> usize {
    if lines == 0 {
        0
    } else {
        (lines.ilog2() as usize + 3).min(8)
    }
}

/// The bar characters, from one eighth to a full cell.
pub(super) const EIGHTHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Bars for the last hours, one character a minute.
pub(super) fn bars(values: &[u32]) -> String {
    let top = values.iter().copied().max().unwrap_or(0).max(1) as f32;
    values
        .iter()
        .map(|v| {
            if *v == 0 {
                ' '
            } else {
                let level = ((*v as f32 / top) * 7.0).ceil() as usize;
                ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][level.clamp(1, 8) - 1]
            }
        })
        .collect()
}

/// Big digits, three rows high.
const DIGITS: [[&str; 3]; 10] = [
    ["█▀█", "█ █", "▀▀▀"],
    ["▀█ ", " █ ", "▀▀▀"],
    ["▀▀█", "█▀▀", "▀▀▀"],
    ["▀▀█", " ▀█", "▀▀▀"],
    ["█ █", "▀▀█", "  ▀"],
    ["█▀▀", "▀▀█", "▀▀▀"],
    ["█▀▀", "█▀█", "▀▀▀"],
    ["▀▀█", "  █", "  ▀"],
    ["█▀█", "█▀█", "▀▀▀"],
    ["█▀█", "▀▀█", "▀▀▀"],
];

/// The three rows of `text` in big digits. Characters other than digits,
/// `-` and `.` are left out.
pub(super) fn big(text: &str) -> [String; 3] {
    let mut rows = [String::new(), String::new(), String::new()];
    for (i, ch) in text.chars().enumerate() {
        let glyph: [&str; 3] = match ch {
            '0'..='9' => DIGITS[ch as usize - '0' as usize],
            '-' => ["   ", "▀▀▀", "   "],
            '.' => [" ", " ", "▀"],
            _ => continue,
        };
        for (row, part) in rows.iter_mut().zip(glyph) {
            if i > 0 {
                row.push(' ');
            }
            row.push_str(part);
        }
    }
    rows
}

/// How wide `big(text)` is.
pub(super) fn big_width(text: &str) -> usize {
    big(text)[0].chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    fn second(at: i64, lines: u32) -> Second {
        Second {
            at,
            lines,
            alive: true,
            ..Second::default()
        }
    }

    fn draw(seconds: &[Second], pen: Pen, rows: u16) -> Vec<String> {
        let pulse = Pulse::new(seconds);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 30, rows));
        sweep(
            &mut buffer,
            0,
            0,
            30,
            rows,
            &pulse,
            1059 * 1000 + 600,
            true,
            Color::Green,
            Color::Black,
            pen,
        );
        (0..rows)
            .map(|y| {
                (0..30)
                    .map(|x| {
                        buffer
                            .cell((x, y))
                            .map(|c| c.symbol().to_string())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_silent_job_draws_a_flat_line() {
        let seconds: Vec<Second> = (0..60).map(|i| second(1000 + i, 0)).collect();
        for pen in [Pen::Line, Pen::Blocks, Pen::Dots] {
            let rows = draw(&seconds, pen, 4);
            let drawn: Vec<&String> = rows
                .iter()
                .filter(|r| r.trim().chars().any(|c| c != ' '))
                .collect();
            assert_eq!(drawn.len(), 1, "{pen:?}: {rows:#?}");
        }
        let rows = draw(&seconds, Pen::Line, 4);
        assert!(rows.iter().any(|r| r.contains("──────")), "{rows:#?}");
    }

    #[test]
    fn printing_draws_beats_that_rise_above_the_line() {
        let seconds: Vec<Second> = (0..60)
            .map(|i| second(1000 + i, if i % 5 == 0 { 20 } else { 0 }))
            .collect();
        for pen in [Pen::Line, Pen::Blocks, Pen::Dots] {
            let rows = draw(&seconds, pen, 4);
            assert!(
                rows[0].chars().any(|c| c != ' '),
                "{pen:?}: the top row has the peaks: {rows:#?}"
            );
        }
        let rows = draw(&seconds, Pen::Line, 4);
        assert!(rows[0].contains('╭') && rows[0].contains('╮'), "{rows:#?}");
    }

    #[test]
    fn one_row_is_drawn_as_bars() {
        let seconds: Vec<Second> = (0..60)
            .map(|i| second(1000 + i, if i % 5 == 0 { 20 } else { 0 }))
            .collect();
        let rows = draw(&seconds, Pen::Line, 1);
        assert!(
            rows[0].contains('▁') && rows[0].chars().any(|c| "▅▆▇█".contains(c)),
            "{rows:#?}"
        );
    }

    #[test]
    fn big_digits_line_up() {
        let rows = big("120");
        assert_eq!(rows[0].chars().count(), 11);
        assert!(rows.iter().all(|r| r.chars().count() == 11));
        assert_eq!(big_width("7"), 3);
    }

    #[test]
    fn ticks_mark_trouble_and_unknown_seconds() {
        let mut seconds: Vec<Second> = (0..10).map(|i| second(100 + i, 1)).collect();
        seconds[9].timeouts = 1;
        let ticks = ticks(&seconds, 109, 12);
        assert_eq!(ticks[0], Tick::Unknown);
        assert_eq!(ticks[2], Tick::Lines(1));
        assert_eq!(ticks[11], Tick::Trouble);
        assert_eq!(eighths(1), 3);
        assert_eq!(eighths(32), 8);
        assert_eq!(eighths(5000), 8);
    }
}
