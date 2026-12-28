//! The Unix side of `sys`.

use super::{CopyError, Kind};
use nfar_core::FileEntry;
use std::collections::HashMap;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether a job must not overwrite what it has itself just written. Mac disks
/// usually ignore case, so two different sources can name one target.
pub const CASE_COLLISION_GUARD: bool = cfg!(target_os = "macos");
/// Whether watching a directory stops it being renamed or removed.
pub const WATCHES_PIN_DIRECTORIES: bool = false;
pub const SPECIAL_REFUSAL: &str = "special files (pipes, sockets, devices) are not copied";

#[derive(Default)]
pub struct Owners {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
}

impl Owners {
    pub fn fill(&mut self, e: &mut FileEntry, m: &Metadata) {
        e.mode = m.mode() & 0o7777;
        e.owner = self.users.entry(m.uid()).or_insert_with(|| user_name(m.uid())).clone();
        e.group = self.groups.entry(m.gid()).or_insert_with(|| group_name(m.gid())).clone();
    }
}

pub fn hidden(name: &OsStr, _: Option<&Metadata>) -> bool {
    name.as_bytes().starts_with(b".")
}

pub fn has_parent(dir: &Path) -> io::Result<bool> {
    Ok(dir.canonicalize()?.parent().is_some())
}

pub fn drives() -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("/")];
    out.extend(std::env::home_dir());
    let user = std::env::var_os("USER").unwrap_or_default();
    for dir in [Path::new("/Volumes"), Path::new("/mnt"), &Path::new("/run/media").join(&user)] {
        let mut mounts: Vec<_> =
            fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        mounts.retain(|p| p.is_dir());
        mounts.sort();
        out.extend(mounts);
    }
    out
}

/// The form of a path that file operations are given.
pub fn absolute(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Whether a file with the execute bit, starting with `head`, can really be run.
pub fn is_program(name: &OsStr, head: &[u8]) -> bool {
    let magic = |m: &[u8]| head.starts_with(m);
    let mac = || {
        [[0xcf, 0xfa, 0xed, 0xfe], [0xce, 0xfa, 0xed, 0xfe], [0xca, 0xfe, 0xba, 0xbe]]
            .iter()
            .any(|m| magic(m))
    };
    // WSL runs Windows programs.
    let windows = || magic(b"MZ") && name.as_bytes().to_ascii_lowercase().ends_with(b".exe");
    magic(b"#!") || if cfg!(target_os = "macos") { mac() } else { magic(b"\x7fELF") || windows() }
}

/// Keep the terminal's signals, such as the hangup when it closes, away.
pub fn detach(command: &mut Command) {
    command.process_group(0);
}

pub fn open_with_system(path: &Path) -> io::Result<()> {
    if cfg!(target_os = "macos") {
        return crate::open::run(Command::new("open").arg(path));
    }
    // Without a desktop, `xdg-open` may start a text browser on our terminal.
    let desktop = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
    let programs: &[&str] = if desktop { &["wslview", "xdg-open"] } else { &["wslview"] };
    for program in programs {
        match crate::open::run(Command::new(program).arg(path)) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            other => return other,
        }
    }
    Err(io::Error::new(ErrorKind::NotFound, "no desktop to open it with"))
}

/// The form of a path that the application is given.
pub fn external(path: &Path) -> PathBuf {
    path.to_path_buf()
}

pub fn clean_message(message: String) -> String {
    message
}

/// A trailing slash would make a symlink to a directory be followed.
pub fn source_path(path: PathBuf) -> PathBuf {
    let mut bytes = path.into_os_string().into_vec();
    while bytes.len() > 1 && bytes.ends_with(b"/") {
        bytes.pop();
    }
    OsString::from_vec(bytes).into()
}

/// The root, the empty path, and anything ending in `.` or `..`.
pub fn is_protected(path: &Path) -> bool {
    let mut bytes = path.as_os_str().as_bytes();
    while let Some(rest) = bytes.strip_suffix(b"/") {
        bytes = rest;
    }
    if bytes.is_empty() || matches!(bytes.rsplit(|&b| b == b'/').next(), Some(b"." | b"..")) {
        return true;
    }
    let path = source_path(path.to_path_buf());
    fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        && path.canonicalize().is_ok_and(|p| p.parent().is_none())
}

/// A leaf name that stays in its directory.
pub fn valid_name(name: &[u8]) -> bool {
    !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/') && !name.contains(&0)
}

/// Why the path the user typed cannot be a new destination.
pub fn check_destination(_: &Path, _source_is_file: bool) -> Result<(), &'static str> {
    Ok(())
}

pub fn kind(_: &Path, meta: &Metadata) -> io::Result<Kind> {
    let ty = meta.file_type();
    Ok(if ty.is_symlink() {
        Kind::Symlink
    } else if ty.is_dir() {
        Kind::Dir
    } else if ty.is_file() {
        Kind::File
    } else {
        Kind::Opaque
    })
}

pub type FileId = (u64, u64);

fn id(meta: &Metadata) -> FileId {
    (meta.dev(), meta.ino())
}

/// The identity of what `path` leads to.
pub fn file_id(path: &Path) -> Option<FileId> {
    fs::metadata(path).ok().map(|m| id(&m))
}

/// What must not change between copying a source and removing it.
#[derive(PartialEq)]
pub struct Stamp(FileId, u64, Option<std::time::SystemTime>);

pub fn stamp(_: &Path, meta: &Metadata) -> Stamp {
    Stamp(id(meta), meta.len(), meta.modified().ok())
}

/// Whether two paths reach one file, directly, through symlinks or as hard links.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let ids = |p: &Path| [fs::symlink_metadata(p), fs::metadata(p)].map(|m| m.ok().map(|m| id(&m)));
    let b = ids(b);
    ids(a).iter().flatten().any(|x| b.iter().flatten().any(|y| x == y))
}

/// Whether two names reach a single directory entry.
pub fn is_one_entry(a: &Path, b: &Path) -> bool {
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        // Two hard links with such names are two entries, not one.
        (Ok(m), Ok(n)) => id(&m) == id(&n) && (m.is_dir() || m.nlink() == 1),
        _ => false,
    }
}

pub fn same_dir(a: Option<&Path>, b: Option<&Path>) -> bool {
    a == b
}

pub fn readonly(_: &Metadata) -> bool {
    false
}

/// Rename over `to`. `force` is consent to replace a read-only target.
pub fn replace(from: &Path, to: &Path, _force: bool) -> io::Result<()> {
    fs::rename(from, to)
}

/// Copy a regular file, with its mode and time, to the new file `temp`. With
/// `flush` it is safely on the disk afterwards, which is slow for small files.
/// `progress` gets the bytes written so far and answers whether to go on.
pub fn copy_file(
    source: &Path,
    temp: &Path,
    flush: bool,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), CopyError> {
    use CopyError::{Cancelled, Source, Target};
    // In case it was swapped for a symlink or a pipe since we looked.
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)
        .map_err(Source)?;
    let meta = input.metadata().map_err(Source)?;
    if !meta.is_file() {
        return Err(Source(io::Error::other("no longer a regular file")));
    }
    let mut output =
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(temp).map_err(
            |e| match e.kind() {
                ErrorKind::AlreadyExists => CopyError::Exists,
                _ => Target(e),
            },
        )?;
    let mut buffer = vec![0; 256 * 1024];
    let mut written = 0;
    loop {
        if !progress(written) {
            return Err(Cancelled);
        }
        let n = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(Source(e)),
        };
        output.write_all(&buffer[..n]).map_err(Target)?;
        written += n as u64;
    }
    let after = input.metadata().map_err(Source)?;
    if after.len() != written || after.modified().ok() != meta.modified().ok() {
        return Err(Source(io::Error::other("source changed while being copied")));
    }
    // Best effort: some filesystems have no permissions or times to set.
    let _ = output.set_permissions(permissions_for(&meta, temp));
    if let Ok(time) = meta.modified() {
        let _ = output.set_modified(time);
    }
    if flush {
        output.sync_all().map_err(Target)?;
    }
    // Network drives and quotas may only report a failed write here.
    // SAFETY: the descriptor is ours, and given up.
    match unsafe { libc::close(output.into_raw_fd()) } {
        0 => Ok(()),
        _ => match io::Error::last_os_error() {
            e if e.kind() == ErrorKind::Interrupted => Ok(()),
            e => Err(Target(e)),
        },
    }
}

/// The source's permission bits, minus set-id bits that would now mean
/// somebody else's id.
fn permissions_for(source: &Metadata, copy: &Path) -> Permissions {
    let mut mode = source.mode() & 0o7777;
    match fs::symlink_metadata(copy) {
        Ok(new) => {
            if new.uid() != source.uid() {
                mode &= !0o4000;
            }
            if new.gid() != source.gid() && !new.is_dir() {
                mode &= !0o2000;
            }
        }
        Err(_) => mode &= 0o1777,
    }
    Permissions::from_mode(mode)
}

/// Make `temp` a copy of the symlink `source`.
pub fn copy_link(source: &Path, temp: &Path, meta: &Metadata) -> io::Result<()> {
    symlink(fs::read_link(source)?, temp)?;
    let _ = set_mtime(temp, meta);
    Ok(())
}

/// A directory that stays private until `apply_dir_meta`.
pub fn create_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

/// Best effort: some filesystems have no permissions or times to set.
pub fn apply_dir_meta(path: &Path, source: &Metadata) {
    let _ = set_mtime(path, source);
    let _ = fs::set_permissions(path, permissions_for(source, path));
}

/// Make the names in `dir` durable.
pub fn sync_dir(dir: &Path) {
    let _ = File::open(dir).and_then(|d| d.sync_all());
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

pub fn remove_dir(path: &Path) -> io::Result<()> {
    fs::remove_dir(path)
}

pub fn remove_temp(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Run a `get??id_r` call, growing its string buffer until it fits.
fn lookup(id: u32, call: impl Fn(&mut [libc::c_char]) -> (i32, *const libc::c_char)) -> String {
    let mut buf = vec![0; 1024];
    loop {
        let (rc, name) = call(&mut buf);
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || name.is_null() {
            return id.to_string();
        }
        // SAFETY: on success `name` points to a NUL-terminated string in `buf`.
        return unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    }
}

fn user_name(uid: u32) -> String {
    lookup(uid, |buf| {
        // SAFETY: passwd is plain data; all pointers outlive the call.
        unsafe {
            let mut pw: libc::passwd = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            let rc = libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut found);
            (rc, if found.is_null() { std::ptr::null() } else { pw.pw_name.cast_const() })
        }
    })
}

fn group_name(gid: u32) -> String {
    lookup(gid, |buf| {
        // SAFETY: group is plain data; all pointers outlive the call.
        unsafe {
            let mut gr: libc::group = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            let rc = libc::getgrgid_r(gid, &mut gr, buf.as_mut_ptr(), buf.len(), &mut found);
            (rc, if found.is_null() { std::ptr::null() } else { gr.gr_name.cast_const() })
        }
    })
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    const RENAME_NOREPLACE: libc::c_uint = 1;
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both arguments are valid C strings.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both arguments are valid C strings.
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
fn rename_exclusive(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOSYS))
}

/// Rename that fails with `AlreadyExists` instead of replacing `to`.
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let unsupported = [libc::ENOSYS, libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP];
    match rename_exclusive(from, to) {
        Err(e) if e.raw_os_error().is_some_and(|c| unsupported.contains(&c)) => {
            rename_fallback(from, to)
        }
        other => other,
    }
}

/// For filesystems without an exclusive rename: hard link, or else claim the
/// name with an empty placeholder and rename over our own placeholder.
fn rename_fallback(from: &Path, to: &Path) -> io::Result<()> {
    let is_dir = fs::symlink_metadata(from)?.is_dir();
    if !is_dir {
        match fs::hard_link(from, to) {
            Ok(()) => {
                return fs::remove_file(from).inspect_err(|_| {
                    let _ = fs::remove_file(to);
                });
            }
            Err(e) if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::CrossesDevices) => {
                return Err(e);
            }
            Err(_) => {}
        }
    }
    if is_dir {
        fs::create_dir(to)?;
    } else {
        OpenOptions::new().write(true).create_new(true).open(to)?;
    }
    fs::rename(from, to).inspect_err(|_| {
        let _ = if is_dir { fs::remove_dir(to) } else { fs::remove_file(to) };
    })
}

/// Give `path` (not following symlinks) the modification time of `meta`.
fn set_mtime(path: &Path, meta: &Metadata) -> io::Result<()> {
    let path = c_path(path)?;
    // SAFETY: timespec is plain data.
    let mut times: [libc::timespec; 2] = unsafe { std::mem::zeroed() };
    times[0].tv_nsec = libc::UTIME_OMIT;
    times[1].tv_sec = meta.mtime() as libc::time_t;
    times[1].tv_nsec = meta.mtime_nsec() as _;
    // SAFETY: a valid C string and an array of two timespecs.
    let rc = unsafe {
        libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW)
    };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_never_replaces() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        fs::write(p("a"), "a").unwrap();
        fs::write(p("b"), "b").unwrap();
        fs::create_dir(p("d")).unwrap();
        fs::create_dir(p("e")).unwrap();
        for (from, to) in [("a", "b"), ("d", "e"), ("a", "e"), ("d", "b")] {
            let err = rename_fallback(&p(from), &p(to)).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::AlreadyExists, "{from} -> {to}");
        }
        assert_eq!(fs::read_to_string(p("b")).unwrap(), "b");
        rename_fallback(&p("a"), &p("c")).unwrap();
        rename_fallback(&p("d"), &p("f")).unwrap();
        assert!(!p("a").exists() && p("c").is_file() && !p("d").exists() && p("f").is_dir());
    }

    #[test]
    fn unknown_ids_fall_back_to_numbers() {
        assert_eq!(user_name(4_000_000_123), "4000000123");
        assert_eq!(group_name(4_000_000_123), "4000000123");
    }

    #[test]
    fn protected_paths() {
        // Only the pure check: a job must never be pointed at the real root.
        for p in ["/", "//", "", ".", "..", "/a/.", "/a/..", "/a/../", "a/./", "/.."] {
            assert!(is_protected(Path::new(p)), "{p:?}");
        }
        for p in ["/a", "a/", "/a/.b", "/a/..b", "..."] {
            assert!(!is_protected(Path::new(p)), "{p:?}");
        }
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("root");
        symlink("/", &link).unwrap();
        // The link itself is fair game; with a slash it still means the link.
        assert!(!is_protected(&link));
        assert_eq!(source_path(format!("{}//", link.display()).into()), link);
    }

    #[test]
    fn programs_are_told_by_content() {
        let is = |name: &str, head: &[u8]| is_program(OsStr::new(name), head);
        assert!(is("run", b"#!/bin/sh\n"));
        assert!(!is("README.md", b"# Notes\n") && !is("empty", b""));
        let own = fs::read(std::env::current_exe().unwrap()).unwrap();
        assert!(is("test", &own[..64]));
        if !cfg!(target_os = "macos") {
            assert!(is("a.EXE", b"MZ\x90") && !is("mz.txt", b"MZ"));
        }
    }

    #[test]
    fn rename_names() {
        assert!(valid_name(b"a") && valid_name(b"..a") && valid_name(b"\xff"));
        for bad in [&b""[..], b".", b"..", b"a/b", b"/", b"a\0"] {
            assert!(!valid_name(bad));
        }
    }
}
