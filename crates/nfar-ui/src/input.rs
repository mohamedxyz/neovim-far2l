use crate::{draw, theme};
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, text};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::cell::Cell;
use unicode_segmentation::UnicodeSegmentation;

/// Single-line editor used by the command line and dialogs.
#[derive(Debug, Clone, Default)]
pub struct InputLine {
    text: String,
    /// Byte offset into `text`.
    cursor: usize,
    /// Byte offset of the first grapheme shown, kept between draws so that the
    /// text only scrolls when the cursor would leave the field.
    scroll: Cell<usize>,
}

/// Control characters, newlines included, become spaces.
fn printable(s: &str) -> String {
    s.replace("\r\n", "\n").chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

impl InputLine {
    pub fn new(text: &str) -> Self {
        let text = printable(text);
        let cursor = text.len();
        InputLine { text, cursor, scroll: Cell::new(0) }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn insert(&mut self, text: &str) {
        let text = printable(text);
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    fn previous(&self) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|&i| i < self.cursor)
            .last()
            .unwrap_or(0)
    }

    fn next(&self) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, g)| i + g.len())
            .find(|&end| end > self.cursor)
            .unwrap_or(self.text.len())
    }

    fn word_left(&self) -> usize {
        self.text
            .unicode_word_indices()
            .map(|(i, _)| i)
            .take_while(|&i| i < self.cursor)
            .last()
            .unwrap_or(0)
    }

    fn word_right(&self) -> usize {
        self.text
            .unicode_word_indices()
            .map(|(i, _)| i)
            .find(|&i| i > self.cursor)
            .unwrap_or(self.text.len())
    }

    fn erase(&mut self, from: usize, to: usize) {
        self.text.replace_range(from..to, "");
        self.cursor = from;
    }

    /// Returns false if the key means nothing to a text field.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release || key.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('y') if ctrl => self.clear(),
            KeyCode::Char(c) if !ctrl => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Left if ctrl => self.cursor = self.word_left(),
            KeyCode::Right if ctrl => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.previous(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home if !ctrl => self.cursor = 0,
            KeyCode::End if !ctrl => self.cursor = self.text.len(),
            KeyCode::Backspace if ctrl => self.erase(self.word_left(), self.cursor),
            KeyCode::Backspace => self.erase(self.previous(), self.cursor),
            KeyCode::Delete if !ctrl => self.erase(self.cursor, self.next()),
            _ => return false,
        }
        true
    }

    pub(crate) fn at_end(&self) -> bool {
        self.cursor == self.text.len()
    }

    /// The first byte to show in a field `width` columns wide.
    fn scrolled(&self, width: usize) -> usize {
        let kept = self.scroll.get();
        let mut start = if kept <= self.cursor && self.text.is_char_boundary(kept) {
            kept
        } else {
            self.cursor
        };
        let mut before = text::width(&self.text[start..self.cursor]);
        for g in self.text[start..self.cursor].graphemes(true) {
            if before < width {
                break;
            }
            before = before.saturating_sub(text::width(g));
            start += g.len();
        }
        self.scroll.set(start);
        start
    }

    /// Draw on the first row of `area`, scrolled so the cursor stays visible,
    /// and return the cursor's screen position.
    pub(crate) fn draw(&self, area: Rect, buf: &mut Buffer, style: Style) -> Option<(u16, u16)> {
        if area.is_empty() {
            return None;
        }
        let width = usize::from(area.width);
        draw::run(buf, area.x, area.y, " ", width, style);
        let start = self.scrolled(width);
        draw::put(buf, area.x, area.y, &self.text[start..], width, style);
        let before = text::width(&self.text[start..self.cursor]);
        Some((area.x + before.min(width - 1) as u16, area.y))
    }

    /// Put the cursor at `column` of a field drawn `width` columns wide.
    pub(crate) fn click(&mut self, column: usize, width: usize) {
        let start = self.scrolled(width);
        let mut left = column;
        self.cursor = start;
        for g in self.text[start..].graphemes(true) {
            let w = text::width(g);
            if w > left {
                break;
            }
            left -= w;
            self.cursor += g.len();
        }
    }
}

/// A dialog's input line. A prefilled value starts selected: typing replaces it.
#[derive(Debug, Clone)]
pub(crate) struct Prefilled {
    line: InputLine,
    selected: bool,
}

impl Prefilled {
    pub fn new(value: &str) -> Self {
        Prefilled { line: InputLine::new(value), selected: !value.is_empty() }
    }

    pub fn text(&self) -> &str {
        self.line.text()
    }

    pub fn key(&mut self, key: KeyEvent) {
        if !self.line.clone().key(key) {
            return;
        }
        if std::mem::take(&mut self.selected) {
            match key.code {
                KeyCode::Char(c) if c != 'y' || !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.line.clear();
                }
                KeyCode::Backspace | KeyCode::Delete => return self.line.clear(),
                _ => {}
            }
        }
        self.line.key(key);
    }

    pub fn paste(&mut self, pasted: &str) {
        if std::mem::take(&mut self.selected) {
            self.line.clear();
        }
        self.line.insert(pasted);
    }

    pub fn click(&mut self, column: usize, width: usize) {
        self.line.click(column, width);
        self.selected = false;
    }

    pub fn draw(&self, field: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
        let cursor = self.line.draw(field, buf, theme::DIALOG_INPUT);
        if self.selected {
            // Show what typing will replace.
            let used = text::width(self.line.text()).min(usize::from(field.width)) as u16;
            let marked = Rect { width: used, ..field };
            buf.set_style(marked.intersection(buf.area), theme::MENU_CURRENT);
        }
        cursor
    }
}
