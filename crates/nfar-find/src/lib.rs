//! Finding files by name and by content, in the background.

mod finder;
mod line;
mod rank;
mod search;
mod walk;

use anyhow::Result;
use std::ffi::OsStr;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How many results are kept, best or first found.
pub const MAX_FILES: usize = 1000;
pub const MAX_LINES: usize = 10_000;

/// A file or folder whose path matches the typed letters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHit {
    /// Relative to the root of the search.
    pub path: PathBuf,
    pub is_dir: bool,
    /// The path as shown (`nfar_core::text::display_name`), and the byte ranges of it that matched.
    pub text: String,
    pub matched: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Default)]
pub struct Found {
    /// The query these belong to; may lag behind the last `Finder::query`.
    pub query: String,
    /// Best first, at most `MAX_FILES`.
    pub hits: Vec<FileHit>,
    /// How many matched in all.
    pub matches: usize,
    /// How many files and folders are known so far.
    pub scanned: usize,
    /// The tree has been read completely.
    pub done: bool,
}

/// A panic elsewhere must not take the results with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lists everything below a folder once and ranks it against what is typed.
/// Dropping it stops the work without waiting.
pub struct Finder {
    shared: Arc<finder::Shared>,
}

impl Finder {
    /// Never blocks. Leaves out what `.gitignore` and friends exclude, `.git`
    /// itself, and, unless `hidden`, hidden files. `wake` is called from a
    /// background thread whenever `results` has something new.
    pub fn start(root: &Path, hidden: bool, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Finder { shared: finder::start(root, hidden, wake) }
    }

    /// Rank against `text` from now on. Never blocks. Empty shows everything.
    pub fn query(&mut self, text: &str) {
        self.shared.query(text);
    }

    pub fn results(&self) -> Found {
        self.shared.results()
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

/// Decides by a file's name whether to look into it.
pub type NameFilter = Box<dyn Fn(&OsStr) -> bool + Send + Sync>;

pub struct SearchRequest {
    pub root: PathBuf,
    pub filter: NameFilter,
    pub text: String,
    /// `text` is a regular expression rather than plain text.
    pub regex: bool,
    pub match_case: bool,
    pub hidden: bool,
    /// Look into what `.gitignore` excludes too.
    pub ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineHit {
    /// Relative to the root of the search.
    pub path: PathBuf,
    /// Both count from 1; the column counts bytes, as Neovim's `cursor()` does.
    pub line: u64,
    pub column: u64,
    /// The line, without control characters, cut to a sensible length around the match.
    pub text: String,
    /// Byte ranges of `text` that matched.
    pub matched: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchProgress {
    /// Hits so far, at most `MAX_LINES`.
    pub hits: usize,
    /// Files looked into so far.
    pub files: usize,
    /// Files and folders that could not be read.
    pub errors: usize,
    pub done: bool,
    /// Stopped early because of `MAX_LINES`.
    pub truncated: bool,
}

/// A running or finished search. Dropping it stops the work without waiting.
pub struct Search {
    shared: Arc<search::Shared>,
}

impl Search {
    /// Never blocks. A bad regular expression is an error with a clear message.
    pub fn start(request: SearchRequest, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Ok(Search { shared: search::start(request, wake)? })
    }

    pub fn progress(&self) -> SearchProgress {
        self.shared.progress()
    }

    /// Hits from the `from`th on. Earlier hits never change or move.
    pub fn hits(&self, from: usize) -> Vec<LineHit> {
        self.shared.hits(from)
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.shared.stop();
    }
}
