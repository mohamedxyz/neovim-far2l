//! What Git knows about the folders on screen, asked of the user's own `git`.

use anyhow::Result;
use nfar_core::Mark;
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
}

impl Tree {
    /// For a file its own mark, for a folder the first (as `Mark` is ordered) of what is inside.
    pub fn mark(&self, _path: &Path) -> Option<Mark> {
        None
    }

    /// Such as `main +2 -1 *`: branch, ahead, behind, and a star for changes.
    pub fn summary(&self) -> String {
        String::new()
    }
}

/// Keeps an eye on the trees that the panels are in, from a background thread.
pub struct Git {}

impl Git {
    /// `wake` is called from a background thread when some tree has changed.
    /// Without a `git` program nothing is ever known.
    pub fn new(_wake: impl Fn() + Send + Sync + 'static) -> Self {
        Git {}
    }

    /// The folders on screen from now on. Asks about them again. Never blocks.
    pub fn look(&self, _dirs: &[&Path]) {}

    /// The tree that `dir` is in, if known by now and `dir` was given to `look`.
    pub fn tree(&self, _dir: &Path) -> Option<Arc<Tree>> {
        None
    }
}

/// The content of a file in the last commit; empty if it was not there. Blocks for a moment.
pub fn last_committed(_file: &Path) -> Result<Vec<u8>> {
    Ok(Vec::new())
}
