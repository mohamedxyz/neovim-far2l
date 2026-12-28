//! Messages between background file jobs and the application.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
    Trash,
    Wipe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobRequest {
    /// Copy `sources` to `dest`. If `dest` is an existing directory the sources
    /// go inside it. Otherwise a single source is given exactly that path, and
    /// several sources make `dest` a new directory.
    Copy {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// Same destination rules as `Copy`.
    Move {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// Take back earlier moves: each `(from, to)` is moved to exactly `to`,
    /// whose folder is made if it is gone. Conflicts are asked about as usual.
    MoveBack {
        moves: Vec<(PathBuf, PathBuf)>,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    Wipe {
        paths: Vec<PathBuf>,
    },
}

impl JobRequest {
    pub fn kind(&self) -> JobKind {
        match self {
            JobRequest::Copy { .. } => JobKind::Copy,
            JobRequest::Move { .. } | JobRequest::MoveBack { .. } => JobKind::Move,
            JobRequest::Trash { .. } => JobKind::Trash,
            JobRequest::Wipe { .. } => JobKind::Wipe,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    pub current: PathBuf,
    pub target: PathBuf,
    pub file_done: u64,
    pub file_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_done: u64,
    pub files_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictReply {
    Overwrite,
    OverwriteAll,
    Skip,
    SkipAll,
    /// Write next to the existing file under this name.
    Rename(OsString),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorReply {
    Retry,
    Skip,
    SkipAll,
    Cancel,
}

/// Sent by a running job. The job blocks after `Conflict` and `Error` until a
/// reply arrives; a dropped reply sender means Cancel.
#[derive(Debug)]
pub enum JobEvent {
    Progress(JobId, Progress),
    Conflict {
        id: JobId,
        source: PathBuf,
        target: PathBuf,
        reply: Sender<ConflictReply>,
    },
    Error {
        id: JobId,
        path: PathBuf,
        message: String,
        reply: Sender<ErrorReply>,
    },
    /// Always the last event of a job.
    Done {
        id: JobId,
        kind: JobKind,
        cancelled: bool,
        skipped: u64,
        /// From where to where, for each source that was moved whole without
        /// replacing or joining anything. This is what can be taken back.
        moved: Vec<(PathBuf, PathBuf)>,
    },
}
