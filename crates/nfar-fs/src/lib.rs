//! Directory listing, sorting, masks, and background file jobs.

mod job;
mod list;
mod mask;
mod sort;
mod sys;
mod watch;

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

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

/// Places to jump to: drives on Windows; the root, home and mounted volumes
/// elsewhere.
pub fn drives() -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("/")];
    out.extend(std::env::home_dir());
    let user = std::env::var_os("USER").unwrap_or_default();
    for dir in [Path::new("/Volumes"), Path::new("/mnt"), &Path::new("/run/media").join(&user)] {
        let mut mounts: Vec<_> =
            fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        mounts.retain(|p| p.is_dir());
        mounts.sort();
        out.extend(mounts);
    }
    out
}
