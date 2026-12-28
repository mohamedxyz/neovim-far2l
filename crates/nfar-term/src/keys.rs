//! xterm input encodings.

use crossterm::event::{MouseButton, MouseEventKind as Kind};
use nfar_core::{KeyCode, KeyEvent, KeyModifiers, MouseEvent};
use vt100::{MouseProtocolEncoding, MouseProtocolMode as Mode};

/// `app_cursor` is DECCKM, which changes what unmodified arrows send.
pub fn encode(key: KeyEvent, app_cursor: bool) -> Vec<u8> {
    let mods = key.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    let param =
        1 + u8::from(mods.contains(KeyModifiers::SHIFT)) + 2 * u8::from(alt) + 4 * u8::from(ctrl);

    // Cursor keys and F1-F4: `ESC [ X`, `ESC O X`, or `ESC [ 1 ; m X`.
    let letter = |c: char, ss3: bool| match param {
        1 => format!("\x1b{}{c}", if ss3 { 'O' } else { '[' }).into_bytes(),
        _ => format!("\x1b[1;{param}{c}").into_bytes(),
    };
    let tilde = |n: u8| match param {
        1 => format!("\x1b[{n}~").into_bytes(),
        _ => format!("\x1b[{n};{param}~").into_bytes(),
    };
    // For the plain keys, Alt is an ESC prefix.
    let meta = |mut bytes: Vec<u8>| {
        if alt {
            bytes.insert(0, 0x1b);
        }
        bytes
    };

    match key.code {
        KeyCode::Char(c) => meta(match ctrl.then(|| control(c)).flatten() {
            Some(byte) => vec![byte],
            None => c.to_string().into_bytes(),
        }),
        KeyCode::Null => vec![0],
        KeyCode::Enter => meta(vec![b'\r']),
        KeyCode::Tab => meta(vec![b'\t']),
        KeyCode::BackTab => meta(b"\x1b[Z".to_vec()),
        KeyCode::Backspace => meta(vec![if ctrl { 0x08 } else { 0x7f }]),
        KeyCode::Esc => meta(vec![0x1b]),
        KeyCode::Up => letter('A', app_cursor),
        KeyCode::Down => letter('B', app_cursor),
        KeyCode::Right => letter('C', app_cursor),
        KeyCode::Left => letter('D', app_cursor),
        KeyCode::Home => letter('H', app_cursor),
        KeyCode::End => letter('F', app_cursor),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n @ 1..=4) => letter(char::from(b'P' + n - 1), true),
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        _ => Vec::new(),
    }
}

fn control(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' | 'A'..='Z' => c.to_ascii_lowercase() as u8 - b'a' + 1,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '/' | '7' => 31,
        '?' | '8' => 127,
        _ => return None,
    })
}

/// `None` for what the program did not ask to hear about.
pub fn mouse(event: MouseEvent, mode: Mode, encoding: MouseProtocolEncoding) -> Option<Vec<u8>> {
    let number = |button| match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, wanted, release) = match event.kind {
        Kind::Down(b) => (number(b), true, false),
        Kind::Up(b) => (number(b), mode != Mode::Press, true),
        Kind::Drag(b) => {
            (number(b) + 32, matches!(mode, Mode::ButtonMotion | Mode::AnyMotion), false)
        }
        Kind::Moved => (35, mode == Mode::AnyMotion, false),
        Kind::ScrollUp => (64, true, false),
        Kind::ScrollDown => (65, true, false),
        Kind::ScrollLeft => (66, true, false),
        Kind::ScrollRight => (67, true, false),
    };
    if mode == Mode::None || !wanted {
        return None;
    }
    let sgr = encoding == MouseProtocolEncoding::Sgr;
    if release && !sgr {
        code = 3;
    }
    for (modifier, bit) in
        [(KeyModifiers::SHIFT, 4), (KeyModifiers::ALT, 8), (KeyModifiers::CONTROL, 16)]
    {
        if event.modifiers.contains(modifier) {
            code += bit;
        }
    }
    let (x, y) = (event.column + 1, event.row + 1);
    if sgr {
        return Some(format!("\x1b[<{code};{x};{y}{}", if release { 'm' } else { 'M' }).into());
    }
    // The old form has a byte per number, and both old forms agree below 95.
    let byte = |n: u16| u8::try_from(n + 32).ok().filter(|b| *b < 128);
    Some([&b"\x1b[M"[..], &[byte(code)?, byte(x)?, byte(y)?]].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_reports() {
        use MouseProtocolEncoding::{Default as Old, Sgr};
        let left = MouseButton::Left;
        let ev = |kind| MouseEvent { kind, column: 4, row: 9, modifiers: KeyModifiers::CONTROL };
        let text =
            |kind, mode, enc| mouse(ev(kind), mode, enc).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(text(Kind::Down(left), Mode::Press, Sgr).unwrap(), "\x1b[<16;5;10M");
        assert_eq!(text(Kind::Up(left), Mode::PressRelease, Sgr).unwrap(), "\x1b[<16;5;10m");
        assert_eq!(text(Kind::ScrollUp, Mode::Press, Old).unwrap(), "\x1b[Mp%*");
        assert_eq!(text(Kind::Up(left), Mode::Press, Sgr), None);
        assert_eq!(text(Kind::Moved, Mode::ButtonMotion, Sgr), None);
        assert_eq!(text(Kind::Down(left), Mode::None, Sgr), None);
    }

    #[test]
    fn xterm_sequences() {
        use KeyCode::*;
        const C: KeyModifiers = KeyModifiers::CONTROL;
        const S: KeyModifiers = KeyModifiers::SHIFT;
        const A: KeyModifiers = KeyModifiers::ALT;
        const N: KeyModifiers = KeyModifiers::NONE;
        for (code, mods, app, want) in [
            (Char('a'), N, false, "a"),
            (Char('ж'), N, false, "ж"),
            (Char('c'), C, false, "\x03"),
            (Char('x'), A, false, "\x1bx"),
            (Char('x'), A | C, false, "\x1b\x18"),
            (Enter, N, false, "\r"),
            (Backspace, N, false, "\x7f"),
            (Up, N, false, "\x1b[A"),
            (Up, N, true, "\x1bOA"),
            (Left, C, true, "\x1b[1;5D"),
            (F(1), N, false, "\x1bOP"),
            (F(4), S, false, "\x1b[1;2S"),
            (F(5), N, false, "\x1b[15~"),
            (F(12), A, false, "\x1b[24;3~"),
            (Delete, N, false, "\x1b[3~"),
        ] {
            let got = encode(KeyEvent::new(code, mods), app);
            assert_eq!(got, want.as_bytes(), "{code:?} {mods:?}");
        }
    }
}
