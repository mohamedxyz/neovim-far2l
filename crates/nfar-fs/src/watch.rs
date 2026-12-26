use anyhow::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(150);
/// A directory that never goes quiet is still reported this often.
const LONGEST: Duration = Duration::from_secs(1);

/// Canonical path, as events report it, to the paths the caller asked for
/// (both panels may reach one directory by different names).
type Watched = Arc<Mutex<HashMap<PathBuf, Vec<PathBuf>>>>;

/// Watches the panels' directories and calls back, debounced, when one changes.
pub struct Watcher {
    inner: RecommendedWatcher,
    watched: Watched,
}

impl Watcher {
    pub fn new(on_change: impl Fn(&Path) + Send + 'static) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
        let inner = notify::recommended_watcher(tx)?;
        let watched = Watched::default();
        let map = watched.clone();
        thread::Builder::new().name("nfar-watch".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut dirty = HashSet::new();
                note(first, &map, &mut dirty);
                if dirty.is_empty() {
                    continue;
                }
                let deadline = Instant::now() + LONGEST;
                loop {
                    let wait = QUIET.min(deadline.saturating_duration_since(Instant::now()));
                    if wait.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(wait) {
                        Ok(event) => note(event, &map, &mut dirty),
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                for dir in &dirty {
                    on_change(dir);
                }
            }
        })?;
        Ok(Watcher { inner, watched })
    }

    /// Replace the watched set. Directories that cannot be watched are ignored.
    pub fn watch(&mut self, dirs: &[&Path]) {
        // Never hold the lock across notify calls: its thread may be waiting.
        let old = std::mem::take(&mut *lock(&self.watched));
        for dir in old.keys() {
            // Fails harmlessly if the directory is already gone.
            let _ = self.inner.unwatch(dir);
        }
        for dir in dirs {
            let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
            let known = lock(&self.watched).contains_key(&real);
            if known || self.inner.watch(&real, RecursiveMode::NonRecursive).is_ok() {
                lock(&self.watched).entry(real).or_default().push(dir.to_path_buf());
            }
        }
    }
}

fn lock(watched: &Watched) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Vec<PathBuf>>> {
    watched.lock().unwrap_or_else(PoisonError::into_inner)
}

fn note(event: notify::Result<Event>, watched: &Watched, dirty: &mut HashSet<PathBuf>) {
    let Ok(event) = event else { return };
    // Reading a directory is an access event; reacting would loop forever.
    if matches!(event.kind, EventKind::Access(_)) {
        return;
    }
    let map = lock(watched);
    if event.need_rescan() {
        dirty.extend(map.values().flatten().cloned());
    }
    for path in &event.paths {
        let hits = [Some(path.as_path()), path.parent()];
        dirty.extend(hits.into_iter().flatten().filter_map(|p| map.get(p)).flatten().cloned());
    }
}
