mod common;

use common::{tree, wait_until};
use nfar_find::{LineHit, MAX_LINES, Search, SearchProgress, SearchRequest};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn request(root: &Path, text: &str) -> SearchRequest {
    SearchRequest {
        root: root.to_owned(),
        filter: Box::new(|_| true),
        text: text.to_owned(),
        regex: false,
        match_case: false,
        hidden: false,
        ignored: false,
    }
}

/// Every hit, by path and then line, with how the search ended.
fn run(request: SearchRequest) -> (Vec<LineHit>, SearchProgress) {
    let search = Search::start(request, || {}).expect("starts");
    let progress = finish(&search);
    let mut hits = search.hits(0);
    hits.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    (hits, progress)
}

fn finish(search: &Search) -> SearchProgress {
    wait_until(|| Some(search.progress()).filter(|p| p.done))
}

fn files(hits: &[LineHit]) -> Vec<String> {
    let mut files: Vec<String> =
        hits.iter().map(|h| h.path.to_string_lossy().replace('\\', "/")).collect();
    files.dedup();
    files
}

#[test]
fn reports_line_column_and_ranges() {
    let dir = tree(&[("sub/a.txt", "nothing\n\tNeedle and needle\nnone\n")]);
    let (hits, progress) = run(request(dir.path(), "needle"));
    let expected = LineHit {
        path: Path::new("sub").join("a.txt"),
        line: 2,
        column: 2,
        text: "Needle and needle".to_owned(),
        matched: vec![0..6, 11..17],
    };
    assert_eq!(hits, [expected]);
    assert_eq!(
        progress,
        SearchProgress { hits: 1, files: 1, errors: 0, done: true, truncated: false }
    );
}

#[test]
fn match_case_and_plain_text_or_regex() {
    let dir = tree(&[("a", "A.c\nabc\na.c\n")]);
    let lines = |regex, match_case, text: &str| {
        let request = SearchRequest { regex, match_case, ..request(dir.path(), text) };
        run(request).0.iter().map(|h| h.line).collect::<Vec<_>>()
    };
    assert_eq!(lines(false, false, "a.c"), [1, 3]);
    assert_eq!(lines(false, true, "a.c"), [3]);
    assert_eq!(lines(true, false, "a.c"), [1, 2, 3]);
    assert_eq!(lines(true, true, "^a"), [2, 3]);
}

#[test]
fn bad_requests_are_errors() {
    let dir = tree(&[]);
    let error = |regex, text: &str| {
        let request = SearchRequest { regex, ..request(dir.path(), text) };
        Search::start(request, || {}).err().expect("refused").to_string()
    };
    assert_eq!(error(true, "("), "bad regular expression: unclosed group");
    assert_eq!(error(false, ""), "nothing to search for");
    assert!(error(true, "a\\nb").starts_with("bad regular expression: "));
    // The same characters are fine as plain text.
    assert!(Search::start(request(dir.path(), "("), || {}).is_ok());
}

#[test]
fn line_endings_do_not_show() {
    let dir = tree(&[("a", "one end\r\ntwo end\nthree end")]);
    let (hits, _) = run(SearchRequest { regex: true, ..request(dir.path(), "end$") });
    let texts: Vec<&str> = hits.iter().map(|h| h.text.as_str()).collect();
    assert_eq!(texts, ["one end", "two end", "three end"]);
}

#[test]
fn binary_files_are_skipped() {
    let dir = tree(&[("early", "\0needle\n"), ("late", ""), ("text", "needle\n")]);
    let late = format!("needle\n{}\0", "x\n".repeat(100_000));
    fs::write(dir.path().join("late"), late).expect("write");
    let (hits, progress) = run(request(dir.path(), "needle"));
    assert_eq!(files(&hits), ["text"]);
    assert_eq!(progress.errors, 0);
}

#[test]
fn utf16_and_byte_order_marks() {
    let dir = tree(&[("utf8", "\u{feff}needle\n")]);
    for (name, little) in [("le", true), ("be", false)] {
        let bytes: Vec<u8> = "\u{feff}один\r\nя needle\r\n"
            .encode_utf16()
            .flat_map(|u| if little { u.to_le_bytes() } else { u.to_be_bytes() })
            .collect();
        fs::write(dir.path().join(name), bytes).expect("write");
    }
    let (hits, _) = run(request(dir.path(), "needle"));
    let seen: Vec<(u64, u64, &str)> =
        hits.iter().map(|h| (h.line, h.column, h.text.as_str())).collect();
    // The column counts the bytes of the line as UTF-8.
    assert_eq!(seen, [(2, 4, "я needle"), (2, 4, "я needle"), (1, 1, "needle")]);
}

#[test]
fn huge_lines_are_cut() {
    let line = format!("{}needle{}", "a ".repeat(200_000), " b".repeat(200_000));
    let dir = tree(&[("a", &line)]);
    let (hits, _) = run(request(dir.path(), "needle"));
    assert_eq!(hits[0].column, 400_001);
    assert_eq!(hits[0].text.chars().count(), 302);
    assert_eq!(&hits[0].text[hits[0].matched[0].clone()], "needle");
}

#[test]
fn hidden_ignored_and_git() {
    let dir = tree(&[
        (".gitignore", "skipped\n"),
        (".hidden", "needle"),
        (".git/x", "needle"),
        ("skipped", "needle"),
        ("seen", "needle"),
    ]);
    let found = |hidden, ignored| {
        let request = SearchRequest { hidden, ignored, ..request(dir.path(), "needle") };
        files(&run(request).0)
    };
    assert_eq!(found(false, false), ["seen"]);
    assert_eq!(found(true, false), [".hidden", "seen"]);
    assert_eq!(found(false, true), ["seen", "skipped"]);
    assert_eq!(found(true, true), [".hidden", "seen", "skipped"]);
}

#[test]
fn name_filter_picks_files_at_any_depth() {
    let dir = tree(&[("a.rs", "needle"), ("b.txt", "needle"), ("d.txt/c.rs", "needle")]);
    let request = SearchRequest {
        filter: Box::new(|name| name.to_string_lossy().ends_with(".rs")),
        ..request(dir.path(), "needle")
    };
    let (hits, progress) = run(request);
    assert_eq!(files(&hits), ["a.rs", "d.txt/c.rs"]);
    assert_eq!(progress.files, 2);
}

#[test]
fn a_panicking_filter_still_finishes() {
    let names: Vec<String> = (0..200).map(|i| format!("d{}/f{i}", i % 9)).collect();
    let all: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "needle")).collect();
    let dir = tree(&all);
    let request = SearchRequest {
        filter: Box::new(|name| {
            assert!(name != "f7", "a filter that fails");
            true
        }),
        ..request(dir.path(), "needle")
    };
    let (hits, progress) = run(request);
    assert_eq!((hits.len(), progress.errors), (199, 1));
}

#[test]
fn hits_of_a_file_stay_together_and_never_move() {
    let body = "needle\n".repeat(50);
    let names: Vec<String> = (0..40).map(|i| format!("d{}/f{i}", i % 4)).collect();
    let all: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), body.as_str())).collect();
    let dir = tree(&all);
    let search = Search::start(request(dir.path(), "needle"), || {}).expect("starts");
    let early = search.hits(0);
    finish(&search);
    let hits = search.hits(0);
    assert_eq!(hits[..early.len()], early[..]);
    assert_eq!(search.hits(1999), hits[1999..]);
    assert!(search.hits(5000).is_empty());
    for file in hits.chunks(50) {
        assert!(file.iter().zip(1..).all(|(h, n)| h.path == file[0].path && h.line == n));
    }
}

#[test]
fn stops_at_the_most_lines_kept() {
    let dir = tree(&[("a", &"x\n".repeat(MAX_LINES + 5))]);
    let (hits, progress) = run(request(dir.path(), "x"));
    assert_eq!(hits.len(), MAX_LINES);
    assert!(progress.truncated);
    assert_eq!(progress.hits, MAX_LINES);

    let exact = tree(&[("a", &"x\n".repeat(MAX_LINES))]);
    let (hits, progress) = run(request(exact.path(), "x"));
    assert_eq!(hits.len(), MAX_LINES);
    assert!(!progress.truncated);
}

#[test]
fn truncated_across_files() {
    let body = "x\n".repeat(400);
    let names: Vec<String> = (0..60).map(|i| format!("f{i}")).collect();
    let all: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), body.as_str())).collect();
    let dir = tree(&all);
    let (hits, progress) = run(request(dir.path(), "x"));
    assert_eq!(hits.len(), MAX_LINES);
    assert!(progress.truncated && progress.done);
}

#[test]
fn wakes_at_the_end_and_lets_go_when_dropped() {
    let dir = tree(&[("a", "needle")]);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    let search = Search::start(request(dir.path(), "needle"), move || {
        counted.fetch_add(1, Ordering::SeqCst);
    })
    .expect("starts");
    wait_until(|| (wakes.load(Ordering::SeqCst) > 0 && search.progress().done).then_some(()));
    drop(search);
    wait_until(|| (Arc::strong_count(&wakes) == 1).then_some(()));
}

#[test]
fn dropped_while_still_searching() {
    let body = "nothing here\n".repeat(2000);
    let names: Vec<String> = (0..500).map(|i| format!("d{}/f{i}", i % 25)).collect();
    let all: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), body.as_str())).collect();
    let dir = tree(&all);
    let held = Arc::new(());
    let inside = held.clone();
    let search = Search::start(request(dir.path(), "needle"), move || {
        let _ = &inside;
    })
    .expect("starts");
    drop(search);
    wait_until(|| (Arc::strong_count(&held) == 1).then_some(()));
}

#[cfg(unix)]
#[test]
fn what_cannot_be_read_is_counted() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tree(&[("locked/a", "needle"), ("shut", "needle"), ("open", "needle")]);
    // Neither a link nor a pipe is looked into.
    symlink("open", dir.path().join("link")).expect("link");
    let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("socket"));
    let mode = |name: &str, mode| {
        fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(mode)).expect("mode");
    };
    mode("locked", 0);
    mode("shut", 0);
    // Root reads them whatever their mode says.
    let root = fs::read_dir(dir.path().join("locked")).is_ok();
    let (hits, progress) = run(request(dir.path(), "needle"));
    mode("locked", 0o755);
    if !root {
        assert_eq!(files(&hits), ["open"]);
        assert_eq!(progress.errors, 2);
    }
    assert!(!hits.iter().any(|h| h.path == Path::new("link")));
}

#[test]
fn a_missing_folder_is_an_error_counted() {
    let dir = tree(&[]);
    let (hits, progress) = run(request(&dir.path().join("gone"), "x"));
    assert!(hits.is_empty());
    assert_eq!(progress.errors, 1);
}

// macOS refuses such names.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_name_that_is_not_utf8_keeps_its_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = tree(&[]);
    let name = OsStr::from_bytes(b"bad\xffname");
    fs::write(dir.path().join(name), "needle").expect("write");
    let (hits, _) = run(request(dir.path(), "needle"));
    assert_eq!(hits[0].path.as_os_str(), name);
}
