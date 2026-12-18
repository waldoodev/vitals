//! For terminals that cannot show 24-bit colours.
//!
//! The window is drawn in 24-bit colours. Most terminals show them, but not
//! all: Terminal on macOS before version 26, the Linux console and some
//! terminals reached over SSH read those codes wrongly, and the screen
//! turns into random colours. For those, every colour of a finished frame
//! is swapped for the nearest one the terminal does have.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

/// How many colours a terminal can show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    /// 24-bit: what the window is drawn in.
    True,
    /// The 256 colours nearly every terminal has.
    Ansi256,
    /// The 16 named colours, for the Linux console and very old terminals.
    Ansi16,
}

impl Depth {
    /// What this terminal can show, going by what it says about itself.
    pub fn detect() -> Depth {
        Depth::from_env(cfg!(windows), |name| std::env::var(name).ok())
    }

    /// The depth a person asked for with `VITALS_COLORS`, if they did.
    pub fn forced() -> Option<Depth> {
        Depth::asked_for(&|name| std::env::var(name).ok())
    }

    fn asked_for(var: &impl Fn(&str) -> Option<String>) -> Option<Depth> {
        match var("VITALS_COLORS")?.trim().to_ascii_lowercase().as_str() {
            "truecolor" | "24bit" | "full" => Some(Depth::True),
            "256" => Some(Depth::Ansi256),
            "16" => Some(Depth::Ansi16),
            _ => None,
        }
    }

    fn from_env(windows: bool, var: impl Fn(&str) -> Option<String>) -> Depth {
        if let Some(depth) = Depth::asked_for(&var) {
            return depth;
        }
        let lower = |name: &str| var(name).unwrap_or_default().to_ascii_lowercase();
        let colorterm = lower("COLORTERM");
        if colorterm.contains("truecolor") || colorterm.contains("24bit") {
            return Depth::True;
        }
        // Every console of Windows 10 and later shows 24-bit colours, and
        // none of them says so.
        if windows {
            return Depth::True;
        }
        let term = lower("TERM");
        let program = lower("TERM_PROGRAM");
        // Terminals known for 24-bit colours that do not always set COLORTERM
        // (it is lost over SSH, for one).
        const FULL: [&str; 8] = [
            "direct",
            "truecolor",
            "kitty",
            "alacritty",
            "wezterm",
            "ghostty",
            "foot",
            "contour",
        ];
        const FULL_PROGRAMS: [&str; 5] = ["iterm.app", "vscode", "wezterm", "ghostty", "hyper"];
        if FULL.iter().any(|name| term.contains(name)) || FULL_PROGRAMS.contains(&program.as_str())
        {
            return Depth::True;
        }
        let plain = term.is_empty()
            || term == "linux"
            || term == "dumb"
            || term == "ansi"
            || term.starts_with("vt")
            || term.starts_with("cons");
        if plain && !term.contains("256") {
            Depth::Ansi16
        } else {
            Depth::Ansi256
        }
    }
}

/// Swaps the colours of a drawn frame for ones the terminal has.
pub fn fit(buffer: &mut Buffer, depth: Depth) {
    if depth == Depth::True {
        return;
    }
    for cell in &mut buffer.content {
        match depth {
            Depth::Ansi256 => {
                cell.fg = to_256(cell.fg);
                cell.bg = to_256(cell.bg);
            }
            _ => (cell.fg, cell.bg) = to_16(cell.fg, cell.bg),
        }
    }
}

type Rgb = (u8, u8, u8);

fn distance(a: Rgb, b: Rgb) -> u32 {
    let square = |x: u8, y: u8| (i32::from(x) - i32::from(y)).pow(2) as u32;
    square(a.0, b.0) + square(a.1, b.1) + square(a.2, b.2)
}

/// The six levels of each channel in the 256-colour cube.
const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// The colour number `index` stands for in a 256-colour terminal (the
/// first 16 differ from terminal to terminal; these are xterm's).
pub(super) fn rgb_of(index: u8) -> Rgb {
    match index {
        0..=15 => NAMED[index as usize].1,
        16..=231 => {
            let n = index - 16;
            (
                CUBE[(n / 36) as usize],
                CUBE[(n / 6 % 6) as usize],
                CUBE[(n % 6) as usize],
            )
        }
        _ => {
            let gray = 8 + 10 * (index - 232);
            (gray, gray, gray)
        }
    }
}

/// The nearest of the 240 fixed colours: the cube or the ramp of greys.
/// The dark panel colours are almost grey, and only the ramp tells them
/// apart.
fn to_256(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    let level = |value: u8| {
        (0..6u8)
            .min_by_key(|&i| (i32::from(CUBE[i as usize]) - i32::from(value)).abs())
            .unwrap_or(0)
    };
    let (ri, gi, bi) = (level(r), level(g), level(b));
    let in_cube = 16 + 36 * ri + 6 * gi + bi;
    let average = (u32::from(r) + u32::from(g) + u32::from(b)) / 3;
    let step = ((average.saturating_sub(8) + 5) / 10).min(23) as u8;
    let in_ramp = 232 + step;
    let here = (r, g, b);
    if distance(here, rgb_of(in_ramp)) < distance(here, rgb_of(in_cube)) {
        Color::Indexed(in_ramp)
    } else {
        Color::Indexed(in_cube)
    }
}

/// The 16 named colours, in the order terminals number them.
const NAMED: [(Color, Rgb); 16] = [
    (Color::Black, (0, 0, 0)),
    (Color::Red, (205, 0, 0)),
    (Color::Green, (0, 205, 0)),
    (Color::Yellow, (205, 205, 0)),
    (Color::Blue, (0, 0, 238)),
    (Color::Magenta, (205, 0, 205)),
    (Color::Cyan, (0, 205, 205)),
    (Color::Gray, (229, 229, 229)),
    (Color::DarkGray, (127, 127, 127)),
    (Color::LightRed, (255, 0, 0)),
    (Color::LightGreen, (0, 255, 0)),
    (Color::LightYellow, (255, 255, 0)),
    (Color::LightBlue, (92, 92, 255)),
    (Color::LightMagenta, (255, 0, 255)),
    (Color::LightCyan, (0, 255, 255)),
    (Color::White, (255, 255, 255)),
];

/// The named colour that keeps what a colour means: its hue if it has one,
/// its brightness if it is a grey. The plain nearest colour would turn the
/// soft green of "added" and the soft red of "deleted" both into grey.
fn nearest_named((r, g, b): Rgb) -> Color {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let spread = i32::from(max - min);
    if spread < 50 {
        return match brightness((r, g, b)) {
            0..50 => Color::Black,
            50..150 => Color::DarkGray,
            150..235 => Color::Gray,
            _ => Color::White,
        };
    }
    // The hue, in degrees around the colour wheel.
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    let hue = if i32::from(max) == r {
        (60 * (g - b) / spread).rem_euclid(360)
    } else if i32::from(max) == g {
        120 + 60 * (b - r) / spread
    } else {
        240 + 60 * (r - g) / spread
    };
    let light = max > 180;
    let pick = |dark: Color, bright: Color| if light { bright } else { dark };
    match hue {
        15..75 => pick(Color::Yellow, Color::LightYellow),
        75..165 => pick(Color::Green, Color::LightGreen),
        165..200 => pick(Color::Cyan, Color::LightCyan),
        200..265 => pick(Color::Blue, Color::LightBlue),
        265..345 => pick(Color::Magenta, Color::LightMagenta),
        _ => pick(Color::Red, Color::LightRed),
    }
}

/// How bright a colour looks, 0 to 255.
fn brightness((r, g, b): Rgb) -> u32 {
    (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000
}

/// With 16 colours there is one dark background, so the lifted ones (the
/// selected row, a button, the row under the pointer) all become blue, and
/// text that would not show on blue is made lighter.
fn to_16(fg: Color, bg: Color) -> (Color, Color) {
    /// Below this a background is one of the dark base colours.
    const LIFTED: u32 = 36;
    /// Above this it is a colour in its own right (a badge, the logo).
    const BRIGHT: u32 = 90;
    let bg = match bg {
        Color::Rgb(r, g, b) => match brightness((r, g, b)) {
            0..LIFTED => Color::Black,
            LIFTED..BRIGHT => Color::Blue,
            _ => nearest_named((r, g, b)),
        },
        other => other,
    };
    let fg = match fg {
        Color::Rgb(r, g, b) if brightness((r, g, b)) < LIFTED => Color::Black,
        Color::Rgb(r, g, b) => nearest_named((r, g, b)),
        other => other,
    };
    let fg = match (fg, bg) {
        (Color::DarkGray, Color::Blue) => Color::Gray,
        (Color::Blue | Color::LightBlue, Color::Blue) => Color::White,
        (fg, _) => fg,
    };
    (fg, bg)
}

#[cfg(test)]
mod tests {
    use super::super::theme::{
        BG, BLUE, CYAN, DIM, GREEN, ORANGE, PANEL, PURPLE, RED, SELECT, TEXT, YELLOW,
    };
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn each_terminal_gets_the_colours_it_has() {
        let unix = |pairs: &[(&str, &str)]| Depth::from_env(false, env(pairs));
        // GNOME Terminal, Konsole, iTerm2, Terminal on macOS 26.
        assert_eq!(
            unix(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]),
            Depth::True
        );
        // Terminal on older macOS, and most terminals over SSH.
        assert_eq!(
            unix(&[
                ("TERM", "xterm-256color"),
                ("TERM_PROGRAM", "Apple_Terminal")
            ]),
            Depth::Ansi256
        );
        assert_eq!(unix(&[("TERM", "xterm-kitty")]), Depth::True);
        assert_eq!(unix(&[("TERM", "tmux-256color")]), Depth::Ansi256);
        assert_eq!(unix(&[("TERM", "xterm")]), Depth::Ansi256);
        // The Linux console.
        assert_eq!(unix(&[("TERM", "linux")]), Depth::Ansi16);
        assert_eq!(unix(&[]), Depth::Ansi16);
        // Windows says nothing, and shows everything.
        assert_eq!(Depth::from_env(true, env(&[])), Depth::True);
        // The person's own word comes first.
        assert_eq!(
            unix(&[("COLORTERM", "truecolor"), ("VITALS_COLORS", "16")]),
            Depth::Ansi16
        );
        assert_eq!(
            Depth::from_env(true, env(&[("VITALS_COLORS", "256")])),
            Depth::Ansi256
        );
    }

    #[test]
    fn full_colour_is_left_exactly_as_drawn() {
        use ratatui::layout::Rect;
        use ratatui::style::Style;
        let mut drawn = Buffer::empty(Rect::new(0, 0, 12, 2));
        drawn.set_string(0, 0, "undo", Style::new().fg(GREEN).bg(SELECT));
        drawn.set_string(0, 1, "redo", Style::new().fg(RED).bg(PANEL));
        let mut shown = drawn.clone();
        fit(&mut shown, Depth::True);
        assert_eq!(shown, drawn);
        // And with fewer colours only the colours change, never the text.
        fit(&mut shown, Depth::Ansi256);
        assert_ne!(shown, drawn);
        assert_eq!(shown.cell((0, 0)).map(|cell| cell.symbol()), Some("u"));
    }

    #[test]
    fn with_256_colours_the_dark_panels_still_differ() {
        let dark: Vec<Color> = [BG, PANEL, SELECT].into_iter().map(to_256).collect();
        assert_eq!(
            dark,
            [
                Color::Indexed(233),
                Color::Indexed(234),
                Color::Indexed(237)
            ]
        );
        // Text stays light, and dim text stays between the two.
        assert_eq!(to_256(TEXT), Color::Indexed(254));
        assert_eq!(to_256(DIM), Color::Indexed(103));
        // Pure colours land in the cube.
        assert_eq!(to_256(Color::Rgb(255, 0, 0)), Color::Indexed(196));
        // What is not 24-bit is left alone.
        assert_eq!(to_256(Color::Reset), Color::Reset);
    }

    #[test]
    fn with_16_colours_the_selected_row_can_still_be_read() {
        // Plain text on a panel.
        assert_eq!(to_16(TEXT, PANEL), (Color::Gray, Color::Black));
        // The selected row is lifted, and dim text on it is made lighter.
        assert_eq!(to_16(TEXT, SELECT), (Color::Gray, Color::Blue));
        assert_eq!(to_16(DIM, PANEL), (Color::DarkGray, Color::Black));
        assert_eq!(to_16(DIM, SELECT), (Color::Gray, Color::Blue));
        // A badge: dark text on a bright colour.
        assert_eq!(to_16(BG, CYAN), (Color::Black, Color::LightCyan));
        // Colours keep their meaning: added is green, deleted is red.
        let named: Vec<Color> = [GREEN, RED, YELLOW, ORANGE, BLUE, PURPLE]
            .into_iter()
            .map(|color| to_16(color, PANEL).0)
            .collect();
        assert_eq!(
            named,
            [
                Color::LightGreen,
                Color::LightRed,
                Color::LightYellow,
                Color::LightYellow,
                Color::LightBlue,
                Color::LightMagenta
            ]
        );
    }
}
