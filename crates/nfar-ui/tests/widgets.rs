//! Keyboard and mouse behaviour of the picker and the form.

mod common;

use common::*;
use nfar_core::{KeyCode as K, KeyModifiers as M, PickItem};
use nfar_ui::{
    Field, Form, FormResult as F, LineLook, PickResult as P, Picker, ReviewLine, ReviewRow,
    ReviewScreen, ReviewSpot,
};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect};

const AREA: Rect = Rect::new(0, 0, 80, 24);

fn items(n: usize) -> Vec<PickItem> {
    (0..n).map(|i| PickItem { text: format!("item{i:05}"), ..Default::default() }).collect()
}

fn picker(n: usize) -> Picker {
    let mut p = Picker::new("Find", "type");
    p.set_items(items(n), true);
    p
}

/// Where `needle` starts on screen.
fn find(buf: &Buffer, needle: &str) -> Option<(u16, u16)> {
    text_of(buf).iter().enumerate().find_map(|(y, row)| {
        let at = row.find(needle)?;
        Some((row[..at].chars().count() as u16, y as u16))
    })
}

fn screen_of(p: &Picker) -> Buffer {
    let mut buf = Buffer::empty(AREA);
    p.draw(AREA, &mut buf);
    buf
}

fn click(at: (u16, u16)) -> nfar_core::MouseEvent {
    mouse(MouseEventKind::Down(MouseButton::Left), at.0, at.1)
}

/// The index of the item under the cursor.
fn current(p: &mut Picker) -> usize {
    match p.key(key(K::Enter)) {
        P::Chosen(i) => i,
        other => panic!("{other:?}"),
    }
}

#[test]
fn picker_moves() {
    let mut p = picker(100);
    screen_of(&p);
    p.key(key(K::Up));
    assert_eq!(current(&mut p), 99);
    p.key(key(K::Down));
    assert_eq!(current(&mut p), 0);
    p.key(chord(K::Char('n'), M::CONTROL));
    p.key(chord(K::Char('n'), M::CONTROL));
    p.key(chord(K::Char('p'), M::CONTROL));
    assert_eq!(current(&mut p), 1);
    // 19 rows high: borders, input and divider leave 15.
    p.key(key(K::PageDown));
    assert_eq!(current(&mut p), 16);
    p.key(key(K::PageUp));
    p.key(key(K::PageUp));
    assert_eq!(current(&mut p), 0);
    p.key(chord(K::End, M::CONTROL));
    assert_eq!(current(&mut p), 99);
    // Plain Home and End are the input line's.
    p.key(key(K::Home));
    assert_eq!(current(&mut p), 99);
    p.key(chord(K::Home, M::CONTROL));
    p.key(key(K::End));
    assert_eq!(current(&mut p), 0);
    assert_eq!(p.key(key(K::Esc)), P::Closed);

    let mut p = picker(100).without_input();
    p.key(key(K::End));
    assert_eq!(current(&mut p), 99);
    p.key(key(K::Home));
    assert_eq!(current(&mut p), 0);
}

#[test]
fn picker_typing() {
    let mut p = picker(100);
    assert_eq!(p.text(), "");
    assert_eq!(p.key(key(K::Char('a'))), P::Typed("a".into()));
    assert_eq!(p.key(key(K::Char('b'))), P::Typed("ab".into()));
    assert_eq!(p.key(key(K::Left)), P::Open);
    assert_eq!(p.key(key(K::End)), P::Open);
    assert_eq!(p.key(key(K::F(5))), P::Open);
    assert_eq!(p.paste("c\nd"), P::Typed("abc d".into()));
    assert_eq!(p.text(), "abc d");
    assert_eq!(p.paste(""), P::Open);
    assert_eq!(p.key(chord(K::Char('y'), M::CONTROL)), P::Typed("".into()));
    assert_eq!(p.key(key(K::Backspace)), P::Open);

    let mut p = picker(3).without_input();
    assert_eq!(p.key(key(K::Char('a'))), P::Open);
    assert_eq!(p.paste("abc"), P::Open);
    assert_eq!(p.text(), "");
}

/// New text starts from the top; the items come later, perhaps in pieces.
#[test]
fn picker_typing_returns_to_the_top() {
    for paste in [false, true] {
        let mut p = picker(100);
        p.key(chord(K::End, M::CONTROL));
        screen_of(&p);
        let result = if paste { p.paste("x") } else { p.key(key(K::Char('x'))) };
        assert_eq!(result, P::Typed("x".into()));
        assert!(find(&screen_of(&p), "item00000").is_some());
        p.set_items(Vec::new(), false);
        p.set_items(items(5), false);
        p.set_items(items(80), false);
        assert!(find(&screen_of(&p), "item00000").is_some());
        assert_eq!(current(&mut p), 0);
    }
    // Keys that leave the text alone leave the cursor alone.
    let mut p = picker(100);
    p.key(key(K::Down));
    p.key(key(K::Left));
    p.key(key(K::Backspace));
    assert_eq!(current(&mut p), 1);
}

#[test]
fn picker_items() {
    let mut p = picker(0);
    assert_eq!(p.key(key(K::Enter)), P::Open);
    for code in [K::Up, K::Down, K::PageUp, K::PageDown] {
        assert_eq!(p.key(key(code)), P::Open);
    }
    p.push_items(items(10));
    p.key(chord(K::End, M::CONTROL));
    p.push_items(items(10));
    assert_eq!(current(&mut p), 9);
    p.set_items(items(30), false);
    assert_eq!(current(&mut p), 9);
    p.set_items(items(4), false);
    assert_eq!(current(&mut p), 3);
    p.set_items(items(30), true);
    assert_eq!(current(&mut p), 0);
}

#[test]
fn picker_deletes() {
    let shift = chord(K::Delete, M::SHIFT);
    let mut p = picker(3);
    assert_eq!(p.key(key(K::Delete)), P::Open);
    assert_eq!(p.key(shift), P::Open);

    let mut p = picker(3).with_delete();
    p.key(key(K::Down));
    assert_eq!(p.key(shift), P::Deleted(1));
    assert_eq!(p.key(key(K::Delete)), P::Deleted(1));
    p.paste("ab");
    p.key(key(K::Home));
    // With text ahead of the cursor, Delete edits it.
    assert_eq!(p.key(key(K::Delete)), P::Typed("b".into()));
    assert_eq!(p.key(shift), P::Deleted(0));
    p.set_items(Vec::new(), true);
    assert_eq!(p.key(shift), P::Open);

    let mut p = picker(3).without_input().with_delete();
    assert_eq!(p.key(key(K::Delete)), P::Deleted(0));
}

#[test]
fn picker_mouse() {
    let mut p = picker(100);
    let at = find(&screen_of(&p), "item00004").unwrap();
    assert_eq!(p.mouse(AREA, click(at)), P::Open);
    assert_eq!(p.clone().key(key(K::Enter)), P::Chosen(4));
    assert_eq!(p.mouse(AREA, click(at)), P::Chosen(4));
    // A click on another item only selects it.
    let other = (at.0, at.1 + 1);
    assert_eq!(p.mouse(AREA, click(other)), P::Open);
    assert_eq!(p.mouse(AREA, click(at)), P::Open);

    let wheel = |down| {
        let kind = if down { MouseEventKind::ScrollDown } else { MouseEventKind::ScrollUp };
        mouse(kind, at.0, at.1)
    };
    p.mouse(AREA, wheel(true));
    assert_eq!(current(&mut p), 7);
    p.mouse(AREA, wheel(false));
    p.mouse(AREA, wheel(false));
    p.mouse(AREA, wheel(false));
    assert_eq!(current(&mut p), 0);

    // The window is columns 8..72, rows 2..21. Its frame does nothing.
    let corner = find(&screen_of(&p), "╔").unwrap();
    assert_eq!(corner, (8, 2));
    for at in [(8, 2), (40, 2), (8, 10), (71, 10), (40, 20), (40, 4)] {
        assert_eq!(p.mouse(AREA, click(at)), P::Open, "{at:?}");
    }
    assert_eq!(current(&mut p), 0);
    for at in [(7, 10), (72, 10), (40, 1), (40, 21), (0, 0)] {
        assert_eq!(p.mouse(AREA, click(at)), P::Closed, "{at:?}");
    }
}

#[test]
fn picker_double_click_while_items_arrive() {
    let mut p = picker(10);
    let at = find(&screen_of(&p), "item00004").unwrap();
    p.mouse(AREA, click(at));
    p.set_items(items(20), false);
    assert_eq!(p.mouse(AREA, click(at)), P::Chosen(4));
    // Not if another item took its place.
    p.mouse(AREA, click(at));
    p.set_items(items(20).split_off(1), false);
    assert_eq!(p.mouse(AREA, click(at)), P::Open);
}

/// The click follows the scrolled list, even before it has been drawn again.
#[test]
fn picker_clicks_after_scrolling() {
    let mut p = picker(100);
    p.key(chord(K::End, M::CONTROL));
    let buf = screen_of(&p);
    let at = find(&buf, "item00090").unwrap();
    p.mouse(AREA, click(at));
    assert_eq!(current(&mut p), 90);
    // Moving up inside the window does not scroll it.
    assert_eq!(find(&screen_of(&p), "item00090"), Some(at));

    let mut p = picker(100);
    screen_of(&p);
    p.key(chord(K::End, M::CONTROL));
    p.mouse(AREA, click(at));
    assert_eq!(current(&mut p), 90);
}

#[test]
fn picker_cursor_in_the_input_line() {
    let mut p = picker(3);
    p.paste("hello");
    let mut buf = Buffer::empty(AREA);
    let end = p.draw(AREA, &mut buf).unwrap();
    let start = find(&buf, "hello").unwrap();
    assert_eq!(end, (start.0 + 5, start.1));
    p.mouse(AREA, click((start.0 + 2, start.1)));
    assert_eq!(p.draw(AREA, &mut buf), Some((start.0 + 2, start.1)));
    assert_eq!(p.without_input().draw(AREA, &mut buf), None);
}

#[test]
fn picker_draws_only_what_shows() {
    let mut p = picker(50_000);
    p.key(chord(K::End, M::CONTROL));
    let started = std::time::Instant::now();
    for _ in 0..200 {
        screen_of(&p);
    }
    assert!(started.elapsed().as_secs() < 5);
    assert!(find(&screen_of(&p), "item49999").is_some());
}

#[test]
fn picker_survives_bad_ranges() {
    let mut p = Picker::new("t", "h");
    let item = |matched| PickItem { text: "日本語".repeat(40), detail: "9".into(), matched };
    #[allow(clippy::reversed_empty_ranges)]
    let ranges = vec![1..2, 5..1, 100..9999, 0..usize::MAX, 400..400];
    p.set_items(vec![item(ranges), item(Vec::new())], true);
    screen_of(&p);
}

fn text_field(label: &str, value: &str) -> Field {
    Field::Text { label: label.into(), value: value.into() }
}

fn check(label: &str, on: bool) -> Field {
    Field::Check { label: label.into(), on }
}

fn form() -> Form {
    let fields = vec![
        text_field("Name:", "*.rs"),
        text_field("Text:", ""),
        check("&Case sensitive", false),
        check("&Whole words", true),
    ];
    Form::new("Search", fields, &["&Find", "Cancel"])
}

fn values(f: &Form) -> (String, String, bool, bool) {
    match &f.fields()[..] {
        [
            Field::Text { value: a, .. },
            Field::Text { value: b, .. },
            Field::Check { on: c, .. },
            Field::Check { on: d, .. },
        ] => (a.clone(), b.clone(), *c, *d),
        other => panic!("{other:?}"),
    }
}

#[test]
fn form_keys() {
    let mut f = form();
    assert_eq!(f.key(key(K::Enter)), F::Button(0));
    // The prefilled value is selected, so typing replaces it.
    for c in "ab c".chars() {
        f.key(key(K::Char(c)));
    }
    f.key(key(K::Down));
    f.key(key(K::Char('f')));
    f.key(key(K::Tab));
    f.key(key(K::Char(' ')));
    assert_eq!(values(&f), ("ab c".into(), "f".into(), true, true));
    // Alt+letter toggles; a plain letter does not while there are fields to type in.
    f.key(key(K::Char('w')));
    assert!(values(&f).3);
    f.key(chord(K::Char('w'), M::ALT));
    assert!(!values(&f).3);
    assert_eq!(f.key(chord(K::Char('f'), M::ALT)), F::Button(0));
    assert_eq!(f.key(key(K::Enter)), F::Button(0));
    // Alt+W left the focus on its check; two steps down is "Cancel".
    f.key(key(K::Down));
    f.key(key(K::Down));
    assert_eq!(f.key(key(K::Enter)), F::Button(1));
    assert_eq!(f.key(key(K::Char(' '))), F::Button(1));
    f.key(key(K::Left));
    assert_eq!(f.key(key(K::Enter)), F::Button(0));
    // Round from the last button to the first field, and back.
    f.key(key(K::Right));
    f.key(key(K::Tab));
    f.key(chord(K::Tab, M::SHIFT));
    assert_eq!(f.key(key(K::Enter)), F::Button(1));
    f.key(key(K::BackTab));
    f.key(key(K::Up));
    assert_eq!(f.key(key(K::Enter)), F::Button(0));
    assert_eq!(f.key(key(K::Esc)), F::Cancelled);
}

#[test]
fn form_without_text_fields_takes_plain_letters() {
    let mut f = Form::new("t", vec![check("&Deep", false)], &["&Go", "&No"]);
    f.key(key(K::Char('d')));
    assert_eq!(f.fields(), [check("&Deep", true)]);
    assert_eq!(f.key(key(K::Char('n'))), F::Button(1));
}

#[test]
fn form_prefilled_like_a_dialog() {
    let edited = |code| {
        let mut f = form();
        f.key(key(code));
        f.key(key(K::Char('_')));
        values(&f).0
    };
    assert_eq!(edited(K::End), "*.rs_");
    assert_eq!(edited(K::Left), "*.r_s");
    assert_eq!(edited(K::Backspace), "_");
    assert_eq!(edited(K::Delete), "_");
    let mut f = form();
    f.paste("x\ny");
    assert_eq!(values(&f).0, "x y");
    // Paste is only for a focused text field.
    f.key(key(K::Down));
    f.key(key(K::Down));
    f.paste("zzz");
    assert_eq!(values(&f), ("x y".into(), "".into(), false, true));
}

#[test]
fn form_mouse() {
    let mut f = form();
    let mut buf = Buffer::empty(AREA);
    f.draw(AREA, &mut buf);
    let case = find(&buf, "Case sensitive").unwrap();
    assert_eq!(f.mouse(AREA, click(case)), F::Open);
    assert!(values(&f).2);
    // The box toggles too, the blank rest of the row does not.
    f.mouse(AREA, click((case.0 - 4, case.1)));
    assert!(!values(&f).2);
    f.mouse(AREA, click((case.0 + 30, case.1)));
    assert!(!values(&f).2);

    let name = find(&buf, "*.rs").unwrap();
    f.mouse(AREA, click((name.0 + 2, name.1)));
    f.key(key(K::Char('_')));
    assert_eq!(values(&f).0, "*._rs");
    // The label of the second field has its input below it.
    let label = find(&buf, "Text:").unwrap();
    f.mouse(AREA, click((label.0, label.1 + 1)));
    f.key(key(K::Char('q')));
    assert_eq!(values(&f).1, "q");

    let cancel = find(&buf, "Cancel").unwrap();
    assert_eq!(f.mouse(AREA, click(cancel)), F::Button(1));
    let ok = find(&buf, "{ Find }").unwrap();
    assert_eq!(f.mouse(AREA, click(ok)), F::Button(0));
    assert_eq!(f.mouse(AREA, click((0, 0))), F::Open);
}

#[test]
fn low_form_scrolls_to_the_focus() {
    let mut f = form();
    let area = Rect::new(0, 0, 40, 6);
    let mut buf = Buffer::empty(area);
    let cursor = f.draw(area, &mut buf).unwrap();
    assert_eq!(cursor.1, find(&buf, "*.rs").unwrap().1);
    for _ in 0..3 {
        f.key(key(K::Down));
    }
    f.draw(area, &mut buf);
    let words = find(&buf, "Whole words").unwrap();
    f.mouse(area, click(words));
    assert!(!values(&f).3);
}

#[test]
fn review_scrolls_and_finds_what_is_clicked() {
    let line = |n: u32| ReviewLine {
        look: if n.is_multiple_of(40) { LineLook::Hunk } else { LineLook::Same },
        number: Some(n),
        text: format!("text {n}"),
    };
    let row = |n| ReviewRow { name: format!("file{n}"), ..Default::default() };
    let mut screen = ReviewScreen {
        rows: (0..100).map(row).collect(),
        lines: (0..100).map(line).collect(),
        ..Default::default()
    };
    let draw = |screen: &mut ReviewScreen| {
        let mut buf = Buffer::empty(AREA);
        screen.draw(AREA, &mut buf, "");
        buf
    };
    screen.step(isize::MAX);
    let buf = draw(&mut screen);
    let at = find(&buf, "file99").unwrap();
    assert_eq!(screen.hit(AREA, at.0, at.1), Some(ReviewSpot::File(99)));
    let at = find(&buf, "text 5").unwrap();
    assert_eq!(screen.hit(AREA, at.0, at.1), Some(ReviewSpot::Line(5)));
    assert_eq!(screen.hit(AREA, 0, 0), Some(ReviewSpot::Empty { list: true }));
    assert_eq!(screen.hit(AREA, 5, 23), None);

    screen.reading = true;
    assert!(screen.step_hunk(true) && screen.step_hunk(true));
    assert!(!screen.step_hunk(true));
    assert_eq!((screen.row, screen.line), (99, 80));
    let buf = draw(&mut screen);
    // Here, the lines have the screen to themselves.
    assert!(find(&buf, "file").is_none() && find(&buf, "text 80").is_some());
    assert!(screen.step_hunk(false) && screen.step_hunk(false));
    assert_eq!(screen.line, 0);
    // Nothing there is nothing to stumble over.
    for area in [Rect::new(0, 0, 0, 0), Rect::new(0, 0, 3, 3), Rect::new(0, 0, 9, 4)] {
        ReviewScreen::default().draw(area, &mut Buffer::empty(area), "18:24");
        screen.draw(area, &mut Buffer::empty(area), "18:24");
    }
}
