use nfar_fs::Watcher;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

mod common;
use common::*;

#[test]
fn reports_watched_directories_only_and_debounces() {
    let (_t, d) = temp();
    let (a, b, link) = (d.join("a"), d.join("b"), d.join("link"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::create_dir(a.join("sub")).unwrap();
    let linked = symlink("a", &link);

    let (tx, rx) = channel::<PathBuf>();
    let mut watcher = Watcher::new(move |dir: &Path| tx.send(dir.to_path_buf()).unwrap()).unwrap();
    let second = if linked { &link } else { &a };
    watcher.watch(&[&a, second, &d.join("missing")]);
    let wait = Duration::from_secs(5);
    let quiet = Duration::from_millis(600);

    for i in 0..20 {
        fs::write(a.join(format!("f{i}")), "x").unwrap();
    }
    let mut want = vec![a.clone(), second.clone()];
    want.dedup();
    let mut got: Vec<_> = want.iter().map(|_| rx.recv_timeout(wait).unwrap()).collect();
    got.sort();
    assert_eq!(got, want);
    assert!(rx.recv_timeout(quiet).is_err(), "not debounced");

    // Reading is not a change, and subdirectories are not watched.
    fs::read_dir(&a).unwrap().count();
    fs::read(a.join("f0")).unwrap();
    // NTFS may touch the subdirectory's own entry, which is a change to `a`.
    #[cfg(unix)]
    fs::write(a.join("sub/deep"), "x").unwrap();
    assert!(rx.recv_timeout(quiet).is_err());

    watcher.watch(&[&b]);
    fs::write(a.join("late"), "x").unwrap();
    fs::write(b.join("new"), "x").unwrap();
    assert_eq!(rx.recv_timeout(wait).unwrap(), b);
    assert!(rx.recv_timeout(quiet).is_err());
}
