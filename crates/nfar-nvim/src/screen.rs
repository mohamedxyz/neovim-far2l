//! The `ext_linegrid` redraw protocol, applied to a cell grid.
//! <https://neovim.io/doc/user/api-ui-events/>

use crate::rpc::field;
use nfar_core::{CellGrid, CursorShape, Rgb};
use rmpv::Value;
use std::collections::HashMap;

const MAX_WIDTH: usize = 1000;
const MAX_HEIGHT: usize = 500;
// Used when a colour scheme leaves Normal unset.
const DEFAULT_FG: Rgb = Rgb(0xc0, 0xc0, 0xc0);
const DEFAULT_BG: Rgb = Rgb(0, 0, 0);

#[derive(Clone)]
struct Cell {
    text: String,
    hl: u64,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { text: " ".into(), hl: 0 }
    }
}

#[derive(Default, Clone, Copy)]
struct Attr {
    fg: Option<Rgb>,
    bg: Option<Rgb>,
    reverse: bool,
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
}

pub struct Screen {
    width: usize,
    height: usize,
    cells: Vec<Cell>,
    cursor: (usize, usize),
    busy: bool,
    shapes: Vec<CursorShape>,
    mode: usize,
    attrs: HashMap<u64, Attr>,
    fg: Rgb,
    bg: Rgb,
    /// The last flushed state.
    pub frame: CellGrid,
    /// Whether anything has been flushed yet.
    pub drawn: bool,
}

fn index(v: Option<&Value>) -> usize {
    v.and_then(Value::as_u64).map_or(0, |n| n.min(u64::from(u16::MAX)) as usize)
}

fn color(v: Option<&Value>) -> Option<Rgb> {
    v.and_then(Value::as_u64).map(|n| Rgb::hex(n as u32))
}

impl Screen {
    pub fn new(width: u16, height: u16) -> Self {
        let mut screen = Screen {
            width: 0,
            height: 0,
            cells: Vec::new(),
            cursor: (0, 0),
            busy: false,
            shapes: Vec::new(),
            mode: 0,
            attrs: HashMap::new(),
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            frame: CellGrid::new(width, height, DEFAULT_FG, DEFAULT_BG),
            drawn: false,
        };
        screen.resize(width.into(), height.into());
        screen
    }

    /// Apply the parameters of one `redraw` notification. True if it flushed.
    pub fn redraw(&mut self, batches: &[Value]) -> bool {
        let mut flushed = false;
        for batch in batches {
            let Some((name, calls)) = batch.as_array().and_then(|b| b.split_first()) else {
                continue;
            };
            let name = name.as_str().unwrap_or_default();
            for call in calls {
                let args = call.as_array().map_or(&[][..], Vec::as_slice);
                if name == "flush" {
                    self.publish();
                    flushed = true;
                } else {
                    self.event(name, args);
                }
            }
        }
        flushed
    }

    fn event(&mut self, name: &str, args: &[Value]) {
        let arg = |i: usize| index(args.get(i));
        // Without ext_multigrid everything is drawn on grid 1.
        if name.starts_with("grid_") && arg(0) != 1 {
            return;
        }
        match name {
            "grid_resize" => self.resize(arg(1), arg(2)),
            "grid_clear" => self.cells.fill(Cell::default()),
            "grid_cursor_goto" => self.cursor = (arg(1), arg(2)),
            "grid_line" => {
                if let Some(cells) = args.get(3).and_then(Value::as_array) {
                    self.line(arg(1), arg(2), cells);
                }
            }
            "grid_scroll" => {
                let rows = args.get(5).and_then(Value::as_i64).unwrap_or(0);
                self.scroll(arg(1), arg(2), arg(3), arg(4), rows as isize);
            }
            "default_colors_set" => {
                // -1 means "not set", which `as_u64` rejects.
                self.fg = color(args.first()).unwrap_or(DEFAULT_FG);
                self.bg = color(args.get(1)).unwrap_or(DEFAULT_BG);
            }
            "hl_attr_define" => {
                let (Some(id), Some(map)) = (args.first().and_then(Value::as_u64), args.get(1))
                else {
                    return;
                };
                let flag = |k| field(map, k).and_then(Value::as_bool).unwrap_or(false);
                let attr = Attr {
                    fg: color(field(map, "foreground")),
                    bg: color(field(map, "background")),
                    reverse: flag("reverse") || flag("standout"),
                    bold: flag("bold"),
                    italic: flag("italic"),
                    underline: [
                        "underline",
                        "undercurl",
                        "underdouble",
                        "underdotted",
                        "underdashed",
                    ]
                    .into_iter()
                    .any(flag),
                    strikethrough: flag("strikethrough"),
                };
                if self.attrs.len() < 100_000 {
                    self.attrs.insert(id, attr);
                }
            }
            "mode_info_set" => {
                let modes = args.get(1).and_then(Value::as_array);
                self.shapes = modes
                    .into_iter()
                    .flatten()
                    .map(|m| match field(m, "cursor_shape").and_then(Value::as_str) {
                        Some("vertical") => CursorShape::Bar,
                        Some("horizontal") => CursorShape::Underline,
                        _ => CursorShape::Block,
                    })
                    .collect();
            }
            "mode_change" => self.mode = arg(1),
            "busy_start" => self.busy = true,
            "busy_stop" => self.busy = false,
            _ => {}
        }
    }

    fn resize(&mut self, width: usize, height: usize) {
        let (width, height) = (width.min(MAX_WIDTH), height.min(MAX_HEIGHT));
        let mut cells = vec![Cell::default(); width * height];
        for y in 0..height.min(self.height) {
            for x in 0..width.min(self.width) {
                cells[y * width + x] = std::mem::take(&mut self.cells[y * self.width + x]);
            }
        }
        (self.width, self.height, self.cells) = (width, height, cells);
    }

    fn line(&mut self, row: usize, mut col: usize, cells: &[Value]) {
        if row >= self.height {
            return;
        }
        let mut hl = 0;
        for cell in cells {
            let Some(parts) = cell.as_array() else { continue };
            let text = parts.first().and_then(Value::as_str).unwrap_or(" ");
            if let Some(id) = parts.get(1).and_then(Value::as_u64) {
                hl = id;
            }
            let repeat = parts.get(2).and_then(Value::as_u64).unwrap_or(1);
            let repeat = repeat.min(self.width.saturating_sub(col) as u64) as usize;
            for target in &mut self.cells[row * self.width..][col.min(self.width)..][..repeat] {
                target.text.clear();
                target.text.push_str(text);
                target.hl = hl;
            }
            col += repeat;
        }
    }

    /// Positive `rows` moves the region's content up.
    fn scroll(&mut self, top: usize, bottom: usize, left: usize, right: usize, rows: isize) {
        let (bottom, right) = (bottom.min(self.height), right.min(self.width));
        if top >= bottom || left >= right || rows == 0 || rows.unsigned_abs() >= bottom - top {
            return;
        }
        let n = rows.unsigned_abs();
        for i in 0..bottom - top - n {
            let (dst, src) = if rows > 0 {
                (top + i, top + i + n)
            } else {
                (bottom - 1 - i, bottom - 1 - i - n)
            };
            for x in left..right {
                self.cells.swap(dst * self.width + x, src * self.width + x);
            }
        }
    }

    fn publish(&mut self) {
        let frame = &mut self.frame;
        let (width, height) = (self.width as u16, self.height as u16);
        if (frame.width, frame.height) != (width, height) {
            *frame = CellGrid::new(width, height, self.fg, self.bg);
        }
        for (out, cell) in frame.cells.iter_mut().zip(&self.cells) {
            let a = self.attrs.get(&cell.hl).copied().unwrap_or_default();
            let (mut fg, mut bg) = (a.fg.unwrap_or(self.fg), a.bg.unwrap_or(self.bg));
            if a.reverse {
                std::mem::swap(&mut fg, &mut bg);
            }
            out.text.clone_from(&cell.text);
            (out.fg, out.bg) = (fg, bg);
            (out.bold, out.italic) = (a.bold, a.italic);
            (out.underline, out.strikethrough) = (a.underline, a.strikethrough);
        }
        let (row, col) = self.cursor;
        frame.cursor = (!self.busy && row < self.height && col < self.width)
            .then_some((col as u16, row as u16));
        frame.cursor_shape = self.shapes.get(self.mode).copied().unwrap_or_default();
        self.drawn = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, args: Vec<Value>) -> Value {
        Value::Array(vec![name.into(), Value::Array(args)])
    }

    fn line(row: u64, col: u64, cells: Vec<Vec<Value>>) -> Value {
        let cells = cells.into_iter().map(Value::Array).collect();
        event("grid_line", vec![1.into(), row.into(), col.into(), Value::Array(cells)])
    }

    #[test]
    fn lines_scrolls_and_hostile_indices() {
        let mut s = Screen::new(4, 3);
        let flushed = s.redraw(&[
            line(0, 0, vec![vec!["a".into(), 0.into(), 4.into()]]),
            line(1, 0, vec![vec!["日".into()], vec!["".into()], vec!["b".into()]]),
            line(9, 9, vec![vec!["x".into()]]),
            line(2, 3, vec![vec!["y".into(), 0.into(), u64::MAX.into()]]),
            line(2, 60000, vec![vec!["z".into()]]),
            event("flush", vec![]),
        ]);
        assert!(flushed);
        assert_eq!(s.frame.row_text(0), "aaaa");
        assert_eq!(s.frame.row_text(1), "日b ");
        assert_eq!(s.frame.row_text(2), "   y");
        let scroll = |rows: i64| {
            let args = [1, 0, 3, 0, 4].map(Value::from).into_iter();
            event("grid_scroll", args.chain([rows.into(), 0.into()]).collect())
        };
        s.redraw(&[scroll(1), event("flush", vec![])]);
        assert_eq!((s.frame.row_text(0), s.frame.row_text(1)), ("日b ".into(), "   y".into()));
        s.redraw(&[scroll(-1), scroll(i64::MIN), event("flush", vec![])]);
        assert_eq!((s.frame.row_text(1), s.frame.row_text(2)), ("日b ".into(), "   y".into()));
    }
}
