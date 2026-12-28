//! A folder: its first names at once, then everything below it counted.

use crate::format;
use crate::read::unreadable;
use nfar_core::Preview;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NAMES: usize = 200;
const EVERY: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Count {
    folders: u64,
    files: u64,
    bytes: u64,
    unreadable: bool,
    /// Folders still to be listed.
    waiting: Vec<PathBuf>,
}

impl Count {
    /// Count one folder's entries, never following a link. `None` if told to stop.
    fn list(
        &mut self,
        entries: fs::ReadDir,
        stale: &dyn Fn() -> bool,
        mut each: impl FnMut(&Count, &fs::DirEntry, bool),
    ) -> Option<()> {
        for entry in entries {
            if stale() {
                return None;
            }
            let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|k| (e, k))) else {
                self.unreadable = true;
                continue;
            };
            if kind.is_dir() {
                self.folders += 1;
                self.waiting.push(entry.path());
            } else {
                self.files += 1;
                if kind.is_file() {
                    let size = entry.metadata().map_or(0, |m| m.len());
                    self.bytes = self.bytes.saturating_add(size);
                }
            }
            each(self, &entry, kind.is_dir());
        }
        Some(())
    }

    fn facts(&self) -> String {
        let plural = |n: u64, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
        let mut out = format!(
            "{}, {}, {}",
            plural(self.folders, "folder"),
            plural(self.files, "file"),
            format::size(self.bytes)
        );
        if self.unreadable {
            out.push_str(", some unreadable");
        }
        out
    }
}

/// False if `stale` stopped the count.
pub fn preview(
    path: &Path,
    mut preview: Preview,
    stale: &dyn Fn() -> bool,
    show: &mut dyn FnMut(Preview),
) -> bool {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) => {
            preview.info = unreadable(&e);
            show(preview);
            return true;
        }
    };
    let mut count = Count::default();
    let mut names = Vec::new();
    let mut shown = Instant::now();
    let listed = count.list(entries, stale, |count, entry, dir| {
        names.push((!dir, format::clean(&entry.file_name().to_string_lossy())));
        // A huge folder must not be held whole in memory.
        if names.len() >= 4 * NAMES {
            names.sort_unstable();
            names.truncate(NAMES);
        }
        if due(&mut shown) {
            show(counting(count, &preview));
        }
    });
    if listed.is_none() {
        return false;
    }
    preview.cut = count.folders + count.files > NAMES as u64;
    preview.lines = first_names(names);
    if !count.waiting.is_empty() {
        show(counting(&count, &preview));
    }
    while let Some(dir) = count.waiting.pop() {
        let listed = match fs::read_dir(dir) {
            Ok(entries) => count.list(entries, stale, |count, _, _| {
                if due(&mut shown) {
                    show(counting(count, &preview));
                }
            }),
            Err(_) => {
                count.unreadable = true;
                Some(())
            }
        };
        if listed.is_none() {
            return false;
        }
    }
    preview.info = count.facts();
    show(preview);
    true
}

/// Whether it is time to report again.
fn due(shown: &mut Instant) -> bool {
    let due = shown.elapsed() >= EVERY;
    if due {
        *shown = Instant::now();
    }
    due
}

fn counting(count: &Count, preview: &Preview) -> Preview {
    Preview { info: format!("counting… {}", count.facts()), ..preview.clone() }
}

/// Folders first, as in the panels.
fn first_names(mut names: Vec<(bool, String)>) -> Vec<String> {
    names.sort_unstable();
    let slash = std::path::MAIN_SEPARATOR;
    names
        .into_iter()
        .take(NAMES)
        .map(|(file, name)| if file { name } else { format!("{name}{slash}") })
        .collect()
}
