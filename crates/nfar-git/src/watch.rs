//! The thread that asks git about the folders on screen.

use crate::Tree;
use crate::repo::{self, Location};
use crate::run::{Runner, Stopper};
use crate::status::Status;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// The rest a tree gets between two runs.
const PAUSE: Duration = Duration::from_millis(200);

/// What is known of a folder on screen.
#[derive(Default)]
struct Known {
    tree: Option<Arc<Tree>>,
    /// The top of its tree, when it is in one.
    top: Option<PathBuf>,
}

#[derive(Default)]
struct Board {
    /// Folders to ask about; being asked about again, they are here once more.
    pending: HashSet<PathBuf>,
    /// Only for folders on screen.
    known: HashMap<PathBuf, Known>,
    /// When the last run for each tree ended.
    ended: HashMap<PathBuf, Instant>,
    wanted: HashSet<PathBuf>,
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

pub struct Watch {
    shared: Arc<Shared>,
    stopper: Stopper,
}

impl Watch {
    pub fn start(runner: Runner, wake: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let stopper = runner.stopper.clone();
        let worker = Worker { shared: shared.clone(), runner, wake: Box::new(wake) };
        thread::Builder::new().name("git".into()).spawn(move || worker.work()).ok()?;
        Some(Watch { shared, stopper })
    }

    pub fn look(&self, dirs: &[&Path]) {
        let mut board = self.shared.board();
        board.wanted = dirs.iter().map(|d| d.to_path_buf()).collect();
        board.pending = board.wanted.clone();
        let Board { known, ended, wanted, .. } = &mut *board;
        known.retain(|dir, _| wanted.contains(dir));
        ended.retain(|top, _| known.values().any(|k| k.top.as_ref() == Some(top)));
        self.shared.news.notify_all();
    }

    pub fn tree(&self, dir: &Path) -> Option<Arc<Tree>> {
        self.shared.board().known.get(dir)?.tree.clone()
    }
}

/// Doesn't wait for the thread, which ends by itself.
impl Drop for Watch {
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
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Worker {
    fn work(&self) {
        while let Some(due) = self.next_due() {
            self.ask(due);
        }
    }

    /// Wait for folders that may be asked about now. `None` when stopped.
    fn next_due(&self) -> Option<Vec<PathBuf>> {
        let mut board = self.shared.board();
        loop {
            if self.runner.stopper.stopped() {
                return None;
            }
            let now = Instant::now();
            // A folder not known to be in a tree is asked about at once.
            let ready_at = |dir: &PathBuf| {
                let top = board.known.get(dir).and_then(|k| k.top.as_ref());
                top.and_then(|t| board.ended.get(t)).map_or(now, |&end| end + PAUSE)
            };
            let due: Vec<PathBuf> =
                board.pending.iter().filter(|d| ready_at(d) <= now).cloned().collect();
            if !due.is_empty() {
                due.iter().for_each(|d| _ = board.pending.remove(d));
                return Some(due);
            }
            board = match board.pending.iter().map(ready_at).min() {
                Some(at) => {
                    let wait = self.shared.news.wait_timeout(board, at - now);
                    wait.unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.shared.news.wait(board).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// One run for each tree, whatever the number of folders in it.
    fn ask(&self, due: Vec<PathBuf>) {
        let mut trees: HashMap<PathBuf, Vec<(PathBuf, Location)>> = HashMap::new();
        for dir in due {
            match repo::locate(&self.runner, &dir) {
                Ok(Some(location)) => {
                    trees.entry(location.top.clone()).or_default().push((dir, location));
                }
                // No tree, or a folder that can't be entered.
                _ => self.learn(vec![(dir, Known::default())], None),
            }
        }
        for (top, mut dirs) in trees {
            // Folders of this tree still resting can share the run.
            for dir in self.take_resting(&top) {
                match repo::locate(&self.runner, &dir) {
                    Ok(Some(location)) if location.top == top => dirs.push((dir, location)),
                    _ => _ = self.shared.board().pending.insert(dir),
                }
            }
            // Where git can surely start: `top` is spelled as no panel spells it.
            let root = dirs[0].1.root.clone();
            let learnt = match repo::status(&self.runner, &root) {
                Ok(status) => built(&status, dirs),
                // Better what we knew than nothing.
                Err(_) => self.kept(dirs),
            };
            self.learn(learnt, Some(top));
        }
    }

    fn take_resting(&self, top: &Path) -> Vec<PathBuf> {
        let mut board = self.shared.board();
        let Board { pending, known, .. } = &mut *board;
        let of_top = |d: &PathBuf| known.get(d).is_some_and(|k| k.top.as_deref() == Some(top));
        let resting: Vec<PathBuf> = pending.iter().filter(|d| of_top(d)).cloned().collect();
        resting.iter().for_each(|d| _ = pending.remove(d));
        resting
    }

    fn kept(&self, dirs: Vec<(PathBuf, Location)>) -> Vec<(PathBuf, Known)> {
        let board = self.shared.board();
        let old = |dir: &PathBuf| board.known.get(dir).and_then(|k| k.tree.clone());
        dirs.into_iter()
            .map(|(dir, location)| {
                let tree = old(&dir);
                (dir, Known { tree, top: Some(location.top) })
            })
            .collect()
    }

    /// Keep what was found, and tell if it is news.
    fn learn(&self, found: Vec<(PathBuf, Known)>, ran: Option<PathBuf>) {
        let mut changed = false;
        let mut board = self.shared.board();
        if let Some(top) = ran {
            board.ended.insert(top, Instant::now());
        }
        for (dir, known) in found {
            if !board.wanted.contains(&dir) {
                continue;
            }
            let before = board.known.get(&dir).and_then(|k| k.tree.as_ref());
            changed |= before != known.tree.as_ref();
            board.known.insert(dir, known);
        }
        drop(board);
        if changed && !self.runner.stopper.stopped() {
            (self.wake)();
        }
    }
}

/// The tree for each folder; folders that see it the same way share one.
fn built(status: &Status, dirs: Vec<(PathBuf, Location)>) -> Vec<(PathBuf, Known)> {
    let mut trees: Vec<(Location, Arc<Tree>)> = Vec::new();
    dirs.into_iter()
        .map(|(dir, location)| {
            let tree = match trees.iter().find(|(l, _)| *l == location) {
                Some((_, tree)) => tree.clone(),
                None => {
                    let tree = Arc::new(repo::tree(status, &location));
                    trees.push((location.clone(), tree.clone()));
                    tree
                }
            };
            (dir, Known { tree: Some(tree), top: Some(location.top) })
        })
        .collect()
}
