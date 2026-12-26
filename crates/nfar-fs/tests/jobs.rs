use nfar_core::{ConflictReply, ErrorReply, JobEvent, JobRequest, Progress};
use nfar_fs::{JobHandle, start};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

#[derive(Debug, Default)]
struct Run {
    conflicts: Vec<PathBuf>,
    errors: Vec<String>,
    progress: Vec<Progress>,
    cancelled: bool,
    skipped: u64,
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
            JobEvent::Done { cancelled, skipped, .. } => {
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

fn temp() -> (TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().canonicalize().unwrap();
    (t, p)
}

fn put(path: &Path, data: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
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
            out.push(e.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned());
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

fn set_time(path: &Path) {
    fs::File::open(path).unwrap().set_modified(old()).unwrap();
}

fn modified(path: &Path) -> SystemTime {
    fs::symlink_metadata(path).unwrap().modified().unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo").arg(path).status().unwrap();
    assert!(status.success());
}

/// A source tree with links, odd modes and old times.
fn sample(dir: &Path) {
    put(&dir.join("f"), "data");
    put(&dir.join("sub/g"), "more");
    fs::create_dir(dir.join("empty")).unwrap();
    symlink("f", dir.join("rel")).unwrap();
    symlink("/nowhere/at/all", dir.join("broken")).unwrap();
    symlink("sub", dir.join("dirlink")).unwrap();
    chmod(&dir.join("f"), 0o4741);
    set_time(&dir.join("f"));
    set_time(&dir.join("sub"));
    chmod(&dir.join("sub"), 0o500);
    set_time(dir);
}

const SAMPLE: [&str; 7] = ["broken", "dirlink", "empty", "f", "rel", "sub", "sub/g"];

fn check_sample(dir: &Path) {
    assert_eq!(tree(dir), SAMPLE);
    assert_eq!(read(&dir.join("f")), "data");
    assert_eq!(read(&dir.join("sub/g")), "more");
    assert_eq!(fs::read_link(dir.join("rel")).unwrap(), Path::new("f"));
    assert_eq!(fs::read_link(dir.join("broken")).unwrap(), Path::new("/nowhere/at/all"));
    assert!(is_link(&dir.join("dirlink")));
    assert_eq!(mode(&dir.join("f")), 0o4741);
    assert_eq!(mode(&dir.join("sub")), 0o500);
    for p in ["f", "sub", ""] {
        assert_eq!(modified(&dir.join(p)), old(), "{p}");
    }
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
    assert_eq!((last.files_done, last.files_total), (5, 5));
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
    symlink("new", d.join("link")).unwrap();
    run(copy(&[&d.join("a")], &d.join("link")));
    assert_eq!(read(&d.join("new/a")), "a");
    let r = run_skipping(copy(&[&d.join("a"), &d.join("b")], &d.join("exact")));
    assert_eq!((r.errors.len(), r.skipped), (1, 1));
    assert_eq!(read(&d.join("exact")), "a");
}

#[test]
fn move_tree_on_one_device() {
    let (_t, d) = temp();
    sample(&d.join("src"));
    let inode = fs::metadata(d.join("src/f")).unwrap().ino();
    let r = run(mv(&[&d.join("src")], &d.join("moved")));
    assert!(!exists(&d.join("src")));
    check_sample(&d.join("moved"));
    assert_eq!(fs::metadata(d.join("moved/f")).unwrap().ino(), inode);
    assert_eq!(r.progress.last().unwrap().files_done, 5);
}

#[test]
fn move_across_devices() {
    let shm = Path::new("/dev/shm");
    let (_t, d) = temp();
    let Ok(other) = tempfile::tempdir_in(shm) else {
        eprintln!("skipped: no /dev/shm");
        return;
    };
    if fs::metadata(shm).unwrap().dev() == fs::metadata(&d).unwrap().dev() {
        eprintln!("skipped: /dev/shm is on the same device");
        return;
    }
    let o = other.path();
    sample(&d.join("src"));
    // Unlike a rename, this has to unlink the contents, which needs write access.
    chmod(&d.join("src/sub"), 0o700);
    let r = run(mv(&[&d.join("src")], o));
    assert!(!exists(&d.join("src")));
    chmod(&o.join("src/sub"), 0o500);
    check_sample(&o.join("src"));
    assert_eq!(r.progress.last().unwrap().bytes_done, 8);

    // Whatever could not be copied stays behind, with its directories.
    put(&d.join("t/a"), "a");
    put(&d.join("t/sub/b"), "b");
    fifo(&d.join("t/sub/pipe"));
    put(&d.join("t/keep"), "new");
    put(&o.join("t/keep"), "old");
    let r = drive(
        &job(mv(&[&d.join("t")], o)).1,
        |_| Some(ConflictReply::Skip),
        |_| Some(ErrorReply::Skip),
    );
    assert_eq!((r.skipped, r.errors.len()), (2, 1));
    assert_eq!(tree(&d.join("t")), ["keep", "sub", "sub/pipe"]);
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
    let (_t, d) = temp();
    // Sparse, so it is quick to create but slow enough to copy.
    fs::File::create(d.join("big")).unwrap().set_len(2 << 30).unwrap();
    put(&d.join("out/big"), "precious");
    let (handle, rx) = job(copy(&[&d.join("big")], &d.join("out")));
    loop {
        match rx.recv().unwrap() {
            JobEvent::Conflict { reply, .. } => reply.send(ConflictReply::Overwrite).unwrap(),
            JobEvent::Progress(_, p) if p.file_done > 0 => break,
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
    symlink("dir/f", d.join("soft")).unwrap();
    symlink("dir", d.join("alias")).unwrap();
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
    for (source, dest) in cases.iter().cloned().chain([(&*link, f.clone()), (&*hard, f.clone())]) {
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
    symlink(d.join("victim"), d.join("dst/t/over_link")).unwrap();
    symlink(d.join("elsewhere"), d.join("dst/t/dir_over_link")).unwrap();
    chmod(&d.join("dst/t"), 0o711);

    let r = drive(
        &job(copy(&[&d.join("src/t")], &d.join("dst"))).1,
        |_| Some(ConflictReply::Overwrite),
        |_| Some(ErrorReply::Skip),
    );
    assert_eq!((r.errors.len(), r.skipped), (3, 3));
    assert_eq!(r.conflicts, [d.join("dst/t/over_link")]);
    assert_eq!(read(&d.join("dst/t/new")), "n");
    assert_eq!(read(&d.join("dst/t/old")), "o");
    assert_eq!(read(&d.join("dst/t/file_over_dir/keep")), "k");
    assert_eq!(read(&d.join("dst/t/dir_over_file")), "file");
    // The link was replaced, not written through.
    assert!(!is_link(&d.join("dst/t/over_link")));
    assert_eq!(read(&d.join("victim")), "untouched");
    assert!(tree(&d.join("elsewhere")).is_empty());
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

#[test]
fn special_files_are_not_opened() {
    let (_t, d) = temp();
    fifo(&d.join("pipe"));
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
    symlink(d.join("keep"), d.join("gone/sub/link")).unwrap();
    symlink(d.join("keep"), d.join("top")).unwrap();
    let slashed = PathBuf::from(format!("{}/", d.join("top").display()));
    run(wipe(&[&d.join("gone"), &slashed]));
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
    assert_eq!(tree(&d), ["Name"]);
}
