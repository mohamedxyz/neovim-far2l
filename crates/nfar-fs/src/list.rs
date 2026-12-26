use crate::sys;
use anyhow::{Context, Result};
use nfar_core::{FileEntry, FileKind};
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::Path;

fn entry(
    owners: &mut sys::Owners,
    name: OsString,
    kind: FileKind,
    meta: Option<&Metadata>,
) -> FileEntry {
    let hidden = kind != FileKind::Parent && sys::hidden(&name, meta);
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
        owners.fill(&mut e, m);
    }
    e
}

/// List `dir`, with `..` first unless it is the root. Unsorted.
pub fn read_dir(dir: &Path, show_hidden: bool) -> Result<Vec<FileEntry>> {
    let context = || format!("cannot read {}", dir.display());
    let real = sys::absolute(dir);
    let iter = fs::read_dir(&real).with_context(context)?;
    let mut owners = sys::Owners::default();
    let mut out = Vec::new();
    if sys::has_parent(&real).with_context(context)? {
        let meta = fs::metadata(real.join("..")).ok();
        out.push(entry(&mut owners, "..".into(), FileKind::Parent, meta.as_ref()));
    }
    for item in iter {
        let Ok(item) = item else { continue };
        let name = item.file_name();
        // Skip what the name alone already hides, without asking for metadata.
        if !show_hidden && sys::hidden(&name, None) {
            continue;
        }
        let meta = match item.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => {
                out.push(entry(&mut owners, name, FileKind::Other, None));
                continue;
            }
        };
        if !show_hidden && sys::hidden(&name, Some(&meta)) {
            continue;
        }
        let ty = meta.file_type();
        let listed = if ty.is_symlink() {
            let path = item.path();
            let followed = fs::metadata(&path).ok();
            let shown = followed.as_ref().unwrap_or(&meta);
            let mut e = entry(&mut owners, name, FileKind::Symlink, Some(shown));
            // The link's own attributes decide, not the target's.
            e.hidden = sys::hidden(&e.name, Some(&meta));
            e.is_dir = followed.is_some_and(|m| m.is_dir());
            e.link_target = fs::read_link(&path).ok().map(|t| sys::external(&t));
            e
        } else {
            let kind = if ty.is_dir() {
                FileKind::Dir
            } else if ty.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            };
            entry(&mut owners, name, kind, Some(&meta))
        };
        out.push(listed);
    }
    Ok(out)
}
