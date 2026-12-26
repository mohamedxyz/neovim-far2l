//! Directory listing, sorting, masks, and background file jobs.

mod job;
mod list;
mod mask;
mod sort;
mod sys;
mod watch;

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;

pub use job::{JobHandle, start};
pub use list::read_dir;
pub use mask::matches_mask;
pub use sort::sort;
pub use watch::Watcher;

/// Create `path` and any missing parents. An existing path is an error.
pub fn make_folder(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        bail!("{} already exists", path.display());
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    fs::create_dir(path).with_context(|| format!("cannot create {}", path.display()))
}
