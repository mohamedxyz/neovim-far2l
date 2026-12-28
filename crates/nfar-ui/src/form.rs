//! A dialog with several fields.

use nfar_core::{KeyEvent, MouseEvent};
use ratatui::{buffer::Buffer, layout::Rect};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    /// Label above, and an input line with this value.
    Text { label: String, value: String },
    /// `[x] label`. A `&` in the label marks its hotkey (Alt+letter).
    Check { label: String, on: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormResult {
    Open,
    /// The button pressed; read the values with `fields`. Enter in a field presses button 0.
    Button(usize),
    Cancelled,
}

/// Looks and behaves like `Dialog`, in the same colours.
#[derive(Debug, Clone)]
pub struct Form {
    fields: Vec<Field>,
}

impl Form {
    /// The first field has the focus.
    pub fn new(_title: &str, fields: Vec<Field>, _buttons: &[&str]) -> Self {
        Form { fields }
    }

    /// The fields with their current values, in the order given to `new`.
    pub fn fields(&self) -> Vec<Field> {
        self.fields.clone()
    }

    /// Tab, Shift+Tab, Up and Down move between fields and buttons; Space toggles a check.
    pub fn key(&mut self, _key: KeyEvent) -> FormResult {
        FormResult::Cancelled
    }

    pub fn paste(&mut self, _text: &str) {}

    /// `area` is the one given to `draw`.
    pub fn mouse(&mut self, _area: Rect, _event: MouseEvent) -> FormResult {
        FormResult::Open
    }

    /// Returns the text cursor position.
    pub fn draw(&self, _area: Rect, _buf: &mut Buffer) -> Option<(u16, u16)> {
        None
    }
}
