//! Screens compared with `tests/golden`. Rewrite them with `UPDATE_GOLDEN=1`.
// The stored screens have the Unix prompt.
#![cfg(unix)]

mod common;

use common::*;
use nfar_core::{KeyCode, KeyModifiers, Progress, Side, ViewMode};
use nfar_ui::{Dialog, InputLine, ScreenView, TopMenu, draw_screen, theme};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use std::fmt::Write;
use std::path::PathBuf;

const CYAN: Color = Color::Rgb(0, 0x80, 0x80);
const LEGEND: [(char, &str, Style); 17] = [
    ('.', "panel", theme::PANEL),
    ('y', "selected, column title", theme::PANEL_SELECTED),
    ('c', "cursor, active title, input, clock", theme::PANEL_CURSOR),
    ('Y', "yellow on cyan", theme::PANEL_CURSOR_SELECTED),
    ('d', "folder", theme::PANEL_DIR),
    ('x', "executable", theme::PANEL_EXEC),
    ('h', "hidden", theme::PANEL_HIDDEN),
    ('m', "menu, cursor on folder", theme::MENU),
    ('k', "menu current", theme::MENU_CURRENT),
    ('K', "menu current hotkey", theme::MENU_CURRENT_HOTKEY),
    ('g', "dialog", theme::DIALOG),
    ('G', "dialog hotkey", theme::DIALOG_HOTKEY),
    ('r', "warning", theme::WARN),
    ('R', "warning hotkey", theme::WARN_HOTKEY),
    ('n', "key number, command line", theme::KEYBAR_NUMBER),
    ('s', "shadow", theme::SHADOW),
    ('X', "cursor on executable", theme::PANEL_EXEC.bg(CYAN)),
];

fn colours(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| {
                    let cell = &buf[(x, y)];
                    LEGEND
                        .iter()
                        .find(|(_, _, s)| s.fg == Some(cell.fg) && s.bg == Some(cell.bg))
                        .map_or('?', |(c, ..)| *c)
                })
                .collect()
        })
        .collect()
}

fn check(name: &str, buf: &Buffer) {
    let mut actual = String::new();
    for line in text_of(buf) {
        writeln!(actual, "{line}").unwrap();
    }
    actual.push_str("--- colours ---\n");
    for line in colours(buf) {
        assert!(!line.contains('?'), "{name}: style outside the theme: {line}");
        writeln!(actual, "{line}").unwrap();
    }
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.txt"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
    } else {
        let expected = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(actual, expected, "{name} differs; UPDATE_GOLDEN=1 rewrites it");
    }
}

fn screen(w: u16, h: u16, left: ViewMode, right: ViewMode, selected: bool) -> Buffer {
    let mut a = panel(left);
    let b = panel(right);
    a.cursor = 3;
    if selected {
        a.selected = ["docs", "build.sh", "Cargo.lock"].into_iter().map(Into::into).collect();
    }
    let line = InputLine::new("cargo test");
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    let view = ScreenView {
        panels: [&a, &b],
        visible: [true; 2],
        active: Side::Left,
        command_line: &line,
        shell: None,
        modifiers: KeyModifiers::NONE,
        labels: None,
        clock: "18:27",
    };
    draw_screen(area, &mut buf, &view);
    buf
}

fn progress() -> Progress {
    Progress {
        current: "/home/me/projects/nfar/Cargo.lock".into(),
        target: "/mnt/backup/a/rather/deeply/nested/folder/that/goes/on/and/on/Cargo.lock".into(),
        file_done: 120_000,
        file_total: 280_000,
        bytes_done: 1_420_000,
        bytes_total: 2_000_000,
        files_done: 3,
        files_total: 7,
    }
}

#[test]
fn main_screen() {
    use ViewMode::{Brief, Full, Medium};
    check("main_80x24", &screen(80, 24, Medium, Medium, false));
    check("main_120x40", &screen(120, 40, Medium, Medium, false));
    check("views_80x24", &screen(80, 24, Full, Brief, true));
    check("views_120x40", &screen(120, 40, Brief, Full, true));
}

#[test]
fn menus() {
    for (w, h) in [(80, 24), (120, 40)] {
        let (a, b) = (panel(ViewMode::Medium), panel(ViewMode::Full));
        let mut buf = screen(w, h, ViewMode::Medium, ViewMode::Full, false);
        TopMenu::with_panels(Side::Left, [&a, &b]).draw(buf.area, &mut buf);
        check(&format!("menu_left_{w}x{h}"), &buf);

        let mut buf = screen(w, h, ViewMode::Medium, ViewMode::Full, false);
        let mut menu = TopMenu::new(Side::Left);
        menu.key(key(KeyCode::Right));
        menu.draw(buf.area, &mut buf);
        check(&format!("menu_files_{w}x{h}"), &buf);
    }
}

#[test]
fn dialogs() {
    let lines = ["Do you wish to delete".into(), "3 items".into()];
    for (w, h) in [(80, 24), (120, 40)] {
        let cases = [
            ("mkdir", Dialog::input("Make folder", "Create the folder", "", &["OK", "Cancel"])),
            (
                "copy",
                Dialog::input("Copy", "Copy 3 items to:", "/mnt/backup/", &["&Copy", "Cancel"]),
            ),
            ("delete", Dialog::message("Delete", &lines, &["&Delete", "&Cancel"], true)),
            ("progress", Dialog::progress("Copy", "Copying the file", &progress())),
        ];
        for (name, dialog) in cases {
            let mut buf = screen(w, h, ViewMode::Medium, ViewMode::Medium, false);
            dialog.draw(buf.area, &mut buf);
            check(&format!("{name}_{w}x{h}"), &buf);
        }
    }
}
