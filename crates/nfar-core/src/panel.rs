use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// The `..` entry.
    Parent,
    Dir,
    File,
    Symlink,
    /// Sockets, pipes and devices.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: OsString,
    pub kind: FileKind,
    /// True for directories, `..`, and symlinks that lead to a directory.
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Unix permission bits. On Windows only the execute bits mean anything:
    /// they are set for programs and scripts, judged by extension.
    pub mode: u32,
    /// Dot files, and on Windows also files with the hidden attribute.
    pub hidden: bool,
    pub owner: String,
    pub group: String,
    pub link_target: Option<PathBuf>,
}

impl FileEntry {
    pub fn is_parent(&self) -> bool {
        self.kind == FileKind::Parent
    }
    pub fn is_hidden(&self) -> bool {
        !self.is_parent() && self.hidden
    }
    pub fn is_executable(&self) -> bool {
        !self.is_dir && self.mode & 0o111 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortMode {
    #[default]
    Name,
    Extension,
    Modified,
    Size,
    Unsorted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ViewMode {
    /// Three columns of names.
    Brief,
    /// Two columns of names.
    #[default]
    Medium,
    /// Name, size, date, time.
    Full,
}

impl ViewMode {
    /// Side-by-side columns of names, each filling top to bottom.
    pub fn columns(self) -> usize {
        match self {
            ViewMode::Brief => 3,
            ViewMode::Medium => 2,
            ViewMode::Full => 1,
        }
    }
}

/// The state of a file in Git, or for a folder, the first of these found in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mark {
    Conflict,
    /// Differs from what is staged.
    Modified,
    /// Changed, and all of it is staged.
    Staged,
    Untracked,
}

#[derive(Debug, Clone, Default)]
pub struct PanelState {
    pub dir: PathBuf,
    pub entries: Vec<FileEntry>,
    pub cursor: usize,
    /// Index of the first entry on screen.
    pub top: usize,
    pub selected: HashSet<OsString>,
    pub sort: SortMode,
    pub reverse: bool,
    pub view: ViewMode,
    pub show_hidden: bool,
    /// What Git says about entries, by name. Those without a word are unchanged.
    pub marks: HashMap<OsString, Mark>,
    /// Shown in the bottom border, such as the Git branch.
    pub note: String,
}

impl PanelState {
    pub fn current(&self) -> Option<&FileEntry> {
        self.entries.get(self.cursor)
    }
    pub fn is_selected(&self, name: &OsStr) -> bool {
        self.selected.contains(name)
    }
    /// Move the cursor and keep it on screen. `rows` is the height of one column.
    pub fn move_cursor(&mut self, delta: isize, rows: usize) {
        let last = self.entries.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(delta).min(last);
        self.scroll_into_view(rows);
    }
    pub fn scroll_into_view(&mut self, rows: usize) {
        self.cursor = self.cursor.min(self.entries.len().saturating_sub(1));
        let page = (rows * self.view.columns()).max(1);
        if self.cursor < self.top {
            self.top = self.cursor;
        } else if self.cursor >= self.top + page {
            self.top = self.cursor + 1 - page;
        }
        self.top = self.top.min(self.entries.len().saturating_sub(page));
    }
    pub fn cursor_to(&mut self, name: &OsStr, rows: usize) {
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.cursor = i;
        }
        self.scroll_into_view(rows);
    }
    pub fn toggle_current(&mut self) {
        let Some(name) = self.current().filter(|e| !e.is_parent()).map(|e| e.name.clone()) else {
            return;
        };
        if !self.selected.remove(&name) {
            self.selected.insert(name);
        }
    }
    /// What a file command acts on: the selection, or else the entry under the
    /// cursor. Never includes `..`. In listing order.
    pub fn targets(&self) -> Vec<PathBuf> {
        if self.selected.is_empty() {
            return self
                .current()
                .filter(|e| !e.is_parent())
                .map(|e| self.dir.join(&e.name))
                .into_iter()
                .collect();
        }
        self.entries
            .iter()
            .filter(|e| !e.is_parent() && self.is_selected(&e.name))
            .map(|e| self.dir.join(&e.name))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(n: usize) -> PanelState {
        let entries = (0..n)
            .map(|i| FileEntry {
                name: if i == 0 { "..".into() } else { format!("f{i}").into() },
                kind: if i == 0 { FileKind::Parent } else { FileKind::File },
                is_dir: i == 0,
                size: 0,
                modified: None,
                mode: 0,
                hidden: false,
                owner: String::new(),
                group: String::new(),
                link_target: None,
            })
            .collect();
        PanelState { dir: "/d".into(), entries, ..Default::default() }
    }

    #[test]
    fn cursor_scrolls_and_clamps() {
        let mut p = panel(50);
        p.move_cursor(25, 10);
        assert_eq!((p.cursor, p.top), (25, 6));
        p.move_cursor(1000, 10);
        assert_eq!((p.cursor, p.top), (49, 30));
        p.move_cursor(-1000, 10);
        assert_eq!((p.cursor, p.top), (0, 0));
    }

    #[test]
    fn empty_panel_is_safe() {
        let mut p = PanelState::default();
        p.move_cursor(5, 0);
        p.toggle_current();
        assert!(p.targets().is_empty());
    }

    #[test]
    fn parent_is_never_a_target() {
        let mut p = panel(3);
        p.toggle_current();
        assert!(p.selected.is_empty() && p.targets().is_empty());
        p.cursor = 1;
        assert_eq!(p.targets(), [PathBuf::from("/d/f1")]);
        p.cursor = 2;
        p.toggle_current();
        p.cursor = 1;
        assert_eq!(p.targets(), [PathBuf::from("/d/f2")]);
    }
}
