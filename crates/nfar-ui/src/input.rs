use crate::draw;
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, text};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use unicode_segmentation::UnicodeSegmentation;

/// Single-line editor used by the command line and dialogs.
#[derive(Debug, Clone, Default)]
pub struct InputLine {
    text: String,
    /// Byte offset into `text`.
    cursor: usize,
}

/// Control characters, newlines included, become spaces.
fn printable(s: &str) -> String {
    s.replace("\r\n", "\n").chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

impl InputLine {
    pub fn new(text: &str) -> Self {
        let text = printable(text);
        let cursor = text.len();
        InputLine { text, cursor }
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

    /// Draw on the first row of `area`, scrolled so the cursor stays visible,
    /// and return the cursor's screen position.
    pub(crate) fn draw(&self, area: Rect, buf: &mut Buffer, style: Style) -> Option<(u16, u16)> {
        if area.is_empty() {
            return None;
        }
        let width = usize::from(area.width);
        draw::run(buf, area.x, area.y, " ", width, style);
        let mut before = text::width(&self.text[..self.cursor]);
        let mut start = 0;
        for (i, g) in self.text.grapheme_indices(true) {
            if before < width {
                break;
            }
            before = before.saturating_sub(text::width(g));
            start = i + g.len();
        }
        draw::put(buf, area.x, area.y, &self.text[start..], width, style);
        Some((area.x + before.min(width - 1) as u16, area.y))
    }
}
