use nfar_core::{ConflictReply, ErrorReply, JobEvent, JobRequest, Progress};
use nfar_fs::{JobHandle, start};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime};

mod common;
use common::*;

#[derive(Debug, Default)]
struct Run {
    conflicts: Vec<PathBuf>,
    errors: Vec<String>,
    progress: Vec<Progress>,
    cancelled: bool,
    skipped: u64,
    moved: Vec<(PathBuf, PathBuf)>,
}

fn job(request: JobRequest) -> (JobHandle, Receiver<JobEvent>) {
    let (tx, rx) = channel();
    (start(request, tx), rx)
}

/// Drive a job to its end, answering from the two closures.
fn drive(
    rx: &Receiver<JobEvent>,
    mut conflict: impl FnMut(&Path) -> Option<ConflictReply>,
    mut error: impl FnMut(&Path) -> Option<ErrorReply>,
) -> Run {
    let mut run = Run::default();
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("job hung") {
            JobEvent::Progress(_, p) => run.progress.push(p),
            JobEvent::Conflict { target, reply, .. } => {
                if let Some(answer) = conflict(&target) {
                    reply.send(answer).unwrap();
                }
                run.conflicts.push(target);
            }
            JobEvent::Error { path, message, reply, .. } => {
                if let Some(answer) = error(&path) {
                    reply.send(answer).unwrap();
                }
                run.errors.push(message);
            }
            JobEvent::Done { cancelled, skipped, moved, .. } => {
                run.moved = moved;
                run.cancelled = cancelled;
                run.skipped = skipped;
                assert!(rx.recv_timeout(Duration::from_secs(5)).is_err(), "event after Done");
                return run;
            }
        }
    }
}

fn run(request: JobRequest) -> Run {
    drive(&job(request).1, |t| panic!("conflict on {t:?}"), |p| panic!("error on {p:?}"))
}

fn run_skipping(request: JobRequest) -> Run {
    drive(&job(request).1, |t| panic!("conflict on {t:?}"), |_| Some(ErrorReply::Skip))
}

fn run_answering(request: JobRequest, mut answers: Vec<ConflictReply>) -> Run {
    answers.reverse();
    let run = drive(&job(request).1, |_| answers.pop(), |p| panic!("error on {p:?}"));
    assert!(answers.is_empty(), "unused answers {answers:?}");
    run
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

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Every name under `dir`, to prove nothing extra (temp files) is left.
fn tree(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap() {
            let e = e.unwrap();
            let name = e.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned();
            out.push(name.replace(std::path::MAIN_SEPARATOR, "/"));
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            }
        }
    }
    out.sort();
    out
}

fn old() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::new(1_000_000, 123_000_000)
}

fn modified(path: &Path) -> SystemTime {
    fs::symlink_metadata(path).unwrap().modified().unwrap()
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Something no job will copy: a pipe, or on Windows a junction.
#[cfg(unix)]
fn uncopyable(path: &Path) -> bool {
    let status = std::process::Command::new("mkfifo").arg(path).status().unwrap();
    assert!(status.success());
    true
}

#[cfg(windows)]
fn uncopyable(path: &Path) -> bool {
    junction(&std::env::temp_dir(), path)
}

/// A source tree with links, and on Unix odd modes; old times throughout.
fn sample(dir: &Path) {
    put(&dir.join("f"), "data");
    put(&dir.join("sub/g"), "more");
    fs::create_dir(dir.join("empty")).unwrap();
    if can_symlink() {
        symlink("f", dir.join("rel"));
        symlink("/nowhere/at/all", dir.join("broken"));
        symlink("sub", dir.join("dirlink"));
    }
    set_time(&dir.join("f"), old());
    set_time(&dir.join("sub"), old());
    #[cfg(unix)]
    {
        chmod(&dir.join("f"), 0o4741);
        chmod(&dir.join("sub"), 0o500);
    }
    set_time(dir, old());
}

fn sample_names() -> Vec<&'static str> {
    let links = can_symlink();
    let mut names = vec!["empty", "f", "sub", "sub/g"];
    if links {
        names.extend(["broken", "dirlink", "rel"]);
    }
    names.sort();
    names
}

fn check_sample(dir: &Path) {
    assert_eq!(tree(dir), sample_names());
    assert_eq!(read(&dir.join("f")), "data");
    assert_eq!(read(&dir.join("sub/g")), "more");
    if can_symlink() {
        assert_eq!(fs::read_link(dir.join("rel")).unwrap(), Path::new("f"));
        assert!(is_link(&dir.join("broken")) && is_link(&dir.join("dirlink")));
    }
    #[cfg(unix)]
    {
        assert_eq!(fs::read_link(dir.join("broken")).unwrap(), Path::new("/nowhere/at/all"));
        assert_eq!(mode(&dir.join("f")), 0o4741);
        assert_eq!(mode(&dir.join("sub")), 0o500);
    }
    for p in ["f", "sub", ""] {
        assert_eq!(modified(&dir.join(p)), old(), "{p}");
    }
}

/// Files and links in `sample`.
fn sample_files() -> u64 {
    if can_symlink() { 5 } else { 2 }
}

#[test]
fn copy_tree_preserves_everything() {
    let (_t, d) = temp();
    sample(&d.join("src"));
    fs::create_dir(d.join("dst")).unwrap();
    let r = run(copy(&[&d.join("src")], &d.join("dst")));
    assert!(!r.cancelled && r.skipped == 0);
    check_sample(&d.join("dst/src"));
    check_sample(&d.join("src"));
    let last = r.progress.last().unwrap();
    assert_eq!((last.files_done, last.files_total), (sample_files(), sample_files()));
    assert_eq!((last.bytes_done, last.bytes_total), (8, 8));
}

#[test]
fn destination_rules() {
    let (_t, d) = temp();
    put(&d.join("a"), "a");
    put(&d.join("b"), "b");
    run(copy(&[&d.join("a")], &d.join("exact")));
    assert_eq!(read(&d.join("exact")), "a");
    run(copy(&[&d.join("a"), &d.join("b")], &d.join("new/deep")));
    assert_eq!(tree(&d.join("new/deep")), ["a", "b"]);
    // A symlink to a directory counts as a directory.
    if symlink("new", d.join("link")) {
        run(copy(&[&d.join("a")], &d.join("link")));
        assert_eq!(read(&d.join("new/a")), "a");
    }
    let r = run_skipping(copy(&[&d.join("a"), &d.join("b")], &d.join("exact")));
    assert_eq!((r.errors.len(), r.skipped), (1, 1));
    assert_eq!(read(&d.join("exact")), "a");
}

#[test]
fn move_tree_on_one_device() {
    let (_t, d) = temp();
    sample(&d.join("src"));
    #[cfg(unix)]
    let inode = fs::metadata(d.join("src/f")).unwrap().ino();
    let r = run(mv(&[&d.join("src")], &d.join("moved")));
    assert!(!exists(&d.join("src")));
    check_sample(&d.join("moved"));
    #[cfg(unix)]
    assert_eq!(fs::metadata(d.join("moved/f")).unwrap().ino(), inode);
    assert_eq!(r.progress.last().unwrap().files_done, sample_files());
}

/// A scratch directory on another device than the temporary directory.
#[cfg(unix)]
fn elsewhere(temp: &Path) -> Option<tempfile::TempDir> {
    let shm = Path::new("/dev/shm");
    let other = tempfile::tempdir_in(shm).ok()?;
    let device = |p: &Path| fs::metadata(p).unwrap().dev();
    (device(shm) != device(temp)).then_some(other)
}

/// On CI the checkout and the temporary directory are on different drives.
#[cfg(windows)]
fn elsewhere(temp: &Path) -> Option<tempfile::TempDir> {
    let here = std::env::current_dir().ok()?;
    let drive = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_uppercase());
    (drive(&here) != drive(temp)).then(|| tempfile::tempdir_in(here).unwrap())
}

#[test]
fn move_across_devices() {
    let (_t, d) = temp();
    let Some(other) = elsewhere(&d) else {
        eprintln!("skipped: no second device");
        return;
    };
    let o = other.path();
    sample(&d.join("src"));
    // Unlike a rename, this has to unlink the contents, which needs write access.
    #[cfg(unix)]
    chmod(&d.join("src/sub"), 0o700);
    let r = run(mv(&[&d.join("src")], o));
    assert!(!exists(&d.join("src")));
    #[cfg(unix)]
    chmod(&o.join("src/sub"), 0o500);
    check_sample(&o.join("src"));
    assert_eq!(r.progress.last().unwrap().bytes_done, 8);

    // Whatever could not be copied stays behind, with its directories.
    put(&d.join("t/a"), "a");
    put(&d.join("t/sub/b"), "b");
    let odd = uncopyable(&d.join("t/sub/pipe"));
    put(&d.join("t/keep"), "new");
    put(&o.join("t/keep"), "old");
    let r = drive(
        &job(mv(&[&d.join("t")], o)).1,
        |_| Some(ConflictReply::Skip),
        |_| Some(ErrorReply::Skip),
    );
    let errors = usize::from(odd);
    assert_eq!((r.skipped, r.errors.len()), (1 + errors as u64, errors));
    let left: &[&str] = if odd { &["keep", "sub", "sub/pipe"] } else { &["keep"] };
    assert_eq!(tree(&d.join("t")), left);
    assert_eq!(tree(&o.join("t")), ["a", "keep", "sub", "sub/b"]);
    assert_eq!(read(&o.join("t/keep")), "old");
}

#[test]
fn conflicts() {
    use ConflictReply::*;
    let (_t, d) = temp();
    let (src, dst) = (d.join("src"), d.join("dst"));
    for n in ["a", "b", "c"] {
        put(&src.join(n), "new");
        put(&dst.join(n), "old");
    }
    let sources = [src.join("a"), src.join("b"), src.join("c")];
    let all: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
    let reset = || {
        for n in ["a", "b", "c"] {
            put(&dst.join(n), "old");
        }
    };
    let contents = || ["a", "b", "c"].map(|n| read(&dst.join(n))).join(" ");

    let r = run_answering(copy(&all, &dst), vec![Skip, Overwrite, Skip]);
    assert_eq!((contents().as_str(), r.skipped), ("old new old", 2));
    reset();
    run_answering(copy(&all, &dst), vec![OverwriteAll]);
    assert_eq!(contents(), "new new new");
    reset();
    let r = run_answering(copy(&all, &dst), vec![SkipAll]);
    assert_eq!((contents().as_str(), r.skipped), ("old old old", 3));

    // Bad names and taken names are asked about again.
    let answers = vec![
        Rename("x/y".into()),
        Rename("".into()),
        Rename("..".into()),
        Rename(".".into()),
        Rename("b".into()),
        Rename("a2".into()),
        Cancel,
    ];
    let r = run_answering(copy(&all, &dst), answers);
    assert!(r.cancelled);
    assert_eq!(r.conflicts[5], dst.join("b"));
    assert_eq!(read(&dst.join("a2")), "new");
    assert_eq!(contents(), "old old old");
    assert_eq!(tree(&dst), ["a", "a2", "b", "c"]);

    // A dropped reply sender means Cancel.
    let r = drive(&job(mv(&all, &dst)).1, |_| None, |_| None);
    assert!(r.cancelled && r.conflicts.len() == 1);
    assert_eq!((contents().as_str(), tree(&src).len()), ("old old old", 3));

    run_answering(mv(&all, &dst), vec![OverwriteAll]);
    assert_eq!((contents().as_str(), tree(&src).len()), ("new new new", 0));
}

#[test]
fn cancel_while_waiting_for_a_reply() {
    let (_t, d) = temp();
    put(&d.join("a"), "new");
    put(&d.join("b"), "old");
    let (handle, rx) = job(copy(&[&d.join("a")], &d.join("b")));
    let held = loop {
        if let JobEvent::Conflict { reply, .. } = rx.recv().unwrap() {
            break reply;
        }
    };
    handle.cancel();
    assert!(drive(&rx, |_| None, |_| None).cancelled);
    drop(held);
    assert_eq!(read(&d.join("b")), "old");
}

#[test]
fn cancel_mid_file_leaves_the_target_alone() {
    if wine() {
        eprintln!("skipped: Wine's CopyFileExW never calls back");
        return;
    }
    let (_t, d) = temp();
    // Sparse, so it is quick to create but slow enough to copy.
    // NTFS has to write every byte of this, so keep it smaller there.
    let size = if cfg!(windows) { 512 << 20 } else { 2 << 30 };
    fs::File::create(d.join("big")).unwrap().set_len(size).unwrap();
    put(&d.join("out/big"), "precious");
    let (handle, rx) = job(copy(&[&d.join("big")], &d.join("out")));
    loop {
        match rx.recv().unwrap() {
            JobEvent::Conflict { reply, .. } => reply.send(ConflictReply::Overwrite).unwrap(),
            JobEvent::Progress(_, p) if p.file_done > 0 && p.file_done < p.file_total => break,
            JobEvent::Done { .. } => panic!("finished before it could be cancelled"),
            _ => {}
        }
    }
    handle.cancel();
    assert!(drive(&rx, |_| None, |_| None).cancelled);
    assert_eq!(read(&d.join("out/big")), "precious");
    assert_eq!(tree(&d.join("out")), ["big"]);
}

#[test]
fn never_onto_or_into_itself() {
    let (_t, d) = temp();
    put(&d.join("dir/f"), "data");
    fs::hard_link(d.join("dir/f"), d.join("hard")).unwrap();
    let links = symlink("dir/f", d.join("soft")) && symlink("dir", d.join("alias"));
    fs::create_dir(d.join("dir/inner")).unwrap();
    let before = tree(&d);

    let f = d.join("dir/f");
    let dir = d.join("dir");
    let cases: Vec<(&Path, PathBuf)> = vec![
        (&f, f.clone()),
        (&f, dir.clone()),
        (&f, d.join("alias")),
        (&f, d.join("hard")),
        (&f, d.join("soft")),
        (&dir, dir.clone()),
        (&dir, d.clone()),
        (&dir, d.join("alias")),
        (&dir, dir.join("inner")),
        (&dir, dir.join("new")),
        (&dir, d.join("alias/inner")),
    ];
    let link = d.join("soft");
    let hard = d.join("hard");
    let uses_link = |p: &Path| p.starts_with(&link) || p.starts_with(d.join("alias"));
    for (source, dest) in cases.iter().cloned().chain([(&*link, f.clone()), (&*hard, f.clone())]) {
        if !links && (uses_link(source) || uses_link(&dest)) {
            continue;
        }
        for request in [copy(&[source], &dest), mv(&[source], &dest)] {
            let r = run_skipping(request);
            assert_eq!((r.errors.len(), r.skipped), (1, 1), "{source:?} -> {dest:?}");
        }
    }
    let r = run_skipping(copy(&[&dir, &hard], &dir.join("made")));
    assert_eq!(r.errors.len(), 1);
    fs::remove_dir_all(dir.join("made")).unwrap();
    assert_eq!(tree(&d), before);
    assert_eq!(read(&f), "data");
}

#[test]
fn merging_a_directory_into_its_ancestor_is_refused() {
    let (_t, d) = temp();
    put(&d.join("a/x/x/f"), "deep");
    put(&d.join("a/x/f"), "shallow");
    let r = run_skipping(mv(&[&d.join("a/x/x")], &d.join("a")));
    assert_eq!(r.errors.len(), 1);
    assert_eq!(read(&d.join("a/x/f")), "shallow");
    assert_eq!(read(&d.join("a/x/x/f")), "deep");
}

#[test]
fn merge_and_type_mismatches() {
    let (_t, d) = temp();
    put(&d.join("src/t/new"), "n");
    put(&d.join("src/t/file_over_dir"), "f");
    put(&d.join("src/t/dir_over_file/x"), "x");
    put(&d.join("src/t/over_link"), "over");
    put(&d.join("src/t/dir_over_link/y"), "y");
    put(&d.join("dst/t/old"), "o");
    put(&d.join("dst/t/file_over_dir/keep"), "k");
    put(&d.join("dst/t/dir_over_file"), "file");
    put(&d.join("victim"), "untouched");
    fs::create_dir(d.join("elsewhere")).unwrap();
    let links = symlink(d.join("victim"), d.join("dst/t/over_link"))
        && symlink(d.join("elsewhere"), d.join("dst/t/dir_over_link"));
    #[cfg(unix)]
    chmod(&d.join("dst/t"), 0o711);

    let r = drive(
        &job(copy(&[&d.join("src/t")], &d.join("dst"))).1,
        |_| Some(ConflictReply::Overwrite),
        |_| Some(ErrorReply::Skip),
    );
    let mismatches = if links { 3 } else { 2 };
    assert_eq!((r.errors.len(), r.skipped), (mismatches, mismatches as u64));
    if links {
        assert_eq!(r.conflicts, [d.join("dst/t/over_link")]);
    }
    assert_eq!(read(&d.join("dst/t/new")), "n");
    assert_eq!(read(&d.join("dst/t/old")), "o");
    assert_eq!(read(&d.join("dst/t/file_over_dir/keep")), "k");
    assert_eq!(read(&d.join("dst/t/dir_over_file")), "file");
    // The link was replaced, not written through.
    assert!(!is_link(&d.join("dst/t/over_link")));
    assert_eq!(read(&d.join("victim")), "untouched");
    assert!(tree(&d.join("elsewhere")).is_empty());
    #[cfg(unix)]
    assert_eq!(mode(&d.join("dst/t")), 0o711);
}

#[test]
fn moving_into_an_existing_tree_merges() {
    let (_t, d) = temp();
    put(&d.join("src/t/sub/a"), "a");
    put(&d.join("src/t/sub/b"), "new");
    put(&d.join("dst/t/sub/b"), "old");
    let r = run_answering(mv(&[&d.join("src/t")], &d.join("dst")), vec![ConflictReply::Skip]);
    assert_eq!(r.skipped, 1);
    assert_eq!(tree(&d.join("src")), ["t", "t/sub", "t/sub/b"]);
    assert_eq!(tree(&d.join("dst")), ["t", "t/sub", "t/sub/a", "t/sub/b"]);
}

#[test]
fn a_new_name_that_is_a_directory_is_asked_about_again() {
    let (_t, d) = temp();
    put(&d.join("a"), "new");
    put(&d.join("b"), "old");
    fs::create_dir(d.join("taken")).unwrap();
    let r = run_answering(
        copy(&[&d.join("a")], &d.join("b")),
        vec![ConflictReply::Rename("taken".into()), ConflictReply::Skip],
    );
    assert_eq!(r.conflicts, [d.join("b"), d.join("taken")]);
    assert_eq!(read(&d.join("b")), "old");
}

#[cfg(unix)]
#[test]
fn special_files_are_not_opened() {
    let (_t, d) = temp();
    uncopyable(&d.join("pipe"));
    let r = run_skipping(copy(&[&d.join("pipe")], &d.join("copy")));
    assert_eq!((r.errors.len(), r.skipped), (1, 1));
    assert!(!exists(&d.join("copy")));
    // Renaming one is harmless, and wiping one must work.
    run(mv(&[&d.join("pipe")], &d.join("moved")));
    run(wipe(&[&d.join("moved")]));
    assert!(tree(&d).is_empty());
}

#[test]
fn errors_retry_skip_all_cancel() {
    let (_t, d) = temp();
    let missing = d.join("m");
    let mut tries = 0;
    let r = drive(
        &job(copy(&[&missing], &d.join("out"))).1,
        |_| None,
        |_| {
            tries += 1;
            if tries == 2 {
                put(&missing, "here now");
            }
            Some(ErrorReply::Retry)
        },
    );
    assert_eq!((r.errors.len(), r.skipped), (2, 0));
    assert_eq!(read(&d.join("out")), "here now");

    let sources = [d.join("x"), d.join("y"), d.join("z")];
    let all: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
    let r = drive(&job(wipe(&all)).1, |_| None, |_| Some(ErrorReply::SkipAll));
    assert_eq!((r.errors.len(), r.skipped, r.cancelled), (1, 3, false));
    let r = drive(&job(wipe(&all)).1, |_| None, |_| Some(ErrorReply::Cancel));
    assert_eq!((r.errors.len(), r.cancelled), (1, true));
}

/// Root ignores permissions, so make a source unreadable another way too.
#[cfg(unix)]
#[test]
fn a_failed_copy_leaves_no_trace() {
    let (_t, d) = temp();
    put(&d.join("secret"), "s");
    chmod(&d.join("secret"), 0);
    let source = if fs::File::open(d.join("secret")).is_ok() {
        // /proc/self/mem is a "regular file" that fails on the first read.
        PathBuf::from("/proc/self/mem")
    } else {
        d.join("secret")
    };
    if !source.exists() {
        eprintln!("skipped: nothing unreadable to copy");
        return;
    }
    put(&d.join("out/target"), "precious");
    let r = drive(
        &job(copy(&[&source], &d.join("out/target"))).1,
        |_| Some(ConflictReply::Overwrite),
        |_| Some(ErrorReply::Skip),
    );
    assert_eq!(r.errors.len(), 1, "{:?}", r.errors);
    assert_eq!(read(&d.join("out/target")), "precious");
    assert_eq!(tree(&d.join("out")), ["target"]);
}

#[test]
fn wipe_never_follows_links() {
    let (_t, d) = temp();
    put(&d.join("keep/f"), "f");
    put(&d.join("gone/sub/f"), "f");
    let slashed = PathBuf::from(format!("{}/", d.join("top").display()));
    let links =
        symlink(d.join("keep"), d.join("gone/sub/link")) && symlink(d.join("keep"), d.join("top"));
    let top = if links { slashed } else { d.join("gone/sub") };
    run(wipe(&[&top, &d.join("gone")]));
    assert_eq!(tree(&d), ["keep", "keep/f"]);
}

#[test]
fn dot_paths_are_refused() {
    let (_t, d) = temp();
    put(&d.join("a/b/f"), "f");
    for path in [d.join("a/b/.."), PathBuf::from(format!("{}/a/.", d.display()))] {
        for request in [wipe(&[&path]), mv(&[&path], &d.join("x")), copy(&[&path], &d.join("x"))] {
            let r = run_skipping(request);
            assert_eq!((r.errors.len(), r.skipped), (1, 1));
        }
    }
    assert_eq!(tree(&d), ["a", "a/b", "a/b/f"]);
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_names() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let (_t, d) = temp();
    let name = OsString::from_vec(b"bad\xff".to_vec());
    put(&d.join("src").join(&name), "x");
    run(copy(&[&d.join("src")], &d.join("copy")));
    assert_eq!(read(&d.join("copy").join(&name)), "x");
    let renamed = OsString::from_vec(b"new\xfe".to_vec());
    run_answering(
        copy(&[&d.join("src").join(&name)], &d.join("copy")),
        vec![ConflictReply::Rename(renamed.clone())],
    );
    run(mv(&[&d.join("copy")], &d.join("moved")));
    run(wipe(&[&d.join("moved").join(&name)]));
    assert_eq!(read(&d.join("moved").join(&renamed)), "x");
}

#[test]
fn case_only_rename_of_one_entry() {
    let (_t, d) = temp();
    put(&d.join("name"), "x");
    run(mv(&[&d.join("name")], &d.join("Name")));
    // Wine reports success but keeps the old case.
    let want = if wine() { "name" } else { "Name" };
    assert_eq!(tree(&d), [want]);
}

#[test]
#[cfg(target_os = "macos")]
fn sources_differing_only_in_case_do_not_overwrite_each_other() {
    let (_t, d) = temp();
    put(&d.join("one/Name"), "first");
    put(&d.join("two/name"), "second");
    fs::create_dir(d.join("out")).unwrap();
    if !d.join("OUT").exists() {
        return; // A disk where the two names are different files.
    }
    let (_job, rx) = job(mv(&[&d.join("one/Name"), &d.join("two/name")], &d.join("out")));
    let r = drive(&rx, |_| Some(ConflictReply::OverwriteAll), |_| Some(ErrorReply::Skip));
    assert_eq!((r.errors.len(), r.skipped), (1, 1));
    assert_eq!(read(&d.join("out/name")), "first");
    assert_eq!(read(&d.join("two/name")), "second");
}

fn back(moved: &[(PathBuf, PathBuf)]) -> JobRequest {
    let moves = moved.iter().map(|(from, to)| (to.clone(), from.clone())).collect();
    JobRequest::MoveBack { moves }
}

fn pairs(moves: &[(&Path, &Path)]) -> Vec<(PathBuf, PathBuf)> {
    moves.iter().map(|(a, b)| (a.to_path_buf(), b.to_path_buf())).collect()
}

#[test]
fn a_move_can_be_taken_back_and_taken_back_again() {
    let (_t, d) = temp();
    put(&d.join("here/a"), "a");
    put(&d.join("here/sub/b"), "b");
    fs::create_dir(d.join("there")).unwrap();
    let (a, sub, there) = (d.join("here/a"), d.join("here/sub"), d.join("there"));
    let r = run(mv(&[&a, &sub], &there));
    assert_eq!(r.moved, pairs(&[(&a, &there.join("a")), (&sub, &there.join("sub"))]));

    let undone = run(back(&r.moved));
    assert_eq!(tree(&d), ["here", "here/a", "here/sub", "here/sub/b", "there"]);
    assert_eq!(undone.moved, pairs(&[(&there.join("a"), &a), (&there.join("sub"), &sub)]));
    assert_eq!(undone.progress.last().unwrap().files_done, 2);

    run(back(&undone.moved));
    assert_eq!(tree(&d), ["here", "there", "there/a", "there/sub", "there/sub/b"]);
}

#[test]
fn copies_are_not_listed_as_moves() {
    let (_t, d) = temp();
    put(&d.join("a"), "a");
    assert!(run(copy(&[&d.join("a")], &d.join("b"))).moved.is_empty());
}

#[test]
fn what_joined_or_replaced_something_cannot_be_taken_back() {
    let (_t, d) = temp();
    let (from, out) = (d.join("from"), d.join("out"));
    for name in ["merged/new", "over", "skipped", "renamed", "clean"] {
        put(&from.join(name), "new");
    }
    for name in ["merged/old", "over", "skipped", "renamed"] {
        put(&out.join(name), "old");
    }
    let sources = ["clean", "merged", "over", "renamed", "skipped"].map(|n| from.join(n));
    let sources: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
    let r = run_answering(
        mv(&sources, &out),
        vec![ConflictReply::Overwrite, ConflictReply::Rename("other".into()), ConflictReply::Skip],
    );
    assert_eq!(
        r.moved,
        pairs(&[
            (&from.join("clean"), &out.join("clean")),
            (&from.join("renamed"), &out.join("other")),
        ])
    );
    // A merge is not listed even when nothing inside it clashed.
    assert!(!exists(&from.join("merged")));
}

#[test]
fn a_cancelled_move_lists_what_was_done() {
    let (_t, d) = temp();
    put(&d.join("a"), "a");
    put(&d.join("b"), "new");
    put(&d.join("out/b"), "old");
    let out = d.join("out");
    let r = drive(
        &job(mv(&[&d.join("a"), &d.join("b")], &out)).1,
        |_| Some(ConflictReply::Cancel),
        |p| panic!("error on {p:?}"),
    );
    assert!(r.cancelled);
    assert_eq!(r.moved, pairs(&[(&d.join("a"), &out.join("a"))]));
}

#[test]
fn moving_back_what_is_gone_is_an_ordinary_error() {
    let (_t, d) = temp();
    put(&d.join("here"), "x");
    let moves = vec![
        (d.join("gone"), d.join("deep/er/gone")),
        (d.join("here"), d.join("lost/folder/here")),
    ];
    let r = run_skipping(JobRequest::MoveBack { moves });
    assert_eq!((r.errors.len(), r.skipped, r.cancelled), (1, 1, false));
    // The folder that had gone is made again, but none for the missing file.
    assert_eq!(tree(&d), ["lost", "lost/folder", "lost/folder/here"]);
    assert_eq!(r.moved.len(), 1);

    // Retry finds it once it is back.
    let moves = vec![(d.join("late"), d.join("found"))];
    let rx = job(JobRequest::MoveBack { moves }).1;
    let r = drive(
        &rx,
        |t| panic!("conflict on {t:?}"),
        |p| {
            put(p, "y");
            Some(ErrorReply::Retry)
        },
    );
    assert_eq!((read(&d.join("found")), r.moved.len()), ("y".into(), 1));
}

#[test]
fn moving_back_asks_before_replacing() {
    let (_t, d) = temp();
    put(&d.join("now"), "moved");
    put(&d.join("was"), "newcomer");
    let moves = vec![(d.join("now"), d.join("was"))];
    let r = run_answering(JobRequest::MoveBack { moves: moves.clone() }, vec![ConflictReply::Skip]);
    assert!(r.moved.is_empty());
    assert_eq!(read(&d.join("was")), "newcomer");
    let r = run_answering(JobRequest::MoveBack { moves }, vec![ConflictReply::Overwrite]);
    assert!(r.moved.is_empty());
    assert_eq!((tree(&d), read(&d.join("was"))), (vec!["was".to_string()], "moved".into()));
}

#[test]
fn moving_back_into_itself_leaves_nothing_behind() {
    let (_t, d) = temp();
    put(&d.join("a/f"), "f");
    let moves = vec![(d.join("a"), d.join("a/b/c"))];
    let r = run_skipping(JobRequest::MoveBack { moves });
    assert_eq!((r.errors.len(), r.moved.len()), (1, 0));
    assert_eq!(tree(&d), ["a", "a/f"]);
}

#[test]
fn a_change_of_case_can_be_taken_back() {
    let (_t, d) = temp();
    put(&d.join("name"), "x");
    let r = run(mv(&[&d.join("name")], &d.join("Name")));
    assert_eq!(r.moved, pairs(&[(&d.join("name"), &d.join("Name"))]));
    run(back(&r.moved));
    assert_eq!(tree(&d), ["name"]);
}

#[test]
fn moves_across_devices_can_be_taken_back() {
    let (_t, d) = temp();
    let Some(other) = elsewhere(&d) else {
        eprintln!("skipped: no second device");
        return;
    };
    let o = other.path();
    put(&d.join("t/sub/f"), "f");
    put(&d.join("g"), "g");
    let r = run(mv(&[&d.join("t"), &d.join("g")], o));
    assert_eq!(r.moved, pairs(&[(&d.join("t"), &o.join("t")), (&d.join("g"), &o.join("g"))]));
    let undone = run(back(&r.moved));
    assert_eq!(undone.moved.len(), 2);
    assert_eq!(tree(&d), ["g", "t", "t/sub", "t/sub/f"]);
    assert!(tree(o).is_empty());

    // A folder that leaves something behind did not move whole.
    let odd = uncopyable(&d.join("t/pipe"));
    let r = run_skipping(mv(&[&d.join("t")], o));
    assert_eq!(r.moved.len(), usize::from(!odd));
}
