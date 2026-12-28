use crate::screen::Prompt;
use anyhow::{Context, Result};
use nfar_core::KeyModifiers;
use portable_pty::{Child, CommandBuilder, MasterPty};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// How long the shell gets to pass on the hangup before it is killed.
const GRACE: Duration = Duration::from_millis(500);
/// A tty in canonical mode silently truncates longer lines.
const MAX_LINE: usize = 4000;
pub const DRAIN_ON_CLOSE: bool = false;

pub fn default_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute()
                && p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| "/bin/sh".into())
}

/// zsh refuses to be typed bytes that are not UTF-8. fish drops them, and might
/// so end up in another directory.
pub fn takes_any_bytes(shell: &Path) -> bool {
    !matches!(shell.file_name().map(OsStrExt::as_bytes), Some(b"zsh" | b"fish"))
}

pub fn prepare() {}

/// Returns the prompt marker; the process group says all there is to know here.
pub fn configure(command: &mut CommandBuilder) -> Option<String> {
    command.arg("-i");
    None
}

pub fn writer(master: &dyn MasterPty) -> Result<File> {
    // Our own duplicate: portable-pty's writer types Enter and EOF when
    // dropped, which would run whatever is left at the prompt.
    let fd = master.as_raw_fd().context("pty without a descriptor")?;
    // SAFETY: `fd` stays open for as long as `master` is borrowed.
    let fd: OwnedFd = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
    Ok(File::from(fd))
}

pub fn char_mods(_c: char, mods: KeyModifiers) -> KeyModifiers {
    mods
}

/// Wait until the shell has been silent for a moment.
fn settle(output: &AtomicUsize) {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut last = output.load(Ordering::Relaxed);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
        let now = output.load(Ordering::Relaxed);
        if now == last {
            break;
        }
        last = now;
    }
}

/// Ctrl+C, and whether the shell reacted. It must be idle before (or the signal
/// can get lost among typeahead) and done after (a line editor may throw away
/// whatever arrives before then).
pub fn discard(writer: &mut File, output: &AtomicUsize) -> io::Result<bool> {
    settle(output);
    let before = output.load(Ordering::Relaxed);
    for _ in 0..3 {
        writer.write_all(&[0x03])?;
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
            if output.load(Ordering::Relaxed) != before {
                settle(output);
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The shell's process group, which is also its session.
pub struct Process(libc::pid_t);

impl Process {
    pub fn new(child: &(dyn Child + Send + Sync)) -> Result<Self> {
        Ok(Process(child.process_id().context("shell without a process id")? as libc::pid_t))
    }

    pub fn is_busy(&self, master: &dyn MasterPty, _prompt: &Prompt) -> bool {
        master.process_group_leader().is_some_and(|group| group != self.0)
    }

    pub fn cwd(&self, _: Option<PathBuf>) -> Option<PathBuf> {
        directory_of(self.0)
    }

    /// What was started, as far as the process list knows.
    pub fn foreground(&self, master: &dyn MasterPty) -> Option<OsString> {
        let group = master.process_group_leader().filter(|&g| g != self.0)?;
        // Only Linux has this file.
        let mut line = std::fs::read(format!("/proc/{group}/cmdline")).ok()?;
        while line.ends_with(b"\0") {
            line.pop();
        }
        line.iter_mut().filter(|b| **b == 0).for_each(|b| *b = b' ');
        (!line.is_empty()).then(|| OsString::from_vec(line))
    }

    pub fn shutdown(
        &self,
        master: Box<dyn MasterPty + Send>,
        child: &mut (dyn Child + Send + Sync),
    ) {
        let shell = self.0;
        let foreground = master.process_group_leader().filter(|&g| g != shell && g > 1);
        let running = matches!(child.try_wait(), Ok(None));
        let signal = |group: libc::pid_t, signal| {
            // SAFETY: plain syscall; a vanished group is just ESRCH.
            unsafe { libc::kill(-group, signal) };
        };
        if let Some(group) = foreground {
            signal(group, libc::SIGHUP);
        }
        if running {
            // An interactive shell forwards this to its jobs.
            signal(shell, libc::SIGHUP);
            let deadline = Instant::now() + GRACE;
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
        }
        if let Some(group) = foreground {
            signal(group, libc::SIGKILL);
        }
        if matches!(child.try_wait(), Ok(None)) {
            signal(shell, libc::SIGKILL);
            let _ = child.wait();
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn directory_of(process: libc::pid_t) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{process}/cwd")).ok()
}

#[cfg(target_os = "macos")]
fn directory_of(process: libc::pid_t) -> Option<PathBuf> {
    // SAFETY: plain data, for which all zeros is valid.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as libc::c_int;
    let out = (&raw mut info).cast();
    // SAFETY: the buffer and its size match.
    let got = unsafe { libc::proc_pidinfo(process, libc::PROC_PIDVNODEPATHINFO, 0, out, size) };
    if got < size {
        return None;
    }
    let path = (&raw const info.pvi_cdir.vip_path).cast::<libc::c_char>();
    // SAFETY: the kernel terminates the path, within the zeroed buffer.
    let path = unsafe { std::ffi::CStr::from_ptr(path) }.to_bytes();
    (!path.is_empty()).then(|| OsStr::from_bytes(path).into())
}

/// Whether `line` can follow `cd dir &&` as it is. Anything that might chain
/// (`cd && a; b` runs `b` when `cd` fails) or leave the shell waiting for more
/// (then the quoting of the next directory name would be inside out) goes
/// through `eval`, where it is self-contained.
fn is_plain(line: &str) -> bool {
    const KEYWORDS: [&str; 10] =
        ["begin", "case", "for", "function", "if", "select", "switch", "time", "until", "while"];
    line.chars().all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || " -_./=:+,%@*?~".contains(c))
        && line.split_whitespace().next().is_some_and(|word| !KEYWORDS.contains(&word))
}

/// What to type so that `line` runs in `cwd` or not at all, in sh, bash, zsh
/// and fish alike.
pub fn command_line(cwd: &Path, line: &str) -> Result<Vec<u8>, &'static str> {
    let dir = cwd.as_os_str().as_bytes();
    // Newlines survive inside quotes; a line editor acts on the other controls.
    let unsafe_byte = |&b: &u8| b.is_ascii_control() && b != b'\n';
    if !cwd.is_absolute() {
        return Err("the directory is not an absolute path");
    }
    if dir.iter().any(unsafe_byte) {
        return Err("the directory name has control characters");
    }
    if line.as_bytes().iter().any(unsafe_byte) {
        return Err("the command has control characters");
    }
    // A leading space keeps it out of the history where the shell allows.
    let mut out = b" cd -- ".to_vec();
    out.extend(quote(cwd.as_os_str()).into_vec());
    if !line.trim().is_empty() {
        out.extend(b" && ");
        if is_plain(line) {
            out.extend(line.as_bytes());
        } else {
            out.extend(b"eval ");
            out.extend(quote(OsStr::new(line)).into_vec());
        }
    }
    if out.split(|&b| b == b'\n').any(|l| l.len() > MAX_LINE) {
        return Err("the line is too long");
    }
    out.push(b'\r');
    Ok(out)
}

pub fn launch_line(name: &OsStr) -> Option<String> {
    let mut path = OsString::from("./");
    path.push(name);
    quote(&path).into_string().ok()
}

pub fn quote(arg: &OsStr) -> OsString {
    let mut out = vec![b'\''];
    for &b in arg.as_bytes() {
        match b {
            b'\'' => out.extend(b"'\\''"),
            // Also outside the quotes, because fish reads `\\` inside them.
            b'\\' => out.extend(b"'\\\\'"),
            _ => out.push(b),
        }
    }
    out.push(b'\'');
    OsString::from_vec(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let line = |dir: &str, l: &str| command_line(Path::new(dir), l);
        assert_eq!(line("/a b", "ls -l | wc").unwrap(), b" cd -- '/a b' && eval 'ls -l | wc'\r");
        assert_eq!(line("/a", "ls -l *.rs").unwrap(), b" cd -- '/a' && ls -l *.rs\r");
        assert_eq!(line("/a", "for x in a").unwrap(), b" cd -- '/a' && eval 'for x in a'\r");
        assert_eq!(line("/a", "x; y").unwrap(), b" cd -- '/a' && eval 'x; y'\r");
        assert_eq!(line("/a", " ").unwrap(), b" cd -- '/a'\r");
        assert!(line("relative", "ls").is_err());
        assert!(line("/a\tb", "ls").is_err());
        assert!(line("/a\rb", "ls").is_err());
        assert!(line("/a", "ls \x03").is_err());
        assert!(line("/a", &"x".repeat(5000)).is_err());
    }
}
