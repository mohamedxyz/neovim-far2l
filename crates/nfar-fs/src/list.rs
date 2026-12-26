use crate::sys;
use anyhow::{Context, Result};
use nfar_core::{FileEntry, FileKind};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Default)]
struct Names {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
}

impl Names {
    fn entry(&mut self, name: OsString, kind: FileKind, meta: Option<&Metadata>) -> FileEntry {
        let hidden = kind != FileKind::Parent && name.as_encoded_bytes().starts_with(b".");
        let mut e = FileEntry {
            name,
            kind,
            is_dir: matches!(kind, FileKind::Dir | FileKind::Parent),
            size: 0,
            modified: None,
            mode: 0,
            hidden,
            owner: String::new(),
            group: String::new(),
            link_target: None,
        };
        if let Some(m) = meta {
            e.size = m.len();
            e.modified = m.modified().ok();
            e.mode = m.mode() & 0o7777;
            e.owner = self.users.entry(m.uid()).or_insert_with(|| sys::user_name(m.uid())).clone();
            e.group =
                self.groups.entry(m.gid()).or_insert_with(|| sys::group_name(m.gid())).clone();
        }
        e
    }
}

/// List `dir`, with `..` first unless it is the root. Unsorted.
pub fn read_dir(dir: &Path, show_hidden: bool) -> Result<Vec<FileEntry>> {
    let context = || format!("cannot read {}", dir.display());
    let iter = fs::read_dir(dir).with_context(context)?;
    let mut names = Names::default();
    let mut out = Vec::new();
    if dir.canonicalize().with_context(context)?.parent().is_some() {
        let meta = fs::metadata(dir.join("..")).ok();
        out.push(names.entry("..".into(), FileKind::Parent, meta.as_ref()));
    }
    for item in iter {
        let Ok(item) = item else { continue };
        let name = item.file_name();
        if !show_hidden && name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let meta = match item.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => {
                out.push(names.entry(name, FileKind::Other, None));
                continue;
            }
        };
        let ty = meta.file_type();
        let entry = if ty.is_symlink() {
            let path = item.path();
            let followed = fs::metadata(&path).ok();
            let mut e =
                names.entry(name, FileKind::Symlink, Some(followed.as_ref().unwrap_or(&meta)));
            e.is_dir = followed.is_some_and(|m| m.is_dir());
            e.link_target = fs::read_link(&path).ok();
            e
        } else {
            let kind = if ty.is_dir() {
                FileKind::Dir
            } else if ty.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            };
            names.entry(name, kind, Some(&meta))
        };
        out.push(entry);
    }
    Ok(out)
}
