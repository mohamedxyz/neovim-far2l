use nfar_core::{FileEntry, FileKind, SortMode};
use nfar_fs::{make_folder, matches_mask, read_dir, sort};
use std::ffi::OsStr;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

mod common;
use common::symlink;

#[cfg(unix)]
fn find<'a>(list: &'a [FileEntry], name: &str) -> &'a FileEntry {
    list.iter().find(|e| e.name == name).unwrap()
}

#[cfg(unix)]
#[test]
fn listing() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    fs::create_dir(d.join("dir")).unwrap();
    fs::write(d.join("file"), "12345").unwrap();
    fs::set_permissions(d.join("file"), fs::Permissions::from_mode(0o751)).unwrap();
    fs::write(d.join(".hidden"), "").unwrap();
    symlink("dir", d.join("to_dir"));
    symlink("file", d.join("to_file"));
    symlink("nowhere", d.join("broken"));
    symlink("loop", d.join("loop"));
    std::os::unix::net::UnixListener::bind(d.join("sock")).unwrap();

    let list = read_dir(d, false).unwrap();
    assert_eq!(list.len(), 8);
    assert_eq!((list[0].kind, list[0].is_dir), (FileKind::Parent, true));
    assert_eq!(list[0].name, "..");
    let file = find(&list, "file");
    assert_eq!((file.kind, file.size, file.mode), (FileKind::File, 5, 0o751));
    assert!(file.modified.is_some() && !file.owner.is_empty() && !file.group.is_empty());
    assert!(find(&list, "dir").is_dir);
    for (name, is_dir, target) in
        [("to_dir", true, "dir"), ("to_file", false, "file"), ("broken", false, "nowhere")]
    {
        let e = find(&list, name);
        assert_eq!((e.kind, e.is_dir), (FileKind::Symlink, is_dir), "{name}");
        assert_eq!(e.link_target.as_deref(), Some(Path::new(target)));
    }
    // Size and mode come from the target when it resolves, else from the link.
    assert_eq!((find(&list, "to_file").size, find(&list, "to_file").mode), (5, 0o751));
    assert_eq!(find(&list, "broken").size, 7);
    assert_eq!(find(&list, "loop").kind, FileKind::Symlink);
    assert_eq!(find(&list, "sock").kind, FileKind::Other);
    assert_eq!(read_dir(d, true).unwrap().len(), 9);
    assert!(read_dir(&d.join("missing"), true).is_err());
}

#[test]
fn root_has_no_parent_entry() {
    let list = read_dir(Path::new("/"), true).unwrap();
    assert!(list.iter().all(|e| !e.is_parent()));
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_names_are_listed_and_sorted() {
    use std::os::unix::ffi::OsStrExt;
    let t = tempfile::tempdir().unwrap();
    let name = OsStr::from_bytes(b"a\xff\xfe.TXT");
    fs::write(t.path().join(name), "").unwrap();
    let mut list = read_dir(t.path(), false).unwrap();
    sort(&mut list, SortMode::Extension, false);
    assert_eq!(list[1].name, name);
    assert!(matches_mask(name, "*.txt"));
}

fn entry(name: &str, kind: FileKind, size: u64, secs: u64) -> FileEntry {
    FileEntry {
        name: name.into(),
        kind,
        is_dir: matches!(kind, FileKind::Parent | FileKind::Dir),
        size,
        modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
        mode: 0,
        hidden: name.starts_with('.') && kind != FileKind::Parent,
        owner: String::new(),
        group: String::new(),
        link_target: None,
    }
}

#[test]
fn sorting() {
    use FileKind::{Dir, File, Parent};
    let mut list = vec![
        entry("b.rs", File, 5, 1),
        entry("zdir", Dir, 0, 1),
        entry("B.rs", File, 5, 1),
        entry("a.toml", File, 9, 3),
        entry("..", Parent, 0, 0),
        entry(".rc", File, 1, 2),
        entry("Adir", Dir, 0, 2),
    ];
    let mut check = |mode, reverse, want: &str| {
        sort(&mut list, mode, reverse);
        let names: Vec<_> = list.iter().map(|e| e.name.to_str().unwrap()).collect();
        assert_eq!(names.join(" "), want, "{mode:?} {reverse}");
    };
    check(SortMode::Name, false, ".. Adir zdir .rc a.toml B.rs b.rs");
    check(SortMode::Name, true, ".. zdir Adir b.rs B.rs a.toml .rc");
    check(SortMode::Size, false, ".. Adir zdir a.toml B.rs b.rs .rc");
    check(SortMode::Modified, false, ".. Adir zdir a.toml .rc B.rs b.rs");
    check(SortMode::Extension, false, ".. Adir zdir .rc B.rs b.rs a.toml");
    check(SortMode::Name, false, ".. Adir zdir .rc a.toml B.rs b.rs");
    check(SortMode::Unsorted, false, ".. Adir zdir .rc a.toml B.rs b.rs");
    check(SortMode::Unsorted, true, ".. zdir Adir b.rs B.rs a.toml .rc");
}

#[test]
fn masks() {
    let m = |name: &str, mask: &str| matches_mask(OsStr::new(name), mask);
    assert!(m("Main.RS", "*.rs"));
    assert!(m("main.rs", " *.toml , *.rs "));
    assert!(m("Makefile", "*.*"));
    assert!(m("abc", "a?c") && !m("abbc", "a?c"));
    assert!(m("файл.txt", "ФАЙ?.*"));
    assert!(m("a.rs", "*.rs|test*") && !m("test.rs", "*.rs|test*"));
    assert!(m("a.rs", "|*.tmp") && !m("a.tmp", "|*.tmp"));
    assert!(!m("a", "") && !m("a", " , ") && !m("a", "b"));
    assert!(m("", "*") && m("aXbXc", "a*b*c") && !m("aXbX", "a*b*c"));
    let hostile = "*a".repeat(200) + "b";
    let started = std::time::Instant::now();
    assert!(!m(&"a".repeat(2000), &hostile));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn make_folder_creates_parents_and_refuses_existing() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("a/b/c");
    make_folder(&path).unwrap();
    assert!(path.is_dir());
    assert!(make_folder(&path).is_err());
    if symlink("nowhere", t.path().join("link")) {
        assert!(make_folder(&t.path().join("link")).is_err());
    }
    fs::write(t.path().join("f"), "").unwrap();
    assert!(make_folder(&t.path().join("f/x")).is_err());
}

#[test]
#[ignore = "timing; run with --release -- --ignored"]
fn lists_100k_files_quickly() {
    let t = tempfile::tempdir().unwrap();
    for i in 0..100_000 {
        fs::File::create(t.path().join(format!("file{i:06}.txt"))).unwrap();
    }
    let started = std::time::Instant::now();
    let mut list = read_dir(t.path(), false).unwrap();
    let listed = started.elapsed();
    sort(&mut list, SortMode::Name, false);
    println!("read_dir {listed:?}, with sort {:?}", started.elapsed());
    assert_eq!(list.len(), 100_001);
    assert!(listed < Duration::from_millis(500), "{listed:?}");
}
