//! vt100 state to `CellGrid`, plus the replies a terminal owes its programs.

use nfar_core::{CellGrid, CursorShape, GridCell, Rgb};
use std::path::PathBuf;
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
    let shown = !screen.hide_cursor() && row < height && screen.scrollback() == 0;
    grid.cursor = shown.then_some((col.min(width - 1), row));
    grid.cursor_shape = match screen.cursor_style() {
        CursorStyle::BlinkUnderline | CursorStyle::SteadyUnderline => CursorShape::Underline,
        CursorStyle::BlinkVerticalBar | CursorStyle::SteadyVerticalBar => CursorShape::Bar,
        _ => CursorShape::Block,
    };
    grid
}

/// The scrollback and the screen as text, without the padding of short lines
/// and with wrapped lines joined.
pub fn text(screen: &mut vt100::Screen) -> String {
    let (rows, cols) = screen.size();
    let (height, history) = (usize::from(rows.get()), screen.scrollback_len());
    let position = screen.scrollback();
    let mut out = String::new();
    let mut top = 0;
    while top < history + height {
        let offset = history.saturating_sub(top);
        screen.set_scrollback(offset);
        let first = top - (history - offset);
        for (y, row) in screen.rows(0, cols.get()).enumerate().skip(first) {
            if screen.row_wrapped(y as u16) {
                out.push_str(&row);
            } else {
                out.push_str(row.trim_end());
                out.push('\n');
            }
        }
        top += height - first;
    }
    screen.set_scrollback(position);
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

/// What is known of a shell that announces its prompts with a marker. Without
/// one (`marker` is `None`) nothing here ever changes.
#[derive(Clone)]
pub struct Prompt {
    marker: Option<String>,
    seen: bool,
    pub busy: bool,
    /// A command line waiting for the first prompt.
    pub queued: Option<Vec<u8>>,
    /// Where the shell last said it was.
    pub cwd: Option<PathBuf>,
}

impl Prompt {
    pub fn new(marker: Option<String>) -> Self {
        Prompt { busy: marker.is_some(), marker, seen: false, queued: None, cwd: None }
    }

    pub fn is_starting(&self) -> bool {
        self.marker.is_some() && !self.seen
    }

    /// A line was handed to the shell.
    pub fn entered(&mut self) {
        self.busy = self.marker.is_some();
    }
}

/// Answers status queries; some shells wait for them before showing a prompt.
/// Also watches for the prompt marker.
#[derive(Clone)]
pub struct Replies {
    pub input: Sender<crate::Input>,
    pub prompt: Prompt,
}

/// The OSC number of the prompt marker, followed by a per-shell token so that
/// text printed by a program is not taken for one, and the current directory.
pub const MARKER_OSC: &str = "7791";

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
        let _ = self.input.send(crate::Input::Bytes(reply.into_bytes()));
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        let [number, token, dir @ ..] = params else { return };
        let prompt = &mut self.prompt;
        let ours = prompt.marker.as_ref().is_some_and(|m| m.as_bytes() == *token);
        if *number == MARKER_OSC.as_bytes() && ours {
            prompt.seen = true;
            // A `;` in the directory's name has split it.
            let dir = String::from_utf8(dir.join(&b';')).unwrap_or_default();
            prompt.cwd = (!dir.is_empty()).then(|| dir.into());
            match prompt.queued.take() {
                Some(line) => drop(self.input.send(crate::Input::Bytes(line))),
                None => prompt.busy = false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_covers_scrollback_and_joins_wrapped_lines() {
        let size = |n| std::num::NonZeroU16::new(n).unwrap();
        for lines in [0, 1, 2, 3, 4, 7, 9, 30] {
            let mut parser = vt100::Parser::new(size(4), size(10), 100);
            let mut want = String::new();
            for i in 0..lines {
                let line = if i % 5 == 1 { format!("{i} a long line") } else { format!("{i}") };
                parser.process(format!("{line}\r\n").as_bytes());
                want += &(line + "\n");
            }
            parser.screen_mut().set_scrollback(2);
            let before = parser.screen().scrollback();
            let want = if want.is_empty() { "\n" } else { &want };
            assert_eq!(text(parser.screen_mut()), want);
            assert_eq!(parser.screen().scrollback(), before);
        }
    }

    #[test]
    fn only_our_marker_ends_busy_and_releases_the_queued_line() {
        let (input, sent) = std::sync::mpsc::channel();
        let replies = Replies { input, prompt: Prompt::new(Some("t0k".into())) };
        let one = std::num::NonZeroU16::MIN;
        let mut parser = vt100::Parser::new_with_callbacks(one, one, 0, replies);
        parser.callbacks_mut().prompt.queued = Some(b"ls\r".to_vec());
        parser.process(b"\x1b]7791;other\x07\x1b]0;t0k\x07");
        assert!(parser.callbacks().prompt.is_starting() && parser.callbacks().prompt.busy);
        parser.process(b"\x1b]7791;t0k\x07");
        assert!(parser.callbacks().prompt.busy, "now running the queued line");
        assert!(matches!(sent.try_recv(), Ok(crate::Input::Bytes(b)) if b == b"ls\r"));
        assert_eq!(parser.callbacks().prompt.cwd, None);
        parser.process(b"\x1b]7791;t0k;C:\\a;b\x1b\\");
        assert_eq!(parser.callbacks().prompt.cwd, Some("C:\\a;b".into()));
        assert!(!parser.callbacks().prompt.busy && !parser.callbacks().prompt.is_starting());
    }
}
