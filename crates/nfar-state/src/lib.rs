//! What nfar remembers between runs, and leaving in the panel's folder.

mod data;
mod disk;
mod json;
mod places;
mod reviews;
mod shell;

use anyhow::Result;
use data::{Change, Data, Trusted};
use nfar_core::{SortMode, ViewMode};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub use reviews::{Note, Reviews};
pub use shell::shell_init;

/// How a panel was left.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PanelMemory {
    pub dir: PathBuf,
    pub sort: SortMode,
    pub reverse: bool,
    pub view: ViewMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceKind {
    Bookmark,
    Visited,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    pub kind: PlaceKind,
}

/// Several nfars may run at once: `save` adds what this one did to what is on
/// the disk by then, rather than replacing it.
#[derive(Debug, Default)]
pub struct State {
    file: PathBuf,
    /// What was on the disk, with our own changes applied.
    data: Data,
    /// What we did since the last save, to do again to what is on the disk then.
    log: Vec<Change>,
    panels_changed: bool,
    last_visit: Option<PathBuf>,
}

impl State {
    /// Read `file`. Missing is empty. Unreadable or damaged is empty too, and
    /// `save` must then keep the damaged file under another name.
    pub fn load(file: &Path) -> Self {
        State { file: file.to_path_buf(), data: disk::load(file), ..State::default() }
    }

    /// Write atomically, readable by the user alone, creating folders as needed.
    pub fn save(&mut self) -> Result<()> {
        if self.log.is_empty() && !self.panels_changed {
            return Ok(());
        }
        let panels = self.data.panels.as_ref().filter(|_| self.panels_changed);
        self.data = disk::save(&self.file, &self.data, &self.log, panels)?;
        self.log.clear();
        self.panels_changed = false;
        Ok(())
    }

    /// Left and right, as they were last saved.
    pub fn panels(&self) -> Option<[PanelMemory; 2]> {
        self.data.panels.clone()
    }

    pub fn set_panels(&mut self, panels: [PanelMemory; 2]) {
        self.data.panels = Some(panels);
        self.panels_changed = true;
    }

    /// Command lines, oldest first, without repeats, at most 1000.
    pub fn commands(&self) -> Vec<String> {
        self.data.commands.clone()
    }

    pub fn add_command(&mut self, line: &str) {
        // A leading space asks for the line not to be remembered, as in shells.
        if line.starts_with(' ') || line.trim().is_empty() {
            return;
        }
        self.change(Change::Command(line.to_owned()));
    }

    /// The user has gone to this folder.
    pub fn visit(&mut self, dir: &Path) {
        self.visit_at(dir, now());
    }

    fn visit_at(&mut self, dir: &Path, time: u64) {
        if dir.as_os_str().is_empty() || self.last_visit.as_deref() == Some(dir) {
            return;
        }
        self.last_visit = Some(dir.to_path_buf());
        self.change(Change::Visit(dir.to_path_buf(), time));
    }

    /// Returns whether it is a bookmark now.
    pub fn toggle_bookmark(&mut self, dir: &Path) -> bool {
        if dir.as_os_str().is_empty() {
            return false;
        }
        let add = !self.data.bookmarks.iter().any(|b| b == dir);
        self.change(Change::Bookmark(dir.to_path_buf(), add));
        add
    }

    /// Forget a folder: bookmark, visits and all.
    pub fn forget(&mut self, dir: &Path) {
        if self.last_visit.as_deref() == Some(dir) {
            self.last_visit = None;
        }
        self.change(Change::Forget(dir.to_path_buf()));
    }

    /// Whether the user has allowed this file, with exactly this content, to offer commands.
    pub fn trusts(&self, file: &Path, content: &[u8]) -> bool {
        let wanted = Trusted::new(file, content);
        self.data.trusted.iter().any(|t| t.same_file(file) && t.sha256 == wanted.sha256)
    }

    pub fn trust(&mut self, file: &Path, content: &[u8]) {
        self.change(Change::Trust(Trusted::new(file, content)));
    }

    /// Folders matching every word of `query` (any case), bookmarks first, then by a
    /// mix of how often and how recently they were visited. Touches no disk.
    pub fn places(&self, query: &str) -> Vec<Place> {
        places::find(&self.data, query, now())
    }

    fn change(&mut self, change: Change) {
        self.data.apply(&change);
        self.log.push(change);
    }
}

/// Seconds since 1970; a clock set before that counts as 1970.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests;
