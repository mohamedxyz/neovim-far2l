//! Reads the beginning of whatever is under the cursor, in the background.

mod folder;
mod format;
mod image;
mod read;

use nfar_core::{Preview, text};
use std::fs::{self, FileType, Permissions};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

/// Racing through a folder reads only where the cursor comes to rest.
const SETTLE: Duration = Duration::from_millis(40);

#[derive(Default)]
struct State {
    path: PathBuf,
    /// The same path was asked for again.
    again: bool,
    quit: bool,
    ready: Option<Arc<Preview>>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    asked: Condvar,
    /// Counts changes of path, so that work on an old one can stop.
    turn: AtomicU64,
}

impl Shared {
    /// Nothing is left half done under this lock, so a panic elsewhere is no harm.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn(&self) -> u64 {
        self.turn.load(Ordering::SeqCst)
    }
}

/// Dropping it stops the work without waiting.
pub struct Previewer {
    shared: Arc<Shared>,
}

impl Previewer {
    /// `wake` is called from a background thread when there is something new to show.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = Worker { shared: shared.clone(), wake: Box::new(wake), turn: 0, shown: None };
        // Without a thread there is no quick view, and nothing else is lost.
        let _ = thread::Builder::new().name("nfar-preview".into()).spawn(move || worker.run());
        Previewer { shared }
    }

    /// Show this from now on. Never blocks. The same path again rereads it only if it has changed.
    pub fn show(&self, path: &Path) {
        let mut state = self.shared.lock();
        if state.path == path {
            state.again = true;
        } else {
            state.path = path.to_path_buf();
            self.shared.turn.fetch_add(1, Ordering::SeqCst);
        }
        self.shared.asked.notify_one();
    }

    /// For the path last given to `show`, once it has been read. Until then
    /// the previous one, so that moving the cursor does not flicker.
    pub fn current(&self) -> Option<Arc<Preview>> {
        self.shared.lock().ready.clone()
    }
}

impl Drop for Previewer {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.turn.fetch_add(1, Ordering::SeqCst);
        self.shared.asked.notify_one();
    }
}

/// What tells that a file has changed since it was read: the entry itself, and
/// what it leads to.
type Stamp = [Option<(FileType, Permissions, u64, Option<SystemTime>)>; 2];

fn stamp(path: &Path) -> Stamp {
    [fs::symlink_metadata(path), fs::metadata(path)].map(|found| {
        found.ok().map(|m| (m.file_type(), m.permissions(), m.len(), m.modified().ok()))
    })
}

struct Worker {
    shared: Arc<Shared>,
    wake: Box<dyn Fn() + Send + Sync>,
    /// The turn being worked on.
    turn: u64,
    /// What the finished preview on show was read from.
    shown: Option<(PathBuf, Stamp)>,
}

impl Worker {
    fn run(mut self) {
        while let Some(path) = self.next() {
            // A panic costs this one preview, not the thread.
            if catch_unwind(AssertUnwindSafe(|| self.look(&path))).is_err() {
                self.shown = None;
                let failed = Preview {
                    title: title(&path),
                    info: "cannot preview this".into(),
                    ..Preview::default()
                };
                self.publish(failed);
            }
        }
    }

    /// Wait to be asked, then for the cursor to rest. `None` means quit.
    fn next(&mut self) -> Option<PathBuf> {
        let shared = &self.shared;
        let mut state = shared
            .asked
            .wait_while(shared.lock(), |s| !s.quit && !s.again && shared.turn() == self.turn)
            .unwrap_or_else(PoisonError::into_inner);
        while !state.quit && shared.turn() != self.turn {
            self.turn = shared.turn();
            state = shared
                .asked
                .wait_timeout_while(state, SETTLE, |s| !s.quit && shared.turn() == self.turn)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state.again = false;
        (!state.quit).then(|| state.path.clone())
    }

    /// Read `path`, unless what is shown still matches it.
    fn look(&mut self, path: &Path) {
        let seen = (path.to_path_buf(), stamp(path));
        if self.shown.as_ref() == Some(&seen) {
            return;
        }
        // Until the work is finished, nothing counts as shown.
        self.shown = None;
        let turn = self.turn;
        let stale = || self.shared.turn() != turn;
        let finished = read::preview(path, &stale, &mut |preview| self.publish(preview));
        if finished {
            self.shown = Some(seen);
        }
    }

    /// Show `preview`, unless the cursor has moved on.
    fn publish(&self, preview: Preview) {
        {
            let mut state = self.shared.lock();
            if state.quit || self.shared.turn() != self.turn {
                return;
            }
            state.ready = Some(Arc::new(preview));
        }
        // The caller's trouble must not replace a good preview with an apology.
        let _ = catch_unwind(AssertUnwindSafe(|| (self.wake)()));
    }
}

fn title(path: &Path) -> String {
    text::display_name(path.file_name().unwrap_or(path.as_os_str()))
}
