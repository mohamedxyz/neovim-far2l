//! The review screen: the changed files, and beside them the lines of one.

use crate::{draw, keybar, panel, strings, theme};
use nfar_core::text;
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
};

/// Below this width, the file's lines take the whole screen while they are read.
const WIDE: u16 = 110;
/// Columns of a line number, and of the gap and sign after it.
const NUMBER: usize = 5;
const SIGN: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewRow {
    /// One letter for what has happened to the file.
    pub mark: &'static str,
    /// Safe to show, like all text here.
    pub name: String,
    /// Such as `+12 -3`.
    pub counts: String,
    pub reviewed: bool,
    /// Somebody has written something about it.
    pub noted: bool,
    pub warning: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineLook {
    #[default]
    Same,
    Added,
    Removed,
    /// Where the lines after it are from.
    Hunk,
    /// The user's own words.
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewLine {
    pub look: LineLook,
    pub number: Option<u32>,
    pub text: String,
}

/// What is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewSpot {
    File(usize),
    Line(usize),
    /// In the list, or else in the lines, but on nothing.
    Empty {
        list: bool,
    },
}

#[derive(Debug, Clone, Default)]
pub struct ReviewScreen {
    /// On the list's borders: what is compared, and how far the user is.
    pub title: String,
    pub totals: String,
    pub rows: Vec<ReviewRow>,
    /// The file whose lines these are.
    pub name: String,
    pub lines: Vec<ReviewLine>,
    /// The file and the line under the cursor.
    pub row: usize,
    pub line: usize,
    /// The keys go to the lines, not to the list.
    pub reading: bool,
    /// Columns that the lines are moved to the left.
    pub shift: usize,
    /// The first row and line in view; drawing sees to them.
    pub top: usize,
    pub line_top: usize,
}

impl ReviewScreen {
    /// The two boxes. The list is empty while it is out of the way.
    fn boxes(&self, area: Rect) -> (Rect, Rect) {
        let height = area.height.saturating_sub(1);
        let list = match area.width {
            width if self.reading && width < WIDE => 0,
            width => (width * 2 / 5).clamp(30, 50).min(width),
        };
        let left = Rect { width: list, height, ..area };
        (left, Rect { x: area.x + list, width: area.width - list, height, ..area })
    }

    /// How many lines fit.
    pub fn page(&self, area: Rect) -> usize {
        usize::from(area.height.saturating_sub(3)).max(1)
    }

    /// Up or down, in the list or in the lines.
    pub fn step(&mut self, delta: isize) {
        let (at, len) = match self.reading {
            true => (&mut self.line, self.lines.len()),
            false => (&mut self.row, self.rows.len()),
        };
        *at = at.saturating_add_signed(delta).min(len.saturating_sub(1));
    }

    /// To the next hunk, or back to the last one. False if there is none.
    pub fn step_hunk(&mut self, forward: bool) -> bool {
        let is_hunk = |i: &usize| self.lines[*i].look == LineLook::Hunk;
        let found = if forward {
            (self.line + 1..self.lines.len()).find(is_hunk)
        } else {
            (0..self.line.min(self.lines.len())).rev().find(is_hunk)
        };
        self.line = found.unwrap_or(self.line);
        found.is_some()
    }

    pub fn shift(&mut self, delta: isize) {
        let longest = self.lines.iter().map(|l| text::width(&l.text)).max().unwrap_or(0);
        self.shift = self.shift.saturating_add_signed(delta).min(longest.saturating_sub(1));
    }

    /// From the top again, for the lines of another file.
    pub fn rewind(&mut self) {
        (self.line, self.line_top, self.shift) = (0, 0, 0);
    }

    pub fn hit(&self, area: Rect, x: u16, y: u16) -> Option<ReviewSpot> {
        let (list, lines) = self.boxes(area);
        let at = Position { x, y };
        let index = |rect: Rect, top: usize, len: usize| {
            let inside = y > rect.y && y + 1 < rect.bottom();
            Some(top + usize::from(y.wrapping_sub(rect.y + 1))).filter(|i| inside && *i < len)
        };
        let spot = if list.contains(at) {
            index(list, self.top, self.rows.len()).map(ReviewSpot::File)
        } else if lines.contains(at) {
            index(lines, self.line_top, self.lines.len()).map(ReviewSpot::Line)
        } else {
            return None;
        };
        Some(spot.unwrap_or(ReviewSpot::Empty { list: list.contains(at) }))
    }

    /// `area` is the whole screen, `corner` what goes to its top right.
    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, corner: &str) {
        draw::clear(buf, area, theme::PANEL);
        if area.width < 4 || area.height < 4 {
            return;
        }
        let page = self.page(area);
        // The numbers of rows may have changed since the last key.
        self.row = self.row.min(self.rows.len().saturating_sub(1));
        self.line = self.line.min(self.lines.len().saturating_sub(1));
        self.top = follow(self.top, self.row, self.rows.len(), page);
        self.line_top = follow(self.line_top, self.line, self.lines.len(), page);
        let (list, lines) = self.boxes(area);
        let corner = text::clip(corner, usize::from(area.width / 2));
        if !list.is_empty() {
            self.draw_list(list, buf, page);
        }
        if lines.width > 1 {
            self.draw_lines(lines, buf, page, text::width(corner));
        }
        let x = area.right() - text::width(corner) as u16;
        draw::put(buf, x, area.y, corner, text::width(corner), theme::CLOCK);
        let bar = Rect { y: area.bottom() - 1, height: 1, ..area };
        keybar::draw_labels(bar, buf, strings::KEYS_REVIEW);
    }

    fn draw_list(&self, area: Rect, buf: &mut Buffer, page: usize) {
        draw::frame(buf, area, theme::PANEL);
        panel::title(area, buf, &self.title, !self.reading, 0);
        let inner = usize::from(area.width - 2);
        let totals = format!(" {} ", text::clip(&self.totals, inner.saturating_sub(2)));
        draw::centered(buf, area.x + 1, area.bottom() - 1, inner, &totals, theme::PANEL);
        for (y, (i, row)) in
            (area.y + 1..).zip(self.rows.iter().enumerate().skip(self.top).take(page))
        {
            let cursor = i == self.row;
            let on = |style: Style| match theme::PANEL_CURSOR.bg.filter(|_| cursor) {
                Some(bar) => style.bg(bar),
                None => style,
            };
            let base = match row {
                _ if cursor && !row.noted => theme::PANEL_CURSOR,
                ReviewRow { noted: true, .. } => on(theme::PANEL_SELECTED),
                ReviewRow { reviewed: true, .. } => theme::PANEL_HIDDEN,
                _ => theme::PANEL,
            };
            draw::run(buf, area.x + 1, y, " ", inner, base);
            if row.reviewed {
                draw::put(buf, area.x + 1, y, "√", 1, base);
            }
            let mark = if row.warning { theme::MARK_CONFLICT } else { on(theme::MARK_MODIFIED) };
            draw::put(buf, area.x + 2, y, row.mark, 1, if cursor { base } else { mark });
            let counts = text::width(&row.counts);
            let room = inner.saturating_sub(4 + counts);
            let name = draw::shorten_start(&row.name, room);
            draw::put(buf, area.x + 4, y, &name, room, base);
            let x = area.x + 1 + inner.saturating_sub(counts) as u16;
            draw::put(buf, x, y, &row.counts, counts.min(inner), base);
        }
    }

    fn draw_lines(&self, area: Rect, buf: &mut Buffer, page: usize, reserve: usize) {
        draw::frame(buf, area, theme::PANEL);
        panel::title(area, buf, &self.name, self.reading, reserve);
        let inner = usize::from(area.width - 2);
        let shown = self.lines.iter().enumerate().skip(self.line_top).take(page);
        for (y, (i, line)) in (area.y + 1..).zip(shown) {
            let (sign, style) = match line.look {
                LineLook::Same => (" ", theme::PANEL),
                LineLook::Added => ("+", theme::LINE_ADDED),
                LineLook::Removed => ("-", theme::LINE_REMOVED),
                LineLook::Hunk => ("", theme::PANEL_COLUMN_TITLE),
                LineLook::Note => ("", theme::LINE_NOTE),
            };
            let cursor = self.reading && i == self.line;
            let style = if cursor { theme::PANEL_CURSOR } else { style };
            draw::run(buf, area.x + 1, y, " ", inner, style);
            if line.look == LineLook::Hunk {
                draw::run(buf, area.x + 1, y, "─", inner, style);
            }
            if let Some(number) = line.number {
                let number = format!("{number:>NUMBER$}");
                draw::put(buf, area.x + 1, y, &number, inner, style);
            }
            // Headers and notes stay in view while the text moves.
            let text = match line.look {
                LineLook::Hunk => format!(" {} ", line.text),
                _ => skip(&line.text, self.shift).to_owned(),
            };
            let start = NUMBER + SIGN;
            draw::put(
                buf,
                area.x + 1 + NUMBER as u16,
                y,
                sign,
                inner.saturating_sub(NUMBER),
                style,
            );
            let (x, room) = (area.x + 1 + start as u16, inner.saturating_sub(start));
            if !text.trim().is_empty() {
                draw::put(buf, x, y, &text, room, style);
            }
        }
        if self.lines.len() > page {
            let last = (self.line_top + page).min(self.lines.len());
            let place = strings::preview_lines(self.line_top + 1, last, self.lines.len(), false);
            let place = format!(" {place} ");
            draw::centered(buf, area.x + 1, area.bottom() - 1, inner, &place, theme::PANEL);
        }
    }
}

/// `s` without its first `columns` columns.
fn skip(s: &str, columns: usize) -> &str {
    let head = text::clip(s, columns);
    &s[head.len()..]
}

/// The first row to show so that `at` is in view.
fn follow(top: usize, at: usize, len: usize, page: usize) -> usize {
    top.min(at).max((at + 1).saturating_sub(page)).min(len.saturating_sub(page))
}
