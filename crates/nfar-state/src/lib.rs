//! What nfar remembers between runs, and leaving in the panel's folder.

use anyhow::Result;
use nfar_core::{SortMode, ViewMode};
use std::path::{Path, PathBuf};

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
pub struct State {}

impl State {
    /// Read `file`. Missing is empty. Unreadable or damaged is empty too, and
    /// `save` must then keep the damaged file under another name.
    pub fn load(_file: &Path) -> Self {
        State {}
    }

    /// Write atomically, readable by the user alone, creating folders as needed.
    pub fn save(&mut self) -> Result<()> {
        Ok(())
    }

    /// Left and right, as they were last saved.
    pub fn panels(&self) -> Option<[PanelMemory; 2]> {
        None
    }

    pub fn set_panels(&mut self, _panels: [PanelMemory; 2]) {}

    /// Command lines, oldest first, without repeats, at most 1000.
    pub fn commands(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn add_command(&mut self, _line: &str) {}

    /// The user has gone to this folder.
    pub fn visit(&mut self, _dir: &Path) {}

    /// Returns whether it is a bookmark now.
    pub fn toggle_bookmark(&mut self, _dir: &Path) -> bool {
        false
    }

    /// Forget a folder: bookmark, visits and all.
    pub fn forget(&mut self, _dir: &Path) {}

    /// Folders matching every word of `query` (any case), bookmarks first, then by a
    /// mix of how often and how recently they were visited. Touches no disk.
    pub fn places(&self, _query: &str) -> Vec<Place> {
        Vec::new()
    }
}

/// The function `nf` for `bash`, `zsh`, `fish` or `powershell`: it runs nfar
/// with `--cd-file FILE` and then goes to the folder named there. `None` for
/// a shell we don't know.
pub fn shell_init(_shell: &str) -> Option<&'static str> {
    None
}
