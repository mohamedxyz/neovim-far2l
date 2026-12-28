//! The quick view: a panel that shows a file instead of a folder.

use crate::{draw, panel, strings, theme};
use nfar_core::{Preview, text};
use ratatui::{buffer::Buffer, layout::Rect};

/// Rows for the file, and whether the divider and info row fit under them.
fn rows(area: Rect) -> (usize, bool) {
    let inner = usize::from(area.height.saturating_sub(2));
    let footer = inner >= 3;
    (inner - if footer { 2 } else { 0 }, footer)
}

/// How far `scroll` can go so that the last line is still at the bottom.
pub fn max_scroll(area: Rect, preview: &Preview) -> usize {
    preview.lines.len().saturating_sub(rows(area).0)
}

/// `area` is a whole panel's. Lines that are too long are cut, not wrapped.
pub fn draw(area: Rect, buf: &mut Buffer, preview: &Preview, scroll: usize) {
    draw_reserving(area, buf, preview, scroll, 0);
}

/// `reserve` columns at the right of the top border belong to someone else.
pub(crate) fn draw_reserving(
    area: Rect,
    buf: &mut Buffer,
    preview: &Preview,
    scroll: usize,
    reserve: usize,
) {
    draw::clear(buf, area, theme::PANEL);
    if area.width < 2 || area.height < 2 {
        return;
    }
    draw::frame(buf, area, theme::PANEL);
    panel::title(area, buf, &preview.title, false, reserve);
    let (rows, footer) = rows(area);
    let width = usize::from(area.width - 2);
    let first = scroll.min(max_scroll(area, preview));
    let shown = preview.lines.iter().skip(first).take(rows);
    for (y, line) in (area.y + 1..).zip(shown) {
        draw::put(buf, area.x + 1, y, line, width, theme::PANEL);
    }
    if footer {
        draw::divider(buf, area, area.bottom() - 3, theme::PANEL);
        info(area, buf, preview, first, rows);
    }
}

/// The facts at the left, and at the right where in the file this is.
fn info(area: Rect, buf: &mut Buffer, preview: &Preview, first: usize, rows: usize) {
    let width = usize::from(area.width - 2);
    let y = area.bottom() - 2;
    let total = preview.lines.len();
    let mut place = String::new();
    if total > rows || preview.cut {
        let last = total.min(first + rows);
        place = strings::preview_lines((first + 1).min(last), last, total, preview.cut);
    }
    let taken = text::width(&place);
    // The position gives way to the facts on a very narrow panel.
    let room = if taken > 0 && taken + 8 <= width {
        draw::put(buf, area.x + 1 + (width - taken) as u16, y, &place, taken, theme::PANEL);
        width - taken - 1
    } else {
        width
    };
    draw::put(buf, area.x + 1, y, &draw::shorten(&preview.info, room), room, theme::PANEL);
}
