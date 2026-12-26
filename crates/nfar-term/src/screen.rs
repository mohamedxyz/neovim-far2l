//! vt100 state to `CellGrid`, plus the replies a terminal owes its programs.

use nfar_core::{CellGrid, CursorShape, GridCell, Rgb};
use std::sync::mpsc::Sender;
use vt100::{Color, CursorStyle};

/// Far's 16 in ANSI order: (as text, as background).
const ANSI: [(u32, u32); 16] = [
    (0x000000, 0x000000),
    (0xa00000, 0x800000),
    (0x00a000, 0x008000),
    (0xa0a000, 0x808000),
    (0x0028a0, 0x000080),
    (0xa000a0, 0x800080),
    (0x00a0a0, 0x008080),
    (0xc0c0c0, 0xc0c0c0),
    (0x808080, 0x808080),
    (0xff0000, 0xff0000),
    (0x00ff00, 0x00ff00),
    (0xffff00, 0xffff00),
    (0x0055ff, 0x0000ff),
    (0xff00ff, 0xff00ff),
    (0x00ffff, 0x00ffff),
    (0xffffff, 0xffffff),
];
const FG: Rgb = Rgb(0xc0, 0xc0, 0xc0);
const BG: Rgb = Rgb(0, 0, 0);

fn rgb(color: Color, default: Rgb, background: bool) -> Rgb {
    match color {
        Color::Default => default,
        Color::Rgb(r, g, b) => Rgb(r, g, b),
        Color::Idx(i @ 0..16) => {
            let (text, back) = ANSI[usize::from(i)];
            Rgb::hex(if background { back } else { text })
        }
        Color::Idx(i @ 16..232) => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            let i = i - 16;
            Rgb(level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        Color::Idx(i) => {
            let v = 8 + 10 * (i - 232);
            Rgb(v, v, v)
        }
    }
}

pub fn grid(screen: &vt100::Screen) -> CellGrid {
    let (rows, cols) = screen.size();
    let (width, height) = (cols.get(), rows.get());
    let mut grid = CellGrid::new(width, height, FG, BG);
    for y in 0..height {
        for x in 0..width {
            let (Some(cell), Some(out)) = (screen.cell(y, x), grid.get_mut(x, y)) else {
                continue;
            };
            let (mut fg, mut bg) = (rgb(cell.fgcolor(), FG, false), rgb(cell.bgcolor(), BG, true));
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.dim() {
                fg = Rgb(fg.0 / 3 * 2, fg.1 / 3 * 2, fg.2 / 3 * 2);
            }
            let text = if cell.is_wide_continuation() {
                String::new()
            } else if cell.has_contents() {
                cell.contents().into()
            } else {
                " ".into()
            };
            *out = GridCell {
                text,
                fg,
                bg,
                bold: cell.bold(),
                italic: cell.italic(),
                underline: cell.underline(),
                strikethrough: false,
            };
        }
    }
    let (row, col) = screen.cursor_position();
    // The column equals the width while a line wrap is pending.
    grid.cursor = (!screen.hide_cursor() && row < height).then_some((col.min(width - 1), row));
    grid.cursor_shape = match screen.cursor_style() {
        CursorStyle::BlinkUnderline | CursorStyle::SteadyUnderline => CursorShape::Underline,
        CursorStyle::BlinkVerticalBar | CursorStyle::SteadyVerticalBar => CursorShape::Bar,
        _ => CursorShape::Block,
    };
    grid
}

/// Answers status queries; some shells wait for them before showing a prompt.
pub struct Replies(pub Sender<crate::Input>);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        intermediate: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let param = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let reply = match (intermediate, c, param) {
            (None, 'n', 5) => "\x1b[0n".into(),
            (None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                format!("\x1b[{};{}R", row + 1, col + 1)
            }
            (None, 'c', 0) => "\x1b[?1;2c".into(),
            (Some(b'>'), 'c', 0) => "\x1b[>0;0;0c".into(),
            _ => return,
        };
        let _ = self.0.send(crate::Input::Bytes(reply.into_bytes()));
    }
}
