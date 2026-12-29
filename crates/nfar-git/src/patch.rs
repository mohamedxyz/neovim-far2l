//! The lines of a `git diff` of one file.

use std::path::PathBuf;

/// Nobody reads more than this; it is about the memory and the time to draw.
const LINES: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Where the lines after it are from; `text` is what git says of the place.
    Hunk,
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// The number of the line before and after the change. For a hunk, where it
    /// starts on either side.
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// With the line's end, if it has one.
    pub text: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Patch {
    pub path: PathBuf,
    /// Of the file that it was made from.
    pub print: u64,
    pub lines: Vec<Line>,
    /// It goes on after `lines`.
    pub cut: bool,
    /// What there is to say when there are no lines.
    pub remark: String,
}

pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&b| b == 0)
}

impl Patch {
    /// The lines of the hunk that line `at` is in, its header first.
    pub fn hunk(&self, at: usize) -> Option<&[Line]> {
        let is_head = |l: &Line| l.kind == LineKind::Hunk;
        let start = self.lines.get(..=at)?.iter().rposition(is_head)?;
        let rest = &self.lines[start + 1..];
        match rest.iter().position(is_head) {
            Some(end) => Some(&self.lines[start..=start + end]),
            // The rest of it is missing.
            None if self.cut => None,
            None => Some(&self.lines[start..]),
        }
    }

    pub(crate) fn all_new(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.remark = "An empty file.".into();
        } else if is_binary(bytes) {
            self.remark = "This is a binary file.".into();
        } else {
            self.lines.push(Line {
                kind: LineKind::Hunk,
                old: Some(0),
                new: Some(1),
                text: b"new file".to_vec(),
            });
            for (text, number) in bytes.split_inclusive(|&b| b == b'\n').zip(1..) {
                if self.lines.len() > LINES {
                    self.cut = true;
                    return;
                }
                let (kind, text) = (LineKind::Added, text.to_vec());
                self.lines.push(Line { kind, old: None, new: Some(number), text });
            }
        }
    }

    pub(crate) fn parse(&mut self, text: &[u8]) {
        // How many lines of the hunk are still to come on either side.
        let (mut old_left, mut new_left) = (0, 0);
        let (mut old, mut new) = (0, 0);
        let mut remark = "";
        for line in text.split_inclusive(|&b| b == b'\n') {
            if line.starts_with(b"\\") {
                // "No newline at end of file" is about the line before.
                if let Some(last) = self.lines.last_mut().filter(|l| l.kind != LineKind::Hunk) {
                    last.text.pop();
                }
                continue;
            }
            if old_left == 0 && new_left == 0 {
                if let Some(head) = Head::parse(line) {
                    if self.lines.len() > LINES {
                        self.cut = true;
                        break;
                    }
                    (old, old_left) = head.old;
                    (new, new_left) = head.new;
                    let text = head.place.to_vec();
                    let kind = LineKind::Hunk;
                    self.lines.push(Line { kind, old: Some(old), new: Some(new), text });
                } else if line.starts_with(b"Binary files ") {
                    remark = "This is a binary file.";
                } else if line.starts_with(b"rename from ") {
                    remark = "Renamed, with nothing else changed.";
                } else if line.starts_with(b"new mode ") {
                    remark = "Only its permissions have changed.";
                } else if line.starts_with(b"new file ") {
                    remark = "A new file with nothing in it.";
                } else if line.starts_with(b"deleted file ") {
                    remark = "A deleted file that had nothing in it.";
                }
                continue;
            }
            if self.lines.len() > LINES {
                self.cut = true;
                break;
            }
            let (kind, text) = match line.split_first() {
                Some((b'+', text)) => (LineKind::Added, text),
                Some((b'-', text)) => (LineKind::Removed, text),
                Some((b' ', text)) => (LineKind::Same, text),
                // Empty lines may come without their space.
                _ => (LineKind::Same, line),
            };
            let mut numbered = Line { kind, old: None, new: None, text: text.to_vec() };
            if kind != LineKind::Added {
                numbered.old = Some(old);
                old += 1;
                old_left = old_left.saturating_sub(1);
            }
            if kind != LineKind::Removed {
                numbered.new = Some(new);
                new += 1;
                new_left = new_left.saturating_sub(1);
            }
            self.lines.push(numbered);
        }
        if self.lines.is_empty() {
            let nothing = "It is as it was.";
            self.remark = if remark.is_empty() { nothing } else { remark }.into();
        }
    }
}

/// `@@ -start,count +start,count @@ place`
struct Head<'a> {
    old: (u32, u32),
    new: (u32, u32),
    place: &'a [u8],
}

impl<'a> Head<'a> {
    fn parse(line: &'a [u8]) -> Option<Self> {
        let rest = line.strip_prefix(b"@@ -")?;
        let end = rest.windows(3).position(|w| w == b" @@")?;
        let (old, new) = std::str::from_utf8(&rest[..end]).ok()?.split_once(" +")?;
        let range = |text: &str| {
            let (start, count) = text.split_once(',').unwrap_or((text, "1"));
            Some((start.parse().ok()?, count.parse().ok()?))
        };
        Some(Head { old: range(old)?, new: range(new)?, place: rest[end + 3..].trim_ascii() })
    }
}
