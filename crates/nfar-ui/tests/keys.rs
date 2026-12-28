//! Keyboard behaviour of dialogs, menus and the input line.

mod common;

use common::*;
use nfar_core::{Command, KeyCode as K, KeyModifiers as M, Progress, Side, SortMode, ViewMode};
use nfar_ui::{Dialog, DialogResult as D, InputLine, ListMenu, ListResult, MenuResult, TopMenu};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect};

fn typed(line: &mut InputLine, s: &str) {
    for c in s.chars() {
        assert!(line.key(key(K::Char(c))));
    }
}

#[test]
fn input_editing() {
    let mut line = InputLine::new("one two");
    typed(&mut line, " three");
    assert!(line.key(chord(K::Left, M::CONTROL)));
    typed(&mut line, "_");
    assert_eq!(line.text(), "one two _three");
    line.key(key(K::Home));
    line.key(chord(K::Right, M::CONTROL));
    line.key(key(K::Delete));
    assert_eq!(line.text(), "one wo _three");
    line.key(key(K::End));
    line.key(chord(K::Backspace, M::CONTROL));
    assert_eq!(line.text(), "one wo ");
    line.key(chord(K::Char('y'), M::CONTROL));
    assert_eq!(line.text(), "");
    line.key(key(K::Backspace));
    line.key(key(K::Delete));
    assert!(!line.key(key(K::F(5))));
    assert!(!line.key(key(K::Enter)));
    assert!(!line.key(chord(K::Char('u'), M::CONTROL)));
    assert!(!line.key(chord(K::Char('x'), M::ALT)));
}

#[test]
fn input_moves_by_grapheme() {
    let mut line = InputLine::new("ae\u{301}語");
    line.key(key(K::Left));
    line.key(key(K::Backspace));
    assert_eq!(line.text(), "a語");
    line.insert("x\r\ny\tz\x1b");
    assert_eq!(line.text(), "ax y z 語");
    line.clear();
    assert_eq!(line.text(), "");
}

#[test]
fn input_dialog() {
    let new = || Dialog::input("Copy", "Copy to:", "/tmp/x", &["&Copy", "Cancel"]);
    let done = |d: &mut Dialog| d.key(key(K::Enter));

    let mut d = new();
    assert_eq!(done(&mut d), D::Button(0, "/tmp/x".into()));
    // Typing replaces the selected value, moving keeps it.
    d.key(key(K::Char('a')));
    d.key(key(K::Char('b')));
    assert_eq!(done(&mut d), D::Button(0, "ab".into()));
    let mut d = new();
    d.key(key(K::Left));
    d.key(key(K::Char('_')));
    assert_eq!(done(&mut d), D::Button(0, "/tmp/_x".into()));
    let mut d = new();
    d.key(key(K::Backspace));
    assert_eq!(done(&mut d), D::Button(0, "".into()));
    let mut d = new();
    d.paste("/a\nb");
    assert_eq!(done(&mut d), D::Button(0, "/a b".into()));

    // Plain letters type, Alt+letter presses.
    let mut d = new();
    assert_eq!(d.key(key(K::Char('c'))), D::Open);
    assert_eq!(d.key(chord(K::Char('c'), M::ALT)), D::Button(0, "c".into()));
    assert_eq!(d.key(key(K::Esc)), D::Cancelled);

    // Input, Copy, Cancel, and round again.
    let mut d = new();
    d.key(key(K::Tab));
    d.key(key(K::Right));
    assert_eq!(d.key(key(K::Char(' '))), D::Button(1, "/tmp/x".into()));
    d.key(key(K::Tab));
    d.key(key(K::Char('z')));
    assert_eq!(done(&mut d), D::Button(0, "z".into()));
    d.key(chord(K::BackTab, M::SHIFT));
    assert_eq!(done(&mut d), D::Button(1, "z".into()));
}

#[test]
fn message_dialog() {
    let mut d = Dialog::message("Delete", &[], &["&Delete", "&All", "Cancel"], true);
    assert_eq!(d.key(key(K::Enter)), D::Button(0, "".into()));
    assert_eq!(d.key(key(K::Char('A'))), D::Button(1, "".into()));
    d.key(key(K::Left));
    assert_eq!(d.key(key(K::Enter)), D::Button(2, "".into()));
    d.key(key(K::Down));
    d.key(key(K::Tab));
    assert_eq!(d.key(key(K::Char(' '))), D::Button(1, "".into()));
    assert_eq!(d.key(key(K::Char('z'))), D::Open);

    let mut p = Dialog::progress("Copy", "Copying", &Progress::default());
    assert_eq!(p.key(key(K::Enter)), D::Button(0, "".into()));
    assert_eq!(p.key(key(K::Esc)), D::Cancelled);
    p.set_progress(&Progress { files_done: 1, files_total: 2, ..Default::default() });
    let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
    assert_eq!(p.draw(buf.area, &mut buf), None);
    assert!(text_of(&buf).join("\n").contains("Files: 1 of 2"));
}

#[test]
fn long_text_leaves_the_buttons_visible() {
    let lines: Vec<String> = (0..50).map(|i| format!("line {i}")).collect();
    let d = Dialog::message("Errors", &lines, &["Retry", "Skip"], true);
    let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
    d.draw(buf.area, &mut buf);
    let all = text_of(&buf).join("\n");
    assert!(all.contains("{ Retry } [ Skip ]"), "{all}");
}

#[test]
fn top_menu() {
    let mut m = TopMenu::new(Side::Right);
    assert_eq!(
        m.key(key(K::Enter)),
        MenuResult::Chosen(Command::SetView(ViewMode::Brief), Some(Side::Right))
    );
    assert_eq!(
        m.key(key(K::Char('s'))),
        MenuResult::Chosen(Command::SetSort(SortMode::Size), Some(Side::Right))
    );
    // Right of the right menu is the left one; Up wraps to its last item.
    m.key(key(K::Right));
    m.key(key(K::Up));
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::ChangeDrive, Some(Side::Left)));
    m.key(key(K::Right));
    m.key(key(K::Down));
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::Edit, None));
    // Dividers are stepped over.
    m.key(key(K::End));
    for _ in 0..3 {
        m.key(key(K::Up));
    }
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::Undo, None));
    // Esc closes the drop-down, then the bar. Bar letters open menus.
    assert_eq!(m.key(key(K::Esc)), MenuResult::Open);
    assert_eq!(m.key(key(K::Char('o'))), MenuResult::Open);
    assert_eq!(m.key(key(K::Char('q'))), MenuResult::Chosen(Command::Quit, None));
    m.key(key(K::Esc));
    assert_eq!(m.key(key(K::Esc)), MenuResult::Closed);
    assert_eq!(TopMenu::new(Side::Left).key(key(K::F(10))), MenuResult::Closed);
}

#[test]
fn commands_menu_finds_things() {
    let commands = || {
        let mut m = TopMenu::new(Side::Left);
        m.key(key(K::Right));
        m.key(key(K::Right));
        m
    };
    for (letter, command) in [
        ('f', Command::FindFile),
        ('i', Command::SearchText),
        ('l', Command::Folders),
        ('b', Command::Bookmark),
    ] {
        assert_eq!(commands().key(key(K::Char(letter))), MenuResult::Chosen(command, None));
    }
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    let shortcuts = vec![(Command::Folders, None, "Ctrl-G".into())];
    commands().with_shortcuts(shortcuts).draw(area, &mut buf);
    let rows = text_of(&buf);
    let at = |label| rows.iter().position(|r| r.contains(label)).unwrap();
    let first = at("Find a file");
    let wanted = [
        ("Find a file", "Ctrl-P"),
        ("Search in files", "Alt-F7"),
        ("Folders", "Ctrl-G"),
        ("Bookmark this folder", "Ctrl-D"),
    ];
    for (i, (label, shortcut)) in wanted.into_iter().enumerate() {
        assert_eq!(at(label), first + i);
        assert!(rows[first + i].contains(shortcut), "{}", rows[first + i]);
    }
}

/// Every item of the longest menu can be reached and clicked on a low screen.
#[test]
fn low_menus_scroll() {
    let area = Rect::new(0, 0, 80, 10);
    let mut m = TopMenu::new(Side::Left);
    m.key(key(K::Right));
    m.key(key(K::Right));
    let mut buf = Buffer::empty(area);
    let mut seen = |m: &TopMenu| {
        buf.reset();
        m.draw(area, &mut buf);
        text_of(&buf).join("\n")
    };
    let top = seen(&m);
    assert!(top.contains("User menu") && top.contains('▼') && !top.contains('▲'), "{top}");
    m.key(key(K::End));
    let bottom = seen(&m);
    assert!(bottom.contains("Go to root") && bottom.contains('▲') && !bottom.contains('▼'));
    let y = bottom.lines().position(|r| r.contains("Go to root")).unwrap() as u16;
    let x = bottom.lines().nth(usize::from(y)).unwrap().find("Go to").unwrap() as u16;
    let click = mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    assert_eq!(m.mouse(area, click), MenuResult::Chosen(Command::GoRoot, None));
}

#[test]
fn list_menu() {
    let items = ["&make".into(), "&test && run".into(), "plain".into()];
    let mut l = ListMenu::new("User menu", &items);
    assert_eq!(l.key(key(K::Char('t'))), ListResult::Chosen(1));
    assert_eq!(l.key(key(K::Up)), ListResult::Open);
    assert_eq!(l.key(key(K::Enter)), ListResult::Chosen(2));
    assert_eq!(l.key(key(K::Esc)), ListResult::Closed);
    let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
    l.draw(buf.area, &mut buf);
    let all = text_of(&buf).join("\n");
    assert!(all.contains("test && run") && all.contains("User menu"), "{all}");

    let mut empty = ListMenu::new("User menu", &[]);
    assert_eq!(empty.key(key(K::Enter)), ListResult::Open);
    assert_eq!(empty.key(key(K::Down)), ListResult::Open);
}

const AREA: Rect = Rect::new(0, 0, 80, 24);

fn click(x: u16, y: u16) -> nfar_core::MouseEvent {
    mouse(MouseEventKind::Down(MouseButton::Left), x, y)
}

fn wheel(down: bool) -> nfar_core::MouseEvent {
    let kind = if down { MouseEventKind::ScrollDown } else { MouseEventKind::ScrollUp };
    mouse(kind, 0, 0)
}

/// Screen position of `needle`, in columns.
fn find(buf: &Buffer, needle: &str) -> (u16, u16) {
    text_of(buf)
        .iter()
        .zip(0..)
        .find_map(|(row, y)| {
            row.find(needle).map(|i| (nfar_core::text::width(&row[..i]) as u16, y))
        })
        .unwrap_or_else(|| panic!("{needle} is not on screen"))
}

#[test]
fn dialog_mouse() {
    let mut d = Dialog::input("Copy", "Copy to:", "/tmp/x", &["&Copy", "Cancel"]);
    let mut buf = Buffer::empty(AREA);
    d.draw(AREA, &mut buf);
    let (x, y) = find(&buf, "[ Cancel ]");
    for at in [x, x + 9] {
        assert_eq!(d.mouse(AREA, click(at, y)), D::Button(1, "/tmp/x".into()));
    }
    assert_eq!(d.mouse(AREA, click(x + 10, y)), D::Open);
    assert_eq!(d.mouse(AREA, click(0, 0)), D::Open);
    let (x, y) = find(&buf, "{ Copy }");
    assert_eq!(d.mouse(AREA, click(x, y)), D::Button(0, "/tmp/x".into()));
    // Clicking the input deselects it and places the cursor.
    let (x, y) = find(&buf, "/tmp/x");
    assert_eq!(d.mouse(AREA, click(x + 4, y)), D::Open);
    d.key(key(K::Char('_')));
    assert_eq!(d.key(key(K::Enter)), D::Button(0, "/tmp_/x".into()));
    d.mouse(AREA, click(x + 30, y));
    d.key(key(K::Char('!')));
    assert_eq!(d.key(key(K::Enter)), D::Button(0, "/tmp_/x!".into()));
}

#[test]
fn clicking_scrolled_input_does_not_jump() {
    let value: String = ('a'..='z').cycle().take(100).collect();
    let mut d = Dialog::input("T", "p", &value, &["OK"]);
    let mut buf = Buffer::empty(AREA);
    let (end, y) = d.draw(AREA, &mut buf).unwrap();
    let before = text_of(&buf);
    d.mouse(AREA, click(end - 10, y));
    assert_eq!(d.draw(AREA, &mut buf), Some((end - 10, y)));
    assert_eq!(text_of(&buf), before);
}

#[test]
fn menu_mouse() {
    let mut m = TopMenu::new(Side::Left);
    let mut buf = Buffer::empty(AREA);
    let at = |m: &TopMenu, buf: &mut Buffer, needle| {
        m.draw(AREA, buf);
        find(buf, needle)
    };
    let (x, y) = at(&m, &mut buf, "Full");
    assert_eq!(
        m.mouse(AREA, click(x, y)),
        MenuResult::Chosen(Command::SetView(ViewMode::Full), Some(Side::Left))
    );
    let (x, y) = at(&m, &mut buf, "Commands");
    assert_eq!(m.mouse(AREA, click(x, y)), MenuResult::Open);
    let (x, y) = at(&m, &mut buf, "Swap panels");
    assert_eq!(m.mouse(AREA, click(x, y)), MenuResult::Chosen(Command::SwapPanels, None));
    // The divider above it does nothing.
    assert_eq!(m.mouse(AREA, click(x, y - 1)), MenuResult::Open);
    m.mouse(AREA, wheel(true));
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::TogglePanels, None));
    assert_eq!(m.mouse(AREA, click(70, 20)), MenuResult::Closed);
    assert_eq!(m.mouse(AREA, click(79, 0)), MenuResult::Closed);
}

#[test]
fn list_mouse() {
    let items: Vec<String> = (0..40).map(|i| format!("item {i:02}")).collect();
    let mut l = ListMenu::new("User menu", &items);
    for _ in 0..30 {
        l.mouse(AREA, wheel(true));
    }
    let mut buf = Buffer::empty(AREA);
    l.draw(AREA, &mut buf);
    let (x, y) = find(&buf, "item 20");
    assert_eq!(l.mouse(AREA, click(x, y)), ListResult::Chosen(20));
    l.mouse(AREA, wheel(false));
    assert_eq!(l.key(key(K::Enter)), ListResult::Chosen(19));
    assert_eq!(l.mouse(AREA, click(0, 0)), ListResult::Closed);
}
