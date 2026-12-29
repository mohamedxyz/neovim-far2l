//! What Git knows about the folders on screen, asked of the user's own `git`.

mod patch;
mod repo;
mod review;
mod reviewer;
mod run;
mod status;
mod watch;

use anyhow::{Context, Result};
use nfar_core::Mark;
pub use patch::{Line, LineKind, Patch};
pub use review::{Against, Commit, File, Kind, Rejected, Review, Worktree};
pub use reviewer::Reviewer;
use run::Runner;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub mark: Mark,
    pub deleted: bool,
    /// The former path of a renamed file.
    pub was: Option<PathBuf>,
}

/// One working tree as it was when last asked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tree {
    /// In the same form as the folder given to `Git::look`, so that symlinked paths compare equal.
    pub root: PathBuf,
    /// The branch, or a short commit id in parentheses when there is none.
    pub branch: String,
    /// Commits not pushed to, and not pulled from, the upstream branch.
    pub ahead: usize,
    pub behind: usize,
    /// Conflicts first, then by path.
    pub changes: Vec<Change>,
    /// The mark of every changed path and of the folders above it, below the root.
    marks: HashMap<PathBuf, Mark>,
    /// Folders that are untracked with all that is in them, below the root.
    untracked: HashSet<PathBuf>,
    /// A folder that leads into the tree through a link, and where it arrives.
    alias: Option<(PathBuf, PathBuf)>,
}

impl Tree {
    /// For a file its own mark, for a folder the first (as `Mark` is ordered) of what is inside.
    pub fn mark(&self, path: &Path) -> Option<Mark> {
        match &self.alias {
            Some((link, target)) if path.starts_with(link) => {
                self.mark_below(&target.join(path.strip_prefix(link).ok()?))
            }
            _ => self.mark_below(path.strip_prefix(&self.root).ok()?),
        }
    }

    /// `path` is relative to the root, which itself has no mark.
    fn mark_below(&self, path: &Path) -> Option<Mark> {
        if let Some(&mark) = self.marks.get(path) {
            return Some(mark);
        }
        path.ancestors().any(|a| self.untracked.contains(a)).then_some(Mark::Untracked)
    }

    /// Such as `main +2 -1 *`: branch, ahead, behind, and a star for changes.
    pub fn summary(&self) -> String {
        let mut out = self.branch.clone();
        if self.ahead > 0 {
            out.push_str(&format!(" +{}", self.ahead));
        }
        if self.behind > 0 {
            out.push_str(&format!(" -{}", self.behind));
        }
        if !self.changes.is_empty() {
            out.push_str(" *");
        }
        out
    }
}

/// Keeps an eye on the trees that the panels are in, from a background thread.
pub struct Git {
    /// `None` without a `git` program.
    watch: Option<watch::Watch>,
}

impl Git {
    /// `wake` is called from a background thread when some tree has changed.
    /// Without a `git` program nothing is ever known.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Git { watch: Runner::find().and_then(|runner| watch::Watch::start(runner, wake)) }
    }

    /// The folders on screen from now on. Asks about them again. Never blocks.
    pub fn look(&self, dirs: &[&Path]) {
        if let Some(watch) = &self.watch {
            watch.look(dirs);
        }
    }

    /// The tree that `dir` is in, if known by now and `dir` was given to `look`.
    pub fn tree(&self, dir: &Path) -> Option<Arc<Tree>> {
        self.watch.as_ref()?.tree(dir)
    }
}

fn runner() -> Result<Runner> {
    Runner::find().context("there is no git program on the path")
}

/// The content of a file in the last commit; empty if it was not there. Blocks for
/// a moment, as does everything below.
pub fn last_committed(file: &Path) -> Result<Vec<u8>> {
    repo::last_committed(&runner()?, file)
}

impl Review {
    /// The content of a file as it was; empty if it was not there.
    pub fn older(&self, file: &File) -> Result<Vec<u8>> {
        review::older(&runner()?, self, file)
    }

    /// Make the file what it was, on the disk and in the index. A new file is given
    /// to `remove`. Fails if the file is not as this review has seen it.
    pub fn reject(
        &self,
        file: &File,
        remove: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Rejected> {
        review::reject(&runner()?, self, file, remove)
    }

    /// The same for one hunk of it, as `Patch::hunk` gives it.
    pub fn reject_hunk(&self, file: &File, hunk: &[Line]) -> Result<Rejected> {
        review::reject_hunk(&runner()?, self, file, hunk)
    }

    /// Stage the files as they are. Returns how many were left alone, because they
    /// are not as this review has seen them.
    pub fn stage(&self, files: &[File]) -> Result<usize> {
        review::stage(&runner()?, &self.root, files)
    }

    /// The latest commits, the last one first.
    pub fn commits(&self) -> Result<Vec<Commit>> {
        review::commits(&runner()?, &self.root)
    }

    /// All working trees of the repository, the main one first.
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        review::worktrees(&runner()?, &self.root)
    }
}

impl Rejected {
    /// Undo it, unless something has been written there since.
    pub fn take_back(&self) -> Result<()> {
        review::take_back(&runner()?, self)
    }
}

#[cfg(test)]
mod tests;
