//! The Windows side of `sys`.
//!
//! Every path handed to the system is in verbatim (`\\?\`) form, built here
//! without the usual Win32 clean-up: that would drop trailing dots and spaces
//! and so act on a different file, and it limits paths to 260 characters.

use super::{CopyError, Kind};
use nfar_core::FileEntry;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, symlink_dir, symlink_file};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_PRIVILEGE_NOT_HELD, ERROR_REQUEST_ABORTED,
    HANDLE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, COPY_FILE_COPY_SYMLINK, COPY_FILE_FAIL_IF_EXISTS, CopyFileExW,
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES, FileAttributeTagInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetLogicalDrives,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW, PROGRESS_CANCEL,
    PROGRESS_CONTINUE, SetFileAttributesW,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The execute bits are only ever set by extension here.
pub fn is_program(_: &OsStr, _: &[u8]) -> bool {
    true
}

pub fn detach(_: &mut Command) {}

pub fn open_with_system(path: &Path) -> io::Result<()> {
    // The shell does not take verbatim paths, so this is the path as shown.
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let (file, dir) = (wide(path.as_os_str()), path.parent().map(|d| wide(d.as_os_str())));
    let dir = dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    // SAFETY: NUL-terminated strings that live across the calls. Some handlers
    // need COM, which is set up and torn down on this very thread.
    let code = unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let null = std::ptr::null();
        let code =
            ShellExecuteW(std::ptr::null_mut(), null, file.as_ptr(), null, dir, SW_SHOWNORMAL);
        if com >= 0 {
            CoUninitialize();
        }
        code as isize
    };
    match code {
        33.. => Ok(()),
        31 => Err(io::Error::new(ErrorKind::NotFound, "no application is set for this file type")),
        _ => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

/// Names ignore case, so two different sources can name one target.
pub const CASE_COLLISION_GUARD: bool = true;
/// A watched directory holds a handle that stops its parents being renamed.
pub const WATCHES_PIN_DIRECTORIES: bool = true;
pub const SPECIAL_REFUSAL: &str = "junctions and other reparse points are not copied";

#[derive(Default)]
pub struct Owners {}

impl Owners {
    /// Owners are left empty: looking them up is slow.
    pub fn fill(&mut self, e: &mut FileEntry, m: &Metadata) {
        let program = Path::new(&e.name).extension().is_some_and(|x| {
            ["exe", "com", "bat", "cmd", "ps1"].iter().any(|p| x.eq_ignore_ascii_case(p))
        });
        if program && !m.is_dir() {
            e.mode = 0o111;
        }
    }
}

pub fn hidden(name: &OsStr, meta: Option<&Metadata>) -> bool {
    let flags = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
    name.as_encoded_bytes().starts_with(b".")
        || meta.is_some_and(|m| m.file_attributes() & flags != 0)
}

pub fn has_parent(dir: &Path) -> io::Result<bool> {
    Ok(dir.parent().is_some())
}

/// Drive letters from the system's bit mask, so no medium or server is touched.
pub fn drives() -> Vec<PathBuf> {
    // SAFETY: takes no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", char::from(b'A' + i))))
        .collect()
}

/// The verbatim absolute form. Names are taken literally; `..` is resolved as
/// Windows does, by text.
pub fn absolute(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    let prefix = match path.components().next() {
        Some(Component::Prefix(p)) => Some(p),
        _ => None,
    };
    let full = match prefix {
        // `C:name` is relative to the current directory of that drive.
        Some(p) if matches!(p.kind(), Prefix::Disk(_)) && !path.has_root() => {
            let Ok(mut base) = std::path::absolute(p.as_os_str()) else {
                return path.to_path_buf();
            };
            base.extend(path.components().skip(1));
            base
        }
        Some(_) => path.to_path_buf(),
        None => match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => return path.to_path_buf(),
        },
    };
    let mut parts = full.components();
    let mut out = OsString::from(r"\\?\");
    match parts.next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => out.push(format!("{}:", char::from(d))),
            Prefix::UNC(host, share) | Prefix::VerbatimUNC(host, share) => {
                out.push(r"UNC\");
                out.push(host);
                out.push(r"\");
                out.push(share);
            }
            _ => return full,
        },
        _ => return full,
    }
    let mut names = Vec::new();
    for part in parts {
        match part {
            Component::Normal(name) => names.push(name),
            Component::ParentDir => {
                names.pop();
            }
            _ => {}
        }
    }
    if names.is_empty() {
        out.push(r"\");
    }
    for name in names {
        out.push(r"\");
        out.push(name);
    }
    out.into()
}

/// Without the verbatim prefix, as a person would write it.
pub fn external(path: &Path) -> PathBuf {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let starts =
        |p: &str| wide.len() >= p.len() && p.encode_utf16().zip(&wide).all(|(a, &b)| a == b);
    if starts(r"\\?\UNC\") {
        let mut out: Vec<u16> = r"\\".encode_utf16().collect();
        out.extend_from_slice(&wide[8..]);
        OsString::from_wide(&out).into()
    } else if starts(r"\\?\") && wide.get(5) == Some(&u16::from(b':')) {
        OsString::from_wide(&wide[4..]).into()
    } else {
        path.to_path_buf()
    }
}

pub fn clean_message(message: String) -> String {
    // Some messages quote paths with their backslashes doubled.
    message
        .replace(r"\\\\?\\UNC\\", r"\\\\")
        .replace(r"\\\\?\\", "")
        .replace(r"\\?\UNC\", r"\\")
        .replace(r"\\?\", "")
}

pub fn source_path(path: PathBuf) -> PathBuf {
    absolute(&path)
}

/// Drive and share roots, drive-relative and device paths, stream names, the
/// empty path and anything ending in `.` or `..`.
pub fn is_protected(path: &Path) -> bool {
    let mut bytes = path.as_os_str().as_encoded_bytes();
    while let Some(rest) = bytes.strip_suffix(b"\\").or_else(|| bytes.strip_suffix(b"/")) {
        bytes = rest;
    }
    let last = bytes.rsplit(|&b| b == b'\\' || b == b'/').next();
    if bytes.is_empty() || matches!(last, Some(b"." | b"..")) {
        return true;
    }
    let mut parts = path.components().peekable();
    if let Some(Component::Prefix(p)) = parts.peek() {
        let usable = matches!(
            p.kind(),
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..)
        );
        parts.next();
        if !usable || !matches!(parts.peek(), Some(Component::RootDir)) {
            return true;
        }
    }
    let mut named = false;
    for part in parts {
        if let Component::Normal(name) = part {
            if name.as_encoded_bytes().contains(&b':') {
                return true;
            }
            named = true;
        }
    }
    if !named {
        return true;
    }
    let real = absolute(path);
    fs::symlink_metadata(&real).is_ok_and(|m| m.is_dir())
        && real
            .canonicalize()
            .is_ok_and(|p| !p.components().any(|c| matches!(c, Component::Normal(_))))
}

/// A leaf name that stays in its directory and that every program can open.
pub fn valid_name(name: &[u8]) -> bool {
    let forbidden = |&b: &u8| b < 32 || br#"\/:<>"|?*"#.contains(&b);
    if name.is_empty() || matches!(name.last(), Some(b'.' | b' ')) || name.iter().any(forbidden) {
        return false;
    }
    // Device names stay reserved with any extension.
    let stem = name.split(|&b| b == b'.').next().unwrap_or_default().trim_ascii_end();
    let is = |d: &str| stem.eq_ignore_ascii_case(d.as_bytes());
    let numbered = stem.len() > 3
        && (stem[..3].eq_ignore_ascii_case(b"COM") || stem[..3].eq_ignore_ascii_case(b"LPT"))
        && matches!(&stem[3..], [b'1'..=b'9'] | b"\xc2\xb9" | b"\xc2\xb2" | b"\xc2\xb3");
    !(numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].into_iter().any(is))
}

/// Why the path the user typed cannot be a new destination.
pub fn check_destination(path: &Path, source_is_file: bool) -> Result<(), &'static str> {
    let full = absolute(path);
    let mut so_far = PathBuf::new();
    for part in full.components() {
        so_far.push(part);
        if let Component::Normal(name) = part {
            let name = name.as_encoded_bytes();
            // A colon would write into a hidden stream of another file.
            if name.contains(&b':') || (!valid_name(name) && fs::symlink_metadata(&so_far).is_err())
            {
                return Err("not a valid Windows name");
            }
        }
    }
    let slashed = path.as_os_str().as_encoded_bytes().ends_with(b"\\")
        || path.as_os_str().as_encoded_bytes().ends_with(b"/");
    if source_is_file && slashed && !full.is_dir() {
        return Err("the destination folder does not exist");
    }
    Ok(())
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut out: Vec<u16> = path.as_os_str().encode_wide().collect();
    if out.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }
    out.push(0);
    Ok(out)
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// A handle good for questions only; a link is opened itself unless `follow`.
fn open(path: &Path, access: u32, follow: bool) -> io::Result<File> {
    let link = if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
    OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | link)
        .open(path)
}

const TAG_SYMLINK: u32 = 0xA000_000C;

/// Reparse points that are ordinary files and directories to everyone else.
fn is_plain_data(tag: u32) -> bool {
    // Cloud placeholders come in sixteen variants.
    tag & 0xFFFF_0FFF == 0x9000_001A
        || matches!(
            tag,
            // Dedup, WOF compression, HSM, SIS, placeholders, containers, ProjFS.
            0x8000_0013
                | 0x8000_0017
                | 0xC000_0004
                | 0x8000_0006
                | 0x8000_0007
                | 0x8000_0015
                | 0x8000_0021
                | 0x8000_0018
                | 0x9000_001C
        )
}

fn reparse_tag(path: &Path) -> io::Result<u32> {
    let file = open(path, 0, false)?;
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the buffer is the structure this class fills, with its size.
    check(unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    })?;
    Ok(info.ReparseTag)
}

pub fn kind(path: &Path, meta: &Metadata) -> io::Result<Kind> {
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        let tag = reparse_tag(path)?;
        if tag == TAG_SYMLINK {
            return Ok(Kind::Symlink);
        }
        if !is_plain_data(tag) {
            return Ok(Kind::Opaque);
        }
    }
    Ok(if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 { Kind::Dir } else { Kind::File })
}

fn information(path: &Path, follow: bool) -> Option<BY_HANDLE_FILE_INFORMATION> {
    let file = open(path, 0, follow).ok()?;
    // SAFETY: plain data, filled by the call.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle and a structure of the right type.
    check(unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) }).ok()?;
    Some(info)
}

/// Volume serial number and file index.
pub type FileId = (u32, u64);

fn id(info: &BY_HANDLE_FILE_INFORMATION) -> Option<FileId> {
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    // Some network filesystems have no index to give.
    (index != 0).then_some((info.dwVolumeSerialNumber, index))
}

/// The identity of what `path` leads to.
pub fn file_id(path: &Path) -> Option<FileId> {
    information(path, true).as_ref().and_then(id)
}

fn link_id(path: &Path) -> Option<FileId> {
    information(path, false).as_ref().and_then(id)
}

/// What must not change between copying a source and removing it.
#[derive(PartialEq)]
pub struct Stamp(Option<FileId>, u64, u64);

pub fn stamp(path: &Path, meta: &Metadata) -> Stamp {
    Stamp(link_id(path), meta.len(), meta.last_write_time())
}

/// Whether two paths reach one file, directly, through links or as hard links.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let ids = |p: &Path| [link_id(p), file_id(p)];
    let other = ids(b);
    let fold = |p: &Path| p.canonicalize().ok().map(|p| p.to_string_lossy().to_lowercase());
    ids(a).iter().flatten().any(|x| other.iter().flatten().any(|y| x == y))
        || fold(a).is_some_and(|x| fold(b) == Some(x))
}

/// Whether two names reach a single directory entry.
pub fn is_one_entry(a: &Path, b: &Path) -> bool {
    let (Some(x), Some(y)) = (information(a, false), information(b, false)) else { return false };
    // Two hard links with such names are two entries, not one.
    id(&x).is_some()
        && id(&x) == id(&y)
        && (x.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 || x.nNumberOfLinks == 1)
}

pub fn same_dir(a: Option<&Path>, b: Option<&Path>) -> bool {
    a == b || a.zip(b).is_some_and(|(a, b)| file_id(a).is_some_and(|i| file_id(b) == Some(i)))
}

pub fn readonly(meta: &Metadata) -> bool {
    meta.file_attributes() & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY)
        == FILE_ATTRIBUTE_READONLY
}

/// Sets attributes on a link itself, never on what it points to.
fn set_attributes(path: &Path, attributes: u32) -> io::Result<()> {
    let path = wide(path)?;
    let attributes = if attributes == 0 { FILE_ATTRIBUTE_NORMAL } else { attributes };
    // SAFETY: a NUL-terminated path.
    check(unsafe { SetFileAttributesW(path.as_ptr(), attributes) })
}

fn move_file(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: two NUL-terminated paths. Without MOVEFILE_COPY_ALLOWED this is
    // only ever a rename.
    check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) })
}

/// Rename that fails with `AlreadyExists` instead of replacing `to`.
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    move_file(from, to, MOVEFILE_WRITE_THROUGH).map_err(|e| {
        // Moving a directory to another volume may only say "access denied".
        let volume = |id: Option<FileId>| id.map(|i| i.0);
        let source = volume(link_id(from));
        let target = volume(to.parent().and_then(file_id));
        match (e.kind(), source, target) {
            (ErrorKind::PermissionDenied, Some(a), Some(b)) if a != b => {
                ErrorKind::CrossesDevices.into()
            }
            _ => e,
        }
    })
}

/// Rename over `to`. `force` is consent to replace a read-only target.
pub fn replace(from: &Path, to: &Path, force: bool) -> io::Result<()> {
    let over = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    let Ok(old) = fs::symlink_metadata(to) else { return move_file(from, to, over) };
    let attributes = old.file_attributes();
    let cleared = attributes & FILE_ATTRIBUTE_READONLY != 0;
    if cleared {
        if !force {
            return Err(io::Error::new(ErrorKind::PermissionDenied, "the target is read-only"));
        }
        set_attributes(to, attributes & !FILE_ATTRIBUTE_READONLY)?;
    }
    let directory_link = old.file_type().is_symlink() && attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let result = if directory_link {
        // A rename cannot land on a directory, even a link to one: step it
        // aside first and bring it back if the rename fails.
        replace_directory_link(from, to)
    } else {
        move_file(from, to, over)
    };
    if result.is_err() && cleared {
        let _ = set_attributes(to, attributes);
    }
    result
}

fn replace_directory_link(from: &Path, to: &Path) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let aside = to.with_file_name(format!(".nfar-{}-{n}.old", std::process::id()));
    move_file(to, &aside, MOVEFILE_WRITE_THROUGH)?;
    if let Err(e) = move_file(from, to, MOVEFILE_WRITE_THROUGH) {
        let _ = move_file(&aside, to, MOVEFILE_WRITE_THROUGH);
        return Err(e);
    }
    let _ = fs::remove_dir(&aside);
    Ok(())
}

type Report<'a> = &'a mut dyn FnMut(u64) -> bool;

unsafe extern "system" fn report(
    _total: i64,
    done: i64,
    _stream_size: i64,
    _stream_done: i64,
    _stream: u32,
    _reason: u32,
    _source: HANDLE,
    _target: HANDLE,
    data: *const c_void,
) -> u32 {
    // SAFETY: `copy_file` passes a `Report` that outlives the copy.
    let progress = unsafe { &mut *data.cast_mut().cast::<Report>() };
    if progress(done as u64) { PROGRESS_CONTINUE } else { PROGRESS_CANCEL }
}

/// Copy a regular file to the new file `temp` with its attributes, time and
/// alternate streams (so the downloaded-from-the-internet mark survives).
/// `progress` gets the bytes copied so far and answers whether to go on.
pub fn copy_file(
    source: &Path,
    temp: &Path,
    flushed: bool,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), CopyError> {
    use CopyError::{Cancelled, Exists, Source, Target};
    let before = fs::symlink_metadata(source).map_err(Source)?;
    let (from, to) = (wide(source).map_err(Source)?, wide(temp).map_err(Target)?);
    if !progress(0) {
        return Err(Cancelled);
    }
    let mut progress: Report = progress;
    // SAFETY: NUL-terminated paths; `progress` lives across the call.
    let copied = check(unsafe {
        CopyFileExW(
            from.as_ptr(),
            to.as_ptr(),
            Some(report),
            (&raw mut progress).cast(),
            std::ptr::null_mut(),
            COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_COPY_SYMLINK,
        )
    });
    if let Err(e) = copied {
        return Err(match e.raw_os_error().map(|c| c as u32) {
            Some(ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS) => Exists,
            Some(ERROR_REQUEST_ABORTED) => Cancelled,
            // The call does not say which side failed.
            _ => match File::open(source) {
                Err(e) => Source(e),
                Ok(_) => Target(e),
            },
        });
    }
    let after = fs::symlink_metadata(source).map_err(Source)?;
    let copy = fs::symlink_metadata(temp).map_err(Target)?;
    if after.len() != before.len()
        || after.last_write_time() != before.last_write_time()
        || copy.len() != before.len()
    {
        return Err(Source(io::Error::other("source changed while being copied")));
    }
    if flushed {
        flush(temp, copy.file_attributes()).map_err(Target)?;
    }
    // The copy carries these over itself; make sure, without failing if not.
    let _ = set_mtime(temp, &before);
    let _ = set_attributes(temp, before.file_attributes() & KEPT_ATTRIBUTES);
    Ok(())
}

/// A read-only file cannot be opened for flushing, so lift that for a moment.
fn flush(path: &Path, attributes: u32) -> io::Result<()> {
    let locked = attributes & FILE_ATTRIBUTE_READONLY != 0;
    if locked {
        set_attributes(path, attributes & !FILE_ATTRIBUTE_READONLY)?;
    }
    let flushed = OpenOptions::new().write(true).open(path).and_then(|f| f.sync_all());
    if locked {
        set_attributes(path, attributes)?;
    }
    flushed
}

/// What a copy takes from its source.
const KEPT_ATTRIBUTES: u32 = FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

fn set_mtime(path: &Path, source: &Metadata) -> io::Result<()> {
    let time: SystemTime = source.modified()?;
    open(path, FILE_WRITE_ATTRIBUTES, false)?.set_modified(time)
}

/// Make `temp` a copy of the symlink `source`.
pub fn copy_link(source: &Path, temp: &Path, meta: &Metadata) -> io::Result<()> {
    let target = external(&fs::read_link(source)?);
    let made = if meta.file_type().is_symlink_dir() {
        symlink_dir(target, temp)
    } else {
        symlink_file(target, temp)
    };
    made.map_err(|e| match e.raw_os_error().map(|c| c as u32) {
        Some(ERROR_PRIVILEGE_NOT_HELD) => io::Error::new(
            ErrorKind::PermissionDenied,
            "creating a symbolic link needs Developer Mode or an elevated nfar",
        ),
        _ => e,
    })?;
    let _ = set_mtime(temp, meta);
    Ok(())
}

pub fn create_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

/// Best effort: some filesystems have no attributes or times to set.
pub fn apply_dir_meta(path: &Path, source: &Metadata) {
    let _ = set_mtime(path, source);
    let _ = set_attributes(path, source.file_attributes() & KEPT_ATTRIBUTES);
}

/// Directory entries are made durable by the renames themselves.
pub fn sync_dir(_: &Path) {}

/// Remove one file, link or empty directory, clearing a read-only attribute
/// that would stop it. Links are removed, never what they point to.
fn remove(path: &Path) -> io::Result<()> {
    let attributes = fs::symlink_metadata(path)?.file_attributes();
    let locked = attributes & FILE_ATTRIBUTE_READONLY != 0;
    if locked {
        set_attributes(path, attributes & !FILE_ATTRIBUTE_READONLY)?;
    }
    let result = if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    if result.is_err() && locked {
        let _ = set_attributes(path, attributes);
    }
    result
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    remove(path)
}

pub fn remove_dir(path: &Path) -> io::Result<()> {
    remove(path)
}

pub fn remove_temp(path: &Path) {
    let _ = remove(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_paths() {
        // Only the pure check: a job must never be pointed at a real root.
        for p in [
            r"C:\",
            "C:/",
            "C:",
            "C:foo",
            r"\",
            "",
            ".",
            "..",
            r"C:\a\..",
            r"C:\a\.",
            r"C:\a\..\",
            r"\\server\share",
            r"\\server\share\",
            r"\\?\C:\",
            r"\\?\UNC\server\share",
            r"\\.\PhysicalDrive0",
            r"\\?\Volume{0}\",
            r"C:\a\file:stream",
        ] {
            assert!(is_protected(Path::new(p)), "{p:?}");
        }
        for p in [r"C:\a", r"C:\a\", r"\\server\share\a", "a", r"a\.b", r"\\?\C:\a"] {
            assert!(!is_protected(Path::new(p)), "{p:?}");
        }
    }

    #[test]
    fn rename_names() {
        for good in ["a", "..a", "CONSOLE", "com10", "nul_", "файл", "a b"] {
            assert!(valid_name(good.as_bytes()), "{good:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            r"a\b",
            "a:b",
            "a<",
            "a>",
            "a\"",
            "a|",
            "a?",
            "a*",
            "a\n",
            "a.",
            "a ",
            "CON",
            "con.txt",
            "Nul ",
            "COM1",
            "lpt9.log",
            "COM\u{b9}",
            "aux.tar.gz",
        ] {
            assert!(!valid_name(bad.as_bytes()), "{bad:?}");
        }
    }

    #[test]
    fn path_forms() {
        let same = |from: &str, to: &str| assert_eq!(absolute(Path::new(from)), Path::new(to));
        same(r"C:\a/b\.\c\..\d", r"\\?\C:\a\b\d");
        same(r"C:\", r"\\?\C:\");
        same(r"C:\a\dot.\space ", r"\\?\C:\a\dot.\space ");
        same(r"\\host\share\x", r"\\?\UNC\host\share\x");
        same(r"\\?\C:\a", r"\\?\C:\a");
        assert!(absolute(Path::new("rel")).starts_with(absolute(Path::new("."))));
        for p in [r"C:\a", r"C:\", r"\\host\share\x"] {
            assert_eq!(external(&absolute(Path::new(p))), Path::new(p));
        }
        let message = clean_message(r#"no "\\\\?\\C:\\a" at \\?\C:\a"#.into());
        assert_eq!(message, r#"no "C:\\a" at C:\a"#);
    }

    #[test]
    fn reparse_tags() {
        assert!(is_plain_data(0x9000_001A) && is_plain_data(0x9000_701A));
        // Junctions, unknown tags and app execution aliases are left alone.
        for tag in [0xA000_0003, TAG_SYMLINK, 0x8000_001B, 0x1234_5678] {
            assert!(!is_plain_data(tag), "{tag:x}");
        }
    }
}
