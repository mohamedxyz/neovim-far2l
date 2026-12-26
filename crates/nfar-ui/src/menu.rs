use nfar_core::{Command, KeyEvent, Side};
use ratatui::{buffer::Buffer, layout::Rect};

/// The F9 menu: Left, Files, Commands, Options, Right.
#[derive(Debug, Clone)]
pub struct TopMenu {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuResult {
    Open,
    /// `Some(side)` for items in the Left and Right menus, `None` for the rest.
    Chosen(Command, Option<Side>),
    Closed,
}

impl TopMenu {
    pub fn new(_active: Side) -> Self {
        todo!()
    }
    pub fn key(&mut self, _key: KeyEvent) -> MenuResult {
        todo!()
    }
    pub fn draw(&self, _area: Rect, _buf: &mut Buffer) {
        todo!()
    }
}
