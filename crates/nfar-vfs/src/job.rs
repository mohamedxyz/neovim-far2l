//! Copying, moving and deleting where one side is not the local disk.
//!
//! The events, questions and rules for destinations are those of the local
//! engine in `nfar-fs`. Data goes into a temporary file beside the target and
//! is renamed into place when complete.

mod live;
mod records;
#[cfg(test)]
mod tests;
mod transfer;

use crate::Vfs;
use crate::files::{Files, ItemKind, is_plain_name, join, parent};
use crate::names;
use crate::place::Place;
use nfar_core::{
    ConflictReply, ErrorReply, JobEvent, JobId, JobKind, JobRequest, Progress, text::display_name,
};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

const READ_ONLY_SOURCE: &str = "Archives can only be read. Copy the files out with F5.";
const READ_ONLY: &str = "Archives can only be read.";
const NO_TRASH: &str = "There is no trash here. Delete for good instead.";
const SAME_FILE: &str = "source and target are the same file";
const INTO_ITSELF: &str = "cannot copy or move a directory into itself";
const UNPROVEN: &str = "cannot tell whether this is also the new file, so it was kept";
const UNSEEN: &str =
    "cannot tell whether the destination is inside the source, so nothing was moved";
const CHANGED: &str = "source changed while being moved; it was kept";
const SWAPPED: &str = "the folder was replaced while the job was in it";
/// Deeper than any real tree; a lying server could otherwise go on for ever.
const DEPTH: usize = 512;

pub fn start(vfs: Vfs, request: JobRequest, events: Sender<JobEvent>, cancel: Arc<AtomicBool>) {
    run_on(move |dir| open(&vfs, dir), request, events, cancel);
}

/// Where a path leads: the side it is on, and its path there.
type Opened = anyhow::Result<(Side, Vec<u8>)>;

/// Do the job on whatever sides `open` gives, on a thread which always ends by
/// sending `Done`.
fn run_on(
    open: impl Fn(&Path) -> Opened + Send + 'static,
    request: JobRequest,
    events: Sender<JobEvent>,
    cancel: Arc<AtomicBool>,
) {
    let kind = request.kind();
    // Far from the local engine's numbers, so that the two never meet.
    static NEXT: AtomicU64 = AtomicU64::new(1 << 62);
    let id = JobId(NEXT.fetch_add(1, Ordering::Relaxed));
    let mut job = Job {
        id,
        events: events.clone(),
        cancel,
        progress: Progress::default(),
        sent: None,
        overwrite_all: false,
        skip_all: false,
        ignore_errors: false,
        skipped: 0,
        written: HashMap::new(),
        listed: records::Listed::new(),
        inside: Vec::new(),
        all_seen: false,
        top: Vec::new(),
        apart: None,
        open: Box::new(open),
        lives: Vec::new(),
    };
    let spawned = thread::Builder::new()
        .name("nfar-vfs-job".into())
        // Recursion goes as deep as the tree being processed.
        .stack_size(16 << 20)
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| job.run(request)));
            let cancelled = match result {
                Ok(flow) => flow.and_then(|()| job.check()).is_err(),
                Err(_) => {
                    // Say so and wait, or the job would just seem to stop.
                    let path = job.progress.current.clone();
                    let _ = job.error_at(path, "the job failed unexpectedly");
                    true
                }
            };
            job.tidy_up();
            job.send_progress();
            job.done(kind, cancelled);
        });
    if spawned.is_err() {
        let _ = events.send(JobEvent::Done {
            id,
            kind,
            cancelled: true,
            skipped: 0,
            moved: Vec::new(),
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SideKind {
    Disk,
    Archive,
    Machine,
}

/// One end of a transfer.
#[derive(Clone)]
struct Side {
    files: Arc<dyn Files>,
    kind: SideKind,
    /// What its paths are shown below: the archive or the machine.
    base: PathBuf,
}

impl Side {
    fn disk(&self) -> bool {
        self.kind == SideKind::Disk
    }

    /// The path as the application writes it.
    fn shown(&self, path: &[u8]) -> PathBuf {
        let text = || String::from_utf8_lossy(path).into_owned();
        match self.kind {
            SideKind::Disk => {
                crate::files::os_string(path).map_or_else(|_| text().into(), Into::into)
            }
            SideKind::Archive => self.base.join(text()),
            // Its paths start with the separator already.
            SideKind::Machine => {
                let mut out = self.base.clone().into_os_string();
                out.push(text());
                out.into()
            }
        }
    }

    fn join(&self, dir: &[u8], name: &[u8]) -> Vec<u8> {
        join(self.disk(), dir, name)
    }

    fn parent<'a>(&self, path: &'a [u8]) -> &'a [u8] {
        parent(self.disk(), path)
    }

    fn name<'a>(&self, path: &'a [u8]) -> &'a [u8] {
        let rest = &path[self.parent(path).len()..];
        rest.strip_prefix(b"/")
            .or_else(|| rest.strip_prefix(std::path::MAIN_SEPARATOR_STR.as_bytes()))
            .unwrap_or(rest)
    }

    fn is_folder(&self, path: &[u8]) -> bool {
        let found = self.files.stat(path).map(|i| i.kind);
        matches!(found, Ok(ItemKind::Folder | ItemKind::Link { to_folder: true }))
    }

    /// Make `path` and whatever folders are missing above it.
    fn make_folders(&self, path: &[u8]) -> io::Result<()> {
        if self.is_folder(path) {
            return Ok(());
        }
        let above = self.parent(path);
        if !above.is_empty() && above.len() < path.len() {
            self.make_folders(above)?;
        }
        match self.files.make_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && self.is_folder(path) => Ok(()),
            other => other,
        }
    }
}

fn open(vfs: &Vfs, dir: &Path) -> Opened {
    let (kind, base) = match Place::of(dir) {
        Place::Local => (SideKind::Disk, PathBuf::new()),
        Place::Archive { file, .. } => (SideKind::Archive, file),
        Place::Machine { target, .. } => (SideKind::Machine, format!("ssh://{target}").into()),
    };
    let (files, inner) = vfs.files(dir)?;
    Ok((Side { files, kind, base }, inner))
}

/// The side of a destination. An archive file with no separator after it is a
/// file in its folder, not a way into it.
fn open_target(open: &mut dyn FnMut(&Path) -> Opened, dest: &Path, slashed: bool) -> Opened {
    // `Place` does not see an archive behind a separator.
    let trimmed: PathBuf = dest.components().collect();
    let Place::Archive { inner, .. } = Place::of(&trimmed) else { return open(dest) };
    if !slashed
        && inner.is_empty()
        && let (Some(dir), Some(name)) = (trimmed.parent(), trimmed.file_name())
    {
        let (side, inner) = open(dir)?;
        let inner = side.join(&inner, name.as_encoded_bytes());
        return Ok((side, inner));
    }
    open(&trimmed)
}

/// Whether both ends can be reached by one rename.
fn one_machine(a: &Side, b: &Side) -> bool {
    a.kind == b.kind && (a.kind == SideKind::Disk || a.base == b.base)
}

struct Cancelled;
type Flow<T = ()> = Result<T, Cancelled>;

struct Job {
    id: JobId,
    events: Sender<JobEvent>,
    cancel: Arc<AtomicBool>,
    progress: Progress,
    sent: Option<Instant>,
    overwrite_all: bool,
    skip_all: bool,
    ignore_errors: bool,
    skipped: u64,
    /// What this job wrote on the target's side, by `loose` spelling.
    written: HashMap<String, Vec<Vec<u8>>>,
    /// What was found in folders there, to tell such spellings apart.
    listed: records::Listed,
    /// The folders being worked in, on both sides, with the innermost last.
    inside: Vec<(Side, Vec<u8>)>,
    /// All of those have been looked at since the list of them last changed.
    all_seen: bool,
    /// The source being transferred.
    top: Vec<u8>,
    /// A target folder shown not to be inside `top`, which goes for all below.
    apart: Option<Vec<u8>>,
    /// Gives the side that a folder is on.
    open: Box<dyn Fn(&Path) -> Opened + Send>,
    /// The sides in use, to open again.
    lives: Vec<Arc<live::Live>>,
}

enum Conflict {
    Overwrite,
    Skip,
    Rename(OsString),
}

/// Whether the disk will take this name for a new file and keep it in its folder.
fn windows_name(name: &[u8]) -> bool {
    let forbidden = |&b: &u8| b < 32 || br#"\/:<>"|?*"#.contains(&b);
    if name.is_empty() || matches!(name.last(), Some(b'.' | b' ')) || name.iter().any(forbidden) {
        return false;
    }
    // Device names stay reserved with any extension.
    let stem = name.split(|&b| b == b'.').next().unwrap_or_default().trim_ascii_end();
    let is = |d: &str| stem.eq_ignore_ascii_case(d.as_bytes());
    let numbered = stem.len() > 3
        && (stem[..3].eq_ignore_ascii_case(b"COM") || stem[..3].eq_ignore_ascii_case(b"LPT"))
        && matches!(&stem[3..], [b'1'..=b'9'] | b"\xc2\xb9" | b"\xc2\xb2" | b"\xc2\xb3");
    !(numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].into_iter().any(is))
}

/// Whether `name` may be created on `side`.
fn may_create(side: &Side, name: &[u8]) -> bool {
    is_plain_name(name) && (!(cfg!(windows) && side.disk()) || windows_name(name))
}

impl Job {
    fn run(&mut self, request: JobRequest) -> Flow {
        match request {
            JobRequest::Copy { sources, dest } => self.copy_or_move(false, sources, &dest),
            JobRequest::Move { sources, dest } => self.copy_or_move(true, sources, &dest),
            JobRequest::Wipe { paths } => {
                for (side, paths) in self.open_all(paths)? {
                    self.wipe_all(&side, &paths)?;
                }
                Ok(())
            }
            JobRequest::Trash { paths } => self.refuse(paths.first(), NO_TRASH),
            JobRequest::MoveBack { moves } => {
                self.refuse(moves.first().map(|(from, _)| from), "This cannot be undone here.")
            }
        }
    }

    /// The whole job cannot be done: say why, once.
    fn refuse(&mut self, path: Option<&PathBuf>, why: &str) -> Flow {
        let path = path.cloned().unwrap_or_default();
        while self.error_at(path.clone(), why)? {}
        Ok(())
    }

    /// Open the folders the paths are in. The paths themselves may be archives,
    /// which are files to whoever copies or deletes them.
    fn open_all(&mut self, paths: Vec<PathBuf>) -> Flow<Vec<(Side, Vec<Vec<u8>>)>> {
        let mut out: Vec<(Side, Vec<Vec<u8>>)> = Vec::new();
        let mut last: Option<PathBuf> = None;
        for path in paths {
            // The top of another machine is not a thing in a folder.
            let top = matches!(Place::of(&path), Place::Machine { path, .. } if path == b"/");
            let (Some(dir), Some(name), false) = (path.parent(), path.file_name(), top) else {
                let why = format!("refusing to act on \"{}\"", display_name(path.as_os_str()));
                while self.error_at(path.clone(), &why)? {}
                continue;
            };
            if cfg!(windows) && crate::is_virtual(dir) && names::is_guarded(name) {
                while self.error_at(path.clone(), names::REFUSED)? {}
                continue;
            }
            let name = name.as_encoded_bytes();
            if last.as_deref() != Some(dir) {
                let opened = loop {
                    self.check()?;
                    match self.connect(dir) {
                        Ok(opened) => break Some(opened),
                        Err(e) => {
                            if !self.error_at(dir.to_path_buf(), format!("{e:#}"))? {
                                break None;
                            }
                        }
                    }
                };
                let Some((side, inner)) = opened else { continue };
                last = Some(dir.to_path_buf());
                out.push((side, vec![inner]));
            }
            // The folder's own path comes first in each group.
            if let Some((side, group)) = out.last_mut() {
                let inside = side.join(&group[0], name);
                group.push(inside);
            }
        }
        for (_, group) in &mut out {
            group.remove(0);
        }
        Ok(out)
    }

    fn copy_or_move(&mut self, mv: bool, sources: Vec<PathBuf>, dest: &Path) -> Flow {
        let bytes = dest.as_os_str().as_encoded_bytes();
        // Telling a folder to be made, which only the typed text shows.
        let slashed = bytes.ends_with(b"/") || cfg!(windows) && bytes.ends_with(b"\\");
        let (to, inner) = loop {
            self.check()?;
            match open_target(&mut |dir| self.connect(dir), dest, slashed) {
                Ok(opened) => break opened,
                Err(e) => {
                    if !self.error_at(dest.to_path_buf(), format!("{e:#}"))? {
                        return Ok(());
                    }
                }
            }
        };
        // Several sources, or a slash, ask for a folder to be made.
        let folder = slashed || sources.len() > 1;
        for (from, sources) in self.open_all(sources)? {
            self.transfer_all(mv, (&from, &sources), (&to, &inner), folder)?;
        }
        Ok(())
    }

    fn done(&mut self, kind: JobKind, cancelled: bool) {
        let done = JobEvent::Done {
            id: self.id,
            kind,
            cancelled,
            skipped: self.skipped,
            // Nothing here can be taken back.
            moved: Vec::new(),
        };
        let _ = self.events.send(done);
    }

    fn check(&self) -> Flow {
        if self.cancel.load(Ordering::SeqCst) { Err(Cancelled) } else { Ok(()) }
    }

    fn abort<T>(&self) -> Flow<T> {
        self.cancel.store(true, Ordering::SeqCst);
        Err(Cancelled)
    }

    fn send_progress(&mut self) {
        self.sent = Some(Instant::now());
        let _ = self.events.send(JobEvent::Progress(self.id, self.progress.clone()));
    }

    fn tick(&mut self) {
        if self.sent.is_none_or(|t| t.elapsed() >= Duration::from_millis(50)) {
            self.send_progress();
        }
    }

    /// Point the progress report at a new item.
    fn begin(&mut self, current: PathBuf, target: PathBuf, size: u64) {
        self.progress.current = current;
        self.progress.target = target;
        self.progress.file_done = 0;
        self.progress.file_total = size;
        self.tick();
    }

    fn ask<T>(&self, event: impl FnOnce(Sender<T>) -> JobEvent) -> Flow<T> {
        self.check()?;
        let (tx, rx) = mpsc::channel();
        // If nobody is listening the event is dropped, and the sender with it.
        let _ = self.events.send(event(tx));
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(reply) => {
                    self.check()?;
                    return Ok(reply);
                }
                Err(RecvTimeoutError::Timeout) => self.check()?,
                Err(RecvTimeoutError::Disconnected) => return self.abort(),
            }
        }
    }

    /// Report a failure. True means try again; false means it was skipped.
    fn error_at(&mut self, path: PathBuf, message: impl ToString) -> Flow<bool> {
        self.check()?;
        if !self.ignore_errors {
            let message = message.to_string();
            let id = self.id;
            match self.ask(|reply| JobEvent::Error { id, path, message, reply })? {
                ErrorReply::Retry => {
                    self.reconnect();
                    return Ok(true);
                }
                ErrorReply::Skip => {}
                ErrorReply::SkipAll => self.ignore_errors = true,
                ErrorReply::Cancel => return self.abort(),
            }
        }
        self.skipped += 1;
        Ok(false)
    }

    /// Fail if a folder being worked in is no longer one: someone may have put
    /// a link there, which would lead the job elsewhere. All are looked at on
    /// this disk, where that costs little; elsewhere the innermost of each side.
    fn still_inside(&self) -> io::Result<()> {
        let mut seen: Vec<SideKind> = Vec::new();
        for (side, folder) in self.inside.iter().rev() {
            if !side.disk() && seen.contains(&side.kind) {
                continue;
            }
            seen.push(side.kind);
            if side.files.stat(folder)?.kind != ItemKind::Folder {
                return Err(io::Error::other(SWAPPED));
            }
        }
        Ok(())
    }

    /// Before a removal on another machine, make sure of the folders above it
    /// as well as the innermost: a link in place of any of them would lead the
    /// removal elsewhere. Once for the removals from a folder, which costs
    /// little, and `anew` for the removal of a folder.
    fn look_above(&mut self, anew: bool) -> io::Result<()> {
        if anew || !self.all_seen {
            for (side, folder) in &self.inside {
                // Those on this disk are all looked at every time anyway.
                if !side.disk() {
                    still_folder(side, folder)?;
                }
            }
            self.all_seen = true;
        }
        Ok(())
    }

    /// Run `op` on `path` until it works or the user gives up on it.
    fn attempt<T>(
        &mut self,
        side: &Side,
        path: &[u8],
        mut op: impl FnMut() -> io::Result<T>,
    ) -> Flow<Option<T>> {
        loop {
            self.check()?;
            match op() {
                Ok(value) => return Ok(Some(value)),
                Err(e) => {
                    if !self.error_at(side.shown(path), e)? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// `mine` means the existing target was written by this very job, so an
    /// earlier "overwrite all" does not cover it.
    fn conflict(
        &mut self,
        (from, source): (&Side, &[u8]),
        (to, target): (&Side, &[u8]),
        mine: bool,
    ) -> Flow<Conflict> {
        loop {
            if self.skip_all {
                return Ok(Conflict::Skip);
            }
            if self.overwrite_all && !mine {
                return Ok(Conflict::Overwrite);
            }
            let (id, source, target) = (self.id, from.shown(source), to.shown(target));
            return Ok(
                match self.ask(|reply| JobEvent::Conflict { id, source, target, reply })? {
                    ConflictReply::Overwrite => Conflict::Overwrite,
                    ConflictReply::OverwriteAll => {
                        self.overwrite_all = true;
                        Conflict::Overwrite
                    }
                    ConflictReply::Skip => Conflict::Skip,
                    ConflictReply::SkipAll => {
                        self.skip_all = true;
                        Conflict::Skip
                    }
                    ConflictReply::Rename(name) if may_create(to, name.as_encoded_bytes()) => {
                        Conflict::Rename(name)
                    }
                    ConflictReply::Rename(_) => continue,
                    ConflictReply::Cancel => return self.abort(),
                },
            );
        }
    }

    /// The names in a folder, leaving out any that would lead elsewhere.
    fn names(&mut self, side: &Side, dir: &[u8]) -> Flow<Option<(Vec<Vec<u8>>, bool)>> {
        let Some(items) = self.attempt(side, dir, || side.files.list(dir))? else {
            return Ok(None);
        };
        let mut names = Vec::with_capacity(items.len());
        let mut all = true;
        for item in items {
            if is_plain_name(&item.name) {
                names.push(item.name);
            } else {
                all = false;
                let why = format!("refusing the name \"{}\"", printable(&item.name));
                while self.error_at(side.shown(dir), &why)? {}
            }
        }
        names.sort_unstable();
        Ok(Some((names, all)))
    }

    /// Add the non-folders under `path` and their bytes to `total`. What
    /// cannot be read is left for later to complain about.
    fn scan(&self, side: &Side, path: &[u8], total: &mut (u64, u64), depth: usize) -> Flow {
        self.check()?;
        let Ok(item) = side.files.stat(path) else { return Ok(()) };
        if item.kind != ItemKind::Folder {
            total.0 += 1;
            if item.kind == ItemKind::File {
                total.1 = total.1.saturating_add(item.size);
            }
            return Ok(());
        }
        if depth < DEPTH {
            self.scan_inside(side, path, total, depth)?;
        }
        Ok(())
    }

    /// One listing tells about all that is in a folder, without asking about each.
    fn scan_inside(&self, side: &Side, dir: &[u8], total: &mut (u64, u64), depth: usize) -> Flow {
        for item in side.files.list(dir).unwrap_or_default() {
            self.check()?;
            if !is_plain_name(&item.name) {
                continue;
            }
            if item.kind != ItemKind::Folder {
                total.0 += 1;
                if item.kind == ItemKind::File {
                    total.1 = total.1.saturating_add(item.size);
                }
            } else if depth < DEPTH {
                self.scan_inside(side, &side.join(dir, &item.name), total, depth + 1)?;
            }
        }
        Ok(())
    }

    fn wipe_all(&mut self, side: &Side, paths: &[Vec<u8>]) -> Flow {
        if side.kind == SideKind::Archive {
            return self.refuse(paths.first().map(|p| side.shown(p)).as_ref(), READ_ONLY);
        }
        let mut total = (0, 0);
        for path in paths {
            self.scan(side, path, &mut total, 0)?;
        }
        self.progress.files_total += total.0;
        self.progress.bytes_total = self.progress.bytes_total.saturating_add(total.1);
        for path in paths {
            self.wipe(side, path, 0)?;
        }
        Ok(())
    }

    /// Delete `path` without ever following a link. False if anything stayed.
    fn wipe(&mut self, side: &Side, path: &[u8], depth: usize) -> Flow<bool> {
        let Some(item) = self.attempt(side, path, || side.files.stat(path))? else {
            return Ok(false);
        };
        self.begin(side.shown(path), PathBuf::new(), 0);
        let folder = item.kind == ItemKind::Folder;
        let mut empty = true;
        if folder {
            if depth >= DEPTH {
                self.refuse(Some(&side.shown(path)), "folders are nested too deeply")?;
                return Ok(false);
            }
            let Some((names, all)) = self.names(side, path)? else {
                return Ok(false);
            };
            // What was listed is only its content if it is still a folder.
            self.inside.push((side.clone(), path.to_vec()));
            self.all_seen = false;
            let listed = self.attempt(side, path, || still_folder(side, path))?.is_some();
            empty = all && listed;
            if listed {
                for name in names {
                    empty &= self.wipe(side, &side.join(path, &name), depth + 1)?;
                }
            }
            self.inside.pop();
            self.all_seen = false;
        }
        let mut removed = false;
        if empty {
            removed = loop {
                self.check()?;
                let seen = self.look_above(folder).and_then(|()| self.still_inside());
                match seen.and_then(|()| side.files.remove(path, folder)) {
                    Ok(()) => break true,
                    Err(e) => {
                        if !self.error_at(side.shown(path), e)? {
                            break false;
                        }
                    }
                }
            };
        }
        if removed && !folder {
            self.progress.files_done += 1;
            if item.kind == ItemKind::File {
                self.progress.bytes_done = self.progress.bytes_done.saturating_add(item.size);
            }
        }
        Ok(removed)
    }
}

fn still_folder(side: &Side, folder: &[u8]) -> io::Result<()> {
    match side.files.stat(folder)?.kind {
        ItemKind::Folder => Ok(()),
        _ => Err(io::Error::other(SWAPPED)),
    }
}

fn printable(name: &[u8]) -> String {
    String::from_utf8_lossy(name).chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}
