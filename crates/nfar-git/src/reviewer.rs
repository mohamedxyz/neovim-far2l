//! The thread that keeps a review up to date while others go on working.

use crate::patch::Patch;
use crate::repo;
use crate::review::{self, Against, Cache, Review};
use crate::run::{Runner, Stopper};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How often to look for changes, unless looking takes long.
const EVERY: Duration = Duration::from_secs(2);
/// Resting this many times as long as the work took.
const REST: u32 = 5;

#[derive(Default)]
struct Board {
    dir: PathBuf,
    against: Against,
    /// The file to show, below the root.
    file: Option<PathBuf>,
    /// The list is to be made again.
    stale: bool,
    review: Option<Result<Arc<Review>, String>>,
    patch: Option<Arc<Patch>>,
}

#[derive(Default)]
struct Shared {
    board: Mutex<Board>,
    news: Condvar,
}

impl Shared {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Reviewer {
    shared: Arc<Shared>,
    stopper: Stopper,
}

impl Reviewer {
    /// Look at the tree that `dir` is in. `wake` is called from a background thread
    /// when there is something new. `None` without a `git` program.
    pub fn start(dir: &Path, wake: impl Fn() + Send + 'static) -> Option<Self> {
        Self::start_with(Runner::find()?, dir, wake)
    }

    pub(crate) fn start_with(
        runner: Runner,
        dir: &Path,
        wake: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        let shared = Arc::new(Shared::default());
        shared.board().dir = dir.to_owned();
        shared.board().stale = true;
        let stopper = runner.stopper.clone();
        let worker = Worker { shared: shared.clone(), runner, wake: Box::new(wake) };
        thread::Builder::new().name("review".into()).spawn(move || worker.work()).ok()?;
        Some(Reviewer { shared, stopper })
    }

    /// Compare with something else from now on.
    pub fn compare_with(&self, against: Against) {
        let mut board = self.shared.board();
        board.against = against;
        (board.review, board.patch) = (None, None);
        board.stale = true;
        self.shared.news.notify_all();
    }

    /// Look again now.
    pub fn refresh(&self) {
        self.shared.board().stale = true;
        self.shared.news.notify_all();
    }

    /// The file whose lines are wanted.
    pub fn show(&self, file: Option<&Path>) {
        let mut board = self.shared.board();
        if board.file.as_deref() != file {
            board.file = file.map(Path::to_owned);
            self.shared.news.notify_all();
        }
    }

    /// `None` until the first look is done.
    pub fn review(&self) -> Option<Result<Arc<Review>, String>> {
        self.shared.board().review.clone()
    }

    /// The lines of the file asked for last, once they are there.
    pub fn patch(&self) -> Option<Arc<Patch>> {
        let board = self.shared.board();
        board.patch.clone().filter(|p| Some(&p.path) == board.file.as_ref())
    }
}

/// Doesn't wait for the thread, which ends by itself.
impl Drop for Reviewer {
    fn drop(&mut self) {
        self.stopper.stop();
        // Under the lock, so the thread can't miss it on its way to sleep.
        let _board = self.shared.board();
        self.shared.news.notify_all();
    }
}

struct Worker {
    shared: Arc<Shared>,
    runner: Runner,
    wake: Box<dyn Fn() + Send>,
}

impl Worker {
    fn work(&self) {
        let mut cache = Cache::default();
        let mut next = Instant::now();
        while self.wait(next) {
            // What the user waits for comes first.
            self.make_patch();
            if self.shared.board().stale || Instant::now() >= next {
                let started = Instant::now();
                self.make_review(&mut cache);
                self.make_patch();
                next = Instant::now() + EVERY.max(started.elapsed() * REST);
            }
        }
    }

    /// Until there is something to do. False when stopped.
    fn wait(&self, next: Instant) -> bool {
        let mut board = self.shared.board();
        loop {
            if self.runner.stopper.stopped() {
                return false;
            }
            let left = next.saturating_duration_since(Instant::now());
            if board.stale || left.is_zero() || wanted(&board).is_some() {
                return true;
            }
            let wait = self.shared.news.wait_timeout(board, left);
            board = wait.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn make_review(&self, cache: &mut Cache) {
        let (dir, against) = {
            let mut board = self.shared.board();
            board.stale = false;
            (board.dir.clone(), board.against.clone())
        };
        let made = repo::locate(&self.runner, &dir).and_then(|place| match place {
            Some(place) => review::review(&self.runner, &place.root, &against, cache),
            None => anyhow::bail!("This folder is not in a Git repository."),
        });
        let made = made.map(Arc::new).map_err(|e| format!("{e:#}"));
        let mut board = self.shared.board();
        // Something else may have been asked for since.
        if self.runner.stopper.stopped() || board.against != against {
            return;
        }
        if let Ok(review) = &made {
            // Decided once, or the list would change its meaning with a commit.
            board.against = review.against.clone();
        } else if matches!(board.review, Some(Ok(_))) {
            // Better what we knew than nothing: git may just be busy.
            return;
        }
        let news = board.review.as_ref() != Some(&made);
        board.review = Some(made);
        drop(board);
        if news {
            (self.wake)();
        }
    }

    fn make_patch(&self) {
        let Some((review, at)) = wanted(&self.shared.board()) else { return };
        let file = &review.files[at];
        let patch = review::patch(&self.runner, &review, file).unwrap_or_else(|e| Patch {
            path: file.path.clone(),
            print: file.print,
            remark: format!("{e:#}"),
            ..Patch::default()
        });
        let mut board = self.shared.board();
        // The list may be about something else by now.
        let current = matches!(&board.review, Some(Ok(now)) if now.commit == review.commit);
        if current && !self.runner.stopper.stopped() {
            board.patch = Some(Arc::new(patch));
            drop(board);
            (self.wake)();
        }
    }
}

/// The file to show, unless what is there is of the file as it is.
fn wanted(board: &Board) -> Option<(Arc<Review>, usize)> {
    let Some(Ok(review)) = &board.review else { return None };
    let path = board.file.as_ref()?;
    let at = review.files.iter().position(|f| f.path == *path)?;
    let print = review.files[at].print;
    let there = board.patch.as_ref().is_some_and(|p| p.path == *path && p.print == print);
    (!there).then(|| (review.clone(), at))
}
