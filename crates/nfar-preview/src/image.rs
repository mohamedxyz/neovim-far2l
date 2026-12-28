//! The format and pixel size of a picture, read from its header. Every read is
//! checked: the file may be cut short or made up.

type Size = Option<(u32, u32)>;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = b"\xff\xd8\xff";

/// Signatures that no text starts with, so no NUL is needed to tell.
pub fn is_surely(data: &[u8]) -> bool {
    data.starts_with(PNG) || data.starts_with(JPEG)
}

fn bytes<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn be16(data: &[u8], at: usize) -> Option<u32> {
    bytes(data, at).map(|b| u32::from(u16::from_be_bytes(b)))
}

fn le16(data: &[u8], at: usize) -> Option<u32> {
    bytes(data, at).map(|b| u32::from(u16::from_le_bytes(b)))
}

fn le24(data: &[u8], at: usize) -> Option<u32> {
    bytes::<3>(data, at).map(|[a, b, c]| u32::from_le_bytes([a, b, c, 0]))
}

fn png(data: &[u8]) -> Size {
    if bytes(data, 12) != Some(*b"IHDR") {
        return None;
    }
    let number = |at| bytes(data, at).map(u32::from_be_bytes);
    Some((number(16)?, number(20)?))
}

/// Walk the segments up to the one that starts a frame.
fn jpeg(data: &[u8]) -> Size {
    let mut at = 2;
    loop {
        if *data.get(at)? != 0xff {
            return None;
        }
        let marker = *data.get(at + 1)?;
        match marker {
            // Padding before a marker.
            0xff => at += 1,
            // Markers that stand alone.
            0x01 | 0xd0..=0xd8 => at += 2,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some((be16(data, at + 7)?, be16(data, at + 5)?));
            }
            // The picture itself, or its end: no frame header came.
            0xd9 | 0xda => return None,
            _ => at += 2 + be16(data, at + 2)?.max(2) as usize,
        }
    }
}

fn webp(data: &[u8]) -> Size {
    match &bytes::<4>(data, 12)? {
        b"VP8 " if bytes(data, 23) == Some([0x9d, 0x01, 0x2a]) => {
            Some((le16(data, 26)? & 0x3fff, le16(data, 28)? & 0x3fff))
        }
        b"VP8L" if data.get(20) == Some(&0x2f) => {
            let bits = bytes(data, 21).map(u32::from_le_bytes)?;
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((le24(data, 24)? + 1, le24(data, 27)? + 1)),
        _ => None,
    }
}

fn bmp(data: &[u8]) -> Size {
    // The old OS/2 header has 16-bit sides; a negative height means top down.
    if bytes(data, 14).map(u32::from_le_bytes)? == 12 {
        return Some((le16(data, 18)?, le16(data, 20)?));
    }
    let side = |at| bytes(data, at).map(|b| i32::from_le_bytes(b).unsigned_abs());
    Some((side(18)?, side(22)?))
}

/// The format's name, and the size if the header is whole.
pub fn identify(data: &[u8]) -> Option<(&'static str, Size)> {
    if data.starts_with(PNG) {
        Some(("PNG", png(data)))
    } else if data.starts_with(JPEG) {
        Some(("JPEG", jpeg(data)))
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(("GIF", le16(data, 6).zip(le16(data, 8))))
    } else if data.starts_with(b"RIFF") && bytes(data, 8) == Some(*b"WEBP") {
        Some(("WebP", webp(data)))
    } else if data.starts_with(b"BM") {
        Some(("BMP", bmp(data)))
    } else {
        None
    }
}
