//! Turning bytes into lines that are safe to draw.

use nfar_core::text;

const MAX_LINES: usize = 2000;
const MAX_CHARS: usize = 500;
const TAB: usize = 4;
/// How much of a binary file is shown.
pub const DUMPED: usize = 4 * 1024;

/// No control characters.
pub fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// `12 KB`, with one decimal while the number is small.
pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} {}", if bytes == 1 { "byte" } else { "bytes" });
    }
    let mut n = bytes as f64 / 1024.0;
    let mut units = ["KB", "MB", "GB", "TB", "PB", "EB"].into_iter();
    let mut unit = units.next().unwrap_or_default();
    while n >= 1023.5 {
        let Some(next) = units.next() else { break };
        (n, unit) = (n / 1024.0, next);
    }
    let decimals = usize::from(n < 9.95 && n.fract() >= 0.05);
    format!("{n:.decimals$} {unit}")
}

fn utf16(data: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = data.as_chunks::<2>().0.iter().map(|&pair| unit(pair));
    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// UTF-8, UTF-16 with its mark, or else one character to a byte. `more` means
/// `data` may stop in the middle of a character.
pub fn decode(data: &[u8], more: bool) -> String {
    match data {
        [0xff, 0xfe, rest @ ..] => return utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let whole = match std::str::from_utf8(data) {
        Ok(s) => return s.to_owned(),
        Err(e) if more && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return data.iter().map(|&b| char::from(b)).collect(),
    };
    String::from_utf8_lossy(&data[..whole]).into_owned()
}

/// One line with tabs spread to their stops.
fn line(raw: &str) -> String {
    let mut out = String::new();
    let mut column = 0;
    let mut kept = 0;
    for c in raw.strip_suffix('\r').unwrap_or(raw).chars() {
        let (c, times) = match c {
            '\t' => (' ', TAB - column % TAB),
            c if c.is_control() => ('?', 1),
            c => (c, 1),
        };
        for _ in 0..times.min(MAX_CHARS - kept) {
            out.push(c);
            column += text::width(c.encode_utf8(&mut [0; 4]));
            kept += 1;
        }
        if kept == MAX_CHARS {
            break;
        }
    }
    out
}

/// The first lines of `s`, and whether there are more.
pub fn lines(s: &str) -> (Vec<String>, bool) {
    let mut all = s.split_terminator('\n');
    let shown = all.by_ref().take(MAX_LINES).map(line).collect();
    (shown, all.next().is_some())
}

/// Offset, sixteen bytes in hex, and the same bytes as ASCII.
pub fn hex_dump(data: &[u8]) -> Vec<String> {
    data[..data.len().min(DUMPED)]
        .chunks(16)
        .enumerate()
        .map(|(row, bytes)| {
            let mut out = format!("{:08x} ", row * 16);
            for i in 0..16 {
                if i % 8 == 0 {
                    out.push(' ');
                }
                match bytes.get(i) {
                    Some(b) => out.push_str(&format!("{b:02x} ")),
                    None => out.push_str("   "),
                }
            }
            let ascii = bytes
                .iter()
                .map(|&b| if b.is_ascii_graphic() || b == b' ' { char::from(b) } else { '.' });
            out.push_str(&format!(" |{}|", ascii.collect::<String>()));
            out
        })
        .collect()
}
