//! What archives, other machines and the local disk have in common.

use anyhow::{Result, bail};
use nfar_core::FileEntry;
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;
use tempfile::TempPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    File,
    Folder,
    /// With what it points to, once followed: a folder can be entered.
    Link {
        to_folder: bool,
    },
    /// Devices, pipes and sockets, which are never copied.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The last part of the path.
    pub name: Vec<u8>,
    pub kind: ItemKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Unix permission bits, where there are any.
    pub mode: Option<u32>,
    pub owner: String,
    pub group: String,
}

/// What a new file should be like.
#[derive(Debug, Clone, Copy, Default)]
pub struct NewFile {
    pub mode: Option<u32>,
    pub modified: Option<SystemTime>,
}

/// Paths are bytes with `/` between names, as in `Place`; for the local disk
/// they are the disk's own. Names come from strangers: whoever joins one to a
/// local path must check it first.
pub trait Files: Send + Sync {
    /// Without `.` and `..`.
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>>;

    /// Of the thing itself, not of what a link points to.
    fn stat(&self, path: &[u8]) -> io::Result<Item>;

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>>;

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>>;

    /// Create a file that does not exist yet and fill it from `content`, all of
    /// it or an error. `NewFile` is applied as far as possible.
    fn write(&self, _path: &[u8], _content: &mut dyn Read, _new: NewFile) -> io::Result<()> {
        Err(read_only())
    }

    fn make_dir(&self, _path: &[u8]) -> io::Result<()> {
        Err(read_only())
    }

    fn make_link(&self, _path: &[u8], _target: &[u8]) -> io::Result<()> {
        Err(read_only())
    }

    /// A file, link, or empty folder.
    fn remove(&self, _path: &[u8], _is_dir: bool) -> io::Result<()> {
        Err(read_only())
    }

    /// `replace` allows an existing file at `to` to be replaced, at once if the other side can.
    fn rename(&self, _from: &[u8], _to: &[u8], _replace: bool) -> io::Result<()> {
        Err(read_only())
    }
}

fn read_only() -> io::Error {
    io::Error::new(io::ErrorKind::ReadOnlyFilesystem, "archives can only be read")
}

/// The local disk, so that jobs need not care which side is where.
pub struct Disk;

impl Files for Disk {
    fn list(&self, _dir: &[u8]) -> io::Result<Vec<Item>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn stat(&self, _path: &[u8]) -> io::Result<Item> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn read(&self, _path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn read_link(&self, _path: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub fn read_dir(_files: &dyn Files, _dir: &[u8], _hidden: bool) -> Result<Vec<FileEntry>> {
    bail!("not yet")
}

/// `path` is only for the name.
pub fn fetch(_files: &dyn Files, _inner: &[u8], _path: &Path) -> Result<TempPath> {
    bail!("not yet")
}

pub fn store(_files: &dyn Files, _local: &Path, _inner: &[u8]) -> Result<()> {
    bail!("not yet")
}
