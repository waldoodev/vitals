//! Small drawing helpers on a frame's buffer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

pub(super) fn fill(buf: &mut Buffer, area: Rect, bg: Color) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_bg(bg);
            }
        }
    }
}

/// Like `put`, but a text too long for the room ends in `…`, so a cut
/// sentence shows it was cut.
pub(super) fn put_text(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    text: &str,
    style: Style,
) -> u16 {
    put_cut(buf, x, y, right, text, style, "…")
}

/// `put_text` with its own end mark (`...` for the plain-ASCII look).
pub(super) fn put_cut(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    text: &str,
    style: Style,
    mark: &str,
) -> u16 {
    use unicode_width::UnicodeWidthStr;
    let room = right.saturating_sub(x) as usize;
    if room == 0 || text.width() <= room {
        return put(buf, x, y, right, text, style);
    }
    let mut cut = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + w + mark.width() > room {
            break;
        }
        cut.push(ch);
        width += w;
    }
    let cut = cut.trim_end().to_string() + mark;
    put(buf, x, y, right, &cut, style)
}

/// Writes `text` from `x`, at most up to `right` (not included). Returns
/// where it ended.
pub(super) fn put(buf: &mut Buffer, x: u16, y: u16, right: u16, text: &str, style: Style) -> u16 {
    if x >= right || y >= buf.area.bottom() {
        return x;
    }
    let (end, _) = buf.set_stringn(x, y, text, (right - x) as usize, style);
    end
}

/// Text cut into lines of at most `width` characters, at spaces when it can.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let word_len = word.chars().count();
            let line_len = line.chars().count();
            if line_len > 0 && line_len + 1 + word_len > width {
                lines.push(std::mem::take(&mut line));
            }
            if word_len > width {
                // A word longer than the line: cut it.
                let mut rest: Vec<char> = word.chars().collect();
                while rest.len() > width {
                    let head: String = rest.drain(..width).collect();
                    if !line.is_empty() {
                        lines.push(std::mem::take(&mut line));
                    }
                    lines.push(head);
                }
                line = rest.into_iter().collect();
                continue;
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// Right-aligned: where text of this width starts so it ends at `right`.
pub(super) fn right_of(right: u16, text: &str) -> u16 {
    right.saturating_sub(text.chars().count() as u16)
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_text_is_wrapped_at_spaces() {
        let lines = super::wrap("no output, no processor, no disk for 13h 02m", 20);
        assert!(lines.iter().all(|l| l.chars().count() <= 20), "{lines:?}");
        assert_eq!(
            lines.join(" "),
            "no output, no processor, no disk for 13h 02m"
        );
    }
}
