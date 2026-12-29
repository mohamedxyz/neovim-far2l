//! Reading and replacing the state file while other nfars do the same.

use crate::PanelMemory;
use crate::data::{Change, Data};
use crate::json;
use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// How long to wait while nothing is being saved. Whoever has the lock may hang.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// How long to wait in all, while others are saving one after the other.
const QUEUE_WAIT: Duration = Duration::from_secs(10);
const LOCK_POLL: Duration = Duration::from_millis(5);
/// Windows refuses to replace a file that a scanner or a reader holds open.
const RENAME_TRIES: u32 = 20;
const RENAME_PAUSE: Duration = Duration::from_millis(10);
/// As many links as Linux follows before giving up.
const MAX_LINKS: u32 = 40;

enum Found {
    Nothing,
    Good(Data),
    Damaged,
}

fn read(file: &Path) -> io::Result<Found> {
    match fs::read(file) {
        Ok(text) => Ok(json::read(&text).map_or(Found::Damaged, Found::Good)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Found::Nothing),
        Err(e) => Err(e),
    }
}

pub fn load(file: &Path) -> Data {
    match read(file) {
        Ok(Found::Good(data)) => data,
        _ => Data::default(),
    }
}

/// Write what is in `file` by now with `log` and `panels` applied, and return it.
/// `ours` stands in for a file that has been damaged.
pub fn save(
    file: &Path,
    ours: &Data,
    log: &[Change],
    panels: Option<&[PanelMemory; 2]>,
) -> Result<Data> {
    let file = link_target(file)?;
    let name = file.file_name().context("no name for the state file")?;
    let folder = match file.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    create_folder(folder).with_context(|| format!("cannot create {}", folder.display()))?;
    let mut lock_name = OsString::from(name);
    lock_name.push(".lock");
    let _lock = lock(&folder.join(lock_name), &file);

    let found = read(&file).with_context(|| format!("cannot read {}", file.display()))?;
    let data = match found {
        Found::Damaged => {
            set_aside(&file).with_context(|| format!("cannot move {}", file.display()))?;
            ours.clone()
        }
        found => {
            let mut data = match found {
                Found::Good(data) => data,
                _ => Data::default(),
            };
            log.iter().for_each(|change| data.apply(change));
            if let Some(panels) = panels {
                data.panels = Some(panels.clone());
            }
            data
        }
    };
    replace(folder, &file, &json::write(&data))
        .with_context(|| format!("cannot write {}", file.display()))?;
    Ok(data)
}

/// Where writing to `file` should really go, so that a link stays a link.
fn link_target(file: &Path) -> Result<PathBuf> {
    let mut path = file.to_path_buf();
    for _ in 0..MAX_LINKS {
        let Ok(link) = fs::read_link(&path) else {
            return Ok(path);
        };
        path = path.parent().unwrap_or(Path::new("")).join(link);
    }
    bail!("too many links at {}", file.display())
}

pub fn create_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// Held until dropped. `None` where it can't be had: saving without it beats
/// hanging or losing what we have. As long as `saved` keeps changing, the lock is
/// passed on, and going without it would undo what somebody else saves.
fn lock(path: &Path, saved: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).ok()?;
    // Each save puts another file there, and a time alone can be too coarse.
    let version = || fs::metadata(saved).ok().map(|m| (m.modified().ok(), m.len()));
    let start = Instant::now();
    let (mut quiet, mut last) = (start, version());
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(TryLockError::WouldBlock)
                if quiet.elapsed() < LOCK_WAIT && start.elapsed() < QUEUE_WAIT =>
            {
                thread::sleep(LOCK_POLL);
                let now = version();
                // While it is being replaced there may be none to see.
                if now.is_some() && now != last {
                    (quiet, last) = (Instant::now(), now);
                }
            }
            Err(_) => return None,
        }
    }
}

/// Keep a damaged file under a name that is still free.
fn set_aside(file: &Path) -> io::Result<()> {
    let mut number = 0;
    loop {
        let mut name = file.as_os_str().to_owned();
        name.push(".damaged");
        if number > 0 {
            name.push(format!(".{number}"));
        }
        let aside = PathBuf::from(name);
        match aside.symlink_metadata() {
            Ok(_) => number += 1,
            Err(e) if e.kind() == ErrorKind::NotFound => return fs::rename(file, aside),
            Err(e) => return Err(e),
        }
    }
}

/// All or nothing: a temporary file, which only the user can read from the
/// start, is renamed over the old one.
pub fn replace(folder: &Path, file: &Path, text: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::Builder::new().prefix(".state-").suffix(".tmp").tempfile_in(folder)?;
    temp.write_all(text)?;
    temp.as_file().sync_all()?;
    let mut tries = 1;
    loop {
        match temp.persist(file) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == ErrorKind::PermissionDenied && tries < RENAME_TRIES => {
                temp = e.file;
                tries += 1;
                thread::sleep(RENAME_PAUSE);
            }
            Err(e) => return Err(e.error),
        }
    }
}
