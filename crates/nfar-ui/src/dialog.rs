use nfar_core::{KeyEvent, Progress};
use ratatui::{buffer::Buffer, layout::Rect};

/// A modal dialog. Centred, with Far's shadow, box and buttons.
#[derive(Debug, Clone)]
pub struct Dialog {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult {
    /// Key consumed, dialog stays open.
    Open,
    /// A button was chosen: its index, and the text of the input line if any.
    Button(usize, String),
    /// Esc.
    Cancelled,
}

impl Dialog {
    /// Text plus buttons. `warning` picks the red theme.
    /// A `&` in a button label marks its hotkey, as in `"&Overwrite"`.
    pub fn message(_title: &str, _lines: &[String], _buttons: &[&str], _warning: bool) -> Self {
        todo!()
    }
    /// A prompt, an input line pre-filled with `value`, and buttons. Enter in the
    /// input presses button 0.
    pub fn input(_title: &str, _prompt: &str, _value: &str, _buttons: &[&str]) -> Self {
        todo!()
    }
    /// Copy/move/delete progress with file and total bars, and a Cancel button.
    pub fn progress(_title: &str, _verb: &str, _progress: &Progress) -> Self {
        todo!()
    }
    /// Update a progress dialog in place.
    pub fn set_progress(&mut self, _progress: &Progress) {
        todo!()
    }
    pub fn key(&mut self, _key: KeyEvent) -> DialogResult {
        todo!()
    }
    pub fn paste(&mut self, _text: &str) {
        todo!()
    }
    /// Draw over `area` and return the text cursor position, if any.
    pub fn draw(&self, _area: Rect, _buf: &mut Buffer) -> Option<(u16, u16)> {
        todo!()
    }
}
