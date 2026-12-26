use super::{Flow, Job, Trasher};
use crate::sys::{self, Kind};
use crate::watch;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

impl Job {
    pub(super) fn trash_all(&mut self, paths: Vec<PathBuf>, mut trasher: Trasher) -> Flow {
        let paths = self.vet(paths)?;
        self.progress.files_total = paths.len() as u64;
        for path in paths {
            self.begin(&path, Path::new(""), 0);
            let _released = watch::release_under(&path);
            if self.attempt(&path, || trasher(&path))?.is_some() {
                self.progress.files_done += 1;
            }
        }
        Ok(())
    }

    pub(super) fn wipe_all(&mut self, paths: Vec<PathBuf>) -> Flow {
        let paths = self.vet(paths)?;
        let mut total = (0, 0);
        for path in &paths {
            self.scan(path, &mut total)?;
        }
        (self.progress.files_total, self.progress.bytes_total) = total;
        for path in paths {
            self.wipe(&path)?;
        }
        Ok(())
    }

    /// Delete `path` without ever following a symlink. False if anything stayed.
    fn wipe(&mut self, path: &Path) -> Flow<bool> {
        let found = self.attempt(path, || {
            let meta = fs::symlink_metadata(path)?;
            Ok((sys::kind(path, &meta)?, meta))
        })?;
        let Some((kind, meta)) = found else {
            return Ok(false);
        };
        self.begin(path, Path::new(""), 0);
        if kind != Kind::Dir {
            let removed = self.attempt(path, || sys::remove_file(path))?.is_some();
            if removed {
                self.progress.files_done += 1;
                if meta.is_file() {
                    self.progress.bytes_done += meta.len();
                }
            }
            return Ok(removed);
        }
        let _released = watch::release_under(path);
        let Some(children) = self.attempt(path, || children(path))? else {
            return Ok(false);
        };
        let mut empty = true;
        for child in children {
            empty &= self.wipe(&child)?;
        }
        Ok(empty && self.attempt(path, || sys::remove_dir(path))?.is_some())
    }
}

/// The whole listing or nothing: a partial one would silently lose entries.
pub(super) fn children(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out =
        fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect::<io::Result<Vec<_>>>()?;
    out.sort_unstable();
    Ok(out)
}
