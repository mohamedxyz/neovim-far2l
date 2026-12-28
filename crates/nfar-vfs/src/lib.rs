//! Folders that are not on this computer's disks: inside archives, and on
//! other machines by SSH. They have paths like any other folder, such as
//! `/home/me/things.zip/src` and `ssh://me@host/var/log`.

mod archive;
mod files;
mod job;
mod names;
mod place;
mod sftp;

use anyhow::Result;
use files::Files;
use nfar_core::{FileEntry, JobEvent, JobRequest};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use tempfile::TempPath;

pub use files::{NewOwner, Stamp};
pub use place::Place;

/// Whether a file with this name can be entered like a folder.
pub fn is_archive(name: &OsStr) -> bool {
    archive::is_archive(name)
}

/// Whether a path is inside an archive or on another machine. Looks at the
/// local disk, but never at the network.
pub fn is_virtual(path: &Path) -> bool {
    !matches!(Place::of(path), Place::Local)
}

/// Whether what is at `path` is away, for whoever copies or deletes it: its
/// folder is what tells. An archive file is a file like any other.
pub fn is_virtual_item(path: &Path) -> bool {
    !matches!(Place::of(path), Place::Local) && !is_archive_file(path)
}

/// Whether a destination is away. Only a separator at the end makes an
/// archive file mean the inside of it.
pub fn is_virtual_target(dest: &Path) -> bool {
    // `Place` does not see an archive behind a separator.
    let trimmed: PathBuf = dest.components().collect();
    let slashed = dest.as_os_str().as_encoded_bytes().last().is_some_and(|&b| is_separator(b));
    if slashed { is_virtual(&trimmed) } else { is_virtual_item(&trimmed) }
}

/// Whether `path` is an archive file itself, and not something in one.
pub fn is_archive_file(path: &Path) -> bool {
    matches!(Place::of(path), Place::Archive { inner, .. } if inner.is_empty())
}

fn is_separator(byte: u8) -> bool {
    std::path::is_separator(char::from(byte))
}

/// Stops the job when told to. Dropping it does not.
#[derive(Debug, Clone)]
pub struct VfsJob {
    cancel: Arc<AtomicBool>,
}

impl VfsJob {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// Open archives and connections, kept for the next time. Cheap to clone. All
/// calls but `start` block, possibly for as long as a network needs, so they
/// belong on a background thread.
#[derive(Clone, Default)]
pub struct Vfs {
    archives: Arc<archive::Archives>,
    machines: Arc<sftp::Machines>,
}

impl Vfs {
    /// Like `nfar_fs::read_dir`: with `..` first, folders before files is up to `sort`.
    pub fn read_dir(&self, dir: &Path, hidden: bool) -> Result<Vec<FileEntry>> {
        let (files, inner) = self.files(dir)?;
        let mut entries = files::read_dir(&*files, &inner, hidden)?;
        if cfg!(windows) && is_virtual(dir) {
            entries.iter_mut().for_each(|e| names::guard(&mut e.name));
        }
        Ok(entries)
    }

    /// The home folder on a machine, as `ssh://…`. `target` is what `ssh` takes:
    /// `host`, `user@host`, an alias from its settings, any of them with `:port`.
    pub fn home(&self, target: &str) -> Result<PathBuf> {
        self.machines.home(target)
    }

    /// A copy on the local disk, with the same ending so that programs know what it is.
    pub fn fetch(&self, path: &Path) -> Result<(TempPath, Option<Stamp>)> {
        let (files, inner) = self.files(path)?;
        files::fetch(&*files, &inner, path)
    }

    /// Replace `path` with the content of a local file, all or nothing. With
    /// `seen`, from `fetch`, false says that the file has changed since and was
    /// left alone. Fails with `NewOwner` if its owner would change, unless that
    /// is agreed to.
    pub fn store(
        &self,
        local: &Path,
        path: &Path,
        seen: Option<Stamp>,
        new_owner: bool,
    ) -> Result<bool> {
        let (files, inner) = self.files(path)?;
        files::store(&*files, local, &inner, seen, new_owner)
    }

    pub fn make_folder(&self, path: &Path) -> Result<()> {
        let (files, inner) = self.files(path)?;
        Ok(files.make_dir(&inner)?)
    }

    /// Copy, move or wipe where at least one side is virtual, with the same events and
    /// the same rules for destinations and conflicts as a local job.
    pub fn start(&self, request: JobRequest, events: Sender<JobEvent>) -> VfsJob {
        let cancel = Arc::new(AtomicBool::new(false));
        job::start(self.clone(), request, events, cancel.clone());
        VfsJob { cancel }
    }

    /// Whatever is behind a path, and the path in there.
    fn files(&self, path: &Path) -> Result<(Arc<dyn Files>, Vec<u8>)> {
        let place = Place::of(path);
        if cfg!(windows) && place != Place::Local && names::is_guarded(path.as_os_str()) {
            anyhow::bail!(names::REFUSED);
        }
        Ok(match place {
            Place::Local => (Arc::new(files::Disk), path.as_os_str().as_encoded_bytes().to_vec()),
            Place::Archive { file, inner } => (self.archives.open(&file)?, inner),
            Place::Machine { target, path } => (self.machines.connect(&target)?, path),
        })
    }
}
