//! The one place that decides how wide text is on screen.

use std::ffi::OsStr;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub fn width(s: &str) -> usize {
    s.width()
}

/// Printable form of a file name: lossy UTF-8 with control characters replaced,
/// so a hostile name can never send escape codes to the terminal.
pub fn display_name(name: &OsStr) -> String {
    name.to_string_lossy().chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// Longest prefix that fits in `max` columns, never splitting a grapheme.
pub fn clip(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, g) in s.grapheme_indices(true) {
        used += width(g);
        if used > max {
            return &s[..i];
        }
    }
    s
}

/// Clip, then pad with spaces to exactly `cols` columns.
pub fn fit(s: &str, cols: usize) -> String {
    let c = clip(s, cols);
    let pad = cols - width(c);
    let mut out = c.to_owned();
    out.extend(std::iter::repeat_n(' ', pad));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_and_combining() {
        assert_eq!(clip("日本語", 5), "日本");
        assert_eq!(fit("日本語", 5), "日本 ");
        assert_eq!(clip("e\u{301}x", 1), "e\u{301}");
        assert_eq!(fit("файл", 6), "файл  ");
    }

    #[test]
    fn control_characters_are_neutralised() {
        assert_eq!(display_name(OsStr::new("a\x1b[2Jb\n")), "a?[2Jb?");
    }
}
