//! Screens compared with `tests/golden`. Rewrite them with `UPDATE_GOLDEN=1`.
// The stored screens have the Unix prompt.
#![cfg(unix)]

mod common;

use common::*;
use nfar_core::{
    KeyCode, KeyModifiers, Mark, PanelState, PickItem, Preview, Progress, Side, ViewMode,
};
use nfar_ui::{
    Dialog, Field, Form, InputLine, LineLook, Picker, ReviewLine, ReviewRow, ReviewScreen,
    ScreenView, TopMenu, draw_screen, theme,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use std::fmt::Write;
use std::path::PathBuf;

const CYAN: Color = Color::Rgb(0, 0x80, 0x80);
const LEGEND: [(char, &str, Style); 23] = [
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
    ('q', "quiet text in a list", theme::MENU_DIM),
    ('Q', "quiet text in the current row", theme::MENU_CURRENT_DIM),
    ('u', "untracked mark", theme::MARK_UNTRACKED),
    ('+', "added line", theme::LINE_ADDED),
    ('-', "removed line", theme::LINE_REMOVED),
    ('b', "key label", theme::KEYBAR_LABEL),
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
        preview: None,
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

fn found() -> Vec<PickItem> {
    let item = |text: &str, detail: &str, matched: &[(usize, usize)]| PickItem {
        text: text.into(),
        detail: detail.into(),
        matched: matched.iter().map(|&(a, b)| a..b).collect(),
    };
    let deep = "crates/nfar-ui/tests/golden/a-rather-long-folder-name/another/main_screen.rs";
    let mut items = vec![
        item("src/main.rs", "bookmark", &[(4, 8)]),
        item("crates/nfar/src/main.rs", "12 KB", &[(16, 20)]),
        item(deep, "", &[(deep.len() - 14, deep.len() - 10)]),
        item("日本語のとても長いファイル名/日本語のとても長いファイル名/main.txt", "1", &[]),
        item(
            "let main = the_beginning_of_a_very_long_line_of_code(with, many, more);",
            "42",
            &[(4, 8)],
        ),
    ];
    items.extend((1..=40).map(|i| item(&format!("src/bin/main{i:02}.rs"), "", &[(8, 12)])));
    items
}

#[test]
fn pickers() {
    for (w, h) in [(80, 24), (120, 40), (40, 10)] {
        let mut full = Picker::new("Find a file", "Type a part of the name");
        full.paste("main");
        full.set_items(found(), false);
        full.set_status("45 files, still looking");
        full.key(key(KeyCode::Down));
        let mut empty = Picker::new("Folders", "Type a part of the name");
        empty.set_status("Nothing found");
        let mut browse = Picker::new("Search results", "").without_input();
        browse.set_items(found(), true);
        for (name, picker) in [("picker", full), ("picker_empty", empty), ("picker_browse", browse)]
        {
            let mut buf = screen(w, h, ViewMode::Medium, ViewMode::Medium, false);
            picker.draw(buf.area, &mut buf);
            check(&format!("{name}_{w}x{h}"), &buf);
        }
    }
}

#[test]
fn forms() {
    let fields = |name: &str| {
        vec![
            Field::Text { label: "File mask:".into(), value: name.into() },
            Field::Text { label: "Containing text:".into(), value: String::new() },
            Field::Check { label: "&Case sensitive".into(), on: false },
            Field::Check { label: "&Whole words".into(), on: true },
        ]
    };
    for (w, h) in [(80, 24), (120, 40), (40, 10)] {
        let mut form = Form::new("Search in files", fields("*.rs"), &["&Find", "&Cancel"]);
        let mut buf = screen(w, h, ViewMode::Medium, ViewMode::Medium, false);
        form.draw(buf.area, &mut buf);
        check(&format!("form_{w}x{h}"), &buf);

        for _ in 0..2 {
            form.key(key(KeyCode::Down));
        }
        let mut buf = screen(w, h, ViewMode::Medium, ViewMode::Medium, false);
        form.draw(buf.area, &mut buf);
        check(&format!("form_check_{w}x{h}"), &buf);
    }
    let form = Form::new("Nothing to ask", Vec::new(), &["OK"]);
    let mut buf = screen(80, 24, ViewMode::Medium, ViewMode::Medium, false);
    form.draw(buf.area, &mut buf);
    check("form_empty_80x24", &buf);
}

/// A panel in a Git tree, with one of each mark.
fn in_git(view: ViewMode, cursor: usize) -> PanelState {
    let mut p = panel(view);
    p.note = "main +2 *".into();
    p.marks = [
        ("..", Mark::Modified),
        ("docs", Mark::Modified),
        ("src", Mark::Conflict),
        ("a very long file name that does not fit.txt", Mark::Untracked),
        ("build.sh", Mark::Staged),
        ("Cargo.toml", Mark::Modified),
        ("README.md", Mark::Untracked),
        ("日本語のとても長いファイル名.txt", Mark::Staged),
    ]
    .into_iter()
    .map(|(name, mark)| (name.into(), mark))
    .collect();
    p.cursor = cursor;
    p
}

fn shown(a: &PanelState, b: &PanelState, preview: Option<(&Preview, usize)>) -> Buffer {
    let line = InputLine::new("");
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    let view = ScreenView {
        panels: [a, b],
        visible: [true; 2],
        active: Side::Left,
        command_line: &line,
        shell: None,
        preview,
        modifiers: KeyModifiers::NONE,
        labels: None,
        clock: "18:27",
    };
    draw_screen(area, &mut buf, &view);
    buf
}

#[test]
fn git_marks() {
    use ViewMode::{Brief, Full, Medium};
    // The cursor on a modified file, and on an untracked one.
    check("marks_80x24", &shown(&in_git(Medium, 8), &in_git(Full, 0), None));
    check("marks_brief_80x24", &shown(&in_git(Brief, 10), &in_git(Medium, 0), None));
}

#[test]
fn quick_view() {
    let text = Preview {
        title: "main.rs".into(),
        info: "text, 12 KB".into(),
        lines: (1..=40)
            .map(|i| format!("{i:3}  let x = \"日本語 and a line too long\";"))
            .collect(),
        cut: true,
    };
    let left = panel(ViewMode::Medium);
    check("preview_80x24", &shown(&left, &left, Some((&text, 5))));
}

#[test]
fn commands_menu() {
    for height in [24, 12] {
        let mut buf = screen(80, height, ViewMode::Medium, ViewMode::Medium, false);
        let mut menu = TopMenu::new(Side::Left);
        menu.key(key(KeyCode::Right));
        menu.key(key(KeyCode::Right));
        menu.draw(buf.area, &mut buf);
        check(&format!("menu_commands_80x{height}"), &buf);
    }
}

#[test]
fn review() {
    let row = |mark, name: &str, counts: &str| ReviewRow {
        mark,
        name: name.into(),
        counts: counts.into(),
        ..Default::default()
    };
    let line = |look, number, text: &str| ReviewLine { look, number, text: text.into() };
    let mut screen = ReviewScreen {
        title: "agent since main".into(),
        totals: "1 of 4 reviewed, 1 note".into(),
        rows: vec![
            ReviewRow { warning: true, ..row("!", "src/both.rs", "+4") },
            ReviewRow { reviewed: true, ..row("A", "src/new.rs", "+120") },
            ReviewRow { noted: true, ..row("M", "src/a/long/way/down/to/日本語.rs", "+12 -3") },
            row("D", "README.md", "-80"),
        ],
        name: "src/a/long/way/down/to/日本語.rs".into(),
        lines: vec![
            line(LineLook::Hunk, None, "fn main() {"),
            line(LineLook::Same, Some(9), "    let x = 1;"),
            line(LineLook::Removed, Some(10), "    old(x);"),
            line(
                LineLook::Added,
                Some(10),
                "    new(x, \"日本語\", \"a line that is too long for this\");",
            ),
            line(LineLook::Note, None, "Why?"),
        ],
        row: 1,
        ..Default::default()
    };
    for (width, height, reading) in [(80, 12, false), (80, 12, true), (120, 12, true)] {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        (screen.reading, screen.line) = (reading, 2);
        screen.draw(area, &mut buf, "18:24");
        let how = if reading { "reading_" } else { "" };
        check(&format!("review_{how}{width}x{height}"), &buf);
    }
}
