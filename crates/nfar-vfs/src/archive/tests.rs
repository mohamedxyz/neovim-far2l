use super::*;
use std::io::Write;
#[cfg(unix)]
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Folder(TempDir);

impl Folder {
    fn new() -> Self {
        Folder(tempfile::tempdir().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, content).unwrap();
        path
    }

    /// The archive `content` under `name`, opened.
    fn open(&self, name: &str, content: &[u8]) -> Result<Arc<dyn Files>> {
        Archives::default().open(&self.write(name, content))
    }

    fn opened(&self, name: &str, content: &[u8]) -> Arc<dyn Files> {
        self.open(name, content).unwrap()
    }
}

fn content(files: &dyn Files, path: &str) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    files.read(path.as_bytes())?.read_to_end(&mut out)?;
    Ok(out)
}

fn text(files: &dyn Files, path: &str) -> String {
    String::from_utf8(content(files, path).unwrap()).unwrap()
}

/// Every path below `dir`, folders ending in a slash, sorted.
fn tree(files: &dyn Files) -> Vec<String> {
    let mut out = Vec::new();
    let mut ahead = vec![String::new()];
    while let Some(dir) = ahead.pop() {
        for item in files.list(dir.as_bytes()).unwrap() {
            let name = String::from_utf8_lossy(&item.name).into_owned();
            let path = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            if item.kind == ItemKind::Folder {
                out.push(format!("{path}/"));
                ahead.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn names(items: &[Item]) -> Vec<&[u8]> {
    items.iter().map(|i| i.name.as_slice()).collect()
}

// ---- making tar files ----

#[derive(Clone, Copy)]
struct Header([u8; 512]);

impl Header {
    fn new(name: &[u8], kind: u8, size: u64) -> Self {
        let mut h = Header([0; 512]);
        h.put(0, &name[..name.len().min(100)]);
        h.put(100, b"0000644\0");
        h.put(108, b"0000000\0");
        h.put(116, b"0000000\0");
        h.put(124, format!("{size:011o}\0").as_bytes());
        h.put(136, b"14000000000\0");
        h.0[156] = kind;
        h.put(257, b"ustar\x0000");
        h.put(265, b"me\0");
        h.put(297, b"us\0");
        h
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn sealed(mut self) -> [u8; 512] {
        self.put(148, b"        ");
        let sum: u32 = self.0.iter().map(|&b| u32::from(b)).sum();
        self.put(148, format!("{sum:06o}\0 ").as_bytes());
        self.0
    }
}

#[derive(Default)]
struct Tar(Vec<u8>);

impl Tar {
    fn raw(mut self, header: Header, data: &[u8]) -> Self {
        self.0.extend(header.sealed());
        self.0.extend(data);
        self.0.resize(self.0.len().next_multiple_of(512), 0);
        self
    }

    fn file(self, name: &str, data: &[u8]) -> Self {
        self.raw(Header::new(name.as_bytes(), b'0', data.len() as u64), data)
    }

    fn folder(self, name: &str) -> Self {
        self.raw(Header::new(name.as_bytes(), b'5', 0), b"")
    }

    fn link(self, kind: u8, name: &str, target: &str) -> Self {
        let mut header = Header::new(name.as_bytes(), kind, 0);
        header.put(157, target.as_bytes());
        self.raw(header, b"")
    }

    fn pax(self, records: &[(&str, &[u8])]) -> Self {
        let mut data = Vec::new();
        for (key, value) in records {
            let rest = key.len() + value.len() + 3;
            let mut length = rest + 1;
            while length != rest + length.to_string().len() {
                length = rest + length.to_string().len();
            }
            data.extend(format!("{length} {key}=").bytes());
            data.extend(*value);
            data.push(b'\n');
        }
        self.raw(Header::new(b"pax", b'x', data.len() as u64), &data)
    }

    fn end(mut self) -> Vec<u8> {
        self.0.resize(self.0.len() + 1024, 0);
        self.0
    }
}

fn packed(ending: &str, data: &[u8]) -> Vec<u8> {
    match ending {
        "tar" => data.to_vec(),
        "tar.gz" | "tgz" => {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(data).unwrap();
            gz.finish().unwrap()
        }
        "tar.bz2" | "tbz2" | "tbz" => {
            let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
            bz.write_all(data).unwrap();
            bz.finish().unwrap()
        }
        "tar.xz" | "txz" => {
            let options = lzma_rust2::XzOptions::with_preset(1);
            let mut xz = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
            xz.write_all(data).unwrap();
            xz.finish().unwrap()
        }
        _ => ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest),
    }
}

const ENDINGS_OF_TAR: [&str; 10] =
    ["tar", "tar.gz", "tgz", "tar.bz2", "tbz2", "tbz", "tar.xz", "txz", "tar.zst", "tzst"];

// ---- making zip files ----

#[derive(Clone)]
struct Zipped {
    name: Vec<u8>,
    data: Vec<u8>,
    stored: Vec<u8>,
    method: u16,
    flags: u16,
    host: u8,
    attributes: u32,
    extra: Vec<u8>,
}

fn zipped(name: &str, data: &[u8]) -> Zipped {
    Zipped {
        name: name.into(),
        data: data.to_vec(),
        stored: data.to_vec(),
        method: 0,
        flags: 0,
        host: 3,
        attributes: 0o100_644 << 16,
        extra: Vec::new(),
    }
}

fn crc(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn le16(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u16).to_le_bytes());
}

fn le32(out: &mut Vec<u8>, n: u64) {
    out.extend((n as u32).to_le_bytes());
}

/// A zip of `entries`; `big` puts every size and place in zip64 fields.
fn zip_file(entries: &[Zipped], big: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let at = out.len() as u64;
        out.extend(b"PK\x03\x04");
        out.extend([20, 0]);
        le16(&mut out, e.flags.into());
        le16(&mut out, e.method.into());
        out.extend([0; 4]);
        le32(&mut out, crc(&e.data).into());
        le32(&mut out, e.stored.len() as u64);
        le32(&mut out, e.data.len() as u64);
        le16(&mut out, e.name.len());
        le16(&mut out, 0);
        out.extend(&e.name);
        out.extend(&e.stored);

        let mut extra = e.extra.clone();
        if big {
            le16(&mut extra, 1);
            le16(&mut extra, 24);
            for n in [e.data.len() as u64, e.stored.len() as u64, at] {
                extra.extend(n.to_le_bytes());
            }
        }
        let or_big = |n: u64| if big { u64::from(u32::MAX) } else { n };
        central.extend(b"PK\x01\x02");
        central.extend([20, e.host, 20, 0]);
        le16(&mut central, e.flags.into());
        le16(&mut central, e.method.into());
        // 2020-03-04 05:06:08
        central.extend((5u16 << 11 | 6 << 5 | 4).to_le_bytes());
        central.extend((40u16 << 9 | 3 << 5 | 4).to_le_bytes());
        le32(&mut central, crc(&e.data).into());
        le32(&mut central, or_big(e.stored.len() as u64));
        le32(&mut central, or_big(e.data.len() as u64));
        le16(&mut central, e.name.len());
        le16(&mut central, extra.len());
        central.extend([0; 6]);
        le32(&mut central, e.attributes.into());
        le32(&mut central, or_big(at));
        central.extend(&e.name);
        central.extend(&extra);
    }
    let start = out.len() as u64;
    let size = central.len() as u64;
    let count = entries.len();
    out.extend(central);
    if big {
        let end64 = out.len() as u64;
        out.extend(b"PK\x06\x06");
        out.extend(44u64.to_le_bytes());
        out.extend([45, 0, 45, 0]);
        out.extend([0; 8]);
        for n in [count as u64, count as u64, size, start] {
            out.extend(n.to_le_bytes());
        }
        out.extend(b"PK\x06\x07");
        out.extend([0; 4]);
        out.extend(end64.to_le_bytes());
        le32(&mut out, 1);
    }
    out.extend(b"PK\x05\x06");
    out.extend([0; 4]);
    le16(&mut out, if big { 0xffff } else { count });
    le16(&mut out, if big { 0xffff } else { count });
    le32(&mut out, if big { u64::from(u32::MAX) } else { size });
    le32(&mut out, if big { u64::from(u32::MAX) } else { start });
    le16(&mut out, 0);
    out
}

// ---- tests ----

#[test]
fn told_by_the_ending() {
    let is = |name: &str| is_archive(OsStr::new(name));
    for ending in ENDINGS_OF_TAR.into_iter().chain(["zip"]) {
        assert!(is(&format!("a.{ending}")) && is(&format!("A.{}", ending.to_uppercase())));
        assert!(!is(&format!(".{ending}")), "{ending}");
    }
    for name in ["a.jar", "a.docx", "a.gz", "a.xz", "zip", ".zip", ".tgz", "a.zip.txt", "a.7z"] {
        assert!(!is(name), "{name}");
    }
}

#[test]
fn every_way_of_packing_a_tar() {
    let big: Vec<u8> = (0..300_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect();
    let tar = Tar::default()
        .folder("dir/")
        .file("dir/a", b"alpha")
        .file("big", &big)
        .link(b'2', "way", "dir")
        .file("last", b"omega")
        .end();
    let folder = Folder::new();
    for ending in ENDINGS_OF_TAR {
        let files = folder.opened(&format!("x.{ending}"), &packed(ending, &tar));
        assert_eq!(tree(&*files), ["big", "dir/", "dir/a", "last", "way"], "{ending}");
        assert_eq!(text(&*files, "last"), "omega", "{ending}");
        assert_eq!(content(&*files, "big").unwrap(), big, "{ending}");
        assert_eq!(text(&*files, "way/a"), "alpha", "{ending}");
    }
}

#[test]
fn what_is_known_of_an_entry() {
    let tar = Tar::default()
        .folder("sub/")
        .file("sub/f", b"12345")
        .link(b'2', "to-folder", "sub")
        .link(b'2', "to-file", "sub/f")
        .link(b'2', "out", "../elsewhere")
        .link(b'2', "root", "/etc/passwd")
        .link(b'2', "loop", "loop")
        .link(b'3', "tty", "")
        .link(b'6', "pipe", "")
        .end();
    let folder = Folder::new();
    let files = folder.opened("a.tar", &tar);
    let listed = files.list(b"").unwrap();
    // In the order of the archive, which is the order to copy them in.
    let order: [&[u8]; 8] =
        [b"sub", b"to-folder", b"to-file", b"out", b"root", b"loop", b"tty", b"pipe"];
    assert_eq!(names(&listed), order);
    let f = files.stat(b"sub/f").unwrap();
    assert_eq!((f.kind, f.size, f.mode), (ItemKind::File, 5, Some(0o644)));
    assert_eq!((f.owner.as_str(), f.group.as_str()), ("me", "us"));
    assert_eq!(f.modified, Some(SystemTime::UNIX_EPOCH + Duration::from_secs(0o14_000_000_000)));
    let kind = |path: &str| files.stat(path.as_bytes()).unwrap().kind;
    assert_eq!(kind("to-folder"), ItemKind::Link { to_folder: true });
    for link in ["to-file", "out", "root", "loop"] {
        assert_eq!(kind(link), ItemKind::Link { to_folder: false }, "{link}");
    }
    assert_eq!((kind("tty"), kind("pipe")), (ItemKind::Other, ItemKind::Other));
    assert_eq!(files.read_link(b"out").unwrap(), b"../elsewhere");
    assert_eq!(files.read_link(b"sub/f").unwrap_err().kind(), ErrorKind::InvalidInput);
    assert_eq!(files.list(b"to-folder").unwrap().len(), 1);
    assert_eq!(text(&*files, "to-file"), "12345");
    let fails = |path: &str| files.read(path.as_bytes()).err().unwrap().kind();
    assert_eq!(fails("out"), ErrorKind::NotFound);
    assert_eq!(fails("root"), ErrorKind::NotFound);
    assert_eq!(fails("sub"), ErrorKind::IsADirectory);
    assert_eq!(fails("tty"), ErrorKind::Unsupported);
    assert!(files.read(b"loop").is_err());
    assert_eq!(files.list(b"sub/f").unwrap_err().kind(), ErrorKind::NotADirectory);
    assert_eq!(files.stat(b"none").unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(files.stat(b"").unwrap().kind, ItemKind::Folder);
    assert_eq!(files.make_dir(b"new").unwrap_err().kind(), ErrorKind::ReadOnlyFilesystem);
}

#[test]
fn long_names_and_extended_headers() {
    let long = "n".repeat(180);
    let mut prefixed = Header::new(b"end", b'0', 1);
    prefixed.put(345, b"very/deep");
    let gnu = [long.as_bytes(), b"\0"].concat();
    let tar = Tar::default()
        .raw(Header::new(b"././@LongLink", b'L', gnu.len() as u64), &gnu)
        .file("cut", b"gnu")
        .raw(Header::new(b"././@LongLink", b'K', gnu.len() as u64), &gnu)
        .link(b'2', "far", "cut")
        .pax(&[("path", "pax/ünï".as_bytes()), ("mtime", b"100.5"), ("uname", b"other")])
        .file("cut", b"pax")
        .pax(&[("size", b"3")])
        .raw(Header::new(b"sized", b'0', 0), b"abc")
        .raw(prefixed, b"p")
        .end();
    let folder = Folder::new();
    let files = folder.opened("a.tar", &tar);
    assert_eq!(text(&*files, &long), "gnu");
    assert_eq!(files.read_link(b"far").unwrap(), long.as_bytes());
    assert_eq!(text(&*files, "far"), "gnu");
    let pax = files.stat("pax/ünï".as_bytes()).unwrap();
    assert_eq!(pax.modified, Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100)));
    assert_eq!(pax.owner, "other");
    assert_eq!(text(&*files, "sized"), "abc");
    assert_eq!(text(&*files, "very/deep/end"), "p");
}

#[test]
fn hard_links_read_as_their_file() {
    let tar =
        Tar::default().file("a", b"same").link(b'1', "b", "./a").link(b'1', "c", "missing").end();
    let folder = Folder::new();
    for ending in ["tar", "tar.gz"] {
        let files = folder.opened(&format!("h.{ending}"), &packed(ending, &tar));
        assert_eq!(files.stat(b"b").unwrap().kind, ItemKind::File);
        assert_eq!(files.stat(b"b").unwrap().size, 4);
        assert_eq!((text(&*files, "a"), text(&*files, "b")), ("same".into(), "same".into()));
        assert_eq!(content(&*files, "c").unwrap_err().kind(), ErrorKind::Unsupported);
    }
}

#[test]
fn sparse_files() {
    // Parts at 2 and 600 of a file of 700 bytes.
    let mut header = Header::new(b"holes", b'S', 5);
    for (i, n) in [2u64, 3, 600, 2].into_iter().enumerate() {
        header.put(386 + 12 * i, format!("{n:011o}\0").as_bytes());
    }
    header.put(483, format!("{:011o}\0", 700).as_bytes());
    let tar = Tar::default()
        .raw(header, b"abcde")
        .pax(&[
            ("GNU.sparse.major", b"1"),
            ("GNU.sparse.name", b"new-style"),
            ("GNU.sparse.realsize", b"9000"),
        ])
        .file("GNUSparseFile.0/new-style", b"map and data")
        .file("after", b"ok")
        .end();
    let folder = Folder::new();
    let files = folder.opened("s.tar", &tar);
    let mut want = vec![0; 700];
    want[2..5].copy_from_slice(b"abc");
    want[600..602].copy_from_slice(b"de");
    assert_eq!(files.stat(b"holes").unwrap().size, 700);
    assert_eq!(content(&*files, "holes").unwrap(), want);
    assert_eq!(files.stat(b"new-style").unwrap().size, 9000);
    let error = content(&*files, "new-style").unwrap_err();
    assert!(error.to_string().contains("sparse"), "{error}");
    assert_eq!(text(&*files, "after"), "ok");
}

#[test]
fn a_zip_entry_replaced_after_a_link_is_not_a_link() {
    let mut link = zipped("twice", b"elsewhere");
    link.attributes = 0o120_777 << 16;
    let folder = Folder::new();
    let files = folder.opened("r.zip", &zip_file(&[link, zipped("twice", b"file")], false));
    assert_eq!(files.stat(b"twice").unwrap().kind, ItemKind::File);
    assert_eq!(text(&*files, "twice"), "file");
}

#[test]
fn hostile_names() {
    let deep = "d/".repeat(5000) + "f";
    let tar = Tar::default()
        .file("./dot", b"1")
        .file("/abs/x", b"2")
        .file("../up", b"3")
        .file("a/../../up", b"4")
        .pax(&[("path", b"nul\0name")])
        .file("x", b"5")
        .pax(&[("path", deep.as_bytes())])
        .file("x", b"6")
        .folder("./")
        .end();
    let folder = Folder::new();
    let files = folder.opened("n.tar", &tar);
    assert_eq!(tree(&*files), ["abs/", "abs/x", "dot"]);
}

#[test]
fn later_entries_and_folders_win() {
    let tar = Tar::default()
        .file("twice", b"old")
        .file("twice", b"new!")
        .file("both", b"a file")
        .file("both/in", b"inside")
        .folder("kept/")
        .file("kept/in", b"x")
        .file("kept", b"never a file")
        .folder("empty/")
        .file("empty", b"replaced")
        .end();
    let folder = Folder::new();
    let files = folder.opened("d.tar", &tar);
    assert_eq!(tree(&*files), ["both/", "both/in", "empty", "kept/", "kept/in", "twice"]);
    assert_eq!(text(&*files, "twice"), "new!");
    assert_eq!(files.stat(b"twice").unwrap().size, 4);
    let made = files.stat(b"both").unwrap();
    assert_eq!((made.kind, made.mode, made.modified), (ItemKind::Folder, None, None));
}

#[test]
fn broken_tars() {
    let folder = Folder::new();
    let whole = Tar::default().file("a", b"first").file("b", &[7; 5000]).end();
    for ending in ["tar", "tar.gz"] {
        let name = format!("t.{ending}");
        // Cut off inside the second file: it is listed, and reading says why not.
        let cut = if ending == "tar" {
            whole[..3000].to_vec()
        } else {
            // Gzip cut to leave about as much.
            let gz = packed(ending, &Tar::default().file("a", b"first").file("b", &noise(5000)).0);
            gz[..gz.len() - 2000].to_vec()
        };
        let files = folder.opened(&name, &cut);
        assert_eq!(tree(&*files), ["a", "b"], "{ending}");
        assert_eq!(text(&*files, "a"), "first");
        assert_eq!(content(&*files, "b").unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
    assert!(folder.open("junk.tar", &noise(4000)).is_err());
    assert!(folder.open("junk.tar.gz", &noise(4000)).is_err());
    assert!(folder.open("junk.tar.xz", &noise(4000)).is_err());
    assert!(folder.open("junk.tar.zst", &noise(4000)).is_err());
    assert!(folder.open("junk.tar.bz2", &noise(4000)).is_err());
    assert!(folder.opened("none.tar", &Tar::default().end()).list(b"").unwrap().is_empty());

    // Sizes that are lies.
    let mut huge = Header::new(b"huge", b'0', 0);
    huge.put(124, &[0x80, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    let files = folder.opened("huge.tar", &Tar::default().raw(huge, b"tiny").end());
    assert_eq!(tree(&*files), ["huge"]);
    let long = Header::new(b"x", b'L', 1 << 32);
    assert!(folder.open("long.tar", &Tar::default().raw(long, b"").end()).is_err());
}

fn noise(length: usize) -> Vec<u8> {
    let mut seed = 0x1234_5678u32;
    (0..length)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect()
}

/// Whatever is in an archive that opens can be asked about without harm.
fn poke(files: &dyn Files) {
    let mut ahead = vec![Vec::new()];
    let mut seen = 0;
    while let Some(dir) = ahead.pop() {
        let Ok(items) = files.list(&dir) else { continue };
        for item in items {
            seen += 1;
            if seen > 50 {
                return;
            }
            let path = [dir.as_slice(), b"/", &item.name].concat();
            let _ = files.stat(&path);
            let _ = files.read_link(&path);
            match item.kind {
                ItemKind::Folder => ahead.push(path),
                _ => {
                    if let Ok(reader) = files.read(&path) {
                        let _ = io::copy(&mut reader.take(1 << 20), &mut io::sink());
                    }
                }
            }
        }
    }
}

#[test]
fn damage_anywhere_is_never_a_panic() {
    let folder = Folder::new();
    let tar = Tar::default()
        .folder("d/")
        .file("d/a", b"some content")
        .pax(&[("path", b"named")])
        .file("x", b"more")
        .link(b'2', "l", "d/a")
        .end();
    let mut deflated = zipped("d/a", b"some content some content");
    deflated.method = 8;
    deflated.stored = deflate(&deflated.data);
    let entries = [deflated, zipped("b", b"bee")];
    let samples = [
        ("m.tar", tar.clone()),
        ("m.tar.gz", packed("tar.gz", &tar)),
        ("m.tar.bz2", packed("tar.bz2", &tar)),
        ("m.tar.xz", packed("tar.xz", &tar)),
        ("m.tar.zst", packed("tar.zst", &tar)),
        ("m.zip", zip_file(&entries, false)),
        ("m64.zip", zip_file(&entries, true)),
    ];
    for (name, sample) in samples {
        let step = (sample.len() / 150).max(1);
        for at in (0..sample.len()).step_by(step) {
            let mut bent = sample.clone();
            bent[at] ^= 0xff;
            for case in [bent, sample[..at].to_vec()] {
                if let Ok(files) = folder.open(name, &case) {
                    poke(&*files);
                }
            }
        }
    }
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    out.write_all(data).unwrap();
    out.finish().unwrap()
}

#[test]
fn zip_methods_and_sizes() {
    let data = b"a line of text that says the same, the same, the same".repeat(20);
    let with =
        |name: &str, method: u16, stored: Vec<u8>| Zipped { method, stored, ..zipped(name, &data) };
    let entries = [
        with("stored", 0, data.clone()),
        with("deflated", 8, deflate(&data)),
        with("bzip2", 12, packed("tar.bz2", &data)),
        with("zstd", 93, packed("tar.zst", &data)),
        with("xz", 95, packed("tar.xz", &data)),
        with("odd", 98, data.clone()),
        with("sub/", 0, Vec::new()),
    ];
    let folder = Folder::new();
    for big in [false, true] {
        let mut zip = zip_file(&entries, big);
        // With a program in front, as in a self-extracting one.
        if big {
            zip = [noise(777), zip].concat();
        }
        let files = folder.opened("m.zip", &zip);
        for name in ["stored", "deflated", "bzip2", "zstd", "xz"] {
            assert_eq!(content(&*files, name).unwrap(), data, "{name} {big}");
            assert_eq!(files.stat(name.as_bytes()).unwrap().size, data.len() as u64);
        }
        let error = content(&*files, "odd").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    }
}

#[test]
fn zip_names_times_and_attributes() {
    let windows =
        |name: &[u8]| Zipped { name: name.to_vec(), host: 0, attributes: 0, ..zipped("", b"w") };
    let mut utf8 = windows("флаг".as_bytes());
    utf8.flags = 0x800;
    let mut beside = windows(b"old");
    beside.extra =
        [&[0x75, 0x70, 10, 0, 1][..], &crc(b"old").to_le_bytes(), b"caf\xc3\xa9"].concat();
    let mut link = zipped("link", b"dir/x");
    link.attributes = 0o120_777 << 16;
    let mut script = zipped("run", b"#!");
    script.attributes = 0o100_755 << 16;
    let mut secret = zipped("secret", b"hidden");
    secret.flags = 1;
    let mut unix_backslash = zipped("", b"u");
    unix_backslash.name = b"a\\b".to_vec();
    let entries = [
        windows(b"dir\\x"),
        windows(b"caf\x82"),
        utf8,
        beside,
        link,
        script,
        secret,
        unix_backslash,
        zipped("../out", b""),
        zipped("/in", b""),
    ];
    let folder = Folder::new();
    let files = folder.opened("n.zip", &zip_file(&entries, false));
    let mut want =
        vec!["a\\b", "caf\u{e9}", "café", "dir/", "dir/x", "in", "link", "run", "secret", "флаг"];
    want.sort_unstable();
    want.dedup();
    assert_eq!(tree(&*files), want);
    assert_eq!(files.read_link(b"link").unwrap(), b"dir/x");
    assert_eq!(text(&*files, "link"), "w");
    let run = files.stat(b"run").unwrap();
    assert_eq!(run.mode, Some(0o755));
    // 2020-03-04 05:06:08 as kept by DOS.
    assert_eq!(run.modified, Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_583_298_368)));
    assert_eq!(files.stat(b"secret").unwrap().size, 6);
    let error = content(&*files, "secret").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("needs a password"), "{error}");
}

#[test]
fn zip_lies_are_errors() {
    let folder = Folder::new();
    let mut short = zipped("short", b"12345678");
    short.stored = b"123".to_vec();
    let mut wrong = zipped("wrong", b"12345678");
    wrong.stored = b"1234567X".to_vec();
    // A bomb: far more comes out than was declared.
    let mut bomb = zipped("bomb", b"tiny");
    bomb.method = 8;
    bomb.stored = deflate(&vec![0; 10 << 20]);
    let files = folder.opened("l.zip", &zip_file(&[short, wrong, bomb], false));
    for name in ["short", "wrong"] {
        assert_eq!(content(&*files, name).unwrap_err().kind(), ErrorKind::InvalidData, "{name}");
    }
    let mut out = Vec::new();
    let result = files.read(b"bomb").unwrap().read_to_end(&mut out);
    assert!(result.is_err() && out.len() == 4);

    // A count far beyond what is there.
    let mut zip = zip_file(&[zipped("a", b"a")], false);
    let end = zip.len() - 22;
    zip[end + 10] = 0xf0;
    assert_eq!(tree(&*folder.opened("c.zip", &zip)), ["a"]);
    // A table of contents that is not all there, with nothing readable in it.
    let end = zip.len() - 22;
    zip[end + 12] = 0xff;
    zip[end + 13] = 0xff;
    assert!(folder.open("t.zip", &zip).is_err());
    assert!(folder.open("j.zip", &noise(5000)).is_err());
    assert!(folder.open("e.zip", b"").is_err());
    assert!(folder.opened("z.zip", &zip_file(&[], false)).list(b"").unwrap().is_empty());
}

/// Runs a tool in `dir`, or says that it is not here.
#[cfg(unix)]
fn tool(dir: &Path, program: &str, args: &[&str]) -> bool {
    match Command::new(program).args(args).current_dir(dir).output() {
        Ok(out) => {
            assert!(out.status.success(), "{program} {args:?}: {out:?}");
            true
        }
        Err(_) => false,
    }
}

#[cfg(unix)]
#[test]
fn archives_made_by_real_tools() {
    use std::os::unix::fs::symlink;
    let folder = Folder::new();
    let src = folder.path("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub/file.txt"), "content\n".repeat(1000)).unwrap();
    fs::write(src.join("naïve-é"), "n").unwrap();
    let long = "l".repeat(150);
    fs::write(src.join(&long), "long").unwrap();
    symlink("sub/file.txt", src.join("link")).unwrap();
    fs::hard_link(src.join("naïve-é"), src.join("sub/hard")).unwrap();
    let sparse = File::create(src.join("sparse")).unwrap();
    sparse.set_len(1 << 20).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&sparse, b"tail", (1 << 20) - 4).unwrap();

    let version = Command::new("tar").arg("--version").output();
    let gnu = version.is_ok_and(|v| v.stdout.starts_with(b"tar (GNU"));
    let check = |archive: &str| {
        let files = Archives::default().open(&folder.path(archive)).unwrap();
        assert_eq!(text(&*files, "sub/file.txt"), "content\n".repeat(1000), "{archive}");
        assert_eq!(text(&*files, "link"), "content\n".repeat(1000), "{archive}");
        assert_eq!(text(&*files, "naïve-é"), "n", "{archive}");
        assert_eq!(text(&*files, "sub/hard"), "n", "{archive}");
        assert_eq!(text(&*files, &long), "long", "{archive}");
        // Other programs write them in a form that is not read, but says so.
        let Ok(whole) = content(&*files, "sparse") else {
            return assert!(!gnu, "{archive}");
        };
        assert!(whole.len() == 1 << 20 && whole.ends_with(b"tail") && whole[0] == 0, "{archive}");
    };
    if tool(&src, "zip", &["-qry", "../a.zip", "."]) {
        check("a.zip");
        tool(&src, "zip", &["-qr", "-P", "word", "../locked.zip", "sub"]);
        let files = Archives::default().open(&folder.path("locked.zip")).unwrap();
        assert_eq!(files.stat(b"sub/file.txt").unwrap().size, 8000);
        let error = content(&*files, "sub/file.txt").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    }
    for (flag, name) in
        [("-cf", "t.tar"), ("-czf", "t.tar.gz"), ("-cjf", "t.tar.bz2"), ("-cJf", "t.tar.xz")]
    {
        let archive = format!("../{name}");
        let all = ["--sparse", flag, &archive, "."];
        if tool(&src, "tar", if gnu { &all } else { &all[1..] }) {
            check(name);
        }
    }
    if tool(&src, "tar", &["--format=posix", "-cf", "../p.tar", "."]) {
        check("p.tar");
    }
    let script = "import shutil\n\
                  for kind in ('zip', 'tar', 'gztar', 'bztar', 'xztar'):\n\
                  \x20   shutil.make_archive('../py', kind, '.')\n";
    if tool(&src, "python3", &["-I", "-c", script]) {
        for name in ["py.zip", "py.tar", "py.tar.gz", "py.tar.bz2", "py.tar.xz"] {
            let files = Archives::default().open(&folder.path(name)).unwrap();
            assert_eq!(text(&*files, "sub/file.txt"), "content\n".repeat(1000), "{name}");
            assert_eq!(text(&*files, &long), "long", "{name}");
        }
    }
}

fn same(a: &Arc<dyn Files>, b: &Arc<dyn Files>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

#[test]
fn read_once_until_it_changes() {
    let folder = Folder::new();
    let path = folder.write("c.tar", &Tar::default().file("a", b"1").end());
    let archives = Archives::default();
    let first = archives.open(&path).unwrap();
    assert!(same(&first, &archives.open(&path).unwrap()));
    fs::write(&path, Tar::default().file("a", b"1").file("b", &[0; 9000]).end()).unwrap();
    let second = archives.open(&path).unwrap();
    assert!(!same(&first, &second));
    assert_eq!(tree(&*second), ["a", "b"]);
    // Only the last few stay.
    for i in 0..KEPT {
        let other = folder.write(&format!("{i}.tar"), &Tar::default().end());
        archives.open(&other).unwrap();
    }
    assert!(!same(&second, &archives.open(&path).unwrap()));
    assert!(archives.open(&folder.path("missing.tar")).is_err());
}

#[test]
fn threads_share_one_reading_and_read_at_once() {
    let folder = Folder::new();
    let mut tar = Tar::default();
    for i in 0..300 {
        tar = tar.file(&format!("f{i}"), format!("content of {i}").as_bytes());
    }
    let path = folder.write("s.tar.gz", &packed("tar.gz", &tar.end()));
    let archives = Archives::default();
    let opened: Vec<Arc<dyn Files>> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..8).map(|_| s.spawn(|| archives.open(&path).unwrap())).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(opened.iter().all(|a| same(a, &opened[0])));
    std::thread::scope(|s| {
        for (t, files) in opened.iter().enumerate() {
            s.spawn(move || {
                for n in 0..100 {
                    let i = (n * (t + 1) * 7) % 300;
                    assert_eq!(text(&**files, &format!("f{i}")), format!("content of {i}"));
                }
            });
        }
    });
}

/// 2,000 files of 4 KiB in a gzipped tar, read through `order`.
fn copy_out(order: impl Fn(Vec<usize>) -> Vec<usize>) -> Duration {
    let folder = Folder::new();
    let mut tar = Tar::default();
    let noise = noise(4096);
    let body = |i: usize| -> Vec<u8> {
        // Different enough that the archive stays a fair size.
        let own = noise.iter().map(|&b| b ^ i as u8);
        i.to_string().into_bytes().into_iter().chain(own).collect()
    };
    for i in 0..2000 {
        tar = tar.file(&format!("d{}/f{i}", i / 100), &body(i));
    }
    let files = folder.opened("p.tar.gz", &packed("tar.gz", &tar.end()));
    let start = Instant::now();
    for i in order((0..2000).collect()) {
        assert_eq!(content(&*files, &format!("d{}/f{i}", i / 100)).unwrap(), body(i));
    }
    start.elapsed()
}

#[test]
fn copying_in_order_is_one_pass() {
    let took = copy_out(|order| order);
    println!("2000 files in order: {took:?}");
    // 2000 passes over 9 MB would take far longer than this.
    assert!(took < Duration::from_secs(30), "{took:?}");
}

#[test]
fn copying_out_of_order_unpacks_once() {
    let took = copy_out(|order| order.into_iter().rev().collect());
    println!("2000 files backwards: {took:?}");
    assert!(took < Duration::from_secs(30), "{took:?}");
}

#[test]
fn a_reader_dropped_half_way_leaves_the_rest_readable() {
    let folder = Folder::new();
    let tar = Tar::default().file("a", &noise(200_000)).file("b", b"bee").end();
    let files = folder.opened("h.tar.gz", &packed("tar.gz", &tar));
    let mut start = [0; 10];
    files.read(b"a").unwrap().read_exact(&mut start).unwrap();
    assert_eq!(text(&*files, "b"), "bee");
    assert_eq!(content(&*files, "a").unwrap(), noise(200_000));
}
