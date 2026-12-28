//! What is remembered, and the changes that can be made to it.

use crate::PanelMemory;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const MAX_COMMANDS: usize = 1000;
pub const MAX_TRUSTED: usize = 200;
/// When the ranks add up to more than this, old habits fade.
pub const MAX_RANK_SUM: f64 = 9000.0;
const AGING: f64 = 0.9;

#[derive(Debug, Clone, PartialEq)]
pub struct Visited {
    pub path: PathBuf,
    /// One for each visit, less what aging took.
    pub rank: f64,
    /// Seconds since 1970 of the latest visit.
    pub time: u64,
}

/// A file the user has allowed, as it was then.
#[derive(Debug, Clone, PartialEq)]
pub struct Trusted {
    pub path: PathBuf,
    /// Of the content, in hex.
    pub sha256: String,
}

impl Trusted {
    pub fn new(path: &Path, content: &[u8]) -> Self {
        let sha256 = Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect();
        Trusted { path: path.to_path_buf(), sha256 }
    }

    /// Paths are compared as written: `Path`'s own equality overlooks some differences.
    pub fn same_file(&self, path: &Path) -> bool {
        self.path.as_os_str() == path.as_os_str()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Data {
    pub panels: Option<[PanelMemory; 2]>,
    pub commands: Vec<String>,
    /// In the order they were added.
    pub bookmarks: Vec<PathBuf>,
    pub visited: Vec<Visited>,
    /// The latest allowed last.
    pub trusted: Vec<Trusted>,
}

#[derive(Debug, Clone)]
pub enum Change {
    Command(String),
    Visit(PathBuf, u64),
    /// Added or removed, rather than toggled: another nfar may have done the same.
    Bookmark(PathBuf, bool),
    Forget(PathBuf),
    Trust(Trusted),
}

impl Data {
    pub fn apply(&mut self, change: &Change) {
        match change {
            Change::Command(line) => self.add_command(line),
            Change::Visit(dir, time) => self.visit(dir, *time),
            Change::Bookmark(dir, true) => {
                if !self.bookmarks.contains(dir) {
                    self.bookmarks.push(dir.clone());
                }
            }
            Change::Bookmark(dir, false) => self.bookmarks.retain(|b| b != dir),
            Change::Forget(dir) => {
                self.bookmarks.retain(|b| b != dir);
                self.visited.retain(|v| v.path != *dir);
            }
            Change::Trust(trusted) => self.trust(trusted),
        }
    }

    fn add_command(&mut self, line: &str) {
        self.commands.retain(|c| c != line);
        self.commands.push(line.to_owned());
        let excess = self.commands.len().saturating_sub(MAX_COMMANDS);
        self.commands.drain(..excess);
    }

    fn trust(&mut self, trusted: &Trusted) {
        self.trusted.retain(|t| !t.same_file(&trusted.path));
        self.trusted.push(trusted.clone());
        let excess = self.trusted.len().saturating_sub(MAX_TRUSTED);
        self.trusted.drain(..excess);
    }

    fn visit(&mut self, dir: &PathBuf, time: u64) {
        // Aging comes first, or a folder new to us would be dropped at once.
        if self.visited.iter().map(|v| v.rank).sum::<f64>() + 1.0 > MAX_RANK_SUM {
            self.age();
        }
        match self.visited.iter_mut().find(|v| v.path == *dir) {
            Some(v) => {
                v.rank += 1.0;
                v.time = v.time.max(time);
            }
            None => self.visited.push(Visited { path: dir.clone(), rank: 1.0, time }),
        }
    }

    fn age(&mut self) {
        for v in &mut self.visited {
            v.rank *= AGING;
        }
        self.visited.retain(|v| v.rank >= 1.0);
    }
}
