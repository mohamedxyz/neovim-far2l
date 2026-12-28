//! Cell-level helpers shared by all widgets.

use crate::theme;
use nfar_core::text;
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use unicode_segmentation::UnicodeSegmentation;

/// Write `s` from (x, y), at most `max` columns, clipped to the buffer.
/// Returns the columns used.
pub fn put(buf: &mut Buffer, x: u16, y: u16, s: &str, max: usize, style: Style) -> usize {
    let area = buf.area;
    if y < area.y || y >= area.bottom() || x < area.x || x >= area.right() {
        return 0;
    }
    let max = max.min(usize::from(area.right() - x));
    let mut used = 0;
    for g in s.graphemes(true) {
        let g = if g.chars().any(char::is_control) { "?" } else { g };
        let w = text::width(g);
        if used + w > max {
            break;
        }
        if w == 0 {
            continue;
        }
        let cx = x + used as u16;
        buf[(cx, y)].set_symbol(g).set_style(style);
        for i in 1..w as u16 {
            buf[(cx + i, y)].set_symbol(" ").set_style(style);
        }
        used += w;
    }
    used
}

/// `s` repeated over `count` cells.
pub fn run(buf: &mut Buffer, x: u16, y: u16, s: &str, count: usize, style: Style) {
    for i in 0..count.min(usize::from(u16::MAX)) {
        put(buf, x.saturating_add(i as u16), y, s, 1, style);
    }
}

/// A wide character starting just left of `x` would swallow the cell at `x`
/// on a real terminal, so drop it before drawing on top.
pub fn split_wide(buf: &mut Buffer, x: u16, y: u16) {
    if x > buf.area.x && x < buf.area.right() && y >= buf.area.y && y < buf.area.bottom() {
        let cell = &mut buf[(x - 1, y)];
        if text::width(cell.symbol()) > 1 {
            cell.set_symbol(" ");
        }
    }
}

/// Blank a rectangle in one style.
pub fn clear(buf: &mut Buffer, rect: Rect, style: Style) {
    let rect = rect.intersection(buf.area);
    for y in rect.top()..rect.bottom() {
        split_wide(buf, rect.x, y);
        for x in rect.left()..rect.right() {
            buf[(x, y)].reset();
            buf[(x, y)].set_style(style);
        }
    }
}

/// Far's shadow: two columns to the right of `rect` and one row below it.
pub fn shadow(buf: &mut Buffer, rect: Rect) {
    let right = Rect::new(rect.right(), rect.y.saturating_add(1), 2, rect.height);
    let below = Rect::new(rect.x.saturating_add(2), rect.bottom(), rect.width.saturating_sub(2), 1);
    for part in [right, below] {
        let part = part.intersection(buf.area);
        for y in part.top()..part.bottom() {
            for x in part.left()..part.right() {
                buf[(x, y)].set_style(theme::SHADOW);
            }
        }
    }
}

/// A double-line box. Tiny rectangles are left alone.
pub fn frame(buf: &mut Buffer, rect: Rect, style: Style) {
    if rect.width < 2 || rect.height < 2 {
        return;
    }
    let (l, r, t, b) = (rect.x, rect.right() - 1, rect.y, rect.bottom() - 1);
    let inner = usize::from(rect.width - 2);
    for (y, left, right) in [(t, "╔", "╗"), (b, "╚", "╝")] {
        put(buf, l, y, left, 1, style);
        run(buf, l + 1, y, "═", inner, style);
        put(buf, r, y, right, 1, style);
    }
    for y in t + 1..b {
        put(buf, l, y, "║", 1, style);
        put(buf, r, y, "║", 1, style);
    }
}

/// A title in the middle of a box's top border.
pub fn title(buf: &mut Buffer, rect: Rect, title: &str, style: Style) {
    let inner = usize::from(rect.width.saturating_sub(2));
    if inner > 2 && !title.is_empty() {
        let title = format!(" {} ", shorten(title, inner - 2));
        centered(buf, rect.x + 1, rect.y, inner, &title, style);
    }
}

/// A single-line rule joined to the double box on both sides.
pub fn divider(buf: &mut Buffer, rect: Rect, y: u16, style: Style) {
    if rect.width < 2 {
        return;
    }
    put(buf, rect.x, y, "╟", 1, style);
    run(buf, rect.x + 1, y, "─", usize::from(rect.width - 2), style);
    put(buf, rect.right() - 1, y, "╢", 1, style);
}

/// Text centred within `width` columns starting at `x`.
pub fn centered(buf: &mut Buffer, x: u16, y: u16, width: usize, s: &str, style: Style) {
    let s = text::clip(s, width);
    let pad = (width - text::width(s)) / 2;
    put(buf, x.saturating_add(pad as u16), y, s, width - pad, style);
}

/// Shorten from the middle with `...` to at most `max` columns.
pub fn shorten(s: &str, max: usize) -> String {
    if text::width(s) <= max {
        return s.to_owned();
    }
    if max <= 3 {
        return "...".chars().take(max).collect();
    }
    let keep = max - 3;
    let head = text::clip(s, keep / 2);
    format!("{head}...{}", tail(s, keep - text::width(head)))
}

/// The longest ending of `s` that fits in `max` columns.
pub fn tail(s: &str, max: usize) -> &str {
    let mut room = max;
    let mut start = s.len();
    for (i, g) in s.grapheme_indices(true).rev() {
        let w = text::width(g);
        if w > room {
            break;
        }
        room -= w;
        start = i;
    }
    &s[start..]
}

/// Shorten from the start with `…`, as Far does with paths. The name of another
/// machine stays: nobody should forget where they are.
pub fn shorten_start(s: &str, max: usize) -> String {
    if text::width(s) <= max {
        s.to_owned()
    } else if max == 0 {
        String::new()
    } else {
        if let Some((machine, path)) = s.strip_prefix("ssh://").and_then(|s| s.split_once('/')) {
            let machine = tail(machine, max * 2 / 3);
            let room = max.saturating_sub(text::width(machine) + 2);
            if room > 0 {
                return format!("{machine}:…{}", tail(path, room));
            }
        }
        format!("…{}", tail(s, max - 1))
    }
}

/// Split a `&`-marked label into the shown text and the hotkey's byte offset.
pub fn mnemonic(label: &str) -> (String, Option<usize>) {
    match label.split_once('&') {
        Some((a, b)) if !b.is_empty() => (format!("{a}{b}"), Some(a.len())),
        _ => (label.to_owned(), None),
    }
}

pub fn hotkey_of(label: &str) -> Option<char> {
    let (shown, at) = mnemonic(label);
    at.and_then(|i| shown[i..].chars().next())
}

pub fn same_letter(a: char, b: char) -> bool {
    a.to_lowercase().eq(b.to_lowercase())
}

/// Put a label with its hotkey letter picked out. Returns the columns used.
pub fn label(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    marked: &str,
    max: usize,
    style: Style,
    hot: Style,
) -> usize {
    let (shown, at) = mnemonic(marked);
    let used = put(buf, x, y, &shown, max, style);
    if let Some(i) = at {
        let col = text::width(&shown[..i]);
        if col < used {
            let g = shown[i..].graphemes(true).next().unwrap_or_default();
            put(buf, x + col as u16, y, g, used - col, hot);
        }
    }
    used
}

/// `1234567` as `1 234 567`.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortening() {
        assert_eq!(shorten("/home/me/projects", 11), "/hom...ects");
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("abcdef", 2), "..");
        assert!(text::width(&shorten("日本語日本語日本語", 10)) <= 10);
        assert_eq!(shorten_start("/home/me/projects", 9), "…projects");
        assert_eq!(shorten_start("abc", 3), "abc");
        assert_eq!(shorten_start("日本語", 4), "…語");
        assert_eq!(shorten_start("ssh://me@box/home/me/projects", 18), "me@box:…e/projects");
        assert_eq!(shorten_start("ssh://me@a.very.long.name/home", 12), "ong.name:…me");
    }

    #[test]
    fn digit_groups() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(290938), "290 938");
        assert_eq!(grouped(1_000_000), "1 000 000");
    }
}
