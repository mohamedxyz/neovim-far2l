//! Reading the tree on some threads while another ranks what they have found.

use crate::rank::{self, Entry, Query, Top};
use crate::{Found, lock, walk};
use ignore::{DirEntry, WalkState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How often the results are refreshed while the tree is still being read.
const REFRESH: Duration = Duration::from_millis(60);
/// How much a walking thread collects before it hands it over.
const BATCH: usize = 1000;
const BATCH_AGE: Duration = Duration::from_millis(30);

/// What the ranking thread has not yet taken in.
#[derive(Default)]
struct Inbox {
    entries: Vec<Entry>,
    query: String,
    walked: bool,
}

#[derive(Default)]
pub struct Shared {
    inbox: Mutex<Inbox>,
    changed: Condvar,
    /// Counts the queries, so that ranking an old one can stop.
    generation: AtomicU64,
    stopped: AtomicBool,
    found: Mutex<Found>,
}

pub fn start(root: &Path, hidden: bool, wake: impl Fn() + Send + 'static) -> Arc<Shared> {
    let shared = Arc::new(Shared::default());
    let root = walk::absolute(root);
    let walker = shared.clone();
    thread::spawn(move || walker.walk(&root, hidden));
    let ranker = shared.clone();
    thread::spawn(move || ranker.rank(wake));
    shared
}

impl Shared {
    pub fn query(&self, text: &str) {
        let mut inbox = lock(&self.inbox);
        if inbox.query != text {
            text.clone_into(&mut inbox.query);
            self.generation.fetch_add(1, Ordering::Relaxed);
            self.changed.notify_all();
        }
    }

    pub fn results(&self) -> Found {
        lock(&self.found).clone()
    }

    pub fn stop(&self) {
        // Under the lock, or the ranking thread could miss it and sleep for ever.
        let _inbox = lock(&self.inbox);
        self.stopped.store(true, Ordering::Relaxed);
        self.changed.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn walk(&self, root: &Path, hidden: bool) {
        walk::builder(root, hidden, false).build_parallel().run(|| {
            let mut batch = Batch::new(self);
            Box::new(move |found| {
                if self.stopped() {
                    return WalkState::Quit;
                }
                if let Some(entry) = found.ok().and_then(|e| entry(root, &e)) {
                    batch.push(entry);
                }
                WalkState::Continue
            })
        });
        lock(&self.inbox).walked = true;
        self.changed.notify_all();
    }

    fn rank(&self, wake: impl Fn()) {
        let mut ranking = Ranking::default();
        while let Some(walked) = self.next(&mut ranking) {
            let generation = ranking.generation;
            let superseded =
                || self.stopped() || self.generation.load(Ordering::Relaxed) != generation;
            if !ranking.catch_up(&superseded) {
                continue;
            }
            ranking.done = walked;
            *lock(&self.found) = ranking.found();
            ranking.published = Some(Instant::now());
            if !self.stopped() {
                wake();
            }
        }
    }

    /// Wait until there is something to show and take it in. Says whether the
    /// tree has been read, or `None` once there is nobody to show it to.
    fn next(&self, ranking: &mut Ranking) -> Option<bool> {
        let mut inbox = lock(&self.inbox);
        loop {
            if self.stopped() {
                return None;
            }
            let generation = self.generation.load(Ordering::Relaxed);
            if generation != ranking.generation {
                ranking.restart(generation, &inbox.query);
                break;
            }
            if inbox.walked && !ranking.done {
                break;
            }
            if inbox.entries.is_empty() {
                inbox = self.changed.wait(inbox).unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            let wait =
                ranking.published.map_or(Duration::ZERO, |t| REFRESH - t.elapsed().min(REFRESH));
            if wait.is_zero() {
                break;
            }
            inbox =
                self.changed.wait_timeout(inbox, wait).unwrap_or_else(PoisonError::into_inner).0;
        }
        let walked = inbox.walked;
        let mut new = std::mem::take(&mut inbox.entries);
        drop(inbox);
        ranking.entries.append(&mut new);
        Some(walked)
    }
}

/// The ranking thread's own state.
#[derive(Default)]
struct Ranking {
    entries: Vec<Entry>,
    query: Query,
    text: String,
    generation: u64,
    /// How many of `entries` are already in `top`.
    ranked: usize,
    top: Top,
    done: bool,
    published: Option<Instant>,
}

impl Ranking {
    fn restart(&mut self, generation: u64, text: &str) {
        self.generation = generation;
        text.clone_into(&mut self.text);
        self.query = Query::new(text);
        self.ranked = 0;
        self.top = Top::default();
    }

    /// Rank what is new. False if interrupted, which leaves `top` unusable
    /// until the next `restart`.
    fn catch_up(&mut self, superseded: &(impl Fn() -> bool + Sync)) -> bool {
        let done = rank::rank(&self.entries, self.ranked, &self.query, &mut self.top, superseded);
        self.ranked = self.entries.len();
        done
    }

    fn found(&mut self) -> Found {
        Found {
            query: self.text.clone(),
            hits: rank::hits(&self.entries, &self.query, &mut self.top),
            matches: self.top.matches,
            scanned: self.entries.len(),
            done: self.done,
        }
    }
}

/// One walking thread's finds on their way to the ranking thread.
struct Batch<'a> {
    shared: &'a Shared,
    entries: Vec<Entry>,
    since: Instant,
}

impl<'a> Batch<'a> {
    fn new(shared: &'a Shared) -> Self {
        Batch { shared, entries: Vec::new(), since: Instant::now() }
    }

    fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() >= BATCH || self.since.elapsed() >= BATCH_AGE {
            self.flush();
        }
    }

    fn flush(&mut self) {
        lock(&self.shared.inbox).entries.append(&mut self.entries);
        self.shared.changed.notify_all();
        self.since = Instant::now();
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// `None` for the root itself.
fn entry(root: &Path, found: &DirEntry) -> Option<Entry> {
    if found.depth() == 0 {
        return None;
    }
    let path: PathBuf = found.path().strip_prefix(root).ok()?.to_owned();
    let is_dir = found.file_type().is_some_and(|t| t.is_dir());
    Some(Entry::new(path, is_dir))
}
