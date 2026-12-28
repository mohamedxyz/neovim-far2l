//! Which folders a query finds, and in what order.

use crate::data::{Data, Visited};
use crate::{Place, PlaceKind};
use std::path::{Path, is_separator};

const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

/// The rank weighted by how long ago the latest visit was.
fn score(v: &Visited, now: u64) -> f64 {
    // A clock that went back makes the visit count as just now.
    match now.saturating_sub(v.time) {
        age if age < HOUR => v.rank * 4.0,
        age if age < DAY => v.rank * 2.0,
        age if age < WEEK => v.rank / 2.0,
        _ => v.rank / 4.0,
    }
}

pub fn find(data: &Data, query: &str, now: u64) -> Vec<Place> {
    let mut visited: Vec<_> =
        data.visited.iter().filter(|v| !data.bookmarks.contains(&v.path)).collect();
    visited.sort_by(|a, b| {
        let by_score = score(b, now).total_cmp(&score(a, now));
        by_score.then_with(|| b.time.cmp(&a.time)).then_with(|| a.path.cmp(&b.path))
    });
    let bookmarks = data.bookmarks.iter().map(|p| (p, PlaceKind::Bookmark));
    let all: Vec<_> =
        bookmarks.chain(visited.iter().map(|v| (&v.path, PlaceKind::Visited))).collect();

    let words: Vec<String> = query.split_whitespace().map(fold).collect();
    let pick = |matches: fn(&str, &[String]) -> bool| -> Vec<Place> {
        all.iter()
            .filter(|(path, _)| matches(&folded_path(path), &words))
            .map(|&(path, kind)| Place { path: path.clone(), kind })
            .collect()
    };
    let strict = pick(in_order);
    if strict.is_empty() { pick(anywhere) } else { strict }
}

/// The form text is compared in: no case, and one separator on Windows.
fn fold(text: &str) -> String {
    let lower = text.to_lowercase();
    if cfg!(windows) { lower.replace('/', "\\") } else { lower }
}

fn folded_path(path: &Path) -> String {
    fold(&path.to_string_lossy())
}

/// As in zoxide: the words follow each other, and the last one names the
/// folder itself rather than one above it, unless it spells out a separator.
fn in_order(path: &str, words: &[String]) -> bool {
    let Some((last, earlier)) = words.split_last() else {
        return true;
    };
    // Searching from the end finds each word as late as it can be.
    let Some(mut end) = path.rfind(last.as_str()) else {
        return false;
    };
    let below = path[end + last.len()..].trim_end_matches(is_separator);
    if !last.contains(is_separator) && below.contains(is_separator) {
        return false;
    }
    for word in earlier.iter().rev() {
        match path[..end].rfind(word.as_str()) {
            Some(at) => end = at,
            None => return false,
        }
    }
    true
}

fn anywhere(path: &str, words: &[String]) -> bool {
    words.iter().all(|w| path.contains(w.as_str()))
}
