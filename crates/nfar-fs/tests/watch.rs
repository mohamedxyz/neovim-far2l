use nfar_fs::Watcher;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

#[test]
fn reports_watched_directories_only_and_debounces() {
    let t = tempfile::tempdir().unwrap();
    let (a, b, link) = (t.path().join("a"), t.path().join("b"), t.path().join("link"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::create_dir(a.join("sub")).unwrap();
    symlink("a", &link).unwrap();

    let (tx, rx) = channel::<PathBuf>();
    let mut watcher = Watcher::new(move |dir: &Path| tx.send(dir.to_path_buf()).unwrap()).unwrap();
    watcher.watch(&[&a, &link, &t.path().join("missing")]);
    let wait = Duration::from_secs(5);
    let quiet = Duration::from_millis(600);

    for i in 0..20 {
        fs::write(a.join(format!("f{i}")), "x").unwrap();
    }
    let mut got = vec![rx.recv_timeout(wait).unwrap(), rx.recv_timeout(wait).unwrap()];
    got.sort();
    assert_eq!(got, [a.clone(), link.clone()]);
    assert!(rx.recv_timeout(quiet).is_err(), "not debounced");

    // Reading is not a change, and subdirectories are not watched.
    fs::read_dir(&a).unwrap().count();
    fs::read(a.join("f0")).unwrap();
    fs::write(a.join("sub/deep"), "x").unwrap();
    assert!(rx.recv_timeout(quiet).is_err());

    watcher.watch(&[&b]);
    fs::write(a.join("late"), "x").unwrap();
    fs::write(b.join("new"), "x").unwrap();
    assert_eq!(rx.recv_timeout(wait).unwrap(), b);
    assert!(rx.recv_timeout(quiet).is_err());
}
