//! Copy and move.
//!
//! Data goes into a temporary file beside the target and is renamed into place
//! only when complete. A target the user did not agree to replace is published
//! with a rename that cannot replace anything.

use super::remove::children;
use super::{Cancelled, Conflict, Flow, Job};
use crate::sys;
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

enum Fail {
    Cancel,
    Io(PathBuf, io::Error),
}

impl From<Cancelled> for Fail {
    fn from(_: Cancelled) -> Self {
        Fail::Cancel
    }
}

trait At<T> {
    fn at(self, path: &Path) -> Result<T, Fail>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T, Fail> {
        self.map_err(|e| Fail::Io(path.to_path_buf(), e))
    }
}

fn refuse(path: &Path, why: &str) -> Fail {
    Fail::Io(path.to_path_buf(), io::Error::other(why))
}

/// `None` asks for the target to be looked at again; `Some` says whether
/// everything under the source made it across.
type Step = Result<Option<bool>, Fail>;

impl Job {
    pub(super) fn transfer_all(&mut self, mv: bool, sources: Vec<PathBuf>, dest: PathBuf) -> Flow {
        let sources = self.vet(sources)?;
        let mut total = (0, 0);
        for source in &sources {
            self.scan(source, &mut total)?;
        }
        (self.progress.files_total, self.progress.bytes_total) = total;

        // A move that only changes letter case, on a case-insensitive disk.
        if let ([source], true) = (sources.as_slice(), mv)
            && is_case_rename(source, &dest)
        {
            self.attempt(source, || fs::rename(source, &dest))?;
            return Ok(());
        }

        let into = fs::metadata(&dest).is_ok_and(|m| m.is_dir());
        let make = !into && sources.len() > 1;
        if make {
            while fs::symlink_metadata(&dest).is_ok() {
                if !self.error(&dest, "the destination is not a directory")? {
                    return Ok(());
                }
            }
        }
        for source in &sources {
            let target = match source.file_name() {
                Some(name) if into || make => dest.join(name),
                _ => dest.clone(),
            };
            // Not inside a source, or the check below would come too late.
            if make
                && !overlaps(source, &target).unwrap_or(true)
                && self.attempt(&dest, || fs::create_dir_all(&dest))?.is_none()
            {
                continue;
            }
            self.transfer(mv, source, target)?;
        }
        Ok(())
    }

    fn transfer(&mut self, mv: bool, source: &Path, mut target: PathBuf) -> Flow<bool> {
        let mut renamed = false;
        loop {
            self.check()?;
            match self.step(mv, source, &mut target, &mut renamed) {
                Ok(Some(complete)) => return Ok(complete),
                Ok(None) => {}
                Err(Fail::Cancel) => return Err(Cancelled),
                Err(Fail::Io(path, e)) => {
                    if !self.error(&path, e)? {
                        return Ok(false);
                    }
                }
            }
        }
    }

    fn step(&mut self, mv: bool, source: &Path, target: &mut PathBuf, renamed: &mut bool) -> Step {
        let meta = fs::symlink_metadata(source).at(source)?;
        let existing = match fs::symlink_metadata(&target) {
            Ok(m) => Some(m),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(Fail::Io(target.clone(), e)),
        };
        if meta.is_dir() {
            if overlaps(source, target).at(source)? {
                return Err(refuse(source, "cannot copy or move a directory into itself"));
            }
        } else if existing.is_some() && same_file(source, target) {
            return Err(refuse(source, "source and target are the same file"));
        }

        let mut overwrite = false;
        if let Some(old) = &existing {
            let merge = meta.is_dir() && old.is_dir();
            let mismatch = meta.is_dir() != old.is_dir();
            // A name the user typed that is also taken is asked about again.
            if *renamed || !merge {
                if mismatch && !*renamed {
                    let why = if old.is_dir() {
                        "cannot replace a directory with a file"
                    } else {
                        "cannot replace a file with a directory"
                    };
                    return Err(refuse(target, why));
                }
                match self.conflict(source, target)? {
                    Conflict::Overwrite if mismatch => {
                        return Err(refuse(
                            target,
                            "cannot overwrite a directory with a file, or the reverse",
                        ));
                    }
                    Conflict::Overwrite => overwrite = !merge,
                    Conflict::Skip => {
                        self.skipped += 1;
                        return Ok(Some(false));
                    }
                    Conflict::Rename(name) => {
                        target.set_file_name(name);
                        *renamed = true;
                        return Ok(None);
                    }
                }
            }
        }

        let size = if meta.is_file() { meta.len() } else { 0 };
        self.begin(source, target, size);
        if meta.is_dir() {
            self.directory(mv, source, target, &meta, existing.is_none())
        } else {
            self.leaf(mv, source, target, &meta, overwrite)
        }
    }

    fn directory(
        &mut self,
        mv: bool,
        source: &Path,
        target: &Path,
        meta: &Metadata,
        absent: bool,
    ) -> Step {
        if mv && absent {
            let mut inside = (0, 0);
            self.scan(source, &mut inside)?;
            match sys::rename_noreplace(source, target) {
                Ok(()) => {
                    self.progress.files_done += inside.0;
                    self.progress.bytes_done += inside.1;
                    return Ok(Some(true));
                }
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) => return Err(Fail::Io(source.to_path_buf(), e)),
            }
        }
        // List before creating anything, so an unreadable directory leaves no trace.
        let entries = children(source).at(source)?;
        if absent {
            match fs::DirBuilder::new().mode(0o700).create(target) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) => return Err(Fail::Io(target.to_path_buf(), e)),
            }
        }
        let result = entries.iter().try_fold(true, |complete, child| {
            let name = child.file_name().unwrap_or_default();
            Ok::<_, Cancelled>(self.transfer(mv, child, target.join(name))? && complete)
        });
        // Last, because writing the contents needs write access and bumps mtime.
        // Best effort: some filesystems have no permissions or times to set.
        if absent {
            let _ = sys::set_mtime(target, meta);
            let _ = fs::set_permissions(target, permissions_for(meta, target));
        }
        let mut complete = result?;
        if mv && complete {
            complete = self.attempt(source, || fs::remove_dir(source))?.is_some();
        }
        Ok(Some(complete))
    }

    /// Anything that is not a directory.
    fn leaf(
        &mut self,
        mv: bool,
        source: &Path,
        target: &Path,
        meta: &Metadata,
        overwrite: bool,
    ) -> Step {
        if mv {
            match publish(source, target, overwrite) {
                Ok(()) => {
                    self.count(meta, meta.len());
                    return Ok(Some(true));
                }
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {}
                Err(e) if !overwrite && e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) => return Err(Fail::Io(source.to_path_buf(), e)),
            }
        }
        let before = self.progress.bytes_done;
        let temp = if meta.is_symlink() {
            copy_link(source, target, meta)?
        } else if meta.is_file() {
            self.copy_data(source, target)?
        } else {
            return Err(refuse(source, "special files (pipes, sockets, devices) are not copied"));
        };
        match publish(&temp.path, target, overwrite) {
            Ok(()) => temp.keep(),
            Err(e) if !overwrite && e.kind() == ErrorKind::AlreadyExists => {
                self.progress.bytes_done = before;
                return Ok(None);
            }
            Err(e) => return Err(Fail::Io(target.to_path_buf(), e)),
        }
        self.progress.files_done += 1;
        self.tick();
        if !mv {
            return Ok(Some(true));
        }
        // The new name must be on disk before the old one goes.
        if let Some(dir) = target.parent() {
            let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
            let _ = File::open(dir).and_then(|d| d.sync_all());
        }
        let removed = self.attempt(source, || {
            if !unchanged(meta, &fs::symlink_metadata(source)?) {
                return Err(io::Error::other("source changed while being moved; it was kept"));
            }
            fs::remove_file(source)
        })?;
        Ok(Some(removed.is_some()))
    }

    fn count(&mut self, meta: &Metadata, bytes: u64) {
        self.progress.files_done += 1;
        if meta.is_file() {
            self.progress.bytes_done += bytes;
        }
        self.tick();
    }

    /// Copy a regular file into a new temporary file beside `target`.
    fn copy_data(&mut self, source: &Path, target: &Path) -> Result<Temp, Fail> {
        // In case it was swapped for a symlink or a pipe since we looked.
        let mut input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(source)
            .at(source)?;
        let meta = input.metadata().at(source)?;
        if !meta.is_file() {
            return Err(refuse(source, "no longer a regular file"));
        }
        let (temp, mut output) = Temp::create(target, |path| {
            OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
        })
        .at(target)?;
        let mut buffer = vec![0; 256 * 1024];
        let start = self.progress.bytes_done;
        let mut written = 0;
        let result = loop {
            if let Err(c) = self.check() {
                break Err(c.into());
            }
            let n = match input.read(&mut buffer) {
                Ok(0) => break Ok(()),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => break Err(Fail::Io(source.to_path_buf(), e)),
            };
            if let Err(e) = output.write_all(&buffer[..n]) {
                break Err(Fail::Io(target.to_path_buf(), e));
            }
            written += n as u64;
            self.progress.file_done = written;
            self.progress.bytes_done = start + written;
            self.tick();
        };
        let result = result.and_then(|()| {
            let after = input.metadata().at(source)?;
            if after.len() != written || after.modified().ok() != meta.modified().ok() {
                return Err(refuse(source, "source changed while being copied"));
            }
            // Best effort: some filesystems have no permissions or times to set.
            let _ = output.set_permissions(permissions_for(&meta, &temp.path));
            if let Ok(time) = meta.modified() {
                let _ = output.set_modified(time);
            }
            output.sync_all().at(target)
        });
        if result.is_err() {
            self.progress.bytes_done = start;
        }
        result.map(|()| temp)
    }
}

/// The source's permission bits, minus set-id bits that would now mean
/// somebody else's id.
fn permissions_for(source: &Metadata, copy: &Path) -> Permissions {
    let mut mode = source.mode() & 0o7777;
    match fs::symlink_metadata(copy) {
        Ok(new) => {
            if new.uid() != source.uid() {
                mode &= !0o4000;
            }
            if new.gid() != source.gid() && !new.is_dir() {
                mode &= !0o2000;
            }
        }
        Err(_) => mode &= 0o1777,
    }
    Permissions::from_mode(mode)
}

fn copy_link(source: &Path, target: &Path, meta: &Metadata) -> Result<Temp, Fail> {
    let link = fs::read_link(source).at(source)?;
    let (temp, ()) = Temp::create(target, |path| symlink(&link, path)).at(target)?;
    let _ = sys::set_mtime(&temp.path, meta);
    Ok(temp)
}

fn publish(from: &Path, to: &Path, overwrite: bool) -> io::Result<()> {
    if overwrite { fs::rename(from, to) } else { sys::rename_noreplace(from, to) }
}

/// A temporary file, removed on drop unless it was renamed into place.
struct Temp {
    path: PathBuf,
    keep: bool,
}

impl Temp {
    fn create<T>(
        target: &Path,
        mut make: impl FnMut(&Path) -> io::Result<T>,
    ) -> io::Result<(Temp, T)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = target.with_file_name(format!(".nfar-{}-{n}.tmp", std::process::id()));
            match make(&path) {
                Ok(made) => return Ok((Temp { path, keep: false }, made)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn id(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    id(a) == id(b) && a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

/// Whether two paths reach one file, directly, through symlinks or as hard links.
fn same_file(a: &Path, b: &Path) -> bool {
    let ids = |p: &Path| [fs::symlink_metadata(p), fs::metadata(p)].map(|m| m.ok().map(|m| id(&m)));
    let b = ids(b);
    ids(a).iter().flatten().any(|x| b.iter().flatten().any(|y| x == y))
}

/// Whether directory `source` and `target` contain one another.
fn overlaps(source: &Path, target: &Path) -> io::Result<bool> {
    let meta = fs::symlink_metadata(source)?;
    if !meta.is_dir() {
        return Ok(false);
    }
    let source = source.canonicalize()?;
    let parent = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    // The nearest part of the target's parent that exists, symlinks resolved.
    let real = parent.ancestors().find_map(|a| {
        let a = if a.as_os_str().is_empty() { Path::new(".") } else { a };
        a.canonicalize().ok()
    });
    let reaches = |path: &Path, wanted: (u64, u64)| {
        path.ancestors().any(|a| fs::metadata(a).is_ok_and(|m| id(&m) == wanted))
    };
    if real.is_some_and(|r| r.starts_with(&source) || reaches(&r, id(&meta))) {
        return Ok(true);
    }
    Ok(fs::symlink_metadata(target).is_ok_and(|t| t.is_dir() && reaches(&source, id(&t))))
}

/// `a` and `b` are one directory entry that differs only in letter case.
fn is_case_rename(a: &Path, b: &Path) -> bool {
    let (Some(x), Some(y)) = (a.file_name(), b.file_name()) else { return false };
    let fold = |s: &std::ffi::OsStr| s.to_string_lossy().to_lowercase();
    if x == y || fold(x) != fold(y) || a.parent() != b.parent() {
        return false;
    }
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        // Two hard links with such names are two entries, not one.
        (Ok(m), Ok(n)) => id(&m) == id(&n) && (m.is_dir() || m.nlink() == 1),
        _ => false,
    }
}
