use nfar_core::PanelState;
use ratatui::{buffer::Buffer, layout::Rect};

/// Rows available to one column of names in a panel of this height.
pub fn rows(_height: u16) -> usize {
    todo!()
}

/// Entry index under a screen position, for the mouse.
pub fn hit(_area: Rect, _state: &PanelState, _x: u16, _y: u16) -> Option<usize> {
    todo!()
}

pub fn draw(_area: Rect, _buf: &mut Buffer, _state: &PanelState, _active: bool) {
    todo!()
}
