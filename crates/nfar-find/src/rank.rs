//! Which paths match the typed letters, and how well.

use crate::{FileHit, MAX_FILES, line, walk};
use nfar_core::text::display_name;
use std::cmp::Ordering;
use std::ops::Range;
use std::path::{MAIN_SEPARATOR, PathBuf, is_separator};
use std::thread;

/// Points for each matched letter, and for where it sits.
const LETTER: i32 = 16;
const AFTER_SEPARATOR: i32 = 10;
const NAME_START: i32 = 12;
const WORD_START: i32 = 8;
const HUMP: i32 = 7;
/// More than a new word earns, so that letters in a row beat scattered ones.
const CONSECUTIVE: i32 = 12;
const IN_NAME: i32 = 2;
const WORD_END: i32 = 6;
const GAP_OPEN: i32 = 3;
const GAP_MORE: i32 = 1;
/// Outweigh anything the letters can add up to.
const WHOLE_IN_NAME: i64 = 1_000_000;
const EXACT_NAME: i64 = 1_000_000_000;

const NO_SCORE: i32 = i32::MIN / 4;
/// Entries a thread is worth starting for, and ranks between looks for a newer query.
const SHARE: usize = 4096;
const CHECK: usize = 512;

/// A path with what ranking asks of it worked out once.
pub struct Entry {
    path: PathBuf,
    text: Box<str>,
    is_dir: bool,
    /// Where the file name starts in `text`.
    name: usize,
    depth: u32,
    /// Which characters occur, to turn most paths down at a glance.
    mask: u64,
}

impl Entry {
    pub fn new(path: PathBuf, is_dir: bool) -> Self {
        let text: Box<str> = display_name(path.as_os_str()).into();
        let name = text.rfind(is_separator).map_or(0, |i| i + 1);
        let depth = text.matches(is_separator).count() as u32;
        let mask = mask(text.chars());
        Entry { path, text, is_dir, name, depth, mask }
    }
}

fn mask(chars: impl Iterator<Item = char>) -> u64 {
    chars.fold(0, |m, c| m | 1 << (u32::from(fold(c)) % 64))
}

/// Lower case, one character for one.
fn fold(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

#[derive(Default)]
pub struct Query {
    words: Vec<Vec<char>>,
    /// All of it, to recognise a file name typed in full.
    whole: Vec<char>,
    case: bool,
    mask: u64,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let case = text.chars().any(char::is_uppercase);
        let prepare = |c: char| match c {
            c if is_separator(c) => MAIN_SEPARATOR,
            c if case => c,
            c => fold(c),
        };
        let words: Vec<Vec<char>> =
            text.split_whitespace().map(|w| w.chars().map(prepare).collect()).collect();
        let whole = text.trim().chars().map(prepare).collect();
        let mask = mask(words.iter().flatten().copied());
        Query { words, whole, case, mask }
    }
}

/// One character of a path as the matcher sees it.
struct Cell {
    ch: char,
    bonus: i32,
    byte: usize,
    ends_word: bool,
}

/// Memory reused from one path to the next.
#[derive(Default)]
struct Scratch {
    cells: Vec<Cell>,
    previous: Vec<i32>,
    current: Vec<i32>,
    /// For each letter and position, where the letter before it went.
    back: Vec<u32>,
}

impl Scratch {
    /// Fill `cells` and return the index at which the file name starts.
    fn read(&mut self, entry: &Entry, case: bool) -> usize {
        self.cells.clear();
        let mut name = 0;
        let mut before = None;
        let mut chars = entry.text.char_indices().peekable();
        while let Some((byte, c)) = chars.next() {
            let in_name = byte >= entry.name;
            name += usize::from(!in_name);
            let mut bonus = bonus(before, c);
            if byte == entry.name {
                bonus = NAME_START;
            }
            if in_name {
                bonus += IN_NAME;
            }
            let ends_word =
                chars.peek().is_none_or(|&(_, next)| is_separator(next) || splits(next));
            let ch = if case { c } else { fold(c) };
            self.cells.push(Cell { ch, bonus, byte, ends_word });
            before = Some(c);
        }
        name
    }

    /// The best way to find `word`, in order, in the cells from `from` on: its
    /// score and where its last letter went.
    fn align(&mut self, word: &[char], from: usize) -> Option<(i32, usize)> {
        let Scratch { cells, previous, current, back } = self;
        let cells = &cells[from..];
        if !is_subsequence(word, cells) {
            return None;
        }
        let n = cells.len();
        back.clear();
        back.resize(word.len() * n, 0);
        previous.clear();
        previous.extend(
            cells.iter().map(|c| if c.ch == word[0] { LETTER + c.bonus } else { NO_SCORE }),
        );
        for (j, &letter) in word.iter().enumerate().skip(1) {
            current.clear();
            current.resize(n, NO_SCORE);
            // The best place for the letter before, leaving a gap after it.
            let (mut gap, mut gap_at) = (NO_SCORE, 0);
            for i in 1..n {
                if i >= 2 {
                    gap -= GAP_MORE;
                    if previous[i - 2] - GAP_OPEN >= gap {
                        (gap, gap_at) = (previous[i - 2] - GAP_OPEN, i - 2);
                    }
                }
                let cell = &cells[i];
                if cell.ch != letter {
                    continue;
                }
                let next = previous[i - 1] + cell.bonus.max(CONSECUTIVE);
                let (score, at) = if next >= gap + cell.bonus {
                    (next, i - 1)
                } else {
                    (gap + cell.bonus, gap_at)
                };
                if score > NO_SCORE / 2 {
                    current[i] = LETTER + score;
                    back[j * n + i] = at as u32;
                }
            }
            std::mem::swap(previous, current);
        }
        let ends = previous.iter().zip(cells).enumerate().filter(|(_, (s, _))| **s > NO_SCORE / 2);
        ends.map(|(i, (&s, c))| (s + if c.ends_word { WORD_END } else { 0 }, i))
            .max_by_key(|&(score, i)| (score, std::cmp::Reverse(i)))
    }

    /// A word found whole in the file name counts above one that needs the folders.
    fn word(&mut self, word: &[char], name: usize) -> Option<(i64, usize, usize)> {
        if let Some((score, end)) = self.align(word, name) {
            return Some((WHOLE_IN_NAME + i64::from(score), end, name));
        }
        self.align(word, 0).map(|(score, end)| (i64::from(score), end, 0))
    }

    fn score(&mut self, entry: &Entry, query: &Query) -> Option<i64> {
        if query.mask & !entry.mask != 0 {
            return None;
        }
        let name = self.read(entry, query.case);
        let mut total = 0;
        for word in &query.words {
            total += self.word(word, name)?.0;
        }
        if self.cells[name..].iter().map(|c| c.ch).eq(query.whole.iter().copied()) {
            total += EXACT_NAME;
        }
        Some(total)
    }

    /// The bytes of the path that the alignment `score` counted stands on.
    fn matched(&mut self, entry: &Entry, query: &Query) -> Vec<Range<usize>> {
        let name = self.read(entry, query.case);
        let mut ranges = Vec::new();
        for word in &query.words {
            let Some((_, mut at, from)) = self.word(word, name) else {
                continue;
            };
            let n = self.cells.len() - from;
            for j in (0..word.len()).rev() {
                let start = self.cells[from + at].byte;
                let end = self.cells.get(from + at + 1).map_or(entry.text.len(), |c| c.byte);
                ranges.push(start..end);
                if j > 0 {
                    at = self.back[j * n + at] as usize;
                }
            }
        }
        line::merge(ranges)
    }
}

fn is_subsequence(word: &[char], cells: &[Cell]) -> bool {
    let mut rest = cells.iter();
    word.iter().all(|&letter| rest.any(|c| c.ch == letter))
}

/// Characters that divide the words of a name.
fn splits(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | ' ')
}

fn bonus(before: Option<char>, c: char) -> i32 {
    match before {
        None => AFTER_SEPARATOR,
        Some(p) if is_separator(p) => AFTER_SEPARATOR,
        Some(p) if splits(p) => WORD_START,
        Some(p) if p.is_lowercase() && c.is_uppercase() => HUMP,
        Some(p) if !p.is_numeric() && c.is_numeric() => HUMP,
        Some(_) => 0,
    }
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    score: i64,
    len: usize,
    index: usize,
}

/// `Less` is better: score, then the shorter path, then the alphabet.
fn better(entries: &[Entry], a: &Candidate, b: &Candidate) -> Ordering {
    b.score.cmp(&a.score).then(a.len.cmp(&b.len)).then_with(|| {
        let (a, b) = (&entries[a.index], &entries[b.index]);
        natural(&a.text, &b.text).then_with(|| a.path.cmp(&b.path))
    })
}

/// Ignores ASCII case and compares runs of digits as numbers: `file2` before `file10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    while let (Some(&p), Some(&q)) = (x.first(), y.first()) {
        let order = if p.is_ascii_digit() && q.is_ascii_digit() {
            let (n, m) = (number(&mut x), number(&mut y));
            n.len().cmp(&m.len()).then_with(|| n.cmp(m))
        } else {
            (x, y) = (&x[1..], &y[1..]);
            p.to_ascii_lowercase().cmp(&q.to_ascii_lowercase())
        };
        if order.is_ne() {
            return order;
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(b))
}

/// Take the leading run of digits off `text`, without its leading zeros.
fn number<'a>(text: &mut &'a [u8]) -> &'a [u8] {
    let end = text.iter().position(|b| !b.is_ascii_digit()).unwrap_or(text.len());
    let (run, rest) = text.split_at(end);
    *text = rest;
    &run[run.iter().take_while(|&&b| b == b'0').count()..]
}

/// The best `MAX_FILES` of all that were offered, found without sorting them all.
#[derive(Default)]
pub struct Top {
    kept: Vec<Candidate>,
    /// Nothing worse than this can get in any more.
    bar: Option<Candidate>,
    pub matches: usize,
}

impl Top {
    fn offer(&mut self, entries: &[Entry], candidate: Candidate) {
        if self.bar.is_some_and(|bar| better(entries, &candidate, &bar).is_gt()) {
            return;
        }
        self.kept.push(candidate);
        if self.kept.len() >= 2 * MAX_FILES {
            self.kept.select_nth_unstable_by(MAX_FILES - 1, |a, b| better(entries, a, b));
            self.kept.truncate(MAX_FILES);
            self.bar = self.kept.last().copied();
        }
    }

    fn merge(&mut self, entries: &[Entry], other: Top) {
        self.matches += other.matches;
        for candidate in other.kept {
            self.offer(entries, candidate);
        }
    }
}

/// Rank the entries from `from` on into `top`, on as many threads as pay off.
/// False if `superseded` said to give up.
pub fn rank(
    entries: &[Entry],
    from: usize,
    query: &Query,
    top: &mut Top,
    superseded: &(impl Fn() -> bool + Sync),
) -> bool {
    let count = entries.len() - from;
    let threads = walk::threads().min(count.div_ceil(SHARE)).max(1);
    let share = count.div_ceil(threads).max(1);
    let part = |start: usize| {
        let range = start..(start + share).min(entries.len());
        rank_range(entries, range, query, superseded)
    };
    thread::scope(|scope| {
        let others: Vec<_> =
            (1..threads).map(|t| scope.spawn(move || part(from + t * share))).collect();
        let mut parts = vec![part(from)];
        // A panic in a part is passed on, not mistaken for an interruption.
        parts.extend(
            others
                .into_iter()
                .map(|t| t.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))),
        );
        parts.into_iter().all(|part| part.map(|p| top.merge(entries, p)).is_some())
    })
}

fn rank_range(
    entries: &[Entry],
    range: Range<usize>,
    query: &Query,
    superseded: &impl Fn() -> bool,
) -> Option<Top> {
    let mut scratch = Scratch::default();
    let mut top = Top::default();
    for index in range {
        if index % CHECK == 0 && superseded() {
            return None;
        }
        let entry = &entries[index];
        let (score, len) = if query.words.is_empty() {
            (-i64::from(entry.depth), 0)
        } else {
            match scratch.score(entry, query) {
                Some(score) => (score, entry.text.len()),
                None => continue,
            }
        };
        top.matches += 1;
        top.offer(entries, Candidate { score, len, index });
    }
    Some(top)
}

/// What to show for `top`, best first.
pub fn hits(entries: &[Entry], query: &Query, top: &mut Top) -> Vec<FileHit> {
    top.kept.sort_unstable_by(|a, b| better(entries, a, b));
    top.kept.truncate(MAX_FILES);
    let mut scratch = Scratch::default();
    top.kept
        .iter()
        .map(|c| {
            let entry = &entries[c.index];
            let matched =
                if query.words.is_empty() { Vec::new() } else { scratch.matched(entry, query) };
            FileHit {
                path: entry.path.clone(),
                is_dir: entry.is_dir,
                text: entry.text.to_string(),
                matched,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(paths: &[&str]) -> Vec<Entry> {
        // Written with `/`, built with the platform's own separator.
        paths.iter().map(|p| Entry::new(p.split('/').collect(), false)).collect()
    }

    fn ranked(query: &str, paths: &[&str]) -> Vec<FileHit> {
        let entries = entries(paths);
        let query = Query::new(query);
        let mut top = Top::default();
        assert!(rank(&entries, 0, &query, &mut top, &|| false));
        hits(&entries, &query, &mut top)
    }

    fn order(query: &str, paths: &[&str]) -> Vec<String> {
        ranked(query, paths).into_iter().map(|h| h.text.replace('\\', "/")).collect()
    }

    fn marked(query: &str, path: &str) -> String {
        let hit = ranked(query, &[path]).remove(0);
        let mut out = hit.text.clone();
        for r in hit.matched.iter().rev() {
            out.insert(r.end, ']');
            out.insert(r.start, '[');
        }
        out.replace('\\', "/")
    }

    /// `first` must be ranked above `second`, however they were listed.
    fn beats(query: &str, first: &str, second: &str) {
        assert_eq!(order(query, &[second, first]), [first, second], "query {query:?}");
    }

    #[test]
    fn file_name_beats_folders() {
        beats("main", "deep/down/below/main.rs", "main/x.rs");
        beats("conf", "a/b/my_config.toml", "conf/a.toml");
    }

    #[test]
    fn word_starts_beat_the_middle() {
        beats("bar", "foo_bar_x", "foobarxx");
        beats("fb", "src/FooBar.java", "src/offbeat.java");
        beats("fb", "src/foo-bar.c", "src/offbeat.c");
    }

    #[test]
    fn consecutive_beats_scattered() {
        beats("abc", "xx_abc", "a_b_c_");
        beats("abc", "abcxxxxx", "axbxc");
    }

    #[test]
    fn exact_name_then_shorter_path() {
        beats("main.rs", "very/long/path/to/main.rs", "main.rsx");
        beats("main", "a/main", "main.rs");
        beats("main", "src/main.rs", "src/nested/main.rs");
        beats("main", "domain/x/main.rs", "xxmain.rs");
        beats("my file.txt", "d/my file.txt", "my old file.txt");
    }

    #[test]
    fn equal_matches_in_natural_order() {
        assert_eq!(order("file", &["file10", "File9", "file2"]), ["file2", "File9", "file10"]);
    }

    #[test]
    fn empty_query_lists_shallow_first() {
        let paths = ["b/c/d", "z", "b/c", "b", "a10", "a9"];
        assert_eq!(order("", &paths), ["a9", "a10", "b", "z", "b/c", "b/c/d"]);
        assert!(ranked("  ", &paths).iter().all(|h| h.matched.is_empty()));
    }

    #[test]
    fn every_word_must_match_in_any_order() {
        assert_eq!(order("rs src", &["src/a.rs", "src/a.c", "lib/a.rs"]), ["src/a.rs"]);
    }

    #[test]
    fn upper_case_asks_for_case() {
        let paths = ["readme", "README"];
        assert_eq!(order("readme", &paths).len(), 2);
        assert_eq!(order("READ", &paths), ["README"]);
        assert_eq!(order("ФАЙЛ", &["файл", "ФАЙЛ"]), ["ФАЙЛ"]);
        assert_eq!(order("файл", &["ФАЙЛ"]), ["ФАЙЛ"]);
    }

    #[test]
    fn separators() {
        assert_eq!(order("src/ma", &["src/main.rs", "srcma"]), ["src/main.rs"]);
        let typed_backwards = order("src\\ma", &["src/main.rs"]);
        assert_eq!(typed_backwards.len(), usize::from(cfg!(windows)));
    }

    #[test]
    fn marks_the_scored_alignment() {
        assert_eq!(marked("main", "mxaxixn/main.rs"), "mxaxixn/[main].rs");
        assert_eq!(marked("fb", "offbeat/FooBar"), "offbeat/[F]oo[B]ar");
        assert_eq!(marked("srcmain", "src/main.rs"), "[src]/[main].rs");
        assert_eq!(marked("ab abc", "abc"), "[abc]");
        assert_eq!(marked("йл", "файл"), "фа[йл]");
        assert_eq!(marked("本", "日本語"), "日[本]語");
    }

    #[test]
    fn keeps_the_best_of_many() {
        let paths: Vec<String> = (0..20_000).map(|i| format!("d/file{i}")).collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let entries = entries(&paths);
        for query in ["", "file"] {
            let query = Query::new(query);
            let mut top = Top::default();
            assert!(rank(&entries, 0, &query, &mut top, &|| false));
            let hits = hits(&entries, &query, &mut top);
            assert_eq!(top.matches, 20_000);
            assert_eq!(hits.len(), MAX_FILES);
            assert_eq!(hits[999].path, PathBuf::from_iter(["d", "file999"]));
        }
    }

    #[test]
    fn gives_up_when_superseded() {
        let entries = entries(&["a"]);
        assert!(!rank(&entries, 0, &Query::new("a"), &mut Top::default(), &|| true));
    }
}
