//! Job threads: lifecycle, progress, and talking to the application.

mod remove;
#[cfg(test)]
mod tests;
mod transfer;

use nfar_core::{
    ConflictReply, ErrorReply, JobEvent, JobId, JobKind, JobRequest, Progress, text::display_name,
};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::sys::{self, Kind};

/// A running job. Dropping the handle does not stop the job.
#[derive(Debug)]
pub struct JobHandle {
    pub id: JobId,
    cancel: Arc<AtomicBool>,
}

impl JobHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

type Trasher = Box<dyn FnMut(&Path) -> io::Result<()> + Send>;

/// Start a job on its own thread.
pub fn start(request: JobRequest, events: Sender<JobEvent>) -> JobHandle {
    start_with(request, events, Box::new(system_trash))
}

/// Move something to the system's trash.
pub fn system_trash(path: &Path) -> io::Result<()> {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::new();
    #[cfg(target_os = "macos")]
    {
        // The default scripts Finder: slow, asks for permission, UTF-8 only.
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        context.set_delete_method(DeleteMethod::NsFileManager);
    }
    context.delete(path).map_err(io::Error::other)
}

fn start_with(request: JobRequest, events: Sender<JobEvent>, trasher: Trasher) -> JobHandle {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = JobId(NEXT.fetch_add(1, Ordering::Relaxed));
    let cancel = Arc::new(AtomicBool::new(false));
    let kind = request.kind();
    let mut job = Job {
        id,
        events: events.clone(),
        cancel: cancel.clone(),
        progress: Progress::default(),
        sent: None,
        overwrite_all: false,
        skip_all: false,
        ignore_errors: false,
        skipped: 0,
        written: HashSet::new(),
        moved: Vec::new(),
        joined: false,
    };
    let spawned = thread::Builder::new()
        .name("nfar-job".into())
        // Recursion goes as deep as the tree being processed.
        .stack_size(16 << 20)
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| job.run(request, trasher)));
            job.send_progress();
            job.done(kind, !matches!(result, Ok(Ok(()))));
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
    JobHandle { id, cancel }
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
    /// Lowercased targets this job wrote, where names ignore case.
    written: HashSet<String>,
    /// From where to where each source went that can simply be moved back.
    moved: Vec<(PathBuf, PathBuf)>,
    /// Something has merged into or replaced what was there before.
    joined: bool,
}

enum Conflict {
    Overwrite,
    Skip,
    Rename(OsString),
}

impl Job {
    fn run(&mut self, request: JobRequest, trasher: Trasher) -> Flow {
        match request {
            JobRequest::Copy { sources, dest } => self.transfer_all(false, sources, dest),
            JobRequest::Move { sources, dest } => self.transfer_all(true, sources, dest),
            JobRequest::MoveBack { moves } => self.move_back(moves),
            JobRequest::Trash { paths } => self.trash_all(paths, trasher),
            JobRequest::Wipe { paths } => self.wipe_all(paths),
        }?;
        self.check()
    }

    fn done(&mut self, kind: JobKind, cancelled: bool) {
        let done = JobEvent::Done {
            id: self.id,
            kind,
            cancelled,
            skipped: self.skipped,
            moved: std::mem::take(&mut self.moved),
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
    fn begin(&mut self, current: &Path, target: &Path, size: u64) {
        self.progress.current = sys::external(current);
        self.progress.target = sys::external(target);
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
    fn error(&mut self, path: &Path, message: impl ToString) -> Flow<bool> {
        self.check()?;
        if !self.ignore_errors {
            let message = sys::clean_message(message.to_string());
            let (id, path) = (self.id, sys::external(path));
            match self.ask(|reply| JobEvent::Error { id, path, message, reply })? {
                ErrorReply::Retry => return Ok(true),
                ErrorReply::Skip => {}
                ErrorReply::SkipAll => self.ignore_errors = true,
                ErrorReply::Cancel => return self.abort(),
            }
        }
        self.skipped += 1;
        Ok(false)
    }

    /// Run `op` until it works or the user gives up on it.
    fn attempt<T>(
        &mut self,
        path: &Path,
        mut op: impl FnMut() -> io::Result<T>,
    ) -> Flow<Option<T>> {
        loop {
            self.check()?;
            match op() {
                Ok(value) => return Ok(Some(value)),
                Err(e) => {
                    if !self.error(path, e)? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// `mine` means the existing target was written by this very job, so an
    /// earlier "overwrite all" does not cover it.
    fn conflict(&mut self, source: &Path, target: &Path, mine: bool) -> Flow<Conflict> {
        loop {
            if self.skip_all {
                return Ok(Conflict::Skip);
            }
            if self.overwrite_all && !mine {
                return Ok(Conflict::Overwrite);
            }
            let (id, source, target) = (self.id, sys::external(source), sys::external(target));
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
                    ConflictReply::Rename(name) if sys::valid_name(name.as_encoded_bytes()) => {
                        Conflict::Rename(name)
                    }
                    ConflictReply::Rename(_) => continue,
                    ConflictReply::Cancel => return self.abort(),
                },
            );
        }
    }

    fn record(&mut self, target: &Path) {
        if sys::CASE_COLLISION_GUARD {
            self.written.insert(target.to_string_lossy().to_lowercase());
        }
    }

    /// Whether this job wrote `target`, or a directory it is in.
    fn wrote(&self, target: &Path) -> bool {
        !self.written.is_empty()
            && target
                .ancestors()
                .any(|a| self.written.contains(&a.to_string_lossy().to_lowercase()))
    }

    fn note_moved(&mut self, from: &Path, to: &Path) {
        self.moved.push((sys::external(from), sys::external(to)));
    }

    /// Report a path no job may act on. True if this is one.
    fn refused(&mut self, path: &Path) -> Flow<bool> {
        if !sys::is_protected(path) {
            return Ok(false);
        }
        let message = format!("refusing to act on \"{}\"", display_name(path.as_os_str()));
        while self.error(path, &message)? {}
        Ok(true)
    }

    /// Normalise paths and drop the paths no job may act on.
    fn vet(&mut self, paths: Vec<PathBuf>) -> Flow<Vec<PathBuf>> {
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            if !self.refused(&path)? {
                out.push(sys::source_path(path));
            }
        }
        Ok(out)
    }

    /// Add the non-directories under `path` and their bytes to `total`.
    fn scan(&self, path: &Path, total: &mut (u64, u64)) -> Flow {
        self.check()?;
        let Ok(meta) = fs::symlink_metadata(path) else { return Ok(()) };
        if sys::kind(path, &meta).is_ok_and(|k| k == Kind::Dir) {
            for entry in fs::read_dir(path).into_iter().flatten().flatten() {
                self.scan(&entry.path(), total)?;
            }
        } else {
            total.0 += 1;
            if meta.is_file() {
                total.1 += meta.len();
            }
        }
        Ok(())
    }
}
