//! Directory listing, sorting, masks, and background file jobs.

mod job;
mod list;
mod mask;
mod open;
mod rename;
mod sort;
mod sys;
mod watch;

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

pub use job::{JobHandle, start, system_trash};
pub use list::read_dir;
pub use mask::matches_mask;
pub use open::{OpensAs, open_with_system, opens_as};
pub use rename::{Renames, plan_renames, rename_many};
pub use sort::sort;
pub use watch::Watcher;

/// Create `path` and any missing parents. An existing path is an error.
pub fn make_folder(path: &Path) -> Result<()> {
    let real = sys::absolute(path);
    if fs::symlink_metadata(&real).is_ok() {
        bail!("{} already exists", path.display());
    }
    if let Err(why) = sys::check_destination(path, false) {
        bail!("cannot create {}: {why}", path.display());
    }
    if let Some(parent) = real.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", sys::external(parent).display()))?;
    }
    fs::create_dir(&real).with_context(|| format!("cannot create {}", path.display()))
}

/// Places to jump to: drives on Windows; the root, home and mounted volumes
/// elsewhere.
pub fn drives() -> Vec<PathBuf> {
    sys::drives()
}
