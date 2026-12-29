//! How far the user is with reviewing a working tree, and what they noted there.

use crate::disk;
use crate::json::{read_path, write_path};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// How many files are remembered as reviewed in one tree.
const MAX_SEEN: usize = 20_000;

/// Something to tell whoever made the changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Note {
    /// Below the root of the tree.
    pub file: PathBuf,
    /// The line it is about, with its text then; `None` for the whole file.
    pub line: Option<u32>,
    pub quote: String,
    /// The line is one that was removed, and the number that of the old file.
    pub removed: bool,
    pub text: String,
}

/// One file for each tree. The nfar that saves last wins.
#[derive(Debug, Default)]
pub struct Reviews {
    /// Where to save; nowhere without a place for the state.
    file: Option<PathBuf>,
    root: PathBuf,
    /// Files with the print they had when they were reviewed.
    seen: BTreeMap<PathBuf, u64>,
    pub notes: Vec<Note>,
}

impl Reviews {
    /// What is known of the tree at `root`. `folder` is where all of them are kept.
    pub fn load(folder: Option<&Path>, root: &Path) -> Self {
        let id = Sha256::digest(root.as_os_str().as_encoded_bytes());
        let id: String = id.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
        let file = folder.map(|folder| folder.join(id + ".json"));
        let text = file.as_ref().and_then(|file| fs::read(file).ok());
        let all = text.and_then(|text| serde_json::from_slice::<Value>(&text).ok());
        let list = |key| {
            let list = all.as_ref().and_then(|all| all.get(key)).and_then(Value::as_array);
            list.map_or(&[][..], Vec::as_slice)
        };
        let seen =
            |value: &Value| Some((read_path(value.get("file")?)?, value.get("print")?.as_u64()?));
        Reviews {
            root: root.to_owned(),
            seen: list("seen").iter().filter_map(seen).collect(),
            notes: list("notes").iter().filter_map(read_note).collect(),
            file,
        }
    }

    pub fn save(&self) -> Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let folder = file.parent().context("no folder for the reviews")?;
        let seen = self.seen.iter().take(MAX_SEEN);
        let seen: Vec<Value> =
            seen.map(|(file, print)| json!({ "file": write_path(file), "print": print })).collect();
        let notes: Vec<Value> = self.notes.iter().map(write_note).collect();
        let all = json!({ "root": write_path(&self.root), "seen": seen, "notes": notes });
        let write = || {
            disk::create_folder(folder)?;
            disk::replace(folder, file, all.to_string().as_bytes())
        };
        write().with_context(|| format!("cannot write {}", file.display()))
    }

    /// Whether the file was reviewed as it is now.
    pub fn is_seen(&self, file: &Path, print: u64) -> bool {
        self.seen.get(file) == Some(&print)
    }

    pub fn set_seen(&mut self, file: &Path, print: u64, seen: bool) {
        if seen {
            self.seen.insert(file.to_owned(), print);
        } else {
            self.seen.remove(file);
        }
    }
}

fn write_note(note: &Note) -> Value {
    json!({
        "file": write_path(&note.file),
        "line": note.line,
        "quote": note.quote,
        "removed": note.removed,
        "text": note.text,
    })
}

fn read_note(value: &Value) -> Option<Note> {
    let text = |key| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    Some(Note {
        file: read_path(value.get("file")?)?,
        line: value.get("line").and_then(Value::as_u64).and_then(|n| n.try_into().ok()),
        quote: text("quote"),
        removed: value.get("removed").and_then(Value::as_bool).unwrap_or_default(),
        text: text("text"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tree_has_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("reviews");
        let load = |root: &str| Reviews::load(Some(&folder), Path::new(root));
        let mut one = load("/one");
        one.set_seen(Path::new("a/b"), u64::MAX, true);
        one.set_seen(Path::new("c"), 1, true);
        one.set_seen(Path::new("c"), 1, false);
        let note = Note {
            file: "a/b".into(),
            line: Some(3),
            quote: "let x;".into(),
            removed: true,
            text: "why \"this\"?".into(),
        };
        one.notes.push(note.clone());
        one.save().unwrap();

        let one = load("/one");
        assert!(one.is_seen(Path::new("a/b"), u64::MAX));
        assert!(!one.is_seen(Path::new("a/b"), 1) && !one.is_seen(Path::new("c"), 1));
        assert_eq!(one.notes, [note]);
        let two = load("/two");
        assert!(two.notes.is_empty() && !two.is_seen(Path::new("a/b"), u64::MAX));
    }

    #[test]
    fn without_a_place_nothing_is_kept() {
        let mut reviews = Reviews::load(None, Path::new("/x"));
        reviews.set_seen(Path::new("a"), 1, true);
        reviews.save().unwrap();
    }
}
