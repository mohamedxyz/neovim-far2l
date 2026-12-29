//! A list to pick from while typing.

use crate::{InputLine, draw, theme};
use crossterm::event::{MouseButton, MouseEventKind};
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, PickItem, text};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
};
use std::cell::Cell;
use std::ops::Range;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const MAX_WIDTH: u16 = 110;
/// Below these the window takes the whole screen instead of four fifths of it.
const MIN_SIZE: (u16, u16) = (60, 10);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Rows the wheel moves, as in the panels.
const WHEEL: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickResult {
    Open,
    /// The typed text changed; the caller brings new items.
    Typed(String),
    /// Enter or double click on an item, by index.
    Chosen(usize),
    /// Delete on an item, by index. Only with `with_delete`.
    Deleted(usize),
    /// Esc, or a click outside.
    Closed,
}

/// A big centred window: an input line on top, the items below, and a status
/// line in the bottom border. Items may number in the tens of thousands.
#[derive(Debug, Clone)]
pub struct Picker {
    title: String,
    hint: String,
    /// `None` when only browsing.
    line: Option<InputLine>,
    delete: bool,
    items: Vec<PickItem>,
    status: String,
    current: usize,
    /// The first item shown, kept between draws so that the list only scrolls
    /// when the cursor would leave it.
    top: Cell<usize>,
    /// Rows the list had when last drawn, for PgUp and PgDn.
    page: Cell<usize>,
    last_click: Option<(Instant, usize)>,
}

/// Where everything goes, shared by drawing and the mouse.
struct Layout {
    rect: Rect,
    input: Option<Rect>,
    divider: Option<u16>,
    /// The rows of the list, between the side borders.
    list: Rect,
    /// Blank columns on each side of the text.
    pad: u16,
}

/// The part of a long text that is shown, and where `…` marks a cut.
struct Cut {
    shown: Range<usize>,
    before: bool,
    after: bool,
}

/// Keep what tells items apart: the end of a path, the start of anything else,
/// and in both cases the first match.
fn cut(s: &str, first: Option<Range<usize>>, width: usize) -> Cut {
    if width == 0 {
        return Cut { shown: 0..0, before: false, after: false };
    }
    if text::clip(s, width).len() == s.len() {
        return Cut { shown: 0..s.len(), before: false, after: false };
    }
    let room = width - 1;
    let end =
        Cut { shown: s.len() - draw::tail(s, room).len()..s.len(), before: true, after: false };
    if s.contains(['/', '\\']) && first.as_ref().is_none_or(|m| m.start >= end.shown.start) {
        return end;
    }
    let head = text::clip(s, room).len();
    let start = Cut { shown: 0..head, before: false, after: true };
    let Some(m) = first.filter(|m| m.end > head) else {
        return start;
    };
    // Show the match with a little of what leads up to it.
    let lead = draw::tail(&s[..m.start], room.saturating_sub(1) / 3);
    let from = m.start - lead.len();
    if from == 0 {
        start
    } else if from >= end.shown.start {
        end
    } else {
        let body = text::clip(&s[from..], room.saturating_sub(1)).len();
        Cut { shown: from..from + body, before: true, after: width > 1 }
    }
}

/// One item on one row: the text with its matches, and the detail at the right.
fn draw_row(buf: &mut Buffer, x: u16, y: u16, width: usize, item: &PickItem, current: bool) {
    let (plain, matched, dim) = if current {
        (theme::MENU_CURRENT, theme::MENU_CURRENT_HOTKEY, theme::MENU_CURRENT_DIM)
    } else {
        (theme::MENU, theme::MENU_HOTKEY, theme::MENU_DIM)
    };
    let detail = draw::shorten(&item.detail, width / 2);
    let taken = text::width(&detail);
    let room = if taken == 0 { width } else { width.saturating_sub(taken + 2) };
    draw_text(buf, x, y, room, item, [plain, matched]);
    if taken > 0 {
        draw::put(buf, x + (width - taken) as u16, y, &detail, taken, dim);
    }
}

fn draw_text(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: usize,
    item: &PickItem,
    [plain, matched]: [Style; 2],
) {
    // Ranges that do not fit the text are skipped rather than trusted.
    let first =
        item.matched.iter().find(|m| !m.is_empty() && item.text.get((*m).clone()).is_some());
    let Cut { shown, before, after } = cut(&item.text, first.cloned(), width);
    let mut used = 0;
    if before {
        used += draw::put(buf, x, y, "…", width, plain);
    }
    for (i, g) in item.text[shown.clone()].grapheme_indices(true) {
        let (from, to) = (shown.start + i, shown.start + i + g.len());
        let hit = item.matched.iter().any(|m| m.start < to && m.end > from);
        let style = if hit { matched } else { plain };
        used += draw::put(buf, x + used as u16, y, g, width - used, style);
    }
    if after {
        draw::put(buf, x + used as u16, y, "…", width - used, plain);
    }
}

impl Picker {
    /// `hint` is shown in the input line while it is empty.
    pub fn new(title: &str, hint: &str) -> Self {
        Picker {
            title: title.to_owned(),
            hint: hint.to_owned(),
            line: Some(InputLine::default()),
            delete: false,
            items: Vec::new(),
            status: String::new(),
            current: 0,
            top: Cell::new(0),
            page: Cell::new(1),
            last_click: None,
        }
    }

    /// Without an input line, to browse finished results. Typing does nothing.
    pub fn without_input(self) -> Self {
        Picker { line: None, ..self }
    }

    pub fn with_delete(self) -> Self {
        Picker { delete: true, ..self }
    }

    /// The typed text; empty without an input line.
    pub fn text(&self) -> &str {
        self.line.as_ref().map_or("", InputLine::text)
    }

    /// Replace the items. The cursor returns to the top if `reset`, or else stays on its index.
    pub fn set_items(&mut self, items: Vec<PickItem>, reset: bool) {
        // Results arriving between two clicks must not undo a double click.
        self.last_click = self.last_click.filter(|&(_, i)| self.items.get(i) == items.get(i));
        self.items = items;
        if reset {
            self.go_to_top();
        } else {
            self.current = self.current.min(self.last());
        }
    }

    /// Add items at the end, leaving cursor and scrolling alone.
    pub fn push_items(&mut self, items: Vec<PickItem>) {
        self.items.extend(items);
    }

    pub fn set_status(&mut self, status: &str) {
        self.status = status.to_owned();
    }

    fn go_to_top(&mut self) {
        self.current = 0;
        self.top.set(0);
    }

    fn last(&self) -> usize {
        self.items.len().saturating_sub(1)
    }

    fn up(&mut self, rows: usize) {
        self.current = self.current.saturating_sub(rows);
    }

    fn down(&mut self, rows: usize) {
        self.current = self.current.saturating_add(rows).min(self.last());
    }

    /// Up one, round to the bottom like the menus.
    fn previous(&mut self) {
        self.current = self.current.checked_sub(1).unwrap_or(self.last());
    }

    fn next(&mut self) {
        self.current = if self.current < self.last() { self.current + 1 } else { 0 };
    }

    /// Plain Delete belongs to the input line while there is text ahead of it.
    fn deletes(&self, key: KeyEvent) -> bool {
        if !self.delete || key.code != KeyCode::Delete {
            return false;
        }
        key.modifiers == KeyModifiers::SHIFT
            || key.modifiers.is_empty() && self.line.as_ref().is_none_or(InputLine::at_end)
    }

    pub fn key(&mut self, key: KeyEvent) -> PickResult {
        if key.kind == KeyEventKind::Release {
            return PickResult::Open;
        }
        if self.deletes(key) {
            return match self.items.get(self.current) {
                Some(_) => PickResult::Deleted(self.current),
                None => PickResult::Open,
            };
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let browsing = self.line.is_none();
        match key.code {
            KeyCode::Esc => return PickResult::Closed,
            KeyCode::Enter if !self.items.is_empty() => return PickResult::Chosen(self.current),
            KeyCode::Up => self.previous(),
            KeyCode::Down => self.next(),
            KeyCode::Char('p' | 'k') if ctrl => self.previous(),
            KeyCode::Char('n' | 'j') if ctrl => self.next(),
            KeyCode::PageUp => self.up(self.page.get()),
            KeyCode::PageDown => self.down(self.page.get()),
            KeyCode::Home if ctrl || browsing => self.current = 0,
            KeyCode::End if ctrl || browsing => self.current = self.last(),
            _ => return self.edit(|line| _ = line.key(key)),
        }
        PickResult::Open
    }

    /// Change the input line. New text starts again from the top.
    fn edit(&mut self, change: impl FnOnce(&mut InputLine)) -> PickResult {
        let Some(line) = &mut self.line else {
            return PickResult::Open;
        };
        let old = line.text().to_owned();
        change(line);
        if line.text() == old {
            return PickResult::Open;
        }
        let typed = line.text().to_owned();
        self.go_to_top();
        PickResult::Typed(typed)
    }

    /// Like typing it.
    pub fn paste(&mut self, pasted: &str) -> PickResult {
        self.edit(|line| line.insert(pasted))
    }

    fn layout(&self, area: Rect) -> Option<Layout> {
        let share = |full: u16, least: u16| ((u32::from(full) * 4 / 5) as u16).max(least).min(full);
        let width = share(area.width, MIN_SIZE.0).min(MAX_WIDTH);
        let height = share(area.height, MIN_SIZE.1);
        if width < 2 || height < 2 {
            return None;
        }
        let x = area.x + (area.width - width) / 2;
        let y = area.y + (area.height - height) / 2;
        let rect = Rect::new(x, y, width, height);
        let inner = Rect::new(x + 1, y + 1, width - 2, height - 2);
        let pad = u16::from(inner.width >= 4);
        let input = (self.line.is_some() && inner.height > 0)
            .then(|| Rect::new(inner.x + pad, inner.y, inner.width - 2 * pad, 1));
        let divided = input.is_some() && inner.height >= 3;
        let used = u16::from(input.is_some()) + u16::from(divided);
        let list = Rect::new(inner.x, inner.y + used, inner.width, inner.height - used);
        Some(Layout { rect, input, divider: divided.then_some(inner.y + 1), list, pad })
    }

    /// The first item shown in a list `rows` high.
    fn first(&self, rows: usize) -> usize {
        let mut top = self.top.get();
        if rows > 0 {
            top = top
                .min(self.items.len().saturating_sub(rows))
                .min(self.current)
                .max((self.current + 1).saturating_sub(rows));
            self.top.set(top);
        }
        top
    }

    /// `area` is the one given to `draw`.
    pub fn mouse(&mut self, area: Rect, event: MouseEvent) -> PickResult {
        match event.kind {
            MouseEventKind::ScrollUp => self.up(WHEEL),
            MouseEventKind::ScrollDown => self.down(WHEEL),
            MouseEventKind::Down(MouseButton::Left) => {
                return self.click(area, Position::new(event.column, event.row));
            }
            _ => {}
        }
        PickResult::Open
    }

    fn click(&mut self, area: Rect, at: Position) -> PickResult {
        let Some(layout) = self.layout(area) else {
            return PickResult::Open;
        };
        if !layout.rect.contains(at) {
            return PickResult::Closed;
        }
        if let (Some(field), Some(line)) = (layout.input, &mut self.line)
            && field.contains(at)
        {
            line.click(usize::from(at.x - field.x), usize::from(field.width));
        }
        if !layout.list.contains(at) {
            return PickResult::Open;
        }
        let i = self.first(usize::from(layout.list.height)) + usize::from(at.y - layout.list.y);
        if i >= self.items.len() {
            return PickResult::Open;
        }
        self.current = i;
        let now = Instant::now();
        let double =
            self.last_click.is_some_and(|(then, last)| last == i && now - then < DOUBLE_CLICK);
        self.last_click = (!double).then_some((now, i));
        if double { PickResult::Chosen(i) } else { PickResult::Open }
    }

    /// Returns the text cursor position.
    pub fn draw(&self, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
        let layout = self.layout(area.intersection(buf.area))?;
        let rect = layout.rect;
        draw::shadow(buf, rect);
        draw::clear(buf, rect, theme::MENU);
        draw::frame(buf, rect, theme::MENU);
        draw::title(buf, rect, &self.title, theme::MENU);
        self.draw_status(buf, rect);
        let cursor = layout.input.and_then(|field| self.draw_input(buf, field));
        if let Some(y) = layout.divider {
            draw::divider(buf, rect, y, theme::MENU);
        }
        self.draw_list(buf, &layout);
        cursor
    }

    fn draw_input(&self, buf: &mut Buffer, field: Rect) -> Option<(u16, u16)> {
        let line = self.line.as_ref()?;
        let cursor = line.draw(field, buf, theme::DIALOG_INPUT);
        if line.text().is_empty() {
            let width = usize::from(field.width);
            draw::put(buf, field.x, field.y, &self.hint, width, theme::MENU_DIM);
        }
        cursor
    }

    fn draw_status(&self, buf: &mut Buffer, rect: Rect) {
        let inner = usize::from(rect.width - 2);
        if inner <= 2 || self.status.is_empty() {
            return;
        }
        let room = inner - 2;
        let mut status = self.status.clone();
        if text::clip(&status, room).len() < status.len() {
            status = format!("{}…", text::clip(&status, room - 1));
        }
        let y = rect.bottom() - 1;
        draw::centered(buf, rect.x + 1, y, inner, &format!(" {status} "), theme::MENU);
    }

    /// Only the rows on screen are looked at, however many items there are.
    fn draw_list(&self, buf: &mut Buffer, layout: &Layout) {
        let list = layout.list;
        let rows = usize::from(list.height);
        self.page.set(rows.max(1));
        let first = self.first(rows);
        let width = usize::from(list.width - 2 * layout.pad);
        let shown = self.items.iter().enumerate().skip(first).take(rows);
        for (y, (i, item)) in (list.y..).zip(shown) {
            let current = i == self.current;
            if current {
                let across = usize::from(list.width);
                draw::run(buf, list.x, y, " ", across, theme::MENU_CURRENT);
            }
            draw_row(buf, list.x + layout.pad, y, width, item, current);
        }
        self.draw_scrollbar(buf, list, first);
    }

    /// In the right border, when not everything fits.
    fn draw_scrollbar(&self, buf: &mut Buffer, list: Rect, first: usize) {
        let (rows, n) = (usize::from(list.height), self.items.len());
        if n <= rows || rows == 0 {
            return;
        }
        let thumb = (rows * rows / n).max(1);
        let at = first * (rows - thumb) / (n - rows);
        for (row, y) in (list.y..list.bottom()).enumerate() {
            let mark = if (at..at + thumb).contains(&row) { "█" } else { "░" };
            draw::put(buf, list.right(), y, mark, 1, theme::MENU);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(s: &str, matched: Option<Range<usize>>, width: usize) -> String {
        let Cut { shown, before, after } = cut(s, matched, width);
        let mark = |on: bool| if on { "…" } else { "" };
        format!("{}{}{}", mark(before), &s[shown], mark(after))
    }

    #[test]
    fn cutting() {
        assert_eq!(shown("short", None, 5), "short");
        // Paths keep their end, other text its start.
        assert_eq!(shown("src/deep/down/main.rs", None, 9), "…/main.rs");
        assert_eq!(shown("a line of some text", None, 9), "a line o…");
        // Unless that hides the match.
        assert_eq!(shown("src/deep/down/main.rs", Some(14..18), 9), "…/main.rs");
        assert_eq!(shown("src/deep/down/main.rs", Some(0..3), 9), "src/deep…");
        assert_eq!(shown("src/deep/down/main.rs", Some(9..13), 9), "…p/down/…");
        assert_eq!(shown("a line of some text", Some(10..14), 9), "…f some …");
        assert_eq!(shown("a line of some text", Some(15..19), 9), "…ome text");
        assert_eq!(shown("日本語/日本語.txt", None, 8), "…語.txt");
        assert_eq!(shown("日本語", None, 1), "…");
        assert_eq!(shown("abc", None, 0), "");
    }

    #[test]
    fn cuts_fit_at_every_width() {
        let texts =
            ["src/日本語/e\u{301}x/name.txt", "👩‍👩‍👧 words and more words 語語語", "a\tb\u{301}"];
        for s in texts {
            let starts = s.char_indices().map(|(i, c)| Some(i..i + c.len_utf8()));
            for first in starts.chain([None, Some(0..s.len())]) {
                for width in 0..40 {
                    let out = shown(s, first.clone(), width);
                    assert!(text::width(&out) <= width, "{s:?} {first:?} {width}: {out:?}");
                }
            }
        }
    }
}
