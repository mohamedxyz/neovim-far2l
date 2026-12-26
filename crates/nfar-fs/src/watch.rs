use crate::sys;
use anyhow::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(150);
/// A directory that never goes quiet is still reported this often.
const LONGEST: Duration = Duration::from_secs(1);

/// Canonical path, as events report it, to the paths the caller asked for
/// (both panels may reach one directory by different names).
type Watched = Arc<Mutex<HashMap<PathBuf, Vec<PathBuf>>>>;

struct Armed {
    inner: RecommendedWatcher,
    /// Counts calls to `watch`, so a stale release is not undone.
    generation: u64,
}

struct Shared {
    armed: Mutex<Armed>,
    watched: Watched,
}

/// Every live watcher, where watches have to be dropped around renames.
static LIVE: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// Watches the panels' directories and calls back, debounced, when one changes.
pub struct Watcher {
    shared: Arc<Shared>,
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
        let armed = Mutex::new(Armed { inner, generation: 0 });
        let shared = Arc::new(Shared { armed, watched });
        if sys::WATCHES_PIN_DIRECTORIES {
            let mut live = lock(&LIVE);
            live.retain(|w| w.strong_count() > 0);
            live.push(Arc::downgrade(&shared));
        }
        Ok(Watcher { shared })
    }

    /// Replace the watched set. Directories that cannot be watched are ignored.
    pub fn watch(&mut self, dirs: &[&Path]) {
        let mut armed = lock(&self.shared.armed);
        armed.generation += 1;
        // Never hold this lock across notify calls: its thread may be waiting.
        let old = std::mem::take(&mut *lock(&self.shared.watched));
        for dir in old.keys() {
            // Fails harmlessly if the directory is already gone.
            let _ = armed.inner.unwatch(dir);
        }
        for dir in dirs {
            let real = watch_key(dir);
            let known = lock(&self.shared.watched).contains_key(&real);
            if known || armed.inner.watch(&real, RecursiveMode::NonRecursive).is_ok() {
                lock(&self.shared.watched).entry(real).or_default().push(dir.to_path_buf());
            }
        }
    }
}

fn watch_key(dir: &Path) -> PathBuf {
    let dir = sys::absolute(dir);
    dir.canonicalize().unwrap_or(dir)
}

/// Watches dropped for the duration of a rename or removal.
#[derive(Default)]
pub struct Released(Vec<(Arc<Shared>, u64, PathBuf, Vec<PathBuf>)>);

/// Stop watching `dir` and everything below it until the result is dropped. A
/// no-op where watching does not get in the way.
pub fn release_under(dir: &Path) -> Released {
    let mut released = Released::default();
    if !sys::WATCHES_PIN_DIRECTORIES {
        return released;
    }
    let dir = watch_key(dir);
    let live: Vec<_> = lock(&LIVE).iter().filter_map(Weak::upgrade).collect();
    for shared in live {
        let mut armed = lock(&shared.armed);
        let under: Vec<_> =
            lock(&shared.watched).keys().filter(|k| k.starts_with(&dir)).cloned().collect();
        for key in under {
            let asked = lock(&shared.watched).remove(&key).unwrap_or_default();
            let _ = armed.inner.unwatch(&key);
            released.0.push((shared.clone(), armed.generation, key, asked));
        }
    }
    released
}

impl Drop for Released {
    fn drop(&mut self) {
        for (shared, generation, key, asked) in self.0.drain(..) {
            let mut armed = lock(&shared.armed);
            if armed.generation == generation
                && armed.inner.watch(&key, RecursiveMode::NonRecursive).is_ok()
            {
                lock(&shared.watched).insert(key, asked);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
