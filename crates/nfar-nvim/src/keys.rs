//! Terminal events in `nvim_input` / `nvim_input_mouse` notation.

use crossterm::event::{MouseButton, MouseEventKind};
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};

pub fn key(event: KeyEvent) -> Option<String> {
    if event.kind == KeyEventKind::Release {
        return None;
    }
    let mut mods = event.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let name: String = match event.code {
        KeyCode::Char(c) => return Some(character(c, crate::sys::char_mods(c, mods))),
        KeyCode::Enter => "CR".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::BackTab => {
            mods |= KeyModifiers::SHIFT;
            "Tab".into()
        }
        KeyCode::Backspace => "BS".into(),
        KeyCode::Delete => "Del".into(),
        KeyCode::Insert => "Insert".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::F(n) => format!("F{n}"),
        KeyCode::Null if !ctrl => "Nul".into(),
        KeyCode::Null => "Space".into(),
        _ => return None,
    };
    Some(format!("<{}{name}>", prefix(mods)))
}

fn prefix(mods: KeyModifiers) -> String {
    [
        (KeyModifiers::CONTROL, "C-"),
        (KeyModifiers::SHIFT, "S-"),
        (KeyModifiers::ALT, "M-"),
        (KeyModifiers::SUPER, "D-"),
    ]
    .iter()
    .filter(|(m, _)| mods.contains(*m))
    .map(|(_, p)| *p)
    .collect()
}

fn character(mut c: char, mut mods: KeyModifiers) -> String {
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    // Legacy terminals send 0x1C..0x1F, which crossterm reports as Ctrl+4..7.
    if ctrl {
        c = match c {
            '4' => '\\',
            '5' => ']',
            '7' => '_',
            _ => c,
        };
    }
    // The character already says it was shifted; only Ctrl+letter and Space need S-.
    if mods.contains(KeyModifiers::SHIFT) && c != ' ' {
        if ctrl && c.is_alphabetic() {
            c = c.to_lowercase().next().unwrap_or(c);
        } else {
            mods -= KeyModifiers::SHIFT;
            if mods.intersects(KeyModifiers::ALT | KeyModifiers::SUPER) && c.is_ascii_lowercase() {
                c = c.to_ascii_uppercase();
            }
        }
    }
    let name = match c {
        '<' => "lt".into(),
        ' ' => "Space".into(),
        '\\' if !mods.is_empty() => "Bslash".into(),
        '|' if !mods.is_empty() => "Bar".into(),
        _ => c.to_string(),
    };
    let prefix = prefix(mods);
    if prefix.is_empty() && c != '<' && c != ' ' { name } else { format!("<{prefix}{name}>") }
}

/// `(button, action, modifiers, row, column)` for `nvim_input_mouse`.
pub fn mouse(e: MouseEvent) -> Option<(&'static str, &'static str, String, u16, u16)> {
    let button = |b| match b {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    };
    let (b, action) = match e.kind {
        MouseEventKind::Down(b) => (button(b), "press"),
        MouseEventKind::Drag(b) => (button(b), "drag"),
        MouseEventKind::Up(b) => (button(b), "release"),
        MouseEventKind::ScrollUp => ("wheel", "up"),
        MouseEventKind::ScrollDown => ("wheel", "down"),
        MouseEventKind::ScrollLeft => ("wheel", "left"),
        MouseEventKind::ScrollRight => ("wheel", "right"),
        MouseEventKind::Moved => return None,
    };
    Some((b, action, prefix(e.modifiers), e.row, e.column))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notation() {
        use KeyCode::*;
        const C: KeyModifiers = KeyModifiers::CONTROL;
        const S: KeyModifiers = KeyModifiers::SHIFT;
        const A: KeyModifiers = KeyModifiers::ALT;
        const N: KeyModifiers = KeyModifiers::NONE;
        for (code, mods, want) in [
            (Char('a'), N, "a"),
            (Char('A'), S, "A"),
            (Char('?'), S, "?"),
            (Char('<'), S, "<lt>"),
            (Char(' '), N, "<Space>"),
            (Char(' '), S, "<S-Space>"),
            (Char('w'), C, "<C-w>"),
            (Char('A'), C | S, "<C-S-a>"),
            (Char('x'), A, "<M-x>"),
            (Char('x'), A | S, "<M-X>"),
            (Char('<'), C, "<C-lt>"),
            (Char('4'), C, "<C-Bslash>"),
            (Char('ж'), N, "ж"),
            (F(2), N, "<F2>"),
            (F(7), S, "<S-F7>"),
            (Left, C | S, "<C-S-Left>"),
            (BackTab, S, "<S-Tab>"),
            (BackTab, N, "<S-Tab>"),
            (Esc, N, "<Esc>"),
            (Enter, A, "<M-CR>"),
        ] {
            assert_eq!(key(KeyEvent::new(code, mods)).as_deref(), Some(want), "{code:?} {mods:?}");
        }
        let release = KeyEvent::new_with_kind(Char('a'), N, KeyEventKind::Release);
        assert_eq!(key(release), None);
    }
}
