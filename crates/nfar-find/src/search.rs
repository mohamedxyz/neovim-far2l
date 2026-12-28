//! Looking into files for text.

use crate::line::Window;
use crate::{LineHit, MAX_LINES, NameFilter, SearchProgress, SearchRequest, lock, walk};
use anyhow::{Result, anyhow, ensure};
use grep_matcher::{LineTerminator, Matcher};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkFinish, SinkMatch};
use ignore::{DirEntry, WalkState};
use std::fs::File;
use std::io::{self, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// The shortest time between two calls of `wake`.
const WAKE: Duration = Duration::from_millis(50);

#[derive(Default)]
pub struct Shared {
    hits: Mutex<Vec<LineHit>>,
    files: AtomicUsize,
    errors: AtomicUsize,
    done: AtomicBool,
    truncated: AtomicBool,
    /// Dropped, or there is no room for more.
    stopped: AtomicBool,
}

/// What every walking thread needs to look into a file.
struct Task {
    root: PathBuf,
    filter: NameFilter,
    matcher: RegexMatcher,
    hidden: bool,
    ignored: bool,
}

pub fn start(request: SearchRequest, wake: impl Fn() + Send + 'static) -> Result<Arc<Shared>> {
    let task = Task {
        matcher: matcher(&request)?,
        root: walk::absolute(&request.root),
        filter: request.filter,
        hidden: request.hidden,
        ignored: request.ignored,
    };
    let shared = Arc::new(Shared::default());
    let watched = shared.clone();
    thread::spawn(move || watched.run(task, wake));
    Ok(shared)
}

fn matcher(request: &SearchRequest) -> Result<RegexMatcher> {
    ensure!(!request.text.is_empty(), "nothing to search for");
    RegexMatcherBuilder::new()
        .case_insensitive(!request.match_case)
        .fixed_strings(!request.regex)
        // `^` and `$` are the ends of a line, whichever way it ends.
        .multi_line(true)
        .crlf(true)
        .build(&request.text)
        .map_err(|e| {
            // The last line says what is wrong; the others draw where.
            let message = e.to_string();
            let reason = message.lines().last().unwrap_or_default();
            let reason = reason.strip_prefix("error: ").unwrap_or(reason);
            if request.regex {
                anyhow!("bad regular expression: {reason}")
            } else {
                anyhow!("cannot search for this text: {reason}")
            }
        })
}

impl Shared {
    pub fn progress(&self) -> SearchProgress {
        // Asked first: once it is set, the numbers below are the final ones.
        let done = self.done.load(Ordering::Acquire);
        SearchProgress {
            hits: lock(&self.hits).len(),
            files: self.files.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            done,
            truncated: self.truncated.load(Ordering::Relaxed),
        }
    }

    pub fn hits(&self, from: usize) -> Vec<LineHit> {
        lock(&self.hits).get(from..).map_or_else(Vec::new, <[LineHit]>::to_vec)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// Walk on another thread and tell the caller how it is getting on.
    fn run(self: Arc<Self>, task: Task, wake: impl Fn()) {
        // Nothing is sent: the channel closes when the walk ends, even by a panic.
        let (walking, ended) = mpsc::channel::<()>();
        let shared = self.clone();
        thread::spawn(move || {
            let _walking = walking;
            shared.walk(&task);
        });
        let mut told = SearchProgress::default();
        while ended.recv_timeout(WAKE) == Err(RecvTimeoutError::Timeout) {
            let now = self.progress();
            if now != told && !self.stopped() {
                wake();
                told = now;
            }
        }
        self.done.store(true, Ordering::Release);
        // A search that filled up has stopped but still has a caller.
        if !self.stopped() || self.truncated.load(Ordering::Relaxed) {
            wake();
        }
    }

    fn walk(&self, task: &Task) {
        let walker = walk::builder(&task.root, task.hidden, task.ignored).build_parallel();
        walker.run(|| {
            let mut searcher = searcher();
            Box::new(move |found| {
                if self.stopped() {
                    return WalkState::Quit;
                }
                // A panic that got out would leave the other threads waiting for this one.
                let looked = catch_unwind(AssertUnwindSafe(|| match found {
                    Ok(entry) => self.look(task, &mut searcher, &entry),
                    // Complaints about ignore files are not about unreadable ones.
                    Err(e) if e.io_error().is_some() => self.failed(),
                    Err(_) => {}
                }));
                if looked.is_err() {
                    self.failed();
                }
                WalkState::Continue
            })
        });
    }

    fn failed(&self) {
        self.errors.fetch_add(1, Ordering::Relaxed);
    }

    fn look(&self, task: &Task, searcher: &mut Searcher, entry: &DirEntry) {
        // Only plain files: opening a pipe could wait for ever.
        if !entry.file_type().is_some_and(|t| t.is_file()) || !(task.filter)(entry.file_name()) {
            return;
        }
        let Ok(path) = entry.path().strip_prefix(&task.root) else {
            return;
        };
        let Ok(file) = File::open(entry.path()) else {
            return self.failed();
        };
        self.files.fetch_add(1, Ordering::Relaxed);
        let mut lines = Lines { shared: self, matcher: &task.matcher, path, hits: Vec::new() };
        let reader = Stoppable { file, shared: self };
        if searcher.search_reader(&task.matcher, reader, &mut lines).is_err() && !self.stopped() {
            self.failed();
        }
        self.add(lines.hits);
    }

    /// Append one file's hits together.
    fn add(&self, new: Vec<LineHit>) {
        if new.is_empty() {
            return;
        }
        let mut hits = lock(&self.hits);
        let room = MAX_LINES - hits.len();
        if new.len() > room {
            self.truncated.store(true, Ordering::Relaxed);
            self.stop();
        }
        hits.extend(new.into_iter().take(room));
    }
}

fn searcher() -> Searcher {
    SearcherBuilder::new()
        .line_number(true)
        .line_terminator(LineTerminator::crlf())
        .binary_detection(BinaryDetection::quit(0))
        .build()
}

/// A file that reads as ended once the search is stopped, so that even a huge
/// one without a match is let go.
struct Stoppable<'a> {
    file: File,
    shared: &'a Shared,
}

impl Read for Stoppable<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.shared.stopped() {
            return Ok(0);
        }
        self.file.read(buffer)
    }
}

/// Collects the matching lines of one file.
struct Lines<'a> {
    shared: &'a Shared,
    matcher: &'a RegexMatcher,
    path: &'a Path,
    hits: Vec<LineHit>,
}

impl Sink for Lines<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch<'_>) -> io::Result<bool> {
        let number = found.line_number().unwrap_or(1);
        self.hits.push(hit(self.matcher, self.path, number, found.bytes())?);
        // One more than fits is enough to know that some were left out.
        Ok(self.hits.len() <= MAX_LINES && !self.shared.stopped())
    }

    fn finish(&mut self, _: &Searcher, end: &SinkFinish) -> io::Result<()> {
        // What matched before the file showed itself to be binary is noise too.
        if end.binary_byte_offset().is_some() {
            self.hits.clear();
        }
        Ok(())
    }
}

fn hit(matcher: &RegexMatcher, path: &Path, number: u64, line: &[u8]) -> io::Result<LineHit> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let first = matcher.find(line).map_err(io::Error::other)?.map_or(0, |m| m.start());
    let window = Window::new(line, first);
    let mut matches = Vec::new();
    matcher
        .find_iter_at(line, first, |m| {
            matches.push(m.start()..m.end());
            m.start() < window.bytes.end
        })
        .map_err(io::Error::other)?;
    let (text, matched) = window.show(&matches);
    Ok(LineHit { path: path.to_owned(), line: number, column: first as u64 + 1, text, matched })
}
