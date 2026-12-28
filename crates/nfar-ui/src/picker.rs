//! A list to pick from while typing.

use nfar_core::{KeyEvent, MouseEvent, PickItem};
use ratatui::{buffer::Buffer, layout::Rect};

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
pub struct Picker {}

impl Picker {
    /// `hint` is shown in the input line while it is empty.
    pub fn new(_title: &str, _hint: &str) -> Self {
        Picker {}
    }

    /// Without an input line, to browse finished results. Typing does nothing.
    pub fn without_input(self) -> Self {
        self
    }

    pub fn with_delete(self) -> Self {
        self
    }

    /// Replace the items. The cursor returns to the top if `reset`, or else stays on its index.
    pub fn set_items(&mut self, _items: Vec<PickItem>, _reset: bool) {}

    /// Add items at the end, leaving cursor and scrolling alone.
    pub fn push_items(&mut self, _items: Vec<PickItem>) {}

    pub fn set_status(&mut self, _status: &str) {}

    pub fn key(&mut self, _key: KeyEvent) -> PickResult {
        PickResult::Closed
    }

    /// Like typing it.
    pub fn paste(&mut self, _text: &str) -> PickResult {
        PickResult::Open
    }

    /// `area` is the one given to `draw`.
    pub fn mouse(&mut self, _area: Rect, _event: MouseEvent) -> PickResult {
        PickResult::Open
    }

    /// Returns the text cursor position.
    pub fn draw(&self, _area: Rect, _buf: &mut Buffer) -> Option<(u16, u16)> {
        None
    }
}
