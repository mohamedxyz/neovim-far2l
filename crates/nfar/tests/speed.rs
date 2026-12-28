//! Promises about speed, with room for slow and busy machines. For release
//! builds only: `cargo test --release -p nfar --test speed -- --ignored`

use nfar_find::Finder;
use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Virtual machines at GitHub are several times slower than a laptop.
const SLOW: u32 = if cfg!(windows) { 8 } else { 4 };

fn within(what: &str, limit: Duration, work: impl FnOnce()) {
    let start = Instant::now();
    work();
    let took = start.elapsed();
    println!("{what}: {took:.0?}, at most {:.0?}", limit * SLOW);
    assert!(took < limit * SLOW, "{what} took {took:?}");
}

fn files(dir: &Path, count: usize) {
    fs::create_dir_all(dir).unwrap();
    for i in 0..count {
        fs::write(dir.join(format!("file_{i}.txt")), "").unwrap();
    }
}

#[test]
#[ignore = "only means something in a release build"]
fn a_folder_with_twenty_thousand_files() {
    let root = TempDir::new().unwrap();
    files(root.path(), 20_000);
    within("reading and sorting 20,000 files", Duration::from_millis(250), || {
        let mut entries = nfar_fs::read_dir(root.path(), true).unwrap();
        nfar_fs::sort(&mut entries, nfar_core::SortMode::Name, false);
        assert_eq!(entries.len(), 20_001);
    });
}

#[test]
#[ignore = "only means something in a release build"]
fn jumping_to_a_file_among_a_hundred_thousand() {
    let root = TempDir::new().unwrap();
    for i in 0..1000 {
        files(&root.path().join(format!("part_{}/folder_{i}", i % 10)), 100);
    }
    fs::write(root.path().join("part_7/folder_777/needle_in_hay.rs"), "").unwrap();
    let (tx, rx) = mpsc::channel();
    let until = |finder: &Finder, ready: &dyn Fn(&nfar_find::Found) -> bool| {
        while !ready(&finder.results()) {
            rx.recv_timeout(Duration::from_secs(60)).expect("the finder went silent");
        }
    };
    let mut finder = None;
    within("reading a tree of 100,000 files", Duration::from_millis(500), || {
        let wake = move || {
            let _ = tx.send(());
        };
        until(finder.insert(Finder::start(root.path(), false, wake)), &|found| found.done);
    });
    let mut finder = finder.unwrap();
    within("finding one of them", Duration::from_millis(50), || {
        finder.query("needlehay");
        until(&finder, &|found| found.query == "needlehay");
    });
    assert!(finder.results().hits[0].text.ends_with("needle_in_hay.rs"));
}

#[test]
#[ignore = "only means something in a release build"]
fn starting_up() {
    within("nfar --version", Duration::from_millis(50), || {
        let done = std::process::Command::new(env!("CARGO_BIN_EXE_nfar")).arg("--version").output();
        assert!(done.unwrap().status.success());
    });
}
