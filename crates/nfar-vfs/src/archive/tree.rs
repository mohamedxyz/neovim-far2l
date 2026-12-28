//! The table of contents: folders that are looked up, not searched.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::time::SystemTime;

/// Enough for any real archive, and a bound on what a made one can ask for.
const MAX_NODES: usize = 3_000_000;
/// Names, link targets and the like, all together.
const MAX_TEXT: usize = 256 << 20;
const MAX_DEPTH: usize = 256;
/// How many links one path may lead through.
const MAX_HOPS: u32 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Link,
    Other,
}

/// The parts of a file that is mostly holes.
#[derive(Debug)]
pub struct Sparse {
    /// Where the stored parts begin, one after another.
    pub offset: u64,
    /// Where each part belongs in the file, and its length.
    pub map: Arc<[(u64, u64)]>,
}

impl Sparse {
    pub fn stored(&self) -> u64 {
        self.map.iter().fold(0, |sum, &(_, len)| sum.saturating_add(len))
    }
}

/// Where the content is.
#[derive(Debug, Clone)]
pub enum Data {
    Nothing,
    Zip(super::zip::Member),
    /// In the tar stream, at this offset.
    Stored(u64),
    Sparse(Arc<Sparse>),
    Link(Arc<[u8]>),
    Unreadable(&'static str),
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mode: Option<u32>,
    pub owner: Arc<str>,
    pub group: Arc<str>,
    pub data: Data,
}

impl Entry {
    pub fn new(kind: Kind) -> Self {
        Entry {
            kind,
            size: 0,
            modified: None,
            mode: None,
            owner: Arc::default(),
            group: Arc::default(),
            data: Data::Nothing,
        }
    }
}

pub struct Node {
    entry: Entry,
    /// Its place in the archive: listing in this order lets a compressed
    /// archive be copied out in one pass.
    order: u32,
    children: BTreeMap<Box<[u8]>, u32>,
}

impl std::ops::Deref for Node {
    type Target = Entry;

    fn deref(&self) -> &Entry {
        &self.entry
    }
}

pub struct Tree {
    /// The root is first.
    nodes: Vec<Node>,
    text: usize,
    added: u32,
    names: HashSet<Arc<str>>,
}

/// The names along a path inside an archive, or `None` if it must not be
/// taken: one that climbs out, holds a NUL or is absurdly deep. A leading `/`
/// and `.` mean nothing.
pub fn clean(path: &[u8], backslashes: bool) -> Option<Vec<&[u8]>> {
    let separator = |&b: &u8| b == b'/' || (backslashes && b == b'\\');
    let parts: Vec<&[u8]> =
        path.split(separator).filter(|p| !p.is_empty() && *p != b".").take(MAX_DEPTH + 1).collect();
    let refused = parts.len() > MAX_DEPTH || path.contains(&0) || parts.contains(&&b".."[..]);
    (!refused).then_some(parts)
}

impl Tree {
    pub fn new() -> Self {
        let root = Node { entry: Entry::new(Kind::Folder), order: 0, children: BTreeMap::new() };
        Tree { nodes: vec![root], text: 0, added: 0, names: HashSet::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() == 1
    }

    /// One copy of each owner and group name.
    pub fn intern(&mut self, name: &[u8]) -> io::Result<Arc<str>> {
        let name = String::from_utf8_lossy(name);
        if let Some(known) = self.names.get(&*name) {
            return Ok(known.clone());
        }
        self.spend(name.len())?;
        let new: Arc<str> = name.into();
        self.names.insert(new.clone());
        Ok(new)
    }

    fn spend(&mut self, bytes: usize) -> io::Result<()> {
        self.text = self.text.saturating_add(bytes);
        if self.nodes.len() >= MAX_NODES || self.text > MAX_TEXT {
            return Err(io::Error::other("the archive has too many entries to list"));
        }
        Ok(())
    }

    /// Put `entry` at `path`, making the folders on the way. A later entry
    /// wins, except that a folder with things in it stays a folder. Returns
    /// the node, if this entry is what is there now.
    pub fn add(&mut self, path: &[&[u8]], entry: Entry) -> io::Result<Option<u32>> {
        let Some((last, folders)) = path.split_last() else {
            return Ok(None);
        };
        self.spend(match &entry.data {
            Data::Link(target) => target.len(),
            Data::Sparse(sparse) => size_of_val(&*sparse.map),
            _ => 0,
        })?;
        self.added += 1;
        let mut parent = 0;
        for name in folders {
            parent = self.child(parent, name)?;
            let node = &mut self.nodes[parent as usize];
            if node.entry.kind != Kind::Folder {
                node.entry = Entry::new(Kind::Folder);
            }
        }
        let id = self.child(parent, last)?;
        let order = self.added;
        let node = &mut self.nodes[id as usize];
        if entry.kind != Kind::Folder && !node.children.is_empty() {
            return Ok(None);
        }
        node.entry = entry;
        node.order = order;
        Ok(Some(id))
    }

    /// Give a zip link its target, unless a later entry has taken its place.
    pub fn set_target(&mut self, id: u32, header: u64, target: Vec<u8>) -> io::Result<()> {
        let data = &self.nodes[id as usize].entry.data;
        if matches!(data, Data::Zip(member) if member.header == header) {
            self.spend(target.len())?;
            self.nodes[id as usize].entry.data = Data::Link(target.into());
        }
        Ok(())
    }

    /// The child of that name, made as an empty folder if there is none.
    fn child(&mut self, parent: u32, name: &[u8]) -> io::Result<u32> {
        if let Some(&id) = self.nodes[parent as usize].children.get(name) {
            return Ok(id);
        }
        self.spend(name.len())?;
        let id = self.nodes.len() as u32;
        let entry = Entry::new(Kind::Folder);
        self.nodes.push(Node { entry, order: self.added, children: BTreeMap::new() });
        self.nodes[parent as usize].children.insert(name.into(), id);
        Ok(id)
    }

    /// Follows the links on the way, and the last one too if asked. A link
    /// that points out of the archive leads nowhere.
    pub fn find(&self, path: &[u8], follow: bool) -> io::Result<&Node> {
        let split = |p: &'_ [u8]| -> Vec<Vec<u8>> {
            p.split(|&b| b == b'/')
                .filter(|p| !p.is_empty() && *p != b".")
                .map(<[u8]>::to_vec)
                .collect()
        };
        let mut ahead: VecDeque<Vec<u8>> = split(path).into();
        let mut walked = vec![0];
        let mut hops = 0;
        while let Some(name) = ahead.pop_front() {
            if name == b".." {
                walked.pop();
                if walked.is_empty() {
                    return Err(ErrorKind::NotFound.into());
                }
                continue;
            }
            let parent = &self.nodes[*walked.last().unwrap_or(&0) as usize];
            if parent.kind != Kind::Folder {
                return Err(ErrorKind::NotADirectory.into());
            }
            let &id = parent.children.get(&name[..]).ok_or(ErrorKind::NotFound)?;
            match &self.nodes[id as usize].data {
                Data::Link(target) if follow || !ahead.is_empty() => {
                    hops += 1;
                    if hops > MAX_HOPS {
                        return Err(io::Error::other("too many links, one after another"));
                    }
                    if target.is_empty() || target.starts_with(b"/") {
                        return Err(ErrorKind::NotFound.into());
                    }
                    for part in split(target).into_iter().rev() {
                        ahead.push_front(part);
                    }
                }
                _ => walked.push(id),
            }
        }
        Ok(&self.nodes[*walked.last().unwrap_or(&0) as usize])
    }

    /// Names and nodes, in the order of the archive.
    pub fn children<'a>(&'a self, node: &'a Node) -> Vec<(&'a [u8], &'a Node)> {
        let mut children: Vec<_> =
            node.children.iter().map(|(name, &id)| (&**name, &self.nodes[id as usize])).collect();
        children.sort_by_key(|(_, child)| child.order);
        children
    }
}
