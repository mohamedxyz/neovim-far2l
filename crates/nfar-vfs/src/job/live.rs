//! A side that can be opened again, since a connection may be lost.

use super::{Job, Opened};
use crate::files::{Files, Item, NewFile};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

pub(super) struct Live {
    /// What to open again.
    dir: PathBuf,
    now: RwLock<Arc<dyn Files>>,
    /// Temporary files of ours that could not be removed.
    left: Mutex<Vec<Vec<u8>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether this is the name of a temporary file that this program made.
fn is_ours(path: &[u8]) -> bool {
    let name = path.rsplit(|&b| b == b'/' || b == b'\\').next().unwrap_or_default();
    name.starts_with(format!(".nfar-{}-", std::process::id()).as_bytes())
}

impl Live {
    fn now(&self) -> Arc<dyn Files> {
        self.now.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn remove_left(&self) {
        let files = self.now();
        lock(&self.left).retain(|path| {
            files.remove(path, false).is_err_and(|e| e.kind() != ErrorKind::NotFound)
        });
    }
}

impl Files for Live {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        self.now().list(dir)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        self.now().stat(path)
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        self.now().read(path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        self.now().read_link(path)
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        self.now().write(path, content, new)
    }

    fn make_dir(&self, path: &[u8]) -> io::Result<()> {
        self.now().make_dir(path)
    }

    fn make_link(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        self.now().make_link(path, target)
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        let removed = self.now().remove(path, is_dir);
        if removed.as_ref().is_err_and(|e| e.kind() != ErrorKind::NotFound) && is_ours(path) {
            lock(&self.left).push(path.to_vec());
        }
        removed
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        self.now().rename(from, to, replace)
    }
}

impl Job {
    /// Open the side that `dir` is on, so that it can be opened again.
    pub(super) fn connect(&mut self, dir: &Path) -> Opened {
        let (mut side, inner) = (self.open)(dir)?;
        let live = Arc::new(Live {
            dir: dir.to_owned(),
            now: RwLock::new(side.files),
            left: Mutex::default(),
        });
        side.files = live.clone();
        self.lives.push(live);
        Ok((side, inner))
    }

    /// Before trying again, open every side anew, which costs nothing where
    /// the connection still holds, and clear away what was left behind.
    pub(super) fn reconnect(&self) {
        for live in &self.lives {
            // One that cannot be opened now fails the next try, which is asked about.
            if let Ok((side, _)) = (self.open)(&live.dir) {
                *live.now.write().unwrap_or_else(PoisonError::into_inner) = side.files;
                live.remove_left();
            }
        }
    }

    /// A last try at what is left, if there is anything.
    pub(super) fn tidy_up(&self) {
        if self.lives.iter().any(|live| !lock(&live.left).is_empty()) {
            self.reconnect();
        }
    }
}
