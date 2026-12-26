//! A plain grid of styled cells: what the editor and the shell hand to the UI.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(v: u32) -> Self {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }
}

/// One cell. A double-width character is stored in its first cell and followed
/// by a cell whose `text` is empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridCell {
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

impl GridCell {
    pub fn blank(fg: Rgb, bg: Rgb) -> Self {
        GridCell {
            text: " ".into(),
            fg,
            bg,
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellGrid {
    pub width: u16,
    pub height: u16,
    /// Row-major, always `width * height` long.
    pub cells: Vec<GridCell>,
    /// Column and row, or `None` when hidden.
    pub cursor: Option<(u16, u16)>,
    pub cursor_shape: CursorShape,
}

impl CellGrid {
    pub fn new(width: u16, height: u16, fg: Rgb, bg: Rgb) -> Self {
        CellGrid {
            width,
            height,
            cells: vec![GridCell::blank(fg, bg); width as usize * height as usize],
            cursor: None,
            cursor_shape: CursorShape::Block,
        }
    }
    pub fn get(&self, x: u16, y: u16) -> Option<&GridCell> {
        (x < self.width && y < self.height)
            .then(|| &self.cells[y as usize * self.width as usize + x as usize])
    }
    pub fn get_mut(&mut self, x: u16, y: u16) -> Option<&mut GridCell> {
        (x < self.width && y < self.height)
            .then(|| &mut self.cells[y as usize * self.width as usize + x as usize])
    }
    /// Row as plain text, for tests.
    pub fn row_text(&self, y: u16) -> String {
        (0..self.width).filter_map(|x| self.get(x, y)).map(|c| c.text.as_str()).collect()
    }
}
