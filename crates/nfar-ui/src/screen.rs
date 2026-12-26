use crate::InputLine;
use nfar_core::{CellGrid, KeyModifiers, PanelState, Side};
use ratatui::{buffer::Buffer, layout::Rect};

/// Everything the main screen shows, borrowed from the application.
pub struct ScreenView<'a> {
    pub panels: [&'a PanelState; 2],
    /// Left and right panel visibility.
    pub visible: [bool; 2],
    pub active: Side,
    pub command_line: &'a InputLine,
    /// Shell output shown where panels are hidden.
    pub shell: Option<&'a CellGrid>,
    pub modifiers: KeyModifiers,
    /// `HH:MM` for the corner clock. Passed in so tests are repeatable.
    pub clock: &'a str,
}

/// Areas of the left and right panels within `area`.
pub fn panel_areas(_area: Rect) -> [Rect; 2] {
    todo!()
}

/// Draw the whole main screen and return the text cursor position.
pub fn draw_screen(_area: Rect, _buf: &mut Buffer, _view: &ScreenView) -> Option<(u16, u16)> {
    todo!()
}

/// Blit an nvim or shell grid. Returns the cursor position on screen.
pub fn draw_grid(_area: Rect, _buf: &mut Buffer, _grid: &CellGrid) -> Option<(u16, u16)> {
    todo!()
}
