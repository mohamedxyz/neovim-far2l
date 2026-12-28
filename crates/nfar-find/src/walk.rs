//! How both kinds of search read a tree.

use ignore::WalkBuilder;
use std::path::{Path, PathBuf};
use std::thread;

pub fn threads() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get())
}

/// `root` in full, so that ignore rules and relative paths agree about it.
pub fn absolute(root: &Path) -> PathBuf {
    // Only the empty path fails for a reason that matters, and it means here.
    std::path::absolute(root).unwrap_or_else(|_| PathBuf::from("."))
}

/// Everything below `root` but `.git`. `ignored` takes in what ignore files
/// exclude too.
pub fn builder(root: &Path, hidden: bool, ignored: bool) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .current_dir(root)
        .threads(threads())
        .follow_links(false)
        .hidden(!hidden)
        .parents(!ignored)
        .ignore(!ignored)
        .git_ignore(!ignored)
        .git_global(!ignored)
        .git_exclude(!ignored)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git");
    builder
}
