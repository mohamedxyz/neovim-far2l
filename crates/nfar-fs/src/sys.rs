//! The few things std does not offer.

use std::ffi::{CStr, CString};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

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

pub fn user_name(uid: u32) -> String {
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

pub fn group_name(gid: u32) -> String {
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
pub fn set_mtime(path: &Path, meta: &Metadata) -> io::Result<()> {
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
}
