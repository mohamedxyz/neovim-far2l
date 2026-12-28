//! Reading the table of contents of a tar stream. Written here so that nothing
//! a stranger declares decides how much memory is used.

use super::stream::Scan;
use super::tree::{self, Data, Entry, Kind, Sparse, Tree};
use std::io::{self, ErrorKind, Read};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const BLOCK: usize = 512;
/// The longest name or link target taken.
const MAX_NAME: u64 = 64 << 10;
/// The most read of one set of extended attributes.
const MAX_PAX: u64 = 1 << 20;
/// The most parts a sparse file may be in.
const MAX_PARTS: usize = 100_000;

/// What the headers before an entry say about it.
#[derive(Default)]
struct Ahead {
    name: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
    size: Option<u64>,
    modified: Option<SystemTime>,
    owner: Option<Vec<u8>>,
    group: Option<Vec<u8>>,
    /// Sparse in a way that is not read here, and how big it really is.
    sparse: Option<u64>,
    /// Too long to take, so the entry is left out.
    refused: bool,
}

struct Reader<'a> {
    input: Scan,
    at: u64,
    tree: &'a mut Tree,
}

/// Fill the tree from the stream and return its length. A stream that breaks
/// off or turns to nonsense keeps what came before, if anything did.
pub fn index(input: Scan, tree: &mut Tree) -> io::Result<u64> {
    let mut reader = Reader { input, at: 0, tree };
    let mut ahead = Ahead::default();
    loop {
        match reader.entry(&mut ahead) {
            Ok(true) => {}
            Ok(false) => return Ok(reader.at),
            // Out of room, not damaged.
            Err(e) if e.kind() == ErrorKind::Other => return Err(e),
            Err(e) if reader.tree.is_empty() => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("not a tar archive, or a damaged one: {e}"),
                ));
            }
            Err(_) => return Ok(reader.at),
        }
    }
}

fn damaged(what: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, what.to_owned())
}

/// Text up to the first NUL.
fn text(field: &[u8]) -> &[u8] {
    field.split(|&b| b == 0).next().unwrap_or_default()
}

/// Octal digits, or a binary number when the top bit is set. `None` if
/// negative or too big.
fn number(field: &[u8]) -> Option<u64> {
    match field.first() {
        Some(&first) if first & 0x80 != 0 => {
            if first & 0x40 != 0 {
                return None;
            }
            field.iter().enumerate().try_fold(0u64, |sum, (i, &b)| {
                let b = if i == 0 { b & 0x7f } else { b };
                sum.checked_mul(256)?.checked_add(b.into())
            })
        }
        _ => text(field).trim_ascii().iter().try_fold(0u64, |sum, &b| {
            let digit = (b as char).to_digit(8)?;
            sum.checked_mul(8)?.checked_add(digit.into())
        }),
    }
}

fn checksum_holds(header: &[u8; BLOCK]) -> bool {
    let Some(stated) = number(&header[148..156]) else {
        return false;
    };
    // The field itself counts as spaces; some old tools summed signed bytes.
    let bytes =
        || header.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { b' ' } else { b });
    let unsigned: u64 = bytes().map(u64::from).sum();
    let signed: i64 = bytes().map(|b| i64::from(b as i8)).sum();
    stated == unsigned || i64::try_from(stated).is_ok_and(|s| s == signed)
}

fn time(seconds: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// The records of a pax header: `length key=value` and a newline.
fn pax(mut data: &[u8], ahead: &mut Ahead) {
    while let Some(space) = data.iter().position(|&b| b == b' ') {
        let length: Option<usize> =
            std::str::from_utf8(&data[..space]).ok().and_then(|l| l.parse().ok());
        let Some(length) = length.filter(|&l| l > space + 1 && l <= data.len()) else {
            return;
        };
        let record = &data[space + 1..length - 1];
        data = &data[length..];
        let Some(equals) = record.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (key, value) = (&record[..equals], &record[equals + 1..]);
        let number = || std::str::from_utf8(value).ok()?.split('.').next()?.parse::<u64>().ok();
        match key {
            b"path" if ahead.sparse.is_none() || ahead.name.is_none() => {
                ahead.name = Some(value.to_vec());
            }
            b"linkpath" => ahead.link = Some(value.to_vec()),
            b"size" => ahead.size = number(),
            b"mtime" => ahead.modified = number().and_then(time),
            b"uname" => ahead.owner = Some(value.to_vec()),
            b"gname" => ahead.group = Some(value.to_vec()),
            b"GNU.sparse.name" => {
                ahead.name = Some(value.to_vec());
                ahead.sparse.get_or_insert(0);
            }
            b"GNU.sparse.realsize" | b"GNU.sparse.size" => ahead.sparse = number(),
            _ if key.starts_with(b"GNU.sparse.") => {
                ahead.sparse.get_or_insert(0);
            }
            _ => {}
        }
    }
}

impl Reader<'_> {
    /// False at the end of the archive.
    fn block(&mut self, block: &mut [u8; BLOCK]) -> io::Result<bool> {
        let mut filled = 0;
        while filled < BLOCK {
            match self.input.read(&mut block[filled..]) {
                Ok(0) if filled == 0 => return Ok(false),
                Ok(0) => return Err(damaged("it ends in the middle of a header")),
                Ok(n) => filled += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(damaged(&e.to_string())),
            }
        }
        self.at += BLOCK as u64;
        Ok(true)
    }

    fn skip(&mut self, size: u64) -> io::Result<()> {
        let padded = size.checked_next_multiple_of(BLOCK as u64);
        let padded = padded.ok_or_else(|| damaged("an impossible size"))?;
        self.input.skip(padded).map_err(|e| damaged(&e.to_string()))?;
        self.at += padded;
        Ok(())
    }

    /// The content of an extension header, or `None` if it is more than `most`.
    fn content(&mut self, size: u64, most: u64) -> io::Result<Option<Vec<u8>>> {
        if size > most {
            self.skip(size)?;
            return Ok(None);
        }
        let mut data = vec![0; size.next_multiple_of(BLOCK as u64) as usize];
        self.input.read_exact(&mut data).map_err(|e| damaged(&e.to_string()))?;
        self.at += data.len() as u64;
        data.truncate(size as usize);
        Ok(Some(data))
    }

    /// The map of an old GNU sparse file: four parts in the header, more in
    /// blocks after it.
    fn parts(&mut self, header: &[u8; BLOCK]) -> io::Result<Vec<(u64, u64)>> {
        let mut parts = Vec::new();
        let mut take = |fields: &[u8]| {
            for pair in fields.as_chunks::<24>().0 {
                if let (Some(at), Some(length)) = (number(&pair[..12]), number(&pair[12..]))
                    && pair[0] != 0
                {
                    parts.push((at, length));
                }
            }
            parts.len() <= MAX_PARTS
        };
        let mut fits = take(&header[386..482]);
        let mut more = header[482] != 0;
        let mut block = [0; BLOCK];
        while more && fits {
            if !self.block(&mut block)? {
                return Err(damaged("it ends in the middle of a sparse file"));
            }
            fits = take(&block[..504]);
            more = block[504] != 0;
        }
        if fits { Ok(parts) } else { Err(damaged("a sparse file in too many parts")) }
    }

    /// Read one header and what belongs to it. False at the end.
    fn entry(&mut self, ahead: &mut Ahead) -> io::Result<bool> {
        let mut header = [0; BLOCK];
        if !self.block(&mut header)? || header.iter().all(|&b| b == 0) {
            return Ok(false);
        }
        if !checksum_holds(&header) {
            return Err(damaged("a header with a wrong checksum"));
        }
        let size = number(&header[124..136]).ok_or_else(|| damaged("an impossible size"))?;
        let kind = header[156];
        match kind {
            b'L' | b'K' => {
                let name = self.content(size, MAX_NAME)?.map(|n| text(&n).to_vec());
                ahead.refused |= name.is_none();
                if kind == b'L' {
                    ahead.name = name;
                } else {
                    ahead.link = name;
                }
            }
            b'x' => match self.content(size, MAX_PAX)? {
                Some(data) => pax(&data, ahead),
                None => ahead.refused = true,
            },
            // Global attributes, volume labels and the like are not entries.
            b'g' | b'V' | b'M' | b'N' => self.skip(size)?,
            _ => {
                let ahead = std::mem::take(ahead);
                self.add(&header, ahead, size)?;
            }
        }
        Ok(true)
    }

    fn add(&mut self, header: &[u8; BLOCK], ahead: Ahead, size: u64) -> io::Result<()> {
        let kind = header[156];
        let size = ahead.size.unwrap_or(size);
        let parts = if kind == b'S' { Some(self.parts(header)?) } else { None };
        let offset = self.at;
        let name = ahead.name.unwrap_or_else(|| {
            let name = text(&header[..100]);
            let prefix = text(&header[345..500]);
            // Only POSIX headers keep the start of a long name there.
            if &header[257..263] == b"ustar\0" && !prefix.is_empty() {
                [prefix, b"/", name].concat()
            } else {
                name.to_vec()
            }
        });
        let link = ahead.link.unwrap_or_else(|| text(&header[157..257]).to_vec());
        let mut entry = Entry::new(Kind::File);
        entry.modified = ahead.modified.or_else(|| number(&header[136..148]).and_then(time));
        entry.mode = number(&header[100..108]).map(|m| m as u32 & 0o7777);
        entry.owner =
            self.tree.intern(ahead.owner.as_deref().unwrap_or(text(&header[265..297])))?;
        entry.group =
            self.tree.intern(ahead.group.as_deref().unwrap_or(text(&header[297..329])))?;
        // Links, folders and devices have no content, whatever their size says.
        let content = match kind {
            b'1' => {
                self.hard_link(&mut entry, &link);
                false
            }
            b'2' => {
                entry.kind = Kind::Link;
                entry.size = link.len() as u64;
                entry.data = Data::Link(link.into());
                false
            }
            b'3' | b'4' | b'6' => {
                entry.kind = Kind::Other;
                false
            }
            b'5' => {
                entry.kind = Kind::Folder;
                false
            }
            // A GNU listing of a folder.
            b'D' => {
                entry.kind = Kind::Folder;
                true
            }
            b'S' => {
                entry.size = number(&header[483..495]).unwrap_or(0);
                let map = parts.unwrap_or_default();
                entry.data = if fits(&map, size, entry.size) {
                    Data::Sparse(Arc::new(Sparse { offset, map: map.into() }))
                } else {
                    Data::Unreadable("the map of this sparse file is damaged")
                };
                true
            }
            _ => {
                // Before POSIX, a folder was a name ending in a slash.
                if name.ends_with(b"/") {
                    entry.kind = Kind::Folder;
                } else if let Some(real) = ahead.sparse {
                    entry.size = real;
                    entry.data = Data::Unreadable(
                        "this sparse file is stored in a way that cannot be read yet",
                    );
                } else {
                    entry.size = size;
                    entry.data = Data::Stored(offset);
                }
                true
            }
        };
        if !ahead.refused
            && let Some(path) = tree::clean(&name, false)
        {
            self.tree.add(&path, entry)?;
        }
        if content {
            self.skip(size)?;
        }
        Ok(())
    }

    /// Another name for an earlier file: it reads as that file.
    fn hard_link(&mut self, entry: &mut Entry, target: &[u8]) {
        let found = tree::clean(target, false)
            .and_then(|path| self.tree.find(&path.join(&b'/'), false).ok())
            .filter(|node| matches!(node.kind, Kind::File | Kind::Link));
        match found {
            Some(node) => {
                entry.kind = node.kind;
                entry.size = node.size;
                entry.data = node.data.clone();
            }
            None => {
                entry.data = Data::Unreadable(
                    "this is a hard link to a file that the archive does not have",
                );
            }
        }
    }
}

/// Whether the parts follow one another inside the file and are all stored.
fn fits(map: &[(u64, u64)], stored: u64, size: u64) -> bool {
    let mut end = 0;
    let mut sum = 0u64;
    for &(start, length) in map {
        let Some(next) = start.checked_add(length).filter(|&next| start >= end && next <= size)
        else {
            return false;
        };
        end = next;
        sum += length;
    }
    sum == stored
}

/// A sparse file put back together: the stored parts where they belong and
/// zeros everywhere else.
pub struct Holes<R> {
    stored: R,
    map: Arc<[(u64, u64)]>,
    part: usize,
    at: u64,
    size: u64,
}

impl<R: Read> Holes<R> {
    pub fn new(stored: R, map: Arc<[(u64, u64)]>, size: u64) -> Self {
        Holes { stored, map, part: 0, at: 0, size }
    }
}

impl<R: Read> Read for Holes<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let end = |&(start, length): &(u64, u64)| start.saturating_add(length);
        while self.map.get(self.part).is_some_and(|p| end(p) <= self.at) {
            self.part += 1;
        }
        let next = self.map.get(self.part);
        // The next place where holes give way to content or the other way round.
        let (in_part, until) = match next {
            Some(&(start, _)) if self.at < start => (false, start),
            Some(part) => (true, end(part)),
            None => (false, self.size),
        };
        let most = until.min(self.size).saturating_sub(self.at);
        let most = buffer.len().min(usize::try_from(most).unwrap_or(usize::MAX));
        if most == 0 {
            return Ok(0);
        }
        let n = if in_part {
            self.stored.read(&mut buffer[..most])?
        } else {
            buffer[..most].fill(0);
            most
        };
        self.at += n as u64;
        Ok(n)
    }
}
