//! Reading `git status --porcelain=v2 --branch -z`.

use nfar_core::Mark;
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Default, PartialEq)]
pub struct Status {
    pub branch: String,
    pub ahead: usize,
    pub behind: usize,
    pub entries: Vec<Entry>,
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    /// Relative to the top of the tree.
    pub path: PathBuf,
    pub mark: Mark,
    pub deleted: bool,
    pub was: Option<PathBuf>,
    /// An untracked folder, which stands for all that is in it.
    pub folder: bool,
}

pub fn parse(text: &[u8]) -> Status {
    let mut status = Status::default();
    let mut commit: &[u8] = b"";
    let mut records = text.split(|&b| b == 0);
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix(b"# ") {
            let (name, value) = split_at_space(header);
            match name {
                b"branch.oid" => commit = value,
                b"branch.head" => status.branch = String::from_utf8_lossy(value).into_owned(),
                b"branch.ab" => (status.ahead, status.behind) = ahead_behind(value),
                _ => {}
            }
        } else if let Some(mut entry) = entry(record) {
            // A renamed file's old path comes as a record of its own.
            if record.starts_with(b"2 ") {
                entry.was = records.next().map(path);
            }
            status.entries.push(entry);
        }
    }
    if status.branch == "(detached)" {
        let short = &commit[..commit.len().min(7)];
        status.branch = format!("({})", String::from_utf8_lossy(short));
    }
    status
}

fn entry(record: &[u8]) -> Option<Entry> {
    let (kind, rest) = split_at_space(record);
    // How many fields stand between the kind and the path.
    let fields = match kind {
        b"1" => 7,
        b"2" => 8,
        b"u" => 9,
        b"?" => 0,
        // Headers, ignored files and what a later git may add.
        _ => return None,
    };
    let mut parts = rest.splitn(fields + 1, |&b| b == b' ');
    let name = parts.nth(fields)?;
    let mut entry = Entry {
        path: path(name),
        mark: Mark::Untracked,
        deleted: false,
        was: None,
        folder: kind == b"?" && name.ends_with(b"/"),
    };
    if kind != b"?" {
        // What is staged, then what differs from it.
        let (&staged, &unstaged) = (rest.first()?, rest.get(1)?);
        if kind == b"u" {
            entry.mark = Mark::Conflict;
            entry.deleted = (staged, unstaged) == (b'D', b'D');
        } else {
            entry.mark = if unstaged == b'.' { Mark::Staged } else { Mark::Modified };
            entry.deleted = unstaged == b'D' || (staged, unstaged) == (b'D', b'.');
        }
    }
    Some(entry)
}

fn split_at_space(text: &[u8]) -> (&[u8], &[u8]) {
    match text.iter().position(|&b| b == b' ') {
        Some(at) => (&text[..at], &text[at + 1..]),
        None => (text, b""),
    }
}

/// `+2 -1`
fn ahead_behind(value: &[u8]) -> (usize, usize) {
    let text = String::from_utf8_lossy(value);
    let mut counts = text.split(' ').map(|n| n.get(1..).and_then(|n| n.parse().ok()));
    let mut next = || counts.next().flatten().unwrap_or(0);
    (next(), next())
}

/// Git separates folders with `/` everywhere.
pub fn path(name: &[u8]) -> PathBuf {
    name.split(|&b| b == b'/').filter(|part| !part.is_empty()).map(os_string).collect()
}

#[cfg(unix)]
pub fn os_string(bytes: &[u8]) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec())
}

/// Git for Windows writes UTF-8.
#[cfg(not(unix))]
pub fn os_string(bytes: &[u8]) -> OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}
