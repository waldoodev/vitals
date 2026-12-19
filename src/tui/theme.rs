//! Colours for both looks, the ASCII border, and what each state looks like.

use crate::monitor::State;
use ratatui::style::Color;
use ratatui::symbols::border;

// The classic look: the colours of Undone.
pub(super) const BG: Color = Color::Rgb(14, 16, 22);
pub(super) const PANEL: Color = Color::Rgb(22, 25, 33);
pub(super) const LINE: Color = Color::Rgb(70, 78, 98);
pub(super) const TEXT: Color = Color::Rgb(226, 230, 238);
pub(super) const DIM: Color = Color::Rgb(128, 138, 160);
pub(super) const CYAN: Color = Color::Rgb(94, 220, 255);
pub(super) const BLUE: Color = Color::Rgb(122, 162, 255);
pub(super) const PURPLE: Color = Color::Rgb(190, 140, 255);
pub(super) const GREEN: Color = Color::Rgb(95, 211, 141);
pub(super) const RED: Color = Color::Rgb(255, 107, 107);
pub(super) const YELLOW: Color = Color::Rgb(255, 209, 102);
pub(super) const ORANGE: Color = Color::Rgb(255, 170, 90);
pub(super) const SELECT: Color = Color::Rgb(40, 48, 74);
pub(super) const HOVER: Color = Color::Rgb(32, 37, 54);
pub(super) const BUTTON: Color = Color::Rgb(40, 46, 66);

/// The monitor look: phosphor on black, like a bedside monitor.
pub(super) mod ward {
    use ratatui::style::Color;
    pub const BG: Color = Color::Rgb(4, 7, 6);
    pub const BAY: Color = Color::Rgb(8, 12, 11);
    pub const BAY_SELECTED: Color = Color::Rgb(13, 22, 20);
    pub const GRID: Color = Color::Rgb(22, 33, 30);
    pub const FRAME: Color = Color::Rgb(40, 58, 53);
    pub const FRAME_LIT: Color = Color::Rgb(90, 140, 125);
    pub const TEXT: Color = Color::Rgb(228, 238, 234);
    /// Second-level text: still easy to read.
    pub const SOFT: Color = Color::Rgb(176, 194, 188);
    /// Labels and small print.
    pub const DIM: Color = Color::Rgb(128, 150, 143);
    pub const FAINT: Color = Color::Rgb(92, 112, 106);
    pub const GREEN: Color = Color::Rgb(70, 255, 150);
    pub const GREEN_DIM: Color = Color::Rgb(30, 120, 72);
    pub const CYAN: Color = Color::Rgb(70, 215, 255);
    pub const YELLOW: Color = Color::Rgb(255, 222, 70);
    pub const ORANGE: Color = Color::Rgb(255, 150, 45);
    pub const RED: Color = Color::Rgb(255, 64, 72);
    pub const RED_DARK: Color = Color::Rgb(90, 12, 18);
    pub const PURPLE: Color = Color::Rgb(200, 125, 255);
    pub const WHITE: Color = Color::Rgb(240, 255, 250);
}

pub(super) const ASCII: border::Set = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

/// A state's colour in the classic look.
pub(super) fn classic_color(state: State) -> Color {
    match state {
        State::New => DIM,
        State::Live => GREEN,
        State::Busy => CYAN,
        State::Wait => BLUE,
        State::Quiet => YELLOW,
        State::Timeouts => ORANGE,
        State::Errors => RED,
        State::Over => YELLOW,
        State::Stuck => RED,
        State::Ghost => PURPLE,
        State::Done => GREEN,
        State::Stopped => DIM,
        State::Ended => DIM,
        State::Died => RED,
        State::Asking => YELLOW,
        State::Left => PURPLE,
        State::Flawed => ORANGE,
        State::Serving => BLUE,
    }
}

/// A state's colour in the monitor look.
pub(super) fn ward_color(state: State) -> Color {
    match state {
        State::New => ward::DIM,
        State::Live => ward::GREEN,
        State::Busy => ward::CYAN,
        State::Wait => ward::YELLOW,
        State::Quiet => ward::YELLOW,
        State::Timeouts => ward::ORANGE,
        State::Errors => ward::RED,
        State::Over => ward::YELLOW,
        State::Stuck => ward::RED,
        State::Ghost => ward::PURPLE,
        State::Done => ward::GREEN_DIM,
        State::Stopped => ward::DIM,
        State::Ended => ward::DIM,
        State::Died => ward::RED,
        State::Asking => ward::YELLOW,
        State::Left => ward::PURPLE,
        State::Flawed => ward::ORANGE,
        State::Serving => ward::CYAN,
    }
}

/// What the monitor look calls a state, the way a bedside monitor would.
pub(super) fn ward_word(state: State) -> &'static str {
    match state {
        State::New => "CONNECTING",
        State::Live => "LIVE",
        State::Busy => "WORKING",
        State::Wait => "WAITING",
        State::Quiet => "QUIET",
        State::Timeouts => "TIMEOUTS",
        State::Errors => "ERRORS",
        State::Over => "OVER TIME",
        State::Stuck => "FLATLINE",
        State::Ghost => "NO SIGNAL",
        State::Done => "DONE",
        State::Stopped => "STOPPED",
        State::Ended => "ENDED",
        State::Died => "FAILED",
        State::Asking => "ASKING",
        State::Left => "LEFT BEHIND",
        State::Flawed => "CHECK IT",
        State::Serving => "SERVING",
    }
}

/// States that sound the alarm.
pub(super) fn alarming(state: State) -> bool {
    state.alarming()
}
