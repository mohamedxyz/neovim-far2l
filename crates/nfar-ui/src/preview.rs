//! The quick view: a panel that shows a file instead of a folder.

use nfar_core::Preview;
use ratatui::{buffer::Buffer, layout::Rect};

/// How far `scroll` can go so that the last line is still at the bottom.
pub fn max_scroll(_area: Rect, _preview: &Preview) -> usize {
    0
}

/// `area` is a whole panel's. Lines that are too long are cut, not wrapped.
pub fn draw(_area: Rect, _buf: &mut Buffer, _preview: &Preview, _scroll: usize) {}
