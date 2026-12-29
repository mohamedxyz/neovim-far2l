//! The shell that lives behind the panels.

mod keys;
mod screen;
/// Everything that differs between operating systems.
#[cfg_attr(unix, path = "sys/unix.rs")]
#[cfg_attr(windows, path = "sys/windows.rs")]
mod sys;

use anyhow::{Context, Result, bail};
use crossterm::event::MouseEventKind;
use nfar_core::{CellGrid, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use screen::{Prompt, Replies};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

pub(crate) enum Input {
    Bytes(Vec<u8>),
    /// A command line that must reach an empty prompt: whatever was left
    /// there is discarded first.
    Fresh(Vec<u8>),
}

/// Lines kept after they leave the top of the screen.
const SCROLLBACK: usize = 5000;
/// Lines per turn of the mouse wheel.
const WHEEL: isize = 3;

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

pub struct Shell {
    /// `None` only while being dropped.
    master: Option<Box<dyn MasterPty + Send>>,
    parser: Arc<Mutex<Parser>>,
    input: Sender<Input>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    process: sys::Process,
    wake: Wake,
    closed: Arc<AtomicBool>,
    /// Whether its line editor takes names that are not valid Unicode.
    any_bytes: bool,
    /// The user may have left something unfinished at the prompt.
    dirty: bool,
}

impl Shell {
    /// Start `$SHELL` (or `/bin/sh`), or on Windows PowerShell, in a pty.
    /// `wake` is called from a background thread on output and on exit.
    pub fn spawn(
        cwd: &Path,
        width: u16,
        height: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::spawn_program(&sys::default_shell(), &[], cwd, width, height, wake)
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
        sys::prepare();
        let pair = native_pty_system().openpty(pty_size(size))?;

        let mut command = CommandBuilder::new(program);
        let marker = sys::configure(&mut command);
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

        let mut writer = sys::writer(&*pair.master)?;
        let mut reader = pair.master.try_clone_reader()?;

        let child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("cannot start {}", program.display()))?;
        drop(pair.slave);
        let process = sys::Process::new(&*child)?;
        let child = Arc::new(Mutex::new(child));

        let (input, queue) = mpsc::channel();
        let replies = Replies { input: input.clone(), prompt: Prompt::new(marker) };
        let parser =
            Arc::new(Mutex::new(Parser::new_with_callbacks(size.0, size.1, SCROLLBACK, replies)));
        let wake: Wake = Arc::new(Mutex::new(Box::new(wake)));
        let closed = Arc::new(AtomicBool::new(false));
        let output = Arc::new(AtomicUsize::new(0));

        // Weak: the parser holds a sender, which must not keep this thread alive.
        let (seen, weak, on_refusal) = (output.clone(), Arc::downgrade(&parser), wake.clone());
        thread::spawn(move || {
            for message in queue {
                let written = match message {
                    Input::Bytes(bytes) => writer.write_all(&bytes),
                    Input::Fresh(line) => match sys::discard(&mut writer, &seen) {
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
                    // Closing a Windows console waits for its output to be read.
                    if sys::DRAIN_ON_CLOSE {
                        continue;
                    }
                    break;
                }
                let mut parser = lock(&screen);
                // A parser bug must not take the shell down with it.
                if catch_unwind(AssertUnwindSafe(|| parser.process(&chunk[..n]))).is_err() {
                    let (rows, cols) = parser.screen().size();
                    let replies = parser.callbacks().clone();
                    *parser = Parser::new_with_callbacks(rows, cols, SCROLLBACK, replies);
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

        let master = Some(pair.master);
        let any_bytes = sys::takes_any_bytes(program);
        Ok(Shell { master, parser, input, child, process, wake, closed, any_bytes, dirty: false })
    }

    /// Run a command line in `cwd`, exactly as if typed at the prompt. `cwd` is
    /// quoted; `line` is the user's own text and is passed through.
    ///
    /// The caller should check `is_busy` first: a program in the foreground
    /// would receive the text as its input. While `is_starting`, the line is
    /// held until the first prompt.
    pub fn run(&mut self, cwd: &Path, line: &str) {
        if !self.is_alive() {
            return;
        }
        let command = if self.any_bytes || cwd.to_str().is_some() {
            sys::command_line(cwd, line)
        } else {
            Err("this shell cannot be given a directory name that is not valid UTF-8")
        };
        match command {
            Ok(bytes) => {
                let discard = self.dirty && !self.is_busy();
                let mut parser = lock(&self.parser);
                parser.screen_mut().set_scrollback(0);
                let prompt = &mut parser.callbacks_mut().prompt;
                if prompt.is_starting() {
                    prompt.queued = Some(bytes);
                } else {
                    prompt.entered();
                    let _ = self.input.send(if discard {
                        Input::Fresh(bytes)
                    } else {
                        Input::Bytes(bytes)
                    });
                }
                self.dirty = false;
            }
            Err(why) => refuse(&self.parser, &self.wake, why),
        }
    }

    /// Is something other than the shell itself in the foreground? On Windows:
    /// is the shell anywhere but at a prompt?
    pub fn is_busy(&self) -> bool {
        self.is_alive()
            && self.master.as_deref().is_some_and(|master| {
                self.process.is_busy(master, &lock(&self.parser).callbacks().prompt)
            })
    }

    /// Has the shell yet to show its first prompt? Only ever true on Windows,
    /// where `is_busy` is true as well during this time.
    pub fn is_starting(&self) -> bool {
        self.is_alive() && lock(&self.parser).callbacks().prompt.is_starting()
    }

    /// The directory the shell itself is in, if that can be told.
    pub fn cwd(&self) -> Option<PathBuf> {
        let known = lock(&self.parser).callbacks().prompt.cwd.clone();
        self.process.cwd(known).filter(|_| self.is_alive())
    }

    /// The command line in the foreground, if there is one and it can be told.
    pub fn foreground(&self) -> Option<OsString> {
        if !self.is_busy() {
            return None;
        }
        self.process.foreground(self.master.as_deref()?)
    }

    /// Show older output (positive) or newer (negative). Programs that take
    /// over the whole screen have none.
    pub fn scroll(&mut self, lines: isize) {
        let mut parser = lock(&self.parser);
        let screen = parser.screen_mut();
        let offset = screen.scrollback().saturating_add_signed(lines);
        screen.set_scrollback(offset);
    }

    /// Everything still remembered of the output, as text.
    pub fn text(&self) -> String {
        screen::text(lock(&self.parser).screen_mut())
    }

    pub fn grid(&self) -> CellGrid {
        screen::grid(lock(&self.parser).screen())
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        let (rows, cols) = size(width, height);
        let mut parser = lock(&self.parser);
        if parser.screen().size() != (rows, cols) {
            parser.screen_mut().set_size(rows, cols);
            if let Some(master) = &self.master {
                let _ = master.resize(pty_size((rows, cols)));
            }
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let (app_cursor, full_screen, rows) = {
            let parser = lock(&self.parser);
            let screen = parser.screen();
            (screen.application_cursor(), screen.alternate_screen(), screen.size().0.get())
        };
        if key.modifiers == KeyModifiers::SHIFT && !full_screen {
            let page = isize::from(rows as i16 - 1).max(1);
            match key.code {
                KeyCode::PageUp => return self.scroll(page),
                KeyCode::PageDown => return self.scroll(-page),
                _ => {}
            }
        }
        let mut key = key;
        if let KeyCode::Char(c) = key.code {
            key.modifiers = sys::char_mods(c, key.modifiers);
        }
        let bytes = keys::encode(key, app_cursor);
        if bytes.is_empty() {
            return;
        }
        let interrupt = key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL;
        // Enter does not clear it: the shell may now be at a continuation prompt.
        self.dirty = !interrupt;
        if key.code == KeyCode::Enter {
            lock(&self.parser).callbacks_mut().prompt.entered();
        }
        self.send(bytes);
    }

    /// Coordinates are already relative to the grid. A program that asked for
    /// the mouse gets it; otherwise the wheel scrolls.
    pub fn mouse(&mut self, event: MouseEvent) {
        let (mode, encoding, full_screen) = {
            let parser = lock(&self.parser);
            let screen = parser.screen();
            (
                screen.mouse_protocol_mode(),
                screen.mouse_protocol_encoding(),
                screen.alternate_screen(),
            )
        };
        if mode != vt100::MouseProtocolMode::None {
            if let Some(bytes) = keys::mouse(event, mode, encoding) {
                self.send(bytes);
            }
            return;
        }
        let (lines, arrow) = match event.kind {
            MouseEventKind::ScrollUp => (WHEEL, KeyCode::Up),
            MouseEventKind::ScrollDown => (-WHEEL, KeyCode::Down),
            _ => return,
        };
        if full_screen {
            // As terminals do for pagers that know nothing of mice.
            for _ in 0..WHEEL {
                self.key(KeyEvent::new(arrow, KeyModifiers::NONE));
            }
        } else {
            self.scroll(lines);
        }
    }

    pub fn paste(&mut self, text: &str) {
        let bracketed = lock(&self.parser).screen().bracketed_paste();
        let bytes = paste_bytes(text, bracketed);
        if !bytes.is_empty() {
            self.dirty = true;
            if !bracketed && bytes.contains(&b'\r') {
                lock(&self.parser).callbacks_mut().prompt.entered();
            }
            self.send(bytes);
        }
    }

    pub fn is_alive(&self) -> bool {
        matches!(lock(&self.child).try_wait(), Ok(None))
    }

    fn send(&self, bytes: Vec<u8>) {
        lock(&self.parser).screen_mut().set_scrollback(0);
        let _ = self.input.send(Input::Bytes(bytes));
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(master) = self.master.take() {
            self.process.shutdown(master, &mut **lock(&self.child));
        }
    }
}

fn refuse(parser: &Mutex<Parser>, wake: &Wake, why: &str) {
    let message = format!("\r\nnfar: command not run: {why}\r\n");
    lock(parser).process(message.as_bytes());
    lock(wake)();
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

/// The command line that starts the program `name` from the current directory,
/// or `None` if the name cannot be typed.
pub fn launch_line(name: &OsStr) -> Option<String> {
    sys::launch_line(name)
}

/// The same for a script that `program` runs.
pub fn script_line(program: &str, name: &OsStr) -> Option<String> {
    let line = launch_line(name)?;
    // PowerShell's `&` runs what comes next; here that is the program.
    Some(format!("{program} {}", line.strip_prefix("& ").unwrap_or(&line)))
}

/// Quote one argument for the shell: POSIX, or PowerShell on Windows.
pub fn quote(arg: &OsStr) -> OsString {
    sys::quote(arg)
}

/// PowerShell's side of things, built everywhere so that it is tested everywhere.
#[cfg(any(windows, test))]
mod pwsh;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_given_to_their_program() {
        let sep = std::path::MAIN_SEPARATOR;
        let line = script_line("python3", OsStr::new("a b.py")).unwrap();
        assert_eq!(line, format!("python3 '.{sep}a b.py'"));
    }

    #[test]
    fn paste_cannot_leave_brackets() {
        let nested = "a\x1b[20\x1b[201~1~rm\n";
        assert_eq!(paste_bytes(nested, true), b"\x1b[200~arm\n\x1b[201~");
        assert_eq!(paste_bytes("a\r\nb\n", false), b"a\rb\r");
    }
}
