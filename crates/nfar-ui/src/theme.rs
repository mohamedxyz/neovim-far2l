//! Far's 16 colours. Text and background use different shades of the same name.

use nfar_core::Rgb;
use ratatui::style::{Color, Style};

pub const fn text_rgb(c: Far) -> Rgb {
    Rgb::hex(match c {
        Far::Black => 0x000000,
        Far::Blue => 0x0028a0,
        Far::Green => 0x00a000,
        Far::Cyan => 0x00a0a0,
        Far::Red => 0xa00000,
        Far::Magenta => 0xa000a0,
        Far::Brown => 0xa0a000,
        Far::LightGrey => 0xc0c0c0,
        Far::DarkGrey => 0x808080,
        Far::LightBlue => 0x0055ff,
        Far::LightGreen => 0x00ff00,
        Far::LightCyan => 0x00ffff,
        Far::LightRed => 0xff0000,
        Far::LightMagenta => 0xff00ff,
        Far::Yellow => 0xffff00,
        Far::White => 0xffffff,
    })
}

pub const fn back_rgb(c: Far) -> Rgb {
    Rgb::hex(match c {
        Far::Blue => 0x000080,
        Far::Green => 0x008000,
        Far::Cyan => 0x008080,
        Far::Red => 0x800000,
        Far::Magenta => 0x800080,
        Far::Brown => 0x808000,
        Far::LightBlue => 0x0000ff,
        _ => return text_rgb(c),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Far {
    Black,
    Blue,
    Green,
    Cyan,
    Red,
    Magenta,
    Brown,
    LightGrey,
    DarkGrey,
    LightBlue,
    LightGreen,
    LightCyan,
    LightRed,
    LightMagenta,
    Yellow,
    White,
}

const fn color(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

pub const fn style(text: Far, back: Far) -> Style {
    Style::new().fg(color(text_rgb(text))).bg(color(back_rgb(back)))
}

pub const PANEL: Style = style(Far::LightCyan, Far::Blue);
pub const PANEL_SELECTED: Style = style(Far::Yellow, Far::Blue);
pub const PANEL_CURSOR: Style = style(Far::Black, Far::Cyan);
pub const PANEL_CURSOR_SELECTED: Style = style(Far::Yellow, Far::Cyan);
pub const PANEL_COLUMN_TITLE: Style = style(Far::Yellow, Far::Blue);
pub const PANEL_TITLE: Style = style(Far::LightCyan, Far::Blue);
pub const PANEL_TITLE_ACTIVE: Style = style(Far::Black, Far::Cyan);
pub const PANEL_TOTAL_SELECTED: Style = style(Far::Yellow, Far::Cyan);
pub const MENU: Style = style(Far::White, Far::Cyan);
pub const MENU_HOTKEY: Style = style(Far::Yellow, Far::Cyan);
pub const MENU_CURRENT: Style = style(Far::White, Far::Black);
pub const MENU_CURRENT_HOTKEY: Style = style(Far::Yellow, Far::Black);
/// Quieter text in a list: details and hints.
pub const MENU_DIM: Style = style(Far::LightGrey, Far::Cyan);
pub const MENU_CURRENT_DIM: Style = style(Far::Cyan, Far::Black);
pub const MENU_BAR: Style = style(Far::Black, Far::Cyan);
pub const DIALOG: Style = style(Far::Black, Far::LightGrey);
pub const DIALOG_HOTKEY: Style = style(Far::Yellow, Far::LightGrey);
pub const DIALOG_INPUT: Style = style(Far::Black, Far::Cyan);
pub const DIALOG_BUTTON_CURRENT: Style = style(Far::Black, Far::Cyan);
pub const DIALOG_BUTTON_CURRENT_HOTKEY: Style = style(Far::Yellow, Far::Cyan);
pub const WARN: Style = style(Far::White, Far::Red);
pub const WARN_HOTKEY: Style = style(Far::Yellow, Far::Red);
pub const WARN_BUTTON_CURRENT: Style = style(Far::Black, Far::LightGrey);
pub const KEYBAR_NUMBER: Style = style(Far::LightGrey, Far::Black);
pub const KEYBAR_LABEL: Style = style(Far::Black, Far::Cyan);
pub const COMMAND_LINE: Style = style(Far::LightGrey, Far::Black);
pub const CLOCK: Style = style(Far::Black, Far::Cyan);
/// Far's file highlighting, on the panel background.
pub const PANEL_DIR: Style = style(Far::White, Far::Blue);
pub const PANEL_EXEC: Style = style(Far::LightGreen, Far::Blue);
pub const PANEL_HIDDEN: Style = style(Far::Cyan, Far::Blue);
/// Git's marks beside file names; a conflict stands out wherever it is.
pub const MARK_CONFLICT: Style = style(Far::White, Far::Red);
pub const MARK_MODIFIED: Style = style(Far::Yellow, Far::Blue);
pub const MARK_STAGED: Style = style(Far::LightGreen, Far::Blue);
pub const MARK_UNTRACKED: Style = style(Far::LightGrey, Far::Blue);
/// Light grey would fade into the cursor bar.
pub const MARK_UNTRACKED_CURSOR: Style = style(Far::White, Far::Cyan);
/// Lines that a change has added or removed, and what the user says about them.
pub const LINE_ADDED: Style = style(Far::White, Far::Green);
pub const LINE_REMOVED: Style = style(Far::White, Far::Red);
pub const LINE_NOTE: Style = style(Far::Black, Far::LightGrey);
pub const SHADOW: Style = style(Far::DarkGrey, Far::Black);
