//! The shell that lives behind the panels.

mod keys;
mod screen;

use anyhow::{Context, Result, bail};
use nfar_core::{CellGrid, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use screen::Replies;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How long the shell gets to pass on the hangup before it is killed.
const GRACE: Duration = Duration::from_millis(500);
/// A tty in canonical mode silently truncates longer lines.
const MAX_LINE: usize = 4000;

pub(crate) enum Input {
    Bytes(Vec<u8>),
    /// A command line that must reach an empty prompt: Ctrl+C goes first.
    Fresh(Vec<u8>),
}

type Parser = vt100::Parser<Replies>;
type Wake = Arc<Mutex<Box<dyn Fn() + Send>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn size(width: u16, height: u16) -> (NonZeroU16, NonZeroU16) {
    // vt100 cannot hold a wide character in one column.
    let clamp = |v: u16, max| NonZeroU16::new(v.clamp(2, max)).unwrap_or(NonZeroU16::MIN);
    (clamp(height, 500), clamp(width, 1000))
}

fn pty_size((rows, cols): (NonZeroU16, NonZeroU16)) -> PtySize {
    PtySize { rows: rows.get(), cols: cols.get(), pixel_width: 0, pixel_height: 0 }
}

fn default_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute()
                && p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| "/bin/sh".into())
}

pub struct Shell {
    master: Box<dyn MasterPty + Send>,
    parser: Arc<Mutex<Parser>>,
    input: Sender<Input>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    pid: libc::pid_t,
    wake: Wake,
    closed: Arc<AtomicBool>,
    /// The user may have left something unfinished at the prompt.
    dirty: bool,
}

impl Shell {
    /// Start `$SHELL` (or `/bin/sh`) in a pty. `wake` is called from a background
    /// thread on output and on exit.
    pub fn spawn(
        cwd: &Path,
        width: u16,
        height: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::spawn_program(&default_shell(), &[], cwd, width, height, wake)
    }

    /// `spawn` with a chosen shell and changes to its environment (`None`
    /// removes), so that tests can isolate it.
    #[doc(hidden)]
    pub fn spawn_program(
        program: &Path,
        env: &[(OsString, Option<OsString>)],
        cwd: &Path,
        width: u16,
        height: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        // portable-pty would quietly start in $HOME instead.
        if !cwd.is_dir() {
            bail!("{} is not a directory", cwd.display());
        }
        let size = size(width, height);
        let pair = native_pty_system().openpty(pty_size(size))?;

        let mut command = CommandBuilder::new(program);
        command.arg("-i");
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env_remove("LINES");
        command.env_remove("COLUMNS");
        for (name, value) in env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            }
        }

        // Our own duplicate: portable-pty's writer types Enter and EOF when
        // dropped, which would run whatever is left at the prompt.
        let fd = pair.master.as_raw_fd().context("pty without a descriptor")?;
        // SAFETY: `fd` stays open for as long as `pair.master`.
        let fd: OwnedFd = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
        let mut writer = File::from(fd);
        let mut reader = pair.master.try_clone_reader()?;

        let child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("cannot start {}", program.display()))?;
        drop(pair.slave);
        let pid = child.process_id().context("shell without a process id")? as libc::pid_t;
        let child = Arc::new(Mutex::new(child));

        let (input, queue) = mpsc::channel();
        let replies = Replies(input.clone());
        let parser = Arc::new(Mutex::new(Parser::new_with_callbacks(size.0, size.1, 0, replies)));
        let wake: Wake = Arc::new(Mutex::new(Box::new(wake)));
        let closed = Arc::new(AtomicBool::new(false));
        let output = Arc::new(AtomicUsize::new(0));

        // Weak: the parser holds a sender, which must not keep this thread alive.
        let (seen, weak, on_refusal) = (output.clone(), Arc::downgrade(&parser), wake.clone());
        thread::spawn(move || {
            for message in queue {
                let written = match message {
                    Input::Bytes(bytes) => writer.write_all(&bytes),
                    Input::Fresh(line) => match interrupt(&mut writer, &seen) {
                        Ok(true) => writer.write_all(&line),
                        Ok(false) => {
                            if let Some(parser) = weak.upgrade() {
                                refuse(&parser, &on_refusal, "the shell did not respond");
                            }
                            Ok(())
                        }
                        Err(e) => Err(e),
                    },
                };
                if written.is_err() {
                    break;
                }
            }
        });

        let (screen, on_output, stop) = (parser.clone(), wake.clone(), closed.clone());
        thread::spawn(move || {
            let mut chunk = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut chunk) {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut parser = lock(&screen);
                // A parser bug must not take the shell down with it.
                if catch_unwind(AssertUnwindSafe(|| parser.process(&chunk[..n]))).is_err() {
                    let (rows, cols) = parser.screen().size();
                    let replies = Replies(parser.callbacks().0.clone());
                    *parser = Parser::new_with_callbacks(rows, cols, 0, replies);
                }
                drop(parser);
                output.fetch_add(1, Ordering::Relaxed);
                lock(&on_output)();
            }
        });

        let (waiting, on_exit, stop) = (child.clone(), wake.clone(), closed.clone());
        thread::spawn(move || {
            while matches!(lock(&waiting).try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(30));
            }
            if !stop.load(Ordering::Relaxed) {
                lock(&on_exit)();
            }
        });

        Ok(Shell { master: pair.master, parser, input, child, pid, wake, closed, dirty: false })
    }

    /// Run a command line in `cwd`, exactly as if typed at the prompt. `cwd` is
    /// quoted; `line` is the user's own text and is passed through.
    ///
    /// The caller should check `is_busy` first: a program in the foreground
    /// would receive the text as its input.
    pub fn run(&mut self, cwd: &Path, line: &str) {
        if !self.is_alive() {
            return;
        }
        match command_line(cwd, line) {
            Ok(bytes) => {
                let discard = self.dirty && !self.is_busy();
                let _ = self.input.send(if discard {
                    Input::Fresh(bytes)
                } else {
                    Input::Bytes(bytes)
                });
                self.dirty = false;
            }
            Err(why) => refuse(&self.parser, &self.wake, why),
        }
    }

    /// Is something other than the shell itself in the foreground?
    pub fn is_busy(&self) -> bool {
        self.is_alive() && self.master.process_group_leader().is_some_and(|group| group != self.pid)
    }

    pub fn grid(&self) -> CellGrid {
        screen::grid(lock(&self.parser).screen())
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        let (rows, cols) = size(width, height);
        let mut parser = lock(&self.parser);
        if parser.screen().size() != (rows, cols) {
            parser.screen_mut().set_size(rows, cols);
            let _ = self.master.resize(pty_size((rows, cols)));
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let app_cursor = lock(&self.parser).screen().application_cursor();
        let bytes = keys::encode(key, app_cursor);
        if bytes.is_empty() {
            return;
        }
        let interrupt = key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL;
        // Enter does not clear it: the shell may now be at a continuation prompt.
        self.dirty = !interrupt;
        self.send(bytes);
    }

    pub fn paste(&mut self, text: &str) {
        let bracketed = lock(&self.parser).screen().bracketed_paste();
        let bytes = paste_bytes(text, bracketed);
        if !bytes.is_empty() {
            self.dirty = true;
            self.send(bytes);
        }
    }

    pub fn is_alive(&self) -> bool {
        matches!(lock(&self.child).try_wait(), Ok(None))
    }

    fn send(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Bytes(bytes));
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        let foreground = self.master.process_group_leader().filter(|&g| g != self.pid && g > 1);
        let mut child = lock(&self.child);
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
            signal(self.pid, libc::SIGHUP);
            let deadline = Instant::now() + GRACE;
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
        }
        if let Some(group) = foreground {
            signal(group, libc::SIGKILL);
        }
        if matches!(child.try_wait(), Ok(None)) {
            signal(self.pid, libc::SIGKILL);
            let _ = child.wait();
        }
    }
}

fn refuse(parser: &Mutex<Parser>, wake: &Wake, why: &str) {
    let message = format!("\r\nnfar: command not run: {why}\r\n");
    lock(parser).process(message.as_bytes());
    lock(wake)();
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
fn interrupt(writer: &mut File, output: &AtomicUsize) -> std::io::Result<bool> {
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

fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if !bracketed {
        return text.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
    }
    let mut clean = text.to_owned();
    // Repeat: removing one occurrence can splice together another.
    while clean.contains("\x1b[201~") || clean.contains("\u{9b}201~") {
        clean = clean.replace("\x1b[201~", "").replace("\u{9b}201~", "");
    }
    if clean.is_empty() {
        return Vec::new();
    }
    format!("\x1b[200~{clean}\x1b[201~").into_bytes()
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
fn command_line(cwd: &Path, line: &str) -> Result<Vec<u8>, &'static str> {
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

/// The command line that starts the program `name` from the current directory,
/// or `None` if the name cannot be typed.
pub fn launch_line(name: &OsStr) -> Option<String> {
    let mut path = OsString::from("./");
    path.push(name);
    quote(&path).into_string().ok()
}

/// Quote one argument for a POSIX shell.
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

    #[test]
    fn paste_cannot_leave_brackets() {
        let nested = "a\x1b[20\x1b[201~1~rm\n";
        assert_eq!(paste_bytes(nested, true), b"\x1b[200~arm\n\x1b[201~");
        assert_eq!(paste_bytes("a\r\nb\n", false), b"a\rb\r");
    }
}
