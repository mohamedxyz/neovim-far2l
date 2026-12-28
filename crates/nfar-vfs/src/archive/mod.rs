//! Looking into zip and tar files.

mod stream;
mod tar;
#[cfg(test)]
mod tests;
mod tree;
mod zip;

use crate::files::{Files, Item, ItemKind};
use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use stream::{Codec, Streams};
use tree::{Data, Kind, Node, Tree};

/// How many tables of contents are kept.
const KEPT: usize = 4;

#[derive(Debug, Clone, Copy)]
enum Format {
    Zip,
    Tar(Codec),
}

const ENDINGS: [(&str, Format); 11] = [
    (".zip", Format::Zip),
    (".tar", Format::Tar(Codec::Plain)),
    (".tar.gz", Format::Tar(Codec::Gzip)),
    (".tgz", Format::Tar(Codec::Gzip)),
    (".tar.bz2", Format::Tar(Codec::Bzip2)),
    (".tbz2", Format::Tar(Codec::Bzip2)),
    (".tbz", Format::Tar(Codec::Bzip2)),
    (".tar.xz", Format::Tar(Codec::Xz)),
    (".txz", Format::Tar(Codec::Xz)),
    (".tar.zst", Format::Tar(Codec::Zstd)),
    (".tzst", Format::Tar(Codec::Zstd)),
];

fn format(name: &OsStr) -> Option<Format> {
    let name = name.as_encoded_bytes();
    let ends = |ending: &str| {
        // Something has to come before the ending.
        name.len() > ending.len()
            && name[name.len() - ending.len()..].eq_ignore_ascii_case(ending.as_bytes())
    };
    ENDINGS.iter().find(|(ending, _)| ends(ending)).map(|&(_, format)| format)
}

/// By its ending, in any case: zip (jar, docx and the like are documents, not
/// folders), tar, and tar with gzip, bzip2, xz or zstd.
pub fn is_archive(name: &OsStr) -> bool {
    format(name).is_some()
}

/// What tells that a file has been changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    file: (u64, u64),
}

fn stamp(file: &Path) -> io::Result<Stamp> {
    let meta = fs::metadata(file)?;
    #[cfg(unix)]
    let id = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let id = (0, 0);
    Ok(Stamp { size: meta.len(), modified: meta.modified().ok(), file: id })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held while an archive is read, so that others asking for it wait and share.
type Slot = Arc<Mutex<Option<(Stamp, Arc<Archive>)>>>;

/// The tables of contents of archives that were looked into lately.
#[derive(Default)]
pub struct Archives {
    /// The latest used is last.
    recent: Mutex<Vec<(PathBuf, Slot)>>,
}

impl Archives {
    /// Reads the table of contents again if the file has changed since.
    pub fn open(&self, file: &Path) -> Result<Arc<dyn Files>> {
        let context = || format!("cannot read {}", file.display());
        let now = stamp(file).with_context(context)?;
        let slot = self.slot(file);
        let mut held = lock(&slot);
        if let Some((then, archive)) = &*held
            && *then == now
        {
            return Ok(archive.clone());
        }
        let archive = Arc::new(Archive::read_from(file).with_context(context)?);
        *held = Some((now, archive.clone()));
        Ok(archive)
    }

    fn slot(&self, file: &Path) -> Slot {
        let mut recent = lock(&self.recent);
        let found = recent.iter().position(|(path, _)| path == file);
        let entry = match found {
            Some(i) => recent.remove(i),
            None => (file.to_owned(), Slot::default()),
        };
        let slot = entry.1.clone();
        recent.push(entry);
        if recent.len() > KEPT {
            recent.remove(0);
        }
        slot
    }
}

enum Source {
    Zip(PathBuf),
    Tar(Streams),
}

struct Archive {
    tree: Tree,
    source: Source,
}

impl Archive {
    fn read_from(file: &Path) -> io::Result<Self> {
        let format = file.file_name().and_then(format);
        let format = format.ok_or_else(|| io::Error::other("not the name of an archive"))?;
        let mut tree = Tree::new();
        let source = match format {
            Format::Zip => {
                zip::index(&mut File::open(file)?, &mut tree)?;
                Source::Zip(file.to_owned())
            }
            Format::Tar(codec) => {
                let size = tar::index(stream::scan(file, codec)?, &mut tree)?;
                Source::Tar(Streams::new(file.to_owned(), codec, size))
            }
        };
        Ok(Archive { tree, source })
    }

    fn item(&self, name: &[u8], node: &Node, path: &[u8]) -> Item {
        let kind = match node.kind {
            Kind::File => ItemKind::File,
            Kind::Folder => ItemKind::Folder,
            Kind::Link => {
                let target = self.tree.find(path, true);
                ItemKind::Link { to_folder: target.is_ok_and(|n| n.kind == Kind::Folder) }
            }
            Kind::Other => ItemKind::Other,
        };
        Item {
            name: name.to_vec(),
            kind,
            size: node.size,
            modified: node.modified,
            mode: node.mode,
            owner: node.owner.to_string(),
            group: node.group.to_string(),
        }
    }
}

impl Files for Archive {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        let node = self.tree.find(dir, true)?;
        if node.kind != Kind::Folder {
            return Err(ErrorKind::NotADirectory.into());
        }
        let items = self.tree.children(node).into_iter().map(|(name, child)| {
            let mut path = dir.to_vec();
            path.push(b'/');
            path.extend_from_slice(name);
            self.item(name, child, &path)
        });
        Ok(items.collect())
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        let node = self.tree.find(path, false)?;
        let name = path.split(|&b| b == b'/').rfind(|part| !part.is_empty());
        Ok(self.item(name.unwrap_or_default(), node, path))
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        let node = self.tree.find(path, true)?;
        match node.kind {
            Kind::Folder => return Err(ErrorKind::IsADirectory.into()),
            Kind::Other => {
                return Err(io::Error::new(
                    ErrorKind::Unsupported,
                    "a device or pipe has nothing to read",
                ));
            }
            Kind::File | Kind::Link => {}
        }
        match (&node.data, &self.source) {
            (Data::Unreadable(why), _) => Err(io::Error::new(ErrorKind::Unsupported, *why)),
            (Data::Zip(member), Source::Zip(file)) => zip::open(file, member, node.size),
            (Data::Stored(offset), Source::Tar(streams)) => streams.read(*offset, node.size),
            (Data::Sparse(sparse), Source::Tar(streams)) => {
                let stored = streams.read(sparse.offset, sparse.stored())?;
                Ok(Box::new(tar::Holes::new(stored, sparse.map.clone(), node.size)))
            }
            _ => Ok(Box::new(io::empty())),
        }
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        match &self.tree.find(path, false)?.data {
            Data::Link(target) if !target.is_empty() => Ok(target.to_vec()),
            Data::Link(_) => {
                Err(io::Error::new(ErrorKind::InvalidData, "where this link points cannot be read"))
            }
            _ => Err(io::Error::new(ErrorKind::InvalidInput, "not a link")),
        }
    }
}
