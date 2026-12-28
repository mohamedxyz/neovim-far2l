use std::fs;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// A folder holding `files`, each a path and what is in it.
pub fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("temporary folder");
    for (name, contents) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().expect("has a parent")).expect("folders");
        fs::write(path, contents).expect("file");
    }
    dir
}

/// Ask until there is an answer, for far longer than any answer should take.
pub fn wait_until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "gave up waiting");
        thread::sleep(Duration::from_millis(2));
    }
}
