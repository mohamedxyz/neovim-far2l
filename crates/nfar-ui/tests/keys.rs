//! Keyboard behaviour of dialogs, menus and the input line.

mod common;

use common::*;
use nfar_core::{Command, KeyCode as K, KeyModifiers as M, Progress, Side, SortMode, ViewMode};
use nfar_ui::{Dialog, DialogResult as D, InputLine, ListMenu, ListResult, MenuResult, TopMenu};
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
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::ToggleLeft, Some(Side::Left)));
    m.key(key(K::Right));
    m.key(key(K::Down));
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::Edit, None));
    // Dividers are stepped over.
    m.key(key(K::End));
    for _ in 0..3 {
        m.key(key(K::Up));
    }
    assert_eq!(m.key(key(K::Enter)), MenuResult::Chosen(Command::Wipe, None));
    // Esc closes the drop-down, then the bar. Bar letters open menus.
    assert_eq!(m.key(key(K::Esc)), MenuResult::Open);
    assert_eq!(m.key(key(K::Char('o'))), MenuResult::Open);
    assert_eq!(m.key(key(K::Char('q'))), MenuResult::Chosen(Command::Quit, None));
    m.key(key(K::Esc));
    assert_eq!(m.key(key(K::Esc)), MenuResult::Closed);
    assert_eq!(TopMenu::new(Side::Left).key(key(K::F(10))), MenuResult::Closed);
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
