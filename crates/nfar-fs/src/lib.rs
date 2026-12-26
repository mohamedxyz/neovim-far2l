//! Directory listing, sorting, masks, and background file jobs.

use anyhow::Result;
use nfar_core::{FileEntry, JobEvent, JobId, JobRequest, SortMode};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::mpsc::Sender;

/// List `dir`, with `..` first unless it is the root. Unsorted.
pub fn read_dir(_dir: &Path, _show_hidden: bool) -> Result<Vec<FileEntry>> {
    todo!()
}

/// `..` first, then directories, then files. `reverse` flips within each group.
pub fn sort(_entries: &mut [FileEntry], _mode: SortMode, _reverse: bool) {
    todo!()
}

/// Far-style mask list: `*.rs,*.toml|test*` (after `|` come exclusions).
pub fn matches_mask(_name: &OsStr, _mask: &str) -> bool {
    todo!()
}

/// Create `path` and any missing parents. An existing path is an error.
pub fn make_folder(_path: &Path) -> Result<()> {
    todo!()
}

/// A running job. Dropping the handle does not stop the job.
#[derive(Debug)]
pub struct JobHandle {
    pub id: JobId,
}

impl JobHandle {
    pub fn cancel(&self) {
        todo!()
    }
}

/// Start a job on its own thread.
pub fn start(_request: JobRequest, _events: Sender<JobEvent>) -> JobHandle {
    todo!()
}

/// Watches the panels' directories and calls back, debounced, when one changes.
pub struct Watcher {}

impl Watcher {
    pub fn new(_on_change: impl Fn(&Path) + Send + 'static) -> Result<Self> {
        todo!()
    }
    /// Replace the watched set. Directories that cannot be watched are ignored.
    pub fn watch(&mut self, _dirs: &[&Path]) {
        todo!()
    }
}
