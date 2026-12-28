//! Reading zip files. The table of contents is at the end; written here so that
//! nothing it claims decides how much memory is used.

use super::stream::{self, Codec};
use super::tree::{self, Data, Entry, Kind, Tree};
use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime};

const END: &[u8; 4] = b"PK\x05\x06";
const END64: &[u8; 4] = b"PK\x06\x06";
const LOCATOR64: &[u8; 4] = b"PK\x06\x07";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const LOCAL: &[u8; 4] = b"PK\x03\x04";
/// The longest link target taken.
const MAX_LINK: u64 = 4096;
const ENCRYPTED: u16 = 99;

/// Where one file is and how it was packed.
#[derive(Debug, Clone, Copy)]
pub struct Member {
    pub header: u64,
    packed: u64,
    method: u16,
    crc: u32,
    encrypted: bool,
}

fn damaged(what: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, format!("not a zip file, or a damaged one: {what}"))
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from(u16_at(data, at)) | u32::from(u16_at(data, at + 2)) << 16
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from(u32_at(data, at)) | u64::from(u32_at(data, at + 4)) << 32
}

/// Where the list of entries is.
struct Directory {
    start: u64,
    size: u64,
    entries: u64,
    /// The count is only its lowest 16 bits.
    short_count: bool,
    /// Bytes in front of the zip, as in a self-extracting program.
    prefix: u64,
}

fn read_at(file: &mut File, at: u64, buffer: &mut [u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(buffer)
}

fn directory(file: &mut File) -> io::Result<Directory> {
    let length = file.metadata()?.len();
    // The end record, then a comment of up to 64 KiB.
    let mut tail = vec![0; length.min(22 + 0xffff) as usize];
    let tail_at = length - tail.len() as u64;
    read_at(file, tail_at, &mut tail)?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| {
            tail[i..].starts_with(END) && i + 22 + usize::from(u16_at(&tail, i + 20)) <= tail.len()
        })
        .ok_or_else(|| damaged("it has no table of contents at the end"))?;
    let record = &tail[end..];
    let mut entries = u64::from(u16_at(record, 10));
    let mut size = u64::from(u32_at(record, 12));
    let mut start = u64::from(u32_at(record, 16));
    let mut short_count = true;
    let mut ends = tail_at + end as u64;

    let mut locator = [0; 20];
    if let Some(at) = ends.checked_sub(20)
        && read_at(file, at, &mut locator).is_ok()
        && locator.starts_with(LOCATOR64)
    {
        let mut big = [0; 56];
        // Where it says, or right before the locator if something is in front.
        let places = [Some(u64_at(&locator, 8)), at.checked_sub(56)];
        let place = places
            .into_iter()
            .flatten()
            .find(|&place| read_at(file, place, &mut big).is_ok() && big.starts_with(END64));
        ends = place.ok_or_else(|| damaged("its large table of contents is missing"))?;
        entries = u64_at(&big, 32);
        size = u64_at(&big, 40);
        start = u64_at(&big, 48);
        short_count = false;
    }
    let prefix = ends
        .checked_sub(size)
        .and_then(|at| at.checked_sub(start))
        .ok_or_else(|| damaged("its table of contents does not fit in it"))?;
    Ok(Directory { start: start + prefix, size, entries, short_count, prefix })
}

/// One entry of the table of contents.
struct Record {
    fixed: [u8; 46],
    name: Vec<u8>,
    extra: Vec<u8>,
}

/// `None` at the end of the table.
fn record(input: &mut impl Read) -> io::Result<Option<Record>> {
    let mut fixed = [0; 46];
    if input.read(&mut fixed[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut fixed[1..])?;
    if !fixed.starts_with(CENTRAL) {
        return Err(damaged("an entry in the table of contents is garbled"));
    }
    let mut name = vec![0; u16_at(&fixed, 28).into()];
    input.read_exact(&mut name)?;
    let mut extra = vec![0; u16_at(&fixed, 30).into()];
    input.read_exact(&mut extra)?;
    let comment = u64::from(u16_at(&fixed, 32));
    if io::copy(&mut input.take(comment), &mut io::sink())? < comment {
        return Err(damaged("the table of contents is cut off"));
    }
    Ok(Some(Record { fixed, name, extra }))
}

/// Fill the tree. A table that breaks off keeps what came before, if anything did.
pub fn index(file: &mut File, tree: &mut Tree) -> io::Result<()> {
    let directory = directory(file)?;
    file.seek(SeekFrom::Start(directory.start))?;
    let mut input = BufReader::new(Read::by_ref(file).take(directory.size));
    let mut links = Vec::new();
    let mut count = 0u64;
    let broken = loop {
        match record(&mut input) {
            Ok(Some(record)) => {
                count += 1;
                if let Some(link) = add(tree, &record, directory.prefix)? {
                    links.push(link);
                }
            }
            Ok(None) => break None,
            Err(e) => break Some(e),
        }
    };
    let expected = if directory.short_count { count & 0xffff } else { count };
    if tree.is_empty() && (broken.is_some() || expected != directory.entries) {
        return Err(broken.unwrap_or_else(|| damaged("its table of contents is incomplete")));
    }
    drop(input);
    // A link's target is its content.
    for (id, member) in links {
        let mut target = Vec::new();
        let read = open_in(file.try_clone()?, &member, MAX_LINK)
            .and_then(|r| r.take(MAX_LINK + 1).read_to_end(&mut target));
        if read.is_err() || target.len() as u64 > MAX_LINK {
            target.clear();
        }
        tree.set_target(id, member.header, target)?;
    }
    Ok(())
}

/// The fields of the extra area: an id, a length and that many bytes.
fn extras(mut extra: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let (head, rest) = extra.split_at_checked(4)?;
        let (data, rest) = rest.split_at_checked(u16_at(head, 2).into())?;
        extra = rest;
        Some((u16_at(head, 0), data))
    })
}

/// The characters of code page 437 above ASCII, which old zip tools write.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
                     └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn cp437(name: &[u8]) -> Vec<u8> {
    let high: Vec<char> = CP437.chars().collect();
    let decoded: String = name
        .iter()
        .map(|&b| match b.checked_sub(0x80) {
            Some(i) => high[usize::from(i)],
            None => char::from(b),
        })
        .collect();
    decoded.into_bytes()
}

fn name_of(record: &Record, unix: bool) -> Vec<u8> {
    // A UTF-8 name kept beside the old one, if it still belongs to it.
    let mut crc = flate2::Crc::new();
    crc.update(&record.name);
    let unicode = extras(&record.extra).find(|(id, data)| {
        *id == 0x7075 && data.len() > 5 && data[0] == 1 && u32_at(data, 1) == crc.sum()
    });
    if let Some((_, data)) = unicode {
        return data[5..].to_vec();
    }
    let flagged = u16_at(&record.fixed, 8) & 0x800 != 0;
    // Unix tools store the bytes of the file system, whatever they are.
    if flagged || unix || record.name.is_ascii() {
        record.name.clone()
    } else {
        cp437(&record.name)
    }
}

/// The date and time as DOS kept them, taken as UTC.
fn dos_time(date: u16, time: u16) -> Option<SystemTime> {
    let (year, month, day) =
        (1980 + i64::from(date >> 9), i64::from(date >> 5 & 15), i64::from(date & 31));
    if month == 0 || month > 12 || day == 0 {
        return None;
    }
    // Days since 1970, counting years from March so that leap days come last.
    let year = if month < 3 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    let seconds = days * 86_400
        + i64::from(time >> 11) * 3600
        + i64::from(time >> 5 & 63) * 60
        + i64::from(time & 31) * 2;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds.try_into().ok()?))
}

/// The best time the entry has: Unix, then Windows, then DOS.
fn modified(record: &Record) -> Option<SystemTime> {
    let since = |time: Duration| SystemTime::UNIX_EPOCH.checked_add(time);
    let unix = extras(&record.extra)
        .find(|(id, data)| *id == 0x5455 && data.len() >= 5 && data[0] & 1 != 0)
        .and_then(|(_, data)| since(Duration::from_secs(u32_at(data, 1).into())));
    let windows = || {
        let (_, data) = extras(&record.extra).find(|(id, d)| *id == 0x000a && d.len() >= 32)?;
        // Tenths of microseconds since 1601.
        let ticks = u64_at(data, 8).checked_sub(116_444_736_000_000_000)?;
        since(Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100))
    };
    unix.or_else(windows).or_else(|| dos_time(u16_at(&record.fixed, 14), u16_at(&record.fixed, 12)))
}

/// Returns the node and member of a link, whose target is still to be read.
fn add(tree: &mut Tree, record: &Record, prefix: u64) -> io::Result<Option<(u32, Member)>> {
    let fixed = &record.fixed;
    let host = fixed[5];
    let unix = host == 3 || host == 19;
    // DOS and Windows cannot have a backslash in a name, so there it divides.
    let windows = matches!(host, 0 | 10 | 11) && !record.name.contains(&b'/');
    let name = name_of(record, unix);

    let mut size = u64::from(u32_at(fixed, 24));
    let mut packed = u64::from(u32_at(fixed, 20));
    let mut header = u64::from(u32_at(fixed, 42));
    // The fields too big for their place follow, in this order.
    if let Some((_, mut big)) = extras(&record.extra).find(|(id, _)| *id == 1) {
        for field in [&mut size, &mut packed, &mut header] {
            if *field == u64::from(u32::MAX) && big.len() >= 8 {
                *field = u64_at(big, 0);
                big = &big[8..];
            }
        }
    }
    let method = u16_at(fixed, 10);
    let member = Member {
        header: header.saturating_add(prefix),
        packed,
        method,
        crc: u32_at(fixed, 16),
        encrypted: u16_at(fixed, 8) & 1 != 0 || method == ENCRYPTED,
    };

    let attributes = u32_at(fixed, 38);
    let mode = if unix { attributes >> 16 } else { 0 };
    let slashed = name.ends_with(b"/") || (windows && name.ends_with(b"\\"));
    let folder_bit = !unix && attributes & 0x10 != 0 && size == 0;
    let kind = match mode & 0o170_000 {
        0o120_000 => Kind::Link,
        0o040_000 => Kind::Folder,
        0o010_000 | 0o020_000 | 0o060_000 | 0o140_000 => Kind::Other,
        _ if slashed || folder_bit => Kind::Folder,
        _ => Kind::File,
    };
    let mut entry = Entry::new(kind);
    entry.modified = modified(record);
    entry.mode = (mode != 0).then_some(mode & 0o7777);
    if matches!(kind, Kind::File | Kind::Link) {
        entry.size = size;
        entry.data = Data::Zip(member);
    }
    let Some(path) = tree::clean(&name, windows) else {
        return Ok(None);
    };
    let id = tree.add(&path, entry)?;
    Ok(id.filter(|_| kind == Kind::Link).map(|id| (id, member)))
}

/// The content of a file, checked against its stated size and checksum as it is read.
pub fn open(path: &Path, member: &Member, size: u64) -> io::Result<Box<dyn Read + Send>> {
    let inner = open_in(File::open(path)?, member, size)?;
    Ok(Box::new(Checked { inner, left: size, crc: flate2::Crc::new(), expected: member.crc }))
}

fn open_in(mut file: File, member: &Member, size: u64) -> io::Result<Box<dyn Read + Send>> {
    if member.encrypted {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "this file is encrypted and needs a password, which cannot be given yet",
        ));
    }
    let mut local = [0; 30];
    read_at(&mut file, member.header, &mut local)?;
    if !local.starts_with(LOCAL) {
        return Err(damaged("a file is not where the table of contents says"));
    }
    let skip = i64::from(u16_at(&local, 26)) + i64::from(u16_at(&local, 28));
    file.seek(SeekFrom::Current(skip))?;
    let packed = file.take(member.packed);
    Ok(match member.method {
        0 => Box::new(packed.take(size)),
        8 => Box::new(flate2::read::DeflateDecoder::new(packed)),
        9 => Box::new(deflate64::Deflate64Decoder::new(packed)),
        12 => stream::decoder(Codec::Bzip2, packed),
        93 => stream::decoder(Codec::Zstd, packed),
        95 => stream::decoder(Codec::Xz, packed),
        other => {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                format!("this file is packed in a way that cannot be read (method {other})"),
            ));
        }
    })
}

struct Checked<R> {
    inner: R,
    left: u64,
    crc: flate2::Crc,
    expected: u32,
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = buffer.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if most == 0 {
            // Whatever follows the stated size is not handed out.
            if self.left == 0 && self.crc.sum() != self.expected {
                return Err(damaged("a file does not match its checksum"));
            }
            return Ok(0);
        }
        let n = self.inner.read(&mut buffer[..most])?;
        if n == 0 {
            return Err(damaged("a file is shorter than it should be"));
        }
        self.crc.update(&buffer[..n]);
        self.left -= n as u64;
        Ok(n)
    }
}
