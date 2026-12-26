#![allow(dead_code)]

use nfar_core::{
    FileEntry, FileKind, KeyCode, KeyEvent, KeyModifiers, MouseEvent, PanelState, ViewMode, text,
};
use ratatui::{buffer::Buffer, crossterm::event::MouseEventKind};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub fn chord(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

pub fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }
}

/// 2026-12-26 18:24 UTC.
pub fn when() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_798_309_440)
}

pub fn entry(name: &str, kind: FileKind, size: u64, mode: u32) -> FileEntry {
    FileEntry {
        name: name.into(),
        kind,
        is_dir: matches!(kind, FileKind::Parent | FileKind::Dir),
        size,
        modified: Some(when()),
        mode,
        hidden: name.starts_with('.') && kind != FileKind::Parent,
        owner: "me".into(),
        group: "me".into(),
        link_target: None,
    }
}

pub fn panel(view: ViewMode) -> PanelState {
    nfar_ui::set_utc_offset(0);
    use FileKind::{Dir, File, Parent, Symlink};
    let mut entries = vec![
        entry("..", Parent, 4096, 0o755),
        entry(".git", Dir, 4096, 0o755),
        entry("docs", Dir, 4096, 0o755),
        entry("src", Dir, 4096, 0o755),
        entry(".gitignore", File, 8, 0o644),
        entry("a very long file name that does not fit.txt", File, 12, 0o644),
        entry("build.sh", File, 120, 0o755),
        entry("Cargo.lock", File, 280_000, 0o644),
        entry("Cargo.toml", File, 640, 0o644),
        entry("latest", Symlink, 9, 0o777),
        entry("README.md", File, 10_158, 0o644),
        entry("файл.txt", File, 1, 0o644),
        entry("日本語のとても長いファイル名.txt", File, 1, 0o644),
    ];
    entries.extend((1..=40).map(|i| entry(&format!("f{i:02}.rs"), File, i, 0o644)));
    PanelState { dir: "/home/me/projects/nfar".into(), entries, view, ..Default::default() }
}

/// The buffer as text. The second half of a wide character is left out.
pub fn text_of(buf: &Buffer) -> Vec<String> {
    (buf.area.top()..buf.area.bottom())
        .map(|y| {
            let mut row = String::new();
            let mut skip = 0;
            for x in buf.area.left()..buf.area.right() {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let s = buf[(x, y)].symbol();
                skip = text::width(s).saturating_sub(1);
                row.push_str(s);
            }
            row
        })
        .collect()
}
