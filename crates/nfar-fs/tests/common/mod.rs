//! What the tests need that differs between platforms.
#![allow(dead_code)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::TempDir;

/// Wine lacks some of what Windows does; real Windows runs on CI.
pub fn wine() -> bool {
    cfg!(windows) && std::env::var_os("WINEPREFIX").is_some()
}

/// A scratch directory, spelled the way job events will spell it.
pub fn temp() -> (TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let p = spelled(t.path());
    (t, p)
}

#[cfg(unix)]
fn spelled(path: &Path) -> PathBuf {
    path.canonicalize().unwrap()
}

#[cfg(windows)]
fn spelled(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Make a symlink, or report that this system will not (Windows without the
/// privilege, and Wine).
#[cfg(unix)]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> bool {
    std::os::unix::fs::symlink(target, link).unwrap();
    true
}

#[cfg(windows)]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> bool {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let link = link.as_ref();
    let target: PathBuf = target.as_ref().components().collect();
    let leads_to_dir = link.parent().unwrap().join(&target).is_dir();
    let made = if leads_to_dir { symlink_dir(&target, link) } else { symlink_file(&target, link) };
    let real = made.is_ok() && is_link(link) && fs::read_link(link).is_ok();
    if !real {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "links must work on CI");
        eprintln!("skipped part: no symlinks here");
    }
    real
}

pub fn can_symlink() -> bool {
    let (_t, d) = temp();
    symlink("target", d.join("link"))
}

/// A junction needs no privilege, but Wine cannot make one.
#[cfg(windows)]
pub fn junction(target: &Path, link: &Path) -> bool {
    // mklink takes `/name` for an option, so only backslashes will do.
    let native = |p: &Path| p.components().collect::<PathBuf>();
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([native(link), native(target)])
        .output()
        .unwrap();
    let real = output.status.success() && is_link(link);
    if !real {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "no junction: {output:?}");
        eprintln!("skipped: no junctions here");
    }
    real
}

pub fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
}

/// Set the modification time of a file or directory.
pub fn set_time(path: &Path, time: SystemTime) {
    let mut options = File::options();
    #[cfg(unix)]
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS.
        options.access_mode(0x100).custom_flags(0x0200_0000);
    }
    options.open(path).unwrap().set_modified(time).unwrap();
}
