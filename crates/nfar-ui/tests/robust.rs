//! Any size, any name: no panics, straight borders, honest mouse hits.

mod common;

use common::*;
use nfar_core::{
    CellGrid, FileKind, KeyCode, KeyModifiers, Mark, PanelState, PickItem, Preview, Progress, Rgb,
    Side, ViewMode, text,
};
use nfar_ui::{
    Dialog, Field, Form, InputLine, ListMenu, Picker, ScreenView, TopMenu, draw_grid, draw_screen,
    keybar, panel, preview, screen,
};
use ratatui::crossterm::event::{MouseButton, MouseEventKind::Down};
use ratatui::{buffer::Buffer, layout::Rect};

const VIEWS: [ViewMode; 3] = [ViewMode::Brief, ViewMode::Medium, ViewMode::Full];

fn awkward(view: ViewMode) -> PanelState {
    let mut p = panel(view);
    let names = [
        "日本語日本語日本語日本語日本語日本語日本語日本語日本語.txt",
        "e\u{301}e\u{301}e\u{301}.md",
        "a\x1b[2J\n\tb",
        "👩‍👩‍👧 family.png",
        "\u{301}leading",
        "rtl\u{202e}txt",
    ];
    for (i, name) in names.iter().enumerate() {
        p.entries.insert(1 + i, entry(name, FileKind::File, u64::MAX, 0o644));
    }
    p.dir = "/home/日本語/e\u{301}/\x1b]0;x\x07/very/long/path/that/goes/on".into();
    p
}

fn grid(w: u16, h: u16) -> CellGrid {
    let mut g = CellGrid::new(w, h, Rgb(255, 255, 255), Rgb(0, 0, 0));
    for y in 0..h {
        for x in (0..w.saturating_sub(1)).step_by(3) {
            g.get_mut(x, y).unwrap().text = "語".into();
            g.get_mut(x + 1, y).unwrap().text = String::new();
        }
    }
    g.cursor = Some((w / 2, h / 2));
    g
}

#[test]
fn every_small_size() {
    let long = "a fairly long line of text that has to wrap somewhere ".repeat(5);
    let lines = vec![long.clone(), "/a/very/long/path/".repeat(20)];
    let progress = Progress {
        current: "/x".into(),
        bytes_done: u64::MAX,
        bytes_total: 1,
        ..Default::default()
    };
    let dialogs = [
        Dialog::message(&long, &lines, &["&Overwrite", "&Skip", "Cancel"], true),
        Dialog::input("Title", &long, &long, &["OK", "Cancel"]),
        Dialog::progress("Copy", "Copying", &progress),
        Dialog::message("", &[], &[], false),
    ];
    let items: Vec<String> = (0..30).map(|i| format!("&{i} {long}")).collect();
    let big = grid(70, 30);
    let line = InputLine::new(&long);
    let panels = VIEWS.map(awkward);
    for w in 0..=60 {
        for h in 0..=20 {
            let area = Rect::new(0, 0, w, h);
            let mut buf = Buffer::empty(area);
            for p in &panels {
                panel::draw(area, &mut buf, p, true);
                panel::hit(area, p, w / 2, h / 2);
            }
            for visible in [[true; 2], [false, true], [false; 2]] {
                for shell in [None, Some(&big)] {
                    let view = ScreenView {
                        panels: [&panels[0], &panels[2]],
                        visible,
                        active: Side::Right,
                        command_line: &line,
                        shell,
                        preview: None,
                        modifiers: KeyModifiers::NONE,
                        labels: None,
                        clock: "18:27",
                    };
                    let cursor = draw_screen(area, &mut buf, &view);
                    assert!(cursor.is_none_or(|(x, y)| x < w && y < h), "{w}x{h}");
                }
            }
            keybar::draw(area, &mut buf, KeyModifiers::SHIFT);
            keybar::draw_editor(area, &mut buf, true);
            let click = mouse(Down(MouseButton::Left), w / 2, h / 2);
            keybar::hit(area, w / 2, 0);
            for d in &dialogs {
                d.clone().mouse(area, click);
            }
            TopMenu::new(Side::Right).mouse(area, click);
            ListMenu::new("User menu", &items).mouse(area, click);
            for d in &dialogs {
                let cursor = d.draw(area, &mut buf);
                assert!(cursor.is_none_or(|(x, y)| x < w && y < h), "{w}x{h}");
            }
            TopMenu::new(Side::Right).draw(area, &mut buf);
            ListMenu::new("User menu", &items).draw(area, &mut buf);
            draw_grid(area, &mut buf, &big);
        }
    }
    // An area that hangs off the buffer is clipped to it.
    let mut buf = Buffer::empty(Rect::new(0, 0, 10, 5));
    let area = Rect::new(5, 2, 40, 20);
    dialogs[1].draw(area, &mut buf);
    draw_grid(area, &mut buf, &big);
    TopMenu::new(Side::Left).draw(area, &mut buf);
}

#[test]
fn wide_names_keep_borders_straight() {
    for view in VIEWS {
        for width in 20..=45u16 {
            let area = Rect::new(0, 0, width, 24);
            let mut buf = Buffer::empty(area);
            panel::draw(area, &mut buf, &awkward(view), true);
            let rows = text_of(&buf);
            for row in &rows {
                assert_eq!(text::width(row), usize::from(width), "{view:?} {row}");
                assert!(!row.chars().any(char::is_control), "{row:?}");
            }
            for row in &rows[1..21] {
                assert!(row.starts_with(['║', '╟']), "{view:?} {width} {row}");
                // The right border may give way to the clipped-name mark.
                assert!(row.ends_with(['║', '╢', '}']), "{view:?} {width} {row}");
            }
        }
    }
}

/// A click reports exactly the entry drawn under it.
#[test]
fn hit_matches_draw() {
    for view in VIEWS {
        for (w, h, top) in [(40, 22, 0), (41, 12, 3), (60, 8, 7), (25, 6, 0), (10, 9, 1)] {
            let mut p = panel(view);
            // Unique two-letter names, so a cell tells which entry it shows.
            let name = |i: usize| {
                let letter = |n: usize| char::from(b'A' + n as u8);
                format!("{}{}", letter(i / 26), letter(i % 26))
            };
            p.entries = (0..60).map(|i| entry(&name(i), FileKind::File, 0, 0o644)).collect();
            p.top = top;
            let area = Rect::new(3, 2, w, h);
            let mut buf = Buffer::empty(Rect::new(0, 0, w + 6, h + 4));
            panel::draw(area, &mut buf, &p, false);
            let mut seen = std::collections::HashSet::new();
            for y in 0..buf.area.height {
                for x in 0..buf.area.width.saturating_sub(1) {
                    let pair = format!("{}{}", buf[(x, y)].symbol(), buf[(x + 1, y)].symbol());
                    if let Some(i) = (0..60).find(|&i| name(i) == pair)
                        && y > area.y + 1
                        && y < area.bottom() - 3
                    {
                        assert_eq!(panel::hit(area, &p, x, y), Some(i), "{view:?} {w}x{h}");
                        seen.insert(i);
                    }
                }
            }
            let page = panel::rows(h) * view.columns();
            assert_eq!(seen.len(), page.min(60 - top), "{view:?} {w}x{h}");
            for x in 0..buf.area.width {
                for y in [area.y, area.y + 1, area.bottom() - 2, area.bottom()] {
                    assert_eq!(panel::hit(area, &p, x, y), None);
                }
                assert_eq!(panel::hit(area, &p, area.x, area.y + 2), None);
            }
        }
    }
}

#[test]
fn grid_blit_handles_wide_cells_at_the_edge() {
    let g = grid(10, 2);
    let area = Rect::new(2, 1, 4, 1);
    let mut buf = Buffer::empty(Rect::new(0, 0, 12, 3));
    assert_eq!(draw_grid(area, &mut buf, &g), None);
    // "語", its second half, a blank, then a wide character cut off by the edge.
    assert_eq!(text_of(&buf)[1], "  語        ");
    assert_eq!(buf[(5, 1)].symbol(), " ");
    assert_eq!(draw_grid(Rect::new(0, 0, 12, 3), &mut buf, &g), Some((5, 1)));
}

#[test]
fn hidden_panels_show_the_shell() {
    let p = panel(ViewMode::Medium);
    let line = InputLine::new("ls");
    let mut shell = CellGrid::new(40, 9, Rgb(192, 192, 192), Rgb(0, 0, 0));
    shell.get_mut(0, 0).unwrap().text = "$".into();
    shell.cursor = Some((2, 0));
    let area = Rect::new(0, 0, 40, 10);
    let mut buf = Buffer::empty(area);
    let mut view = ScreenView {
        panels: [&p, &p],
        visible: [false; 2],
        active: Side::Left,
        command_line: &line,
        shell: Some(&shell),
        preview: None,
        modifiers: KeyModifiers::NONE,
        labels: None,
        clock: "18:27",
    };
    assert_eq!(draw_screen(area, &mut buf, &view), Some((2, 0)));
    let rows = text_of(&buf);
    assert!(rows[0].starts_with("$ ") && rows[8].trim().is_empty(), "{rows:?}");

    view.shell = None;
    assert_eq!(draw_screen(area, &mut buf, &view), None);
    assert!(text_of(&buf)[..9].iter().all(|r| r.trim().is_empty()));

    view.shell = Some(&shell);
    view.visible = [false, true];
    let cursor = draw_screen(area, &mut buf, &view);
    let rows = text_of(&buf);
    assert!(rows[0].starts_with("$ ") && rows[0].contains('╔'));
    let prompt =
        if cfg!(windows) { "…e/me/projects/nfar>ls" } else { "…/me/projects/nfar$ ls" };
    assert!(rows[8].starts_with(prompt), "{}", rows[8]);
    assert!(rows[8].ends_with('↑'), "{}", rows[8]);
    assert_eq!(cursor, Some((22, 8)));
    assert_eq!(screen::panel_areas(Rect::new(0, 0, 81, 24))[0].width, 41);
}

#[test]
fn keybars() {
    let row = |width, draw: &dyn Fn(Rect, &mut Buffer)| {
        let area = Rect::new(0, 0, width, 1);
        let mut buf = Buffer::empty(area);
        draw(area, &mut buf);
        text_of(&buf).remove(0)
    };
    let held = |m| row(80, &move |a, b: &mut Buffer| keybar::draw(a, b, m));
    assert_eq!(
        held(KeyModifiers::NONE),
        "1Help   2UserMn 3View   4Edit   5Copy   6RenMov 7MkFold 8Delete 9ConfMn 10Quit  "
    );
    assert_eq!(
        held(KeyModifiers::SHIFT),
        "1       2       3       4New    5       6       7       8Wipe   9       10      "
    );
    assert!(held(KeyModifiers::CONTROL).starts_with("1Left   2Right  3Name   4Extens 5Modifn"));
    assert_eq!(held(KeyModifiers::ALT).split_whitespace().count(), 10);
    let wide = row(100, &|a, b| keybar::draw(a, b, KeyModifiers::NONE));
    assert!(wide.contains("11") && wide.contains("12"));
    let edit = row(80, &|a, b| keybar::draw_editor(a, b, false));
    assert_eq!(
        edit.split_whitespace().collect::<Vec<_>>(),
        ["1", "2Save", "3", "4", "5", "6", "7Search", "8", "9", "10Quit"]
    );
    let view = row(80, &|a, b| keybar::draw_editor(a, b, true));
    assert_eq!(
        view.split_whitespace().collect::<Vec<_>>(),
        ["1", "2", "3Quit", "4", "5", "6", "7Search", "8", "9", "10Quit"]
    );
}

#[test]
fn times() {
    nfar_ui::set_utc_offset(0);
    assert_eq!(nfar_ui::format_time(when()), "26/12/26 18:24");
    assert_eq!(nfar_ui::clock().len(), 5);
}

#[test]
fn keybar_hits_follow_the_labels() {
    for width in [1, 8, 80, 81, 101, 160] {
        let area = Rect::new(2, 3, width, 1);
        let mut buf = Buffer::empty(Rect::new(0, 0, width + 4, 5));
        keybar::draw(area, &mut buf, KeyModifiers::NONE);
        // Each key's number is drawn where its slot begins.
        let mut last = 0;
        for x in area.x..area.right() {
            let key = keybar::hit(area, x, 3).unwrap();
            if key != last {
                assert_eq!(key, last + 1);
                if width >= 8 {
                    let first = &key.to_string()[..1];
                    assert_eq!(buf[(x, 3)].symbol(), first, "{width}");
                }
                last = key;
            }
        }
        assert_eq!(u16::from(last), (width / 8).clamp(1, 12));
        assert_eq!(keybar::hit(area, area.x, 4), None);
        assert_eq!(keybar::hit(area, area.right(), 3), None);
    }
}

#[test]
fn status_row_and_totals() {
    let mut p = panel(ViewMode::Medium);
    p.cursor = 9;
    p.entries[9].link_target = Some("docs".into());
    p.entries[9].owner = "nobody".into();
    p.entries[9].group = "nogroup".into();
    p.selected = ["docs".into(), "build.sh".into()].into();
    let rows = |w: u16| {
        let area = Rect::new(0, 0, w, 12);
        let mut buf = Buffer::empty(area);
        panel::draw(area, &mut buf, &p, true);
        text_of(&buf)
    };
    let narrow = rows(40);
    assert!(narrow[10].starts_with("║cs nobody nogrou Symlin 26/12/26 18:24║"), "{}", narrow[10]);
    assert!(narrow[9].contains(" 4 216 bytes in 2 files "), "{}", narrow[9]);
    assert!(narrow[11].contains(" bytes in 49 files "), "{}", narrow[11]);
    assert!(rows(30)[10].starts_with("║s nobody nogrou Symlin 26/12║"));
    assert!(rows(60)[10].starts_with("║latest ->docs "));
}

fn nasty_items() -> Vec<PickItem> {
    let texts = [
        "",
        "日本語/日本語日本語日本語日本語日本語日本語日本語日本語.txt",
        "e\u{301}e\u{301}/\u{301}leading",
        "a\x1b[2J\r\n\tb/👩‍👩‍👧 family.png",
        "no separator but a very long line of words that goes on and on and on",
    ];
    let mut items = Vec::new();
    for t in texts {
        let ends = t.char_indices().map(|(i, c)| i..i + c.len_utf8());
        items.push(PickItem { text: t.into(), detail: t.into(), matched: ends.collect() });
        items.push(PickItem {
            text: t.repeat(3),
            detail: "7".into(),
            matched: vec![1..2, t.len()..t.len() * 9, 5..usize::MAX],
        });
    }
    items
}

#[test]
fn picker_and_form_at_every_small_size() {
    let long = "a long 日本語 line e\u{301} ".repeat(20);
    let mut full = Picker::new(&long, &long);
    full.set_items(nasty_items(), true);
    full.set_status(&format!("{long}\n\x1b"));
    let mut typed = full.clone();
    typed.paste(&long);
    typed.set_items(nasty_items(), false);
    typed.key(key(KeyCode::Up));
    let pickers = [full.clone().without_input(), full, typed, Picker::new("", "")];
    let fields: Vec<Field> = (0..6)
        .flat_map(|i| {
            [
                Field::Text { label: long.clone(), value: long.clone() },
                Field::Check { label: format!("&{i} {long}"), on: i % 2 == 0 },
            ]
        })
        .collect();
    let forms = [
        Form::new(&long, fields, &["&Find", "&Cancel", "&Another long button"]),
        Form::new("", Vec::new(), &[]),
        Form::new("t", vec![Field::Check { label: String::new(), on: true }], &["OK"]),
    ];
    for w in 0..=60 {
        for h in 0..=20 {
            let area = Rect::new(0, 0, w, h);
            let inside = |c: Option<(u16, u16)>| c.is_none_or(|(x, y)| x < w && y < h);
            let points = [(0, 0), (w / 2, h / 2), (w / 2, 1), (w.saturating_sub(2), h / 3)];
            for picker in &pickers {
                let mut p = picker.clone();
                let mut buf = Buffer::empty(area);
                assert!(inside(p.draw(area, &mut buf)), "{w}x{h}");
                assert!(text_of(&buf).iter().all(|r| text::width(r) == usize::from(w)));
                for (x, y) in points {
                    p.mouse(area, mouse(Down(MouseButton::Left), x, y));
                }
                p.key(key(KeyCode::PageDown));
                assert!(inside(p.draw(area, &mut buf)), "{w}x{h}");
            }
            for form in &forms {
                let mut f = form.clone();
                let mut buf = Buffer::empty(area);
                for _ in 0..16 {
                    assert!(inside(f.draw(area, &mut buf)), "{w}x{h}");
                    f.key(key(KeyCode::Tab));
                }
                for (x, y) in points {
                    f.mouse(area, mouse(Down(MouseButton::Left), x, y));
                }
            }
        }
    }
    // An area that hangs off the buffer is clipped to it.
    let mut buf = Buffer::empty(Rect::new(0, 0, 10, 5));
    let area = Rect::new(5, 2, 40, 20);
    pickers[2].draw(area, &mut buf);
    forms[0].draw(area, &mut buf);
}

#[test]
fn notes_and_previews_at_every_small_size() {
    let mut p = awkward(ViewMode::Full);
    p.note = "日本語-branch\x1b[2J\n +2 *".into();
    p.marks = p.entries.iter().map(|e| (e.name.clone(), Mark::Untracked)).collect();
    let preview = Preview {
        title: "a very long 日本語 name\x07".repeat(5),
        info: "facts \t ".repeat(20),
        lines: vec!["語".repeat(200), "e\u{301}\x1b".repeat(50), String::new()],
        cut: true,
    };
    for w in 0..=60 {
        for h in 0..=20 {
            let area = Rect::new(0, 0, w, h);
            let mut buf = Buffer::empty(area);
            let mut p = p.clone();
            for view in VIEWS {
                p.view = view;
                panel::draw(area, &mut buf, &p, true);
            }
            for scroll in [0, 2, usize::MAX] {
                preview::draw(area, &mut buf, &preview, scroll);
                let rows = text_of(&buf);
                assert!(rows.iter().all(|r| text::width(r) == usize::from(w)), "{w}x{h}");
                assert!(rows.iter().all(|r| !r.chars().any(char::is_control)));
            }
            assert!(preview::max_scroll(area, &preview) <= 3);
        }
    }
}

#[test]
fn the_note_gives_way_to_the_totals() {
    let mut p = panel(ViewMode::Medium);
    let bottom = |p: &PanelState, w: u16| {
        let area = Rect::new(0, 0, w, 12);
        let mut buf = Buffer::empty(area);
        panel::draw(area, &mut buf, p, true);
        text_of(&buf).remove(11)
    };
    let plain: Vec<String> = (20..90).map(|w| bottom(&p, w)).collect();
    let totals = " 291 769 bytes in 49 files ";
    p.note = "a-long-branch-name +12 *".into();
    let (name, counts) = ("a-long-branch-name", " +12 *");
    for (w, plain) in (20..90).zip(plain) {
        let row = bottom(&p, w);
        // The corners and the two spaces around the note.
        let room = usize::from(w).saturating_sub(totals.len() + 4);
        if room >= p.note.len() {
            let lead = if room > p.note.len() { "╚═ " } else { "╚ " };
            assert!(row.starts_with(&format!("{lead}{} ", p.note)), "{row}");
        } else if room >= 6 + 1 + counts.len() {
            let kept = &name[..room - 1 - counts.len()];
            assert!(row.starts_with(&format!("╚ {kept}…{counts} ")), "{row}");
        } else {
            assert_eq!(row, plain, "{w}");
            continue;
        }
        assert!(row.contains(totals), "{row}");
    }
    // At 80 columns a panel still shows which branch this is.
    p.note = "feature/quick-view *".into();
    assert!(bottom(&p, 40).starts_with("╚ featur… * "), "{}", bottom(&p, 40));
    p.note = "ветка-разработки".into();
    assert!(bottom(&p, 40).starts_with("╚ ветка-ра… "), "{}", bottom(&p, 40));
}

#[test]
fn marks_only_show_in_a_git_tree() {
    for view in VIEWS {
        let mut p = panel(view);
        let area = Rect::new(0, 0, 60, 20);
        let drawn = |p: &PanelState| {
            let mut buf = Buffer::empty(area);
            panel::draw(area, &mut buf, p, true);
            buf
        };
        let plain = drawn(&p);
        p.marks = p.entries.iter().map(|e| (e.name.clone(), Mark::Conflict)).collect();
        assert_eq!(drawn(&p), plain);
        p.note = "main".into();
        let rows = text_of(&drawn(&p));
        assert!(rows.iter().any(|r| r.contains('!')), "{view:?}");
        let parent = rows.iter().find(|r| r.contains("║..")).unwrap();
        let first = parent.split('│').next().unwrap();
        assert!(!first.contains('!'), "{view:?} {parent}");
    }
}

#[test]
fn the_quick_view_takes_the_inactive_panel() {
    let p = panel(ViewMode::Medium);
    let line = InputLine::new("");
    let shown = Preview { title: "seen".into(), ..Default::default() };
    let area = Rect::new(0, 0, 80, 24);
    for (active, column) in [(Side::Left, 40), (Side::Right, 0)] {
        for visible in [[true; 2], [active == Side::Left, active == Side::Right]] {
            let mut buf = Buffer::empty(area);
            let view = ScreenView {
                panels: [&p, &p],
                visible,
                active,
                command_line: &line,
                shell: None,
                preview: Some((&shown, 0)),
                modifiers: KeyModifiers::NONE,
                labels: None,
                clock: "18:27",
            };
            draw_screen(area, &mut buf, &view);
            let top = &text_of(&buf)[0];
            let at = top.find("seen").map(|i| top[..i].chars().count());
            match visible {
                [true, true] => assert!(at.is_some_and(|x| (column..column + 40).contains(&x))),
                _ => assert_eq!(at, None),
            }
        }
    }
}
