//! Copy and move.
//!
//! Data goes into a temporary file beside the target and is renamed into place
//! only when complete. It is forced to the disk first if anything is lost with it
//! otherwise: a moved source or a replaced target. A target the user did not agree to replace is published
//! with a rename that cannot replace anything.

use super::remove::children;
use super::{Cancelled, Conflict, Flow, Job};
use crate::sys::{self, CopyError, Kind};
use crate::watch;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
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
        let typed = dest;
        let dest = sys::absolute(&typed);
        let mut total = (0, 0);
        for source in &sources {
            self.scan(source, &mut total)?;
        }
        (self.progress.files_total, self.progress.bytes_total) = total;

        if let ([source], true) = (sources.as_slice(), mv)
            && is_case_rename(source, &dest)
        {
            return self.case_rename(source, &dest);
        }

        let into = fs::metadata(&dest).is_ok_and(|m| m.is_dir());
        let make = !into && sources.len() > 1;
        if !into {
            let file =
                sources.len() == 1 && !fs::symlink_metadata(&sources[0]).is_ok_and(|m| m.is_dir());
            while let Err(why) = sys::check_destination(&typed, file) {
                if !self.error(&dest, why)? {
                    return Ok(());
                }
            }
        }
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
            self.transfer_top(mv, source, target)?;
        }
        Ok(())
    }

    /// Put each `to` back together from its `from`, which is what a move of
    /// `from` to exactly that path does.
    pub(super) fn move_back(&mut self, moves: Vec<(PathBuf, PathBuf)>) -> Flow {
        let mut pairs = Vec::with_capacity(moves.len());
        for (from, to) in moves {
            if !self.refused(&from)? && !self.refused(&to)? {
                pairs.push((sys::source_path(from), to));
            }
        }
        let mut total = (0, 0);
        for (from, _) in &pairs {
            self.scan(from, &mut total)?;
        }
        (self.progress.files_total, self.progress.bytes_total) = total;
        for (from, typed) in pairs {
            let to = sys::absolute(&typed);
            if is_case_rename(&from, &to) {
                self.case_rename(&from, &to)?;
                continue;
            }
            // Look first, so that nothing is made for what is not there.
            let Some(meta) = self.attempt(&from, || fs::symlink_metadata(&from))? else {
                continue;
            };
            if self.ready(&from, &typed, !meta.is_dir())? {
                self.transfer_top(true, &from, to)?;
            }
        }
        Ok(())
    }

    /// Check the name `from` is to get, and make the folder it goes into.
    fn ready(&mut self, from: &Path, typed: &Path, file: bool) -> Flow<bool> {
        let to = sys::absolute(typed);
        while let Err(why) = sys::check_destination(typed, file) {
            if !self.error(&to, why)? {
                return Ok(false);
            }
        }
        // Into itself is refused later, and must not leave folders behind first.
        let parent = to.parent().filter(|p| !p.as_os_str().is_empty());
        match parent {
            Some(parent) if !overlaps(from, &to).unwrap_or(true) => {
                Ok(self.attempt(parent, || fs::create_dir_all(parent))?.is_some())
            }
            _ => Ok(true),
        }
    }

    /// A move that only changes letter case, on a case-insensitive disk.
    fn case_rename(&mut self, source: &Path, dest: &Path) -> Flow {
        let _released = watch::release_under(source);
        if self.attempt(source, || fs::rename(source, dest))?.is_some() {
            self.note_moved(source, dest);
        }
        Ok(())
    }

    /// Transfer one of the sources asked for, and note whether it can go back.
    fn transfer_top(&mut self, mv: bool, source: &Path, mut target: PathBuf) -> Flow {
        self.joined = false;
        let complete = self.transfer(mv, source, &mut target)?;
        if mv && complete && !self.joined {
            self.note_moved(source, &target);
        }
        Ok(())
    }

    /// `target` ends up as the name that was used.
    fn transfer(&mut self, mv: bool, source: &Path, target: &mut PathBuf) -> Flow<bool> {
        let mut renamed = false;
        loop {
            self.check()?;
            match self.step(mv, source, target, &mut renamed) {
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
        let kind = sys::kind(source, &meta).at(source)?;
        let existing = match fs::symlink_metadata(&target) {
            Ok(m) => Some((sys::kind(target, &m).at(target)?, m)),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(Fail::Io(target.clone(), e)),
        };
        let is_dir = kind == Kind::Dir;
        if is_dir {
            if overlaps(source, target).at(source)? {
                return Err(refuse(source, "cannot copy or move a directory into itself"));
            }
        } else if existing.is_some() && sys::same_file(source, target) {
            return Err(refuse(source, "source and target are the same file"));
        }

        // Set when the user agreed to replace the target; true if read-only too.
        let mut overwrite = None;
        if let Some((old_kind, old)) = &existing {
            let old_dir = *old_kind == Kind::Dir;
            let merge = is_dir && old_dir;
            let mismatch = is_dir != old_dir;
            // A name the user typed that is also taken is asked about again.
            if *renamed || !merge {
                if mismatch && !*renamed {
                    let why = if old_dir {
                        "cannot replace a directory with a file"
                    } else {
                        "cannot replace a file with a directory"
                    };
                    return Err(refuse(target, why));
                }
                let mine = self.wrote(target);
                match self.conflict(source, target, mine)? {
                    Conflict::Overwrite if mismatch => {
                        return Err(refuse(
                            target,
                            "cannot overwrite a directory with a file, or the reverse",
                        ));
                    }
                    Conflict::Overwrite if merge => {}
                    Conflict::Overwrite if mine => {
                        return Err(refuse(
                            target,
                            "two of the sources have this name; rename or skip one",
                        ));
                    }
                    Conflict::Overwrite => {
                        let force = sys::readonly(old);
                        if force
                            && !self.error(target, "the file is read-only; Retry overwrites it")?
                        {
                            return Ok(Some(false));
                        }
                        overwrite = Some(force);
                    }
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

        self.joined |= existing.is_some();
        let size = if meta.is_file() { meta.len() } else { 0 };
        self.begin(source, target, size);
        if is_dir {
            self.directory(mv, source, target, &meta, existing.is_none())
        } else {
            self.leaf(mv, source, target, (kind, &meta), overwrite)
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
            let _released = watch::release_under(source);
            match sys::rename_noreplace(source, target) {
                Ok(()) => {
                    self.record(target);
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
            match sys::create_dir(target) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) => return Err(Fail::Io(target.to_path_buf(), e)),
            }
        }
        let result = entries.iter().try_fold(true, |complete, child| {
            let name = child.file_name().unwrap_or_default();
            Ok::<_, Cancelled>(self.transfer(mv, child, &mut target.join(name))? && complete)
        });
        // Last, because writing the contents needs write access and bumps mtime.
        if absent {
            sys::apply_dir_meta(target, meta);
        }
        let mut complete = result?;
        if mv && complete {
            let _released = watch::release_under(source);
            complete = self.attempt(source, || sys::remove_dir(source))?.is_some();
        }
        Ok(Some(complete))
    }

    /// Anything that is not a directory to be descended into.
    fn leaf(
        &mut self,
        mv: bool,
        source: &Path,
        target: &Path,
        (kind, meta): (Kind, &Metadata),
        overwrite: Option<bool>,
    ) -> Step {
        if mv {
            match publish(source, target, overwrite) {
                Ok(()) => {
                    self.record(target);
                    self.count(meta, meta.len());
                    return Ok(Some(true));
                }
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {}
                Err(e) if overwrite.is_none() && e.kind() == ErrorKind::AlreadyExists => {
                    return Ok(None);
                }
                Err(e) => return Err(Fail::Io(source.to_path_buf(), e)),
            }
        }
        let stamp = sys::stamp(source, meta);
        let before = self.progress.bytes_done;
        let temp = match kind {
            Kind::Symlink => Temp::create(target, |temp| {
                sys::copy_link(source, temp, meta).map_err(|e| match e.kind() {
                    ErrorKind::AlreadyExists => CopyError::Exists,
                    _ => CopyError::Target(e),
                })
            }),
            Kind::File => self.copy_data(source, target, meta.len(), mv || overwrite.is_some()),
            _ => return Err(refuse(source, sys::SPECIAL_REFUSAL)),
        }
        .map_err(|e| match e {
            CopyError::Source(e) => Fail::Io(source.to_path_buf(), e),
            CopyError::Target(e) => Fail::Io(target.to_path_buf(), e),
            CopyError::Exists | CopyError::Cancelled => Fail::Cancel,
        })?;
        // Not every system copy asks about cancelling as it goes.
        self.check()?;
        match publish(&temp.path, target, overwrite) {
            Ok(()) => temp.keep(),
            Err(e) if overwrite.is_none() && e.kind() == ErrorKind::AlreadyExists => {
                self.progress.bytes_done = before;
                return Ok(None);
            }
            Err(e) => return Err(Fail::Io(target.to_path_buf(), e)),
        }
        self.record(target);
        self.progress.files_done += 1;
        self.tick();
        if !mv {
            return Ok(Some(true));
        }
        // The new name must be on disk before the old one goes.
        if let Some(dir) = target.parent() {
            sys::sync_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { dir });
        }
        let removed = self.attempt(source, || {
            if sys::stamp(source, &fs::symlink_metadata(source)?) != stamp {
                return Err(io::Error::other("source changed while being moved; it was kept"));
            }
            sys::remove_file(source)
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
    fn copy_data(
        &mut self,
        source: &Path,
        target: &Path,
        size: u64,
        flush: bool,
    ) -> Result<Temp, CopyError> {
        let start = self.progress.bytes_done;
        let result = Temp::create(target, |temp| {
            sys::copy_file(source, temp, flush, &mut |written| {
                self.progress.file_done = written;
                self.progress.bytes_done = start + written;
                self.tick();
                self.check().is_ok()
            })
        });
        self.progress.bytes_done = start;
        if result.is_ok() {
            self.progress.file_done = size;
            self.progress.bytes_done += size;
        }
        result
    }
}

/// `overwrite` is `None` to never replace; otherwise whether that may include a
/// read-only file.
fn publish(from: &Path, to: &Path, overwrite: Option<bool>) -> io::Result<()> {
    match overwrite {
        Some(force) => sys::replace(from, to, force),
        None => sys::rename_noreplace(from, to),
    }
}

/// A temporary file, removed on drop unless it was renamed into place.
struct Temp {
    path: PathBuf,
    keep: bool,
}

impl Temp {
    fn create(
        target: &Path,
        mut make: impl FnMut(&Path) -> Result<(), CopyError>,
    ) -> Result<Temp, CopyError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = target.with_file_name(format!(".nfar-{}-{n}.tmp", std::process::id()));
            let temp = Temp { path, keep: false };
            match make(&temp.path) {
                Ok(()) => return Ok(temp),
                // Someone else's file: leave it alone.
                Err(CopyError::Exists) => temp.keep(),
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
            sys::remove_temp(&self.path);
        }
    }
}

/// Whether directory `source` and `target` contain one another.
fn overlaps(source: &Path, target: &Path) -> io::Result<bool> {
    if !fs::symlink_metadata(source)?.is_dir() {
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
    let reaches = |path: &Path, wanted: Option<sys::FileId>| {
        wanted.is_some() && path.ancestors().any(|a| sys::file_id(a) == wanted)
    };
    if real.is_some_and(|r| r.starts_with(&source) || reaches(&r, sys::file_id(&source))) {
        return Ok(true);
    }
    let target_dir = fs::symlink_metadata(target).is_ok_and(|t| t.is_dir());
    Ok(target_dir && reaches(&source, sys::file_id(target)))
}

/// `a` and `b` are one directory entry that differs only in letter case.
fn is_case_rename(a: &Path, b: &Path) -> bool {
    let (Some(x), Some(y)) = (a.file_name(), b.file_name()) else { return false };
    let fold = |s: &std::ffi::OsStr| s.to_string_lossy().to_lowercase();
    x != y && fold(x) == fold(y) && sys::same_dir(a.parent(), b.parent()) && sys::is_one_entry(a, b)
}
