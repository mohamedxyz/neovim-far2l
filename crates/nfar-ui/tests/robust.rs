//! Any size, any name: no panics, straight borders, honest mouse hits.

mod common;

use common::*;
use nfar_core::{
    CellGrid, FileKind, KeyModifiers, PanelState, Progress, Rgb, Side, ViewMode, text,
};
use nfar_ui::{
    Dialog, InputLine, ListMenu, ScreenView, TopMenu, draw_grid, draw_screen, keybar, panel, screen,
};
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
                        modifiers: KeyModifiers::NONE,
                        clock: "18:27",
                    };
                    let cursor = draw_screen(area, &mut buf, &view);
                    assert!(cursor.is_none_or(|(x, y)| x < w && y < h), "{w}x{h}");
                }
            }
            keybar::draw(area, &mut buf, KeyModifiers::SHIFT);
            keybar::draw_editor(area, &mut buf, true);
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
        modifiers: KeyModifiers::NONE,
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
    assert!(rows[8].starts_with("/home/m...cts/nfar$ ls"), "{}", rows[8]);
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
        "1Help   2UserMn 3View   4Edit   5Copy   6RenMov 7MkFold 8Delete 9Menu   10Quit  "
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
