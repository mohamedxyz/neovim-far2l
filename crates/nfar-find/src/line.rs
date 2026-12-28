//! A found line as it is shown.

use std::ops::Range;

/// About how much of a long line is shown, and how much of that before the match.
const SHOWN: usize = 300;
const LEAD: usize = 100;
const ELLIPSIS: char = '…';
/// Bytes on each side of the first match that can end up shown.
const REACH: usize = 4 * SHOWN;

/// Overlapping and touching ranges made one, in order.
pub fn merge(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// The part of a line that can be shown, one character for each piece of it.
pub struct Window {
    /// The bytes of the line it was read from.
    pub bytes: Range<usize>,
    /// Each character and where in the line it starts.
    chars: Vec<(usize, char)>,
    /// Text was left out before and after.
    cut: (bool, bool),
}

impl Window {
    /// Around `first`, the start of the first match, in a line without its ending.
    pub fn new(line: &[u8], first: usize) -> Self {
        let first = first.min(line.len());
        let indent = line.iter().take_while(|b| b.is_ascii_whitespace()).count().min(first);
        let start = boundary(line, first.saturating_sub(REACH).max(indent));
        let end = boundary(line, first.saturating_add(REACH).min(line.len()));
        let mut chars = decode(&line[start..end], start);
        let at = chars.partition_point(|&(byte, _)| byte < first);
        let to = chars.len().min(at.saturating_sub(LEAD) + SHOWN);
        let from = to.saturating_sub(SHOWN);
        let shown_end = chars.get(to).map_or(end, |&(byte, _)| byte);
        chars.truncate(to);
        chars.drain(..from);
        let shown_start = chars.first().map_or(start, |&(byte, _)| byte);
        let cut = (shown_start > indent, shown_end < line.len());
        Window { bytes: shown_start..shown_end, chars, cut }
    }

    /// The text to show, and where `matches`, ranges of the line, are in it.
    pub fn show(&self, matches: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
        let mut text = String::new();
        if self.cut.0 {
            text.push(ELLIPSIS);
        }
        // Where each character landed, and where the last one ends.
        let mut at = Vec::with_capacity(self.chars.len() + 1);
        for &(_, c) in &self.chars {
            at.push(text.len());
            text.push(printable(c));
        }
        at.push(text.len());
        if self.cut.1 {
            text.push(ELLIPSIS);
        }
        let ranges = matches.iter().filter_map(|m| {
            let (start, end) = (m.start.max(self.bytes.start), m.end.min(self.bytes.end));
            if start >= end {
                return None;
            }
            let from = self.chars.partition_point(|&(byte, _)| byte <= start).saturating_sub(1);
            let to = self.chars.partition_point(|&(byte, _)| byte < end);
            Some(at[from]..at[to])
        });
        (text, merge(ranges.collect()))
    }
}

/// The start of the character that byte `at` belongs to, or `at` in broken text.
fn boundary(line: &[u8], at: usize) -> usize {
    let continues = |i: usize| line.get(i).is_some_and(|b| b & 0xC0 == 0x80);
    (0..4).filter_map(|back| at.checked_sub(back)).find(|&i| !continues(i)).unwrap_or(at)
}

/// Lossy UTF-8 that remembers where in the line each character came from.
fn decode(bytes: &[u8], offset: usize) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut at = offset;
    for chunk in bytes.utf8_chunks() {
        out.extend(chunk.valid().char_indices().map(|(i, c)| (at + i, c)));
        at += chunk.valid().len();
        if !chunk.invalid().is_empty() {
            out.push((at, char::REPLACEMENT_CHARACTER));
            at += chunk.invalid().len();
        }
    }
    out
}

/// As `nfar_core::text` does it, but a tab is only space.
fn printable(c: char) -> char {
    match c {
        '\t' => ' ',
        c if c.is_control() => '?',
        c => c,
    }
}

#[cfg(test)]
// Lists of one range are meant here, not the numbers in it.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    fn show(line: &[u8], matches: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
        Window::new(line, matches.first().map_or(0, |m| m.start)).show(matches)
    }

    fn found(text: &str, ranges: &[Range<usize>]) -> Vec<String> {
        ranges.iter().map(|r| text[r.clone()].to_owned()).collect()
    }

    #[test]
    fn trims_and_neutralises() {
        let (text, at) = show(b"  \t a\tb\x1b[0m needle", &[12..18]);
        assert_eq!(text, "a b?[0m needle");
        assert_eq!(found(&text, &at), ["needle"]);
    }

    #[test]
    fn leading_space_that_matched_stays() {
        assert_eq!(show(b"    x", &[2..5]), ("  x".to_owned(), vec![0..3]));
    }

    #[test]
    fn several_matches_merge_when_adjacent() {
        assert_eq!(show(b"abab ab", &[0..2, 2..4, 5..7]).1, [0..4, 5..7]);
    }

    #[test]
    fn long_line_is_cut_around_the_match() {
        for (before, after) in [(0, 5000), (5000, 0), (5000, 5000), (150, 100_000)] {
            let line = format!("{}needle{}", "ж".repeat(before), "ю".repeat(after));
            let start = 2 * before;
            let (text, at) = show(line.as_bytes(), &[start..start + 6]);
            assert_eq!(found(&text, &at), ["needle"]);
            let count = text.chars().filter(|&c| c != ELLIPSIS).count();
            assert_eq!(count, SHOWN);
            assert_eq!(text.starts_with(ELLIPSIS), before > LEAD);
            assert_eq!(text.ends_with(ELLIPSIS), after > 0);
        }
    }

    #[test]
    fn match_longer_than_what_is_shown() {
        let line = "a".repeat(10_000);
        let (text, at) = show(line.as_bytes(), &[0..10_000]);
        assert_eq!(at, [0..SHOWN]);
        assert!(text.ends_with(ELLIPSIS));
    }

    #[test]
    fn broken_utf8() {
        let (text, at) = show(b"\xff\xfe ok \xc3 needle\x80", &[8..14]);
        assert_eq!(text, "\u{fffd}\u{fffd} ok \u{fffd} needle\u{fffd}");
        assert_eq!(found(&text, &at), ["needle"]);
        let noise = [0x80; 5000];
        let (text, at) = show(&noise, &[2500..2501]);
        assert_eq!(found(&text, &at), ["\u{fffd}"]);
    }

    #[test]
    fn empty_match_marks_nothing() {
        assert_eq!(show(b"", &[0..0]), (String::new(), Vec::new()));
    }
}
