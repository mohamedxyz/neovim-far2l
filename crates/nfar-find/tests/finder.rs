mod common;

use common::{tree, wait_until};
use nfar_find::{Finder, Found, MAX_FILES};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The results for `query` over the whole tree.
fn settled(finder: &mut Finder, query: &str) -> Found {
    finder.query(query);
    wait_until(|| {
        let found = finder.results();
        (found.done && found.query == query).then_some(found)
    })
}

fn find(root: &Path, hidden: bool, query: &str) -> Found {
    settled(&mut Finder::start(root, hidden, || {}), query)
}

/// Every path found, sorted, written with `/`.
fn paths(found: &Found) -> Vec<String> {
    let mut paths: Vec<String> = found.hits.iter().map(|h| h.text.replace('\\', "/")).collect();
    paths.sort();
    paths
}

#[test]
fn lists_files_and_folders_without_what_is_ignored() {
    // Not a git repository, and the rules hold all the same.
    let dir = tree(&[
        (".gitignore", "target/\n*.log\n"),
        (".ignore", "secret\n"),
        ("src/main.rs", ""),
        ("target/debug/app", ""),
        ("trace.log", ""),
        ("secret", ""),
    ]);
    let found = find(dir.path(), false, "");
    assert_eq!(paths(&found), ["src", "src/main.rs"]);
    assert_eq!((found.matches, found.scanned), (2, 2));
    let src = found.hits.iter().find(|h| h.text == "src").expect("src is listed");
    assert!(src.is_dir);
    assert_eq!(src.path, PathBuf::from("src"));
}

#[test]
fn hidden_files_only_when_asked_and_git_never() {
    let dir = tree(&[
        (".env", ""),
        (".config/a", ""),
        (".git/config", ""),
        ("sub/.git", "gitdir: elsewhere"),
        ("seen", ""),
    ]);
    assert_eq!(paths(&find(dir.path(), false, "")), ["seen", "sub"]);
    let all = find(dir.path(), true, "");
    assert_eq!(paths(&all), [".config", ".config/a", ".env", "seen", "sub"]);
}

#[test]
fn ranks_and_marks() {
    let dir = tree(&[("domain/x.rs", ""), ("src/main.rs", "")]);
    let found = find(dir.path(), false, "main");
    // `domain` holds the letters too.
    assert_eq!(found.matches, 3);
    assert_eq!(found.hits[0].path, Path::new("src").join("main.rs"));
    let hit = &found.hits[0];
    assert_eq!(hit.matched.len(), 1);
    assert_eq!(&hit.text[hit.matched[0].clone()], "main");
}

#[test]
fn keeps_only_the_best() {
    let names: Vec<String> = (0..MAX_FILES + 500).map(|i| format!("f{i}")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let dir = tree(&files);
    let found = find(dir.path(), false, "f");
    assert_eq!(found.hits.len(), MAX_FILES);
    assert_eq!((found.matches, found.scanned), (names.len(), names.len()));
    assert_eq!(found.hits[0].text, "f0");
}

#[test]
fn queries_changing_quickly_end_on_the_last() {
    let names: Vec<String> = (0..3000).map(|i| format!("d{}/file{i}.txt", i % 20)).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let dir = tree(&files);
    let mut finder = Finder::start(dir.path(), false, || {});
    for i in 0..200 {
        finder.query(&format!("file{i}"));
    }
    let found = settled(&mut finder, "file2999");
    assert_eq!(found.matches, 1);
    assert_eq!(found.hits[0].text.replace('\\', "/"), "d19/file2999.txt");
    assert_eq!(settled(&mut finder, "").matches, 3020);
    assert_eq!(settled(&mut finder, "nothing").matches, 0);
}

#[test]
fn wakes_and_lets_go_when_dropped() {
    let dir = tree(&[("a", "")]);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    let finder = Finder::start(dir.path(), false, move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    wait_until(|| (wakes.load(Ordering::SeqCst) > 0 && finder.results().done).then_some(()));
    drop(finder);
    // The thread that held `wake` has ended.
    wait_until(|| (Arc::strong_count(&wakes) == 1).then_some(()));
}

#[test]
fn dropped_while_still_reading() {
    let names: Vec<String> = (0..3000).map(|i| format!("d{}/e{}/f{i}", i % 50, i % 7)).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let dir = tree(&files);
    let held = Arc::new(());
    let inside = held.clone();
    let mut finder = Finder::start(dir.path(), false, move || {
        let _ = &inside;
    });
    finder.query("f1");
    drop(finder);
    wait_until(|| (Arc::strong_count(&held) == 1).then_some(()));
}

#[test]
fn a_missing_folder_is_empty() {
    let dir = tree(&[]);
    let found = find(&dir.path().join("gone"), false, "");
    assert_eq!((found.scanned, found.matches), (0, 0));
}

#[cfg(unix)]
#[test]
fn links_are_listed_and_not_followed() {
    use std::os::unix::fs::symlink;
    let dir = tree(&[("real/inside", "")]);
    symlink("real", dir.path().join("link")).expect("link");
    symlink("nowhere", dir.path().join("broken")).expect("link");
    let found = find(dir.path(), false, "");
    assert_eq!(paths(&found), ["broken", "link", "real", "real/inside"]);
    assert!(found.hits.iter().all(|h| h.is_dir == (h.text == "real")));
    // A root that is itself a link is read.
    assert_eq!(paths(&find(&dir.path().join("link"), false, "")), ["inside"]);
}

// macOS refuses such names.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_name_that_is_not_utf8_keeps_its_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = tree(&[]);
    let name = OsStr::from_bytes(b"bad\xff\nname");
    std::fs::write(dir.path().join(name), "").expect("write");
    let found = find(dir.path(), false, "badname");
    assert_eq!(found.hits[0].path.as_os_str(), name);
    assert_eq!(found.hits[0].text, "bad\u{fffd}?name");
    assert!(std::fs::metadata(dir.path().join(&found.hits[0].path)).is_ok());
}
