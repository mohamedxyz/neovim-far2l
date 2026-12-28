//! What archives, other machines and the local disk have in common.

use anyhow::{Context, Result, bail};
use nfar_core::{FileEntry, FileKind};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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

/// What a file looked like when it was read, to tell whether it has changed since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn of(item: &Item) -> Self {
        Stamp { size: item.size, modified: item.modified }
    }
}

/// Saving would give the file another owner or group, which needs the user's
/// consent. Nothing has been changed.
#[derive(Debug)]
pub struct NewOwner {
    /// Those it has now.
    pub owner: String,
    pub group: String,
}

impl fmt::Display for NewOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let NewOwner { owner, group } = self;
        write!(
            f,
            "it belongs to user {owner} and group {group}, which saving cannot keep; \
             it has been left as it was"
        )
    }
}

impl std::error::Error for NewOwner {}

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

    /// Fails if the user may not write to the file at `path`, without changing it.
    fn may_write(&self, _path: &[u8]) -> io::Result<()> {
        Err(read_only())
    }

    /// Give `path` the owner, group and permissions of `like`, where allowed.
    fn set_owner(&self, _path: &[u8], _like: &Item) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn read_only() -> io::Error {
    io::Error::new(io::ErrorKind::ReadOnlyFilesystem, "archives can only be read")
}

/// The local disk, so that jobs need not care which side is where.
pub struct Disk;

/// A disk path from the bytes `as_encoded_bytes` gave.
#[cfg(unix)]
pub fn os_string(bytes: &[u8]) -> io::Result<OsString> {
    use std::os::unix::ffi::OsStringExt;
    Ok(OsString::from_vec(bytes.to_vec()))
}

/// Windows names are UTF-16 that may hold lone surrogates, which the encoded
/// bytes keep. Decoded by hand, since std only takes them back unchecked.
#[cfg(windows)]
pub fn os_string(bytes: &[u8]) -> io::Result<OsString> {
    use std::os::windows::ffi::OsStringExt;
    let wide = wide_of(bytes).ok_or_else(|| io::Error::from(ErrorKind::InvalidFilename))?;
    Ok(OsString::from_wide(&wide))
}

#[cfg(any(windows, test))]
fn wide_of(mut bytes: &[u8]) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(bytes.len());
    while let Some(&lead) = bytes.first() {
        let (len, bits, least) = match lead {
            0x00..=0x7f => (1, lead, 0),
            0xc0..=0xdf => (2, lead & 0x1f, 0x80),
            0xe0..=0xef => (3, lead & 0x0f, 0x800),
            0xf0..=0xf7 => (4, lead & 0x07, 0x10000),
            _ => return None,
        };
        let mut point = u32::from(bits);
        for &b in bytes.get(1..len)? {
            if b & 0xc0 != 0x80 {
                return None;
            }
            point = point << 6 | u32::from(b & 0x3f);
        }
        if point < least || point > 0x10_ffff {
            return None;
        }
        if point < 0x10000 {
            out.push(point as u16);
        } else {
            let high = point - 0x10000;
            out.extend([0xd800 | (high >> 10) as u16, 0xdc00 | (high & 0x3ff) as u16]);
        }
        bytes = &bytes[len..];
    }
    Some(out)
}

fn disk_path(bytes: &[u8]) -> io::Result<PathBuf> {
    os_string(bytes).map(PathBuf::from)
}

fn item(path: &Path, name: Vec<u8>, meta: &Metadata) -> Item {
    let ty = meta.file_type();
    let kind = if ty.is_symlink() {
        ItemKind::Link { to_folder: fs::metadata(path).is_ok_and(|m| m.is_dir()) }
    } else if ty.is_dir() {
        ItemKind::Folder
    } else if ty.is_file() {
        ItemKind::File
    } else {
        ItemKind::Other
    };
    #[cfg(unix)]
    let (mode, owner, group) = {
        use std::os::unix::fs::MetadataExt;
        (Some(meta.mode() & 0o7777), meta.uid().to_string(), meta.gid().to_string())
    };
    #[cfg(not(unix))]
    let (mode, owner, group) = (None, String::new(), String::new());
    Item { name, kind, size: meta.len(), modified: meta.modified().ok(), mode, owner, group }
}

impl Files for Disk {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(disk_path(dir)?)? {
            let entry = entry?;
            match entry.metadata() {
                Ok(meta) => {
                    let name = entry.file_name().into_encoded_bytes();
                    out.push(item(&entry.path(), name, &meta));
                }
                // Gone since the folder was read.
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        let path = disk_path(path)?;
        let meta = fs::symlink_metadata(&path)?;
        let name = path.file_name().unwrap_or_default().as_encoded_bytes().to_vec();
        Ok(item(&path, name, &meta))
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        let mut options = File::options();
        options.read(true);
        // A pipe in the file's place must not make us wait for a writer.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.open(disk_path(path)?)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        Ok(Box::new(file))
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        Ok(fs::read_link(disk_path(path)?)?.into_os_string().into_encoded_bytes())
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        let path = disk_path(path)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Private until it is whole and has its own permissions.
            options.mode(if new.mode.is_some() { 0o600 } else { 0o666 });
        }
        let mut file = options.open(&path)?;
        // Removes what was written unless all of it was, even on a panic.
        let mut partial = Partial(Some(&path));
        io::copy(content, &mut file)?;
        // Best effort: some filesystems have no permissions or times to set.
        if let Some(mode) = new.mode {
            set_mode(&path, mode);
        }
        if let Some(time) = new.modified {
            let _ = file.set_modified(time);
        }
        partial.0 = None;
        Ok(())
    }

    fn make_dir(&self, path: &[u8]) -> io::Result<()> {
        fs::create_dir(disk_path(path)?)
    }

    #[cfg(unix)]
    fn make_link(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        std::os::unix::fs::symlink(disk_path(target)?, disk_path(path)?)
    }

    #[cfg(windows)]
    fn make_link(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let path = disk_path(path)?;
        // Links made elsewhere use `/`, which Windows cannot follow.
        let target: PathBuf = disk_path(target)?.components().collect();
        let leads_to_folder = path.parent().is_some_and(|p| p.join(&target).is_dir());
        if leads_to_folder { symlink_dir(target, path) } else { symlink_file(target, path) }
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        let path = disk_path(path)?;
        if is_dir {
            return fs::remove_dir(path);
        }
        match fs::remove_file(&path) {
            // A Windows link to a folder goes the way folders do.
            Err(_) if cfg!(windows) && fs::symlink_metadata(&path)?.is_symlink() => {
                fs::remove_dir(path)
            }
            other => other,
        }
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        let (from, to) = (disk_path(from)?, disk_path(to)?);
        if replace { fs::rename(from, to) } else { rename_new(&from, &to) }
    }

    fn may_write(&self, path: &[u8]) -> io::Result<()> {
        OpenOptions::new().write(true).open(disk_path(path)?).map(drop)
    }
}

struct Partial<'a>(Option<&'a Path>);

impl Drop for Partial<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Unix permission bits; elsewhere there are none to set.
pub fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// Rename that fails with `AlreadyExists` instead of replacing `to`.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (old, new) = (c(from)?, c(to)?);
    #[cfg(target_os = "macos")]
    // SAFETY: two NUL-terminated paths that outlive the call.
    let done = unsafe { libc::renamex_np(old.as_ptr(), new.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(not(target_os = "macos"))]
    // SAFETY: two NUL-terminated paths that outlive the call; 1 is RENAME_NOREPLACE.
    let done = unsafe {
        let here = libc::AT_FDCWD;
        libc::syscall(libc::SYS_renameat2, here, old.as_ptr(), here, new.as_ptr(), 1u32)
    };
    if done == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    let unsupported = [libc::ENOSYS, libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP];
    match error.raw_os_error() {
        Some(code) if unsupported.contains(&code) => rename_checked(from, to),
        _ => Err(error),
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android", target_os = "macos"))))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    rename_checked(from, to)
}

#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: two NUL-terminated paths. Without flags this is only ever a
    // rename, and never replaces.
    match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// For filesystems without an exclusive rename. A second name for a file
/// cannot replace anything; a folder can only be looked for first.
#[cfg(unix)]
fn rename_checked(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => return fs::remove_file(from),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    match fs::symlink_metadata(to) {
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => fs::rename(from, to),
        Err(e) => Err(e),
    }
}

/// Whether a name from a listing is one name, and not a way somewhere else.
pub fn is_plain_name(name: &[u8]) -> bool {
    !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/') && !name.contains(&0)
}

/// `name` below `dir`. The disk has its own separators; everyone else uses `/`.
pub fn join(disk: bool, dir: &[u8], name: &[u8]) -> Vec<u8> {
    let separator = if disk { std::path::MAIN_SEPARATOR as u8 } else { b'/' };
    let mut out = dir.to_vec();
    if !out.is_empty() && !out.ends_with(b"/") && !out.ends_with(&[separator]) {
        out.push(separator);
    }
    out.extend_from_slice(name);
    out
}

/// Everything before the last name; empty for a name on its own.
pub fn parent(disk: bool, path: &[u8]) -> &[u8] {
    let is_separator = |b: &u8| *b == b'/' || disk && *b == std::path::MAIN_SEPARATOR as u8;
    match path.iter().rposition(is_separator) {
        // The root keeps its separator.
        Some(0) => &path[..1],
        Some(at) => &path[..at],
        None => &[],
    }
}

/// A name for the application, which may not be able to hold every byte.
fn shown_name(bytes: &[u8]) -> OsString {
    os_string(bytes).unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned().into())
}

fn entry(name: OsString, kind: FileKind, item: Option<Item>) -> FileEntry {
    let mut e = FileEntry {
        hidden: kind != FileKind::Parent && name.as_encoded_bytes().starts_with(b"."),
        name,
        kind,
        is_dir: matches!(kind, FileKind::Dir | FileKind::Parent),
        size: 0,
        modified: None,
        mode: 0,
        owner: String::new(),
        group: String::new(),
        link_target: None,
    };
    if let Some(item) = item {
        e.size = item.size;
        e.modified = item.modified;
        e.mode = item.mode.unwrap_or(0) & 0o7777;
        e.owner = item.owner;
        e.group = item.group;
    }
    e
}

/// List `dir` with `..` first: from anywhere here there is somewhere to go back
/// to. Unsorted.
pub fn read_dir(files: &dyn Files, dir: &[u8], hidden: bool) -> Result<Vec<FileEntry>> {
    let items = files.list(dir).context("cannot read the folder")?;
    let mut out = Vec::with_capacity(items.len() + 1);
    out.push(entry("..".into(), FileKind::Parent, None));
    for item in items {
        if !is_plain_name(&item.name) || !hidden && item.name.starts_with(b".") {
            continue;
        }
        let kind = match item.kind {
            ItemKind::Folder => FileKind::Dir,
            ItemKind::File => FileKind::File,
            ItemKind::Link { .. } => FileKind::Symlink,
            ItemKind::Other => FileKind::Other,
        };
        let name = shown_name(&item.name);
        let link = item.kind;
        let path = join(false, dir, &item.name);
        let mut e = entry(name, kind, Some(item));
        if let ItemKind::Link { to_folder } = link {
            e.is_dir = to_folder;
            e.link_target = files.read_link(&path).ok().map(|t| shown_name(&t).into());
        }
        out.push(e);
    }
    Ok(out)
}

/// The start of a temporary file's name and its ending, from a name that may
/// hold anything.
fn temp_parts(name: &str) -> (String, String) {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '_' })
        .collect();
    let (stem, ending) = match safe.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() && !ending.is_empty() && ending.len() <= 16 => {
            (stem, format!(".{ending}"))
        }
        _ => (safe.as_str(), String::new()),
    };
    // Short enough for any filesystem, even in three-byte characters.
    let stem: String = stem.chars().take(40).collect();
    (format!("{stem}-"), ending)
}

/// `path` is only for the name. The stamp is taken before the content is read, so
/// that a change meanwhile shows.
pub fn fetch(files: &dyn Files, inner: &[u8], path: &Path) -> Result<(TempPath, Option<Stamp>)> {
    let context = || format!("cannot read {}", path.display());
    let (inner, found) = behind_links(files, inner).with_context(context)?;
    let stamp = found.as_ref().map(Stamp::of);
    if found.is_some_and(|f| matches!(f.kind, ItemKind::Folder | ItemKind::Other)) {
        bail!("{} is not a file", path.display());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (prefix, suffix) = temp_parts(&name);
    let mut copy = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(&suffix)
        .tempfile()
        .context("cannot make a temporary file")?;
    let mut content = files.read(&inner).with_context(context)?;
    io::copy(&mut content, &mut copy).with_context(context)?;
    Ok((copy.into_temp_path(), stamp))
}

/// Whether `path` is still as it was `seen`.
fn unchanged(files: &dyn Files, path: &[u8], seen: Stamp) -> io::Result<bool> {
    match files.stat(path) {
        Ok(item) => Ok(Stamp::of(&item) == seen),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// A drive or a share. Paths in archives and on other machines never look so.
fn is_windows_disk(path: &[u8]) -> bool {
    cfg!(windows) && (path.get(1) == Some(&b':') || path.starts_with(br"\\"))
}

/// Take `..` out of a path in an archive, which has no links above to mind.
fn tidy(path: Vec<u8>) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|&b| b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join(&b'/')
}

/// Where writing to `path` should go: what a link leads to, not the link.
fn behind_links(files: &dyn Files, path: &[u8]) -> io::Result<(Vec<u8>, Option<Item>)> {
    let disk = is_windows_disk(path);
    let mut path = path.to_vec();
    for _ in 0..40 {
        match files.stat(&path) {
            Ok(item) if matches!(item.kind, ItemKind::Link { .. }) => {
                let target = files.read_link(&path)?;
                path = if target.starts_with(b"/") || is_windows_disk(&target) {
                    target
                } else {
                    let relative = !path.starts_with(b"/") && !disk;
                    let joined = join(disk, parent(disk, &path), &target);
                    if relative { tidy(joined) } else { joined }
                };
            }
            Ok(item) => return Ok((path, Some(item))),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok((path, None)),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many links in a row"))
}

/// A new temporary name beside `target`.
pub fn temp_beside(disk: bool, target: &[u8]) -> Vec<u8> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!(".nfar-{}-{n}.tmp", std::process::id());
    join(disk, parent(disk, target), name.as_bytes())
}

/// Replace `inner` with the content of `local`. With `seen`, only if the file is
/// still as it was then; false says that it is not, and nothing has been written.
///
/// A file the user may not write is refused, and one whose owner or group would
/// change fails with `NewOwner`, unless the user has agreed to that. The new content takes the file's name, so other
/// hard links to it keep the old content: SFTP 3 does not tell how many links a
/// file has, and writing into it instead could leave half a file.
pub fn store(
    files: &dyn Files,
    local: &Path,
    inner: &[u8],
    seen: Option<Stamp>,
    new_owner: bool,
) -> Result<bool> {
    let (target, old) = behind_links(files, inner).context("cannot save")?;
    let kind = old.as_ref().map(|o| o.kind);
    if matches!(kind, Some(ItemKind::Folder | ItemKind::Other)) {
        bail!("cannot save over something that is not a file");
    }
    if seen.is_some_and(|seen| old.as_ref().map(Stamp::of) != Some(seen)) {
        return Ok(false);
    }
    if old.is_some() {
        files.may_write(&target).context("cannot save over this file")?;
    }
    let new = NewFile { mode: old.as_ref().and_then(|o| o.mode), modified: None };
    let temp = loop {
        let temp = temp_beside(is_windows_disk(&target), &target);
        let mut content = File::open(local).context("cannot read the edited copy")?;
        match files.write(&temp, &mut content, new) {
            Ok(()) => break temp,
            // Someone else's file: leave it and try another name.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                let _ = files.remove(&temp, false);
                return Err(e).context("cannot save");
            }
        }
    };
    let replaced = replace(files, &temp, &target, old.as_ref(), seen, new_owner);
    if !matches!(replaced, Ok(true)) {
        let _ = files.remove(&temp, false);
    }
    replaced
}

/// Put the uploaded `temp` in the place of `target`, which was `old`.
fn replace(
    files: &dyn Files,
    temp: &[u8],
    target: &[u8],
    old: Option<&Item>,
    seen: Option<Stamp>,
    new_owner: bool,
) -> Result<bool> {
    if let Some(old) = old {
        match keep_owner(files, temp, old) {
            Err(e) if new_owner && e.is::<NewOwner>() => {}
            kept => kept?,
        }
    }
    // The upload can take long, so look once more before replacing.
    if let Some(seen) = seen
        && !unchanged(files, target, seen).context("cannot save")?
    {
        return Ok(false);
    }
    files.rename(temp, target, true).context("cannot save")?;
    Ok(true)
}

fn keep_owner(files: &dyn Files, temp: &[u8], old: &Item) -> Result<()> {
    let kept = || -> io::Result<bool> {
        let new = files.stat(temp)?;
        Ok((&new.owner, &new.group) == (&old.owner, &old.group))
    };
    if kept().context("cannot save")? {
        return Ok(());
    }
    // Whether refused or ignored, what counts is how the file looks afterwards.
    let set = files.set_owner(temp, old);
    if kept().context("cannot save")? {
        return set.context("cannot save");
    }
    let (owner, group) = (old.owner.clone(), old.group.clone());
    Err(NewOwner { owner, group }).context("cannot save")
}

#[cfg(test)]
mod tests;
