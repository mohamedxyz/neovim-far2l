//! What only Windows can get wrong. Parts Wine cannot do say so and return.
#![cfg(windows)]

use nfar_core::{ConflictReply, ErrorReply, FileKind, JobEvent, JobRequest};
use nfar_fs::{Watcher, drives, make_folder, read_dir, start};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, SystemTime};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, SetFileAttributesW,
};

mod common;
use common::*;

#[derive(Default, Debug)]
struct Run {
    conflicts: Vec<PathBuf>,
    errors: Vec<String>,
    paths: Vec<PathBuf>,
    skipped: u64,
}

fn drive(request: JobRequest, mut conflicts: Vec<ConflictReply>, errors: &[ErrorReply]) -> Run {
    let (tx, rx) = channel();
    start(request, tx);
    conflicts.reverse();
    let mut errors = errors.iter();
    let mut run = Run::default();
    loop {
        match rx.recv_timeout(Duration::from_secs(60)).expect("job hung") {
            JobEvent::Progress(_, p) => run.paths.extend([p.current, p.target]),
            JobEvent::Conflict { source, target, reply, .. } => {
                reply.send(conflicts.pop().expect("unexpected conflict")).unwrap();
                run.paths.push(source);
                run.conflicts.push(target);
            }
            JobEvent::Error { path, message, reply, .. } => {
                let answer = errors.next().unwrap_or_else(|| panic!("error: {message} {path:?}"));
                reply.send(*answer).unwrap();
                run.paths.push(path);
                run.errors.push(message);
            }
            JobEvent::Done { skipped, .. } => {
                run.skipped = skipped;
                for path in &run.paths {
                    assert!(!path.to_string_lossy().starts_with(r"\\?\"), "{path:?}");
                }
                assert!(run.errors.iter().all(|e| !e.contains(r"\\?\")), "{:?}", run.errors);
                return run;
            }
        }
    }
}

fn run(request: JobRequest) -> Run {
    drive(request, Vec::new(), &[])
}

fn copy(sources: &[&Path], dest: &Path) -> JobRequest {
    let sources = sources.iter().map(|p| p.to_path_buf()).collect();
    JobRequest::Copy { sources, dest: dest.into() }
}

fn mv(sources: &[&Path], dest: &Path) -> JobRequest {
    let sources = sources.iter().map(|p| p.to_path_buf()).collect();
    JobRequest::Move { sources, dest: dest.into() }
}

fn wipe(paths: &[&Path]) -> JobRequest {
    JobRequest::Wipe { paths: paths.iter().map(|p| p.to_path_buf()).collect() }
}

fn put(path: &Path, data: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<_> = read_dir(dir, true)
        .unwrap()
        .into_iter()
        .filter(|e| !e.is_parent())
        .map(|e| e.name.into_string().unwrap())
        .collect();
    out.sort();
    out
}

fn attributes(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().file_attributes()
}

fn set_attributes(path: &Path, attributes: u32) {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path.
    assert_ne!(unsafe { SetFileAttributesW(wide.as_ptr(), attributes) }, 0);
}

const KEPT: u32 = FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;

#[test]
fn copy_keeps_attributes_time_and_the_download_mark() {
    let (_t, d) = temp();
    let source = d.join("src/setup.exe");
    put(&source, "program");
    let stream = |p: &Path| PathBuf::from(format!("{}:Zone.Identifier", p.display()));
    fs::write(stream(&source), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    // Wine has no streams: it makes a second file instead.
    let streams = fs::read_dir(d.join("src")).unwrap().count() == 1;
    if !streams {
        eprintln!("skipped part: no alternate data streams here");
        fs::remove_file(stream(&source)).unwrap();
    }
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    set_time(&source, old);
    set_time(&d.join("src"), old);
    set_attributes(&source, KEPT);
    set_attributes(&d.join("src"), FILE_ATTRIBUTE_HIDDEN);

    run(copy(&[&d.join("src")], &d.join("dst")));
    let made = d.join("dst/setup.exe");
    assert_eq!(read(&made), "program");
    assert_eq!(attributes(&made) & KEPT, KEPT);
    assert_eq!(fs::metadata(&made).unwrap().modified().unwrap(), old);
    assert_ne!(attributes(&d.join("dst")) & FILE_ATTRIBUTE_HIDDEN, 0);
    assert_eq!(fs::metadata(d.join("dst")).unwrap().modified().unwrap(), old);
    assert_eq!(names(&d.join("dst")), ["setup.exe"]);
    if streams {
        assert!(read(&stream(&made)).contains("ZoneId=3"));
    }
}

#[test]
fn a_read_only_target_is_only_replaced_when_told_twice() {
    let (_t, d) = temp();
    put(&d.join("new"), "new");
    put(&d.join("old"), "old");
    set_attributes(&d.join("old"), FILE_ATTRIBUTE_READONLY);
    for request in [copy(&[&d.join("new")], &d.join("old")), mv(&[&d.join("new")], &d.join("old"))]
    {
        let r = drive(request, vec![ConflictReply::Overwrite], &[ErrorReply::Skip]);
        assert_eq!((r.errors.len(), r.skipped), (1, 1));
        assert_eq!((read(&d.join("old")), read(&d.join("new"))), ("old".into(), "new".into()));
        assert_ne!(attributes(&d.join("old")) & FILE_ATTRIBUTE_READONLY, 0);
    }
    let r = drive(
        copy(&[&d.join("new")], &d.join("old")),
        vec![ConflictReply::OverwriteAll],
        &[ErrorReply::Retry],
    );
    assert_eq!((r.errors.len(), r.skipped), (1, 0));
    assert_eq!(read(&d.join("old")), "new");
    assert_eq!(names(&d), ["new", "old"]);
}

#[test]
fn wipe_and_move_clear_read_only() {
    let (_t, d) = temp();
    put(&d.join("t/sub/f"), "f");
    set_attributes(&d.join("t/sub/f"), FILE_ATTRIBUTE_READONLY);
    set_attributes(&d.join("t/sub"), FILE_ATTRIBUTE_READONLY);
    run(mv(&[&d.join("t")], &d.join("moved")));
    assert_ne!(attributes(&d.join("moved/sub/f")) & FILE_ATTRIBUTE_READONLY, 0);
    run(wipe(&[&d.join("moved")]));
    assert!(names(&d).is_empty());
}

#[test]
fn paths_longer_than_260_characters() {
    let (_t, d) = temp();
    let long = "x".repeat(100);
    let deep = d.join("src").join(&long).join(&long).join(&long);
    make_folder(&deep).unwrap();
    // The test's own writes need the verbatim form.
    let verbatim = |p: &Path| PathBuf::from(format!(r"\\?\{}", p.display()));
    fs::write(verbatim(&deep).join("f"), "deep").unwrap();
    assert_eq!(names(&deep), ["f"]);
    if wine() && verbatim(&deep).canonicalize().is_err() {
        eprintln!("skipped part: Wine cannot resolve paths this long");
        return;
    }
    run(copy(&[&d.join("src")], &d.join("copy")));
    run(mv(&[&d.join("copy")], &d.join("moved")));
    let end = d.join("moved").join(&long).join(&long).join(&long).join("f");
    assert_eq!(read(&verbatim(&end)), "deep");
    run(wipe(&[&d.join("src"), &d.join("moved")]));
    assert!(names(&d).is_empty());
}

#[test]
fn trailing_dots_and_spaces_name_their_own_file() {
    let (_t, d) = temp();
    let verbatim = |name: &str| PathBuf::from(format!(r"\\?\{}\{name}", d.display()));
    put(&d.join("a"), "plain");
    fs::write(verbatim("a."), "dot").unwrap();
    fs::write(verbatim("a "), "space").unwrap();
    if names(&d).len() != 3 {
        eprintln!("skipped: names are cleaned up here");
        return;
    }
    fs::create_dir(d.join("out")).unwrap();
    run(copy(&[&d.join("a.")], &d.join("out")));
    assert_eq!(names(&d.join("out")), ["a."]);
    run(wipe(&[&d.join("a."), &d.join("a ")]));
    assert_eq!(names(&d), ["a", "out"]);
    assert_eq!(read(&d.join("a")), "plain");
}

#[test]
fn sources_differing_only_in_case_do_not_overwrite_each_other() {
    let (_t, d) = temp();
    put(&d.join("one/Name"), "first");
    put(&d.join("two/name"), "second");
    fs::create_dir(d.join("out")).unwrap();
    let sources = [d.join("one/Name"), d.join("two/name")];
    for request in [copy, mv] {
        let _ = fs::remove_file(d.join("out/name"));
        put(&d.join("out/unrelated"), "u");
        let r = drive(
            request(&[&sources[0], &sources[1]], &d.join("out")),
            vec![ConflictReply::OverwriteAll],
            &[ErrorReply::Skip],
        );
        assert_eq!((r.errors.len(), r.skipped), (1, 1));
        assert_eq!(read(&d.join("out/name")), "first");
        assert_eq!(read(&sources[1]), "second");
    }
    // The same through directories that were renamed whole.
    put(&d.join("three/Dir/f"), "first");
    put(&d.join("four/dir/F"), "second");
    let r = drive(
        mv(&[&d.join("three/Dir"), &d.join("four/dir")], &d.join("out")),
        vec![ConflictReply::OverwriteAll],
        &[ErrorReply::Skip],
    );
    assert_eq!(r.skipped, 1);
    assert_eq!(read(&d.join("out/dir/f")), "first");
    assert_eq!(read(&d.join("four/dir/F")), "second");
}

#[test]
fn case_only_renames() {
    let (_t, d) = temp();
    put(&d.join("dir/file"), "x");
    // Wine reports success but keeps the old case.
    let cased = |new: &'static str, old: &'static str| if wine() { old } else { new };
    run(mv(&[&d.join("dir/file")], &d.join("dir/File")));
    assert_eq!(names(&d.join("dir")), [cased("File", "file")]);
    run(mv(&[&d.join("dir")], &d.join("DIR")));
    assert_eq!(names(&d), [cased("DIR", "dir")]);
    let r = drive(copy(&[&d.join("DIR/File")], &d.join("dir/file")), vec![], &[ErrorReply::Skip]);
    assert_eq!(r.errors.len(), 1);
    assert_eq!(read(&d.join("DIR/File")), "x");
}

#[test]
fn bad_destinations_are_refused() {
    let (_t, d) = temp();
    put(&d.join("a"), "a");
    put(&d.join("b"), "b");
    let slashed = PathBuf::from(format!(r"{}\missing\", d.display()));
    let bad = ["NUL", "con.txt", "b:stream", "what?", "dot.", "space "];
    for dest in bad.iter().map(|n| d.join(n)).chain([slashed]) {
        for request in [copy, mv] {
            let r = drive(request(&[&d.join("a")], &dest), vec![], &[ErrorReply::Skip]);
            assert_eq!(r.errors.len(), 1, "{dest:?}");
        }
    }
    for name in bad {
        assert!(make_folder(&d.join(name)).is_err(), "{name}");
    }
    assert_eq!(names(&d), ["a", "b"]);
    assert_eq!(read(&d.join("b")), "b");
}

#[test]
fn a_locked_source_leaves_the_target_alone() {
    let (_t, d) = temp();
    put(&d.join("locked"), "secret");
    put(&d.join("out/locked"), "precious");
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(d.join("locked")).unwrap();
    let r = drive(
        copy(&[&d.join("locked")], &d.join("out")),
        vec![ConflictReply::Overwrite],
        &[ErrorReply::Skip],
    );
    drop(held);
    assert_eq!(r.errors.len(), 1, "{:?}", r.errors);
    assert_eq!(read(&d.join("out/locked")), "precious");
    assert_eq!(names(&d.join("out")), ["locked"]);
}

#[test]
fn listing() {
    let (_t, d) = temp();
    for name in ["run.EXE", "s.ps1", "plain.txt", ".dot", "secret"] {
        put(&d.join(name), "");
    }
    fs::create_dir(d.join("dir.bat")).unwrap();
    set_attributes(&d.join("secret"), FILE_ATTRIBUTE_HIDDEN);
    let list = read_dir(&d, true).unwrap();
    let get = |n: &str| list.iter().find(|e| e.name == n).unwrap();
    assert!(get("..").is_dir);
    assert_eq!((get("run.EXE").mode, get("s.ps1").mode), (0o111, 0o111));
    assert_eq!((get("plain.txt").mode, get("dir.bat").mode), (0, 0));
    assert!(get("secret").hidden && get(".dot").hidden && !get("plain.txt").hidden);
    assert!(get("plain.txt").owner.is_empty() && get("plain.txt").group.is_empty());
    let shown = read_dir(&d, false).unwrap();
    assert!(!shown.iter().any(|e| e.name == "secret" || e.name == ".dot"));

    let here = drives();
    let root = d.ancestors().last().unwrap();
    assert!(here.iter().any(|p| p.as_os_str().eq_ignore_ascii_case(root.as_os_str())), "{here:?}");
    assert!(read_dir(root, true).unwrap().iter().all(|e| !e.is_parent()));
}

#[test]
fn junctions_are_never_entered() {
    let (_t, d) = temp();
    put(&d.join("keep/f"), "f");
    fs::create_dir(d.join("src")).unwrap();
    if !junction(&d.join("keep"), &d.join("src/j")) {
        return;
    }
    let entry = read_dir(&d.join("src"), true).unwrap().pop().unwrap();
    assert_eq!((entry.kind, entry.is_dir), (FileKind::Symlink, true));
    assert_eq!(entry.link_target, Some(d.join("keep")));

    let r = drive(copy(&[&d.join("src")], &d.join("copy")), vec![], &[ErrorReply::Skip]);
    assert_eq!(r.skipped, 1);
    assert!(names(&d.join("copy")).is_empty());
    run(mv(&[&d.join("src/j")], &d.join("moved")));
    assert!(is_link(&d.join("moved")));
    run(wipe(&[&d.join("moved")]));
    assert!(junction(&d.join("keep"), &d.join("src/j")));
    run(wipe(&[&d.join("src")]));
    assert_eq!(read(&d.join("keep/f")), "f");
}

#[test]
fn a_watched_directory_can_still_be_moved_and_deleted() {
    let (_t, d) = temp();
    put(&d.join("outer/inner/f"), "f");
    let (tx, rx) = channel();
    let mut watcher = Watcher::new(move |p: &Path| {
        let _ = tx.send(p.to_path_buf());
    })
    .unwrap();
    watcher.watch(&[&d.join("outer/inner")]);
    // Windows would refuse to rename `outer` while the watch is open.
    run(mv(&[&d.join("outer")], &d.join("renamed")));
    assert_eq!(read(&d.join("renamed/inner/f")), "f");

    watcher.watch(&[&d.join("renamed/inner")]);
    run(wipe(&[&d.join("renamed")]));
    assert!(names(&d).is_empty());

    if wine() {
        eprintln!("skipped part: Wine does not tell a watch its directory is gone");
        return;
    }
    fs::create_dir(d.join("gone")).unwrap();
    watcher.watch(&[&d.join("gone")]);
    while rx.recv_timeout(Duration::from_millis(500)).is_ok() {}
    fs::remove_dir(d.join("gone")).unwrap();
    // The watch must let go, so the name can be used again.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while let Err(e) = fs::create_dir(d.join("gone")) {
        assert!(std::time::Instant::now() < deadline, "still held: {e}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
