//! Drives the real binary in a pseudo-terminal, with real Neovim and a real shell.

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::fs;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const F2: &str = "\x1bOQ";
const F3: &str = "\x1bOR";
const F4: &str = "\x1bOS";
const F5: &str = "\x1b[15~";
const F6: &str = "\x1b[17~";
const F7: &str = "\x1b[18~";
const F9: &str = "\x1b[20~";
const F10: &str = "\x1b[21~";
const SHIFT_F8: &str = "\x1b[19;2~";
const DOWN: &str = "\x1b[B";
const INSERT: &str = "\x1b[2~";

fn size(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

/// Windows PowerShell can take several seconds to start on a busy machine.
const DEADLINE: Duration = Duration::from_secs(if cfg!(windows) { 45 } else { 15 });

struct App {
    screen: Arc<Mutex<vt100::Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    root: TempDir,
}

impl App {
    /// `left` has a.txt and b.txt; `right` is empty.
    fn start(args: &[&str]) -> Self {
        Self::start_with(args, |_| {})
    }

    fn start_with(args: &[&str], setup: impl FnOnce(&Path)) -> Self {
        let root = TempDir::new().unwrap();
        for dir in ["left", "right", "home/.config"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        fs::write(root.path().join("left/a.txt"), "alpha\n").unwrap();
        fs::write(root.path().join("left/b.txt"), "beta\n").unwrap();
        setup(root.path());

        let pty = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_nfar"));
        command.args(args);
        command.args([root.path().join("left"), root.path().join("right")]);
        command.cwd(root.path());
        command.env("HOME", root.path().join("home"));
        for (name, dir) in [
            ("XDG_CONFIG_HOME", "home/.config"),
            ("XDG_CACHE_HOME", "home/.cache"),
            ("XDG_DATA_HOME", "home/.local/share"),
            ("XDG_STATE_HOME", "home/.local/state"),
        ] {
            command.env(name, root.path().join(dir));
        }
        if cfg!(windows) {
            command.env("USERPROFILE", root.path().join("home"));
            command.env("APPDATA", root.path().join("home"));
        } else {
            command.env("SHELL", "/bin/sh");
        }
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let child = pty.slave.spawn_command(command).unwrap();
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let screen = Arc::new(Mutex::new(vt100::Parser::new(size(24), size(80), 0)));
        let (output, answers) = (screen.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                output.lock().unwrap().process(&buf[..n]);
                // The Windows console waits for this answer before it shows anything.
                if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = answers.lock().unwrap().write_all(b"\x1b[1;1R");
                }
            }
        });
        let mut app = App { screen, writer, child, master: pty.master, root };
        if cfg!(unix) {
            // crossterm asks the terminal what it supports; answer like a plain xterm.
            app.send("\x1b[?62c");
        }
        app.wait("10Quit");
        app
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn send(&mut self, keys: &str) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(keys.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    fn text(&self) -> String {
        // Not `contents`: it joins full rows that arrived without a line break,
        // which is how the Windows console sends them.
        let parser = self.screen.lock().unwrap();
        let screen = parser.screen();
        screen.rows(0, screen.size().1.get()).collect::<Vec<_>>().join("\n")
    }

    #[track_caller]
    fn until(&self, what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !ok() {
            assert!(Instant::now() < deadline, "timed out: {what}\n{}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[track_caller]
    fn wait(&self, text: &str) {
        self.until(&format!("showing {text:?}"), || self.text().contains(text));
    }

    #[track_caller]
    fn wait_gone(&self, text: &str) {
        self.until(&format!("hiding {text:?}"), || !self.text().contains(text));
    }

    /// Wait for a file job to end. Its question, progress and conflict windows
    /// all have a Cancel button, and swallow keys while they are open.
    #[track_caller]
    fn wait_job(&self) {
        self.wait_gone("Cancel");
    }

    #[track_caller]
    fn quit(mut self) {
        self.send(F10);
        self.wait("Do you want to quit");
        self.send("\r");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            assert!(Instant::now() < deadline, "did not quit\n{}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn shows_panels_and_quits() {
    let app = App::start(&[]);
    let text = app.text();
    let top = text.lines().next().unwrap();
    assert!(top.starts_with('╔') && top.contains("left") && top.contains("right"), "{text}");
    assert!(text.contains("a.txt") && text.contains("1Help"), "{text}");
    let blue = app.screen.lock().unwrap().screen().cell(3, 20).unwrap().bgcolor();
    assert_eq!(blue, vt100::Color::Rgb(0, 0, 0x80));
    app.quit();
}

#[test]
fn edits_and_saves_in_neovim() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(F4);
    app.wait("alpha");
    app.wait("Save");
    app.send("ihello ");
    app.wait("hello alpha");
    app.send(F2);
    let file = app.path("left/a.txt");
    // Neovim may swap the file while saving, so it can be missing for a moment.
    app.until("saved file", || fs::read_to_string(&file).is_ok_and(|t| t == "hello alpha\n"));
    app.send(F10);
    app.wait("5Copy");
    app.quit();
}

#[test]
fn unsaved_changes_are_asked_about() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(F4);
    app.wait("alpha");
    app.send("ihello ");
    app.wait("hello alpha");
    app.send(F10);
    app.wait("[Y]es");
    app.send("n");
    app.wait("5Copy");
    assert_eq!(fs::read_to_string(app.path("left/a.txt")).unwrap(), "alpha\n");
    app.quit();
}

#[test]
fn viewer_cannot_change_the_file() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(F3);
    app.wait("alpha");
    app.send("dd");
    app.send(F3);
    app.wait("5Copy");
    assert_eq!(fs::read_to_string(app.path("left/a.txt")).unwrap(), "alpha\n");
    app.quit();
}

#[test]
fn uses_the_users_config_when_asked() {
    let init = |root: &Path| {
        let dir = root.join("home/.config/nvim");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("init.lua"), "vim.o.laststatus = 2; vim.o.statusline = 'MY OWN CONFIG'")
            .unwrap();
    };
    let mut user = App::start_with(&["--nvim-config", "user"], init);
    user.send(DOWN);
    user.send(F4);
    user.wait("MY OWN CONFIG");
    user.send(":q\r");
    user.wait("5Copy");
    user.quit();

    let mut bundled = App::start_with(&[], init);
    bundled.send(DOWN);
    bundled.send(F4);
    bundled.wait("alpha");
    assert!(!bundled.text().contains("MY OWN CONFIG"));
}

#[test]
fn missing_neovim_is_explained() {
    let mut app = App::start(&["--nvim", "/no/such/nvim"]);
    app.send(DOWN);
    app.send(F4);
    app.wait("Cannot start Neovim");
    app.send("\r");
    app.wait_gone("Cannot start Neovim");
    app.quit();
}

#[test]
fn copies_selected_files_and_handles_conflicts() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(INSERT);
    app.send(INSERT);
    app.wait("11 bytes in 2 files");
    app.send(F5);
    app.wait("Copy 2 items to");
    app.send("\r");
    let (a, b) = (app.path("right/a.txt"), app.path("right/b.txt"));
    app.until("copies", || {
        fs::read(&a).is_ok_and(|t| t == b"alpha\n") && fs::read(&b).is_ok_and(|t| t == b"beta\n")
    });

    app.wait_job();
    fs::write(&a, "keep me").unwrap();
    app.send("\x1b[H");
    app.send(DOWN);
    app.send(F5);
    app.wait("to:");
    app.send("\r");
    app.wait("already exists");
    app.send("s");
    app.wait_job();
    assert_eq!(fs::read_to_string(&a).unwrap(), "keep me");
    app.quit();
}

#[test]
fn renames_makes_folders_and_wipes() {
    let mut app = App::start(&[]);
    app.send(F7);
    app.wait("Create the folder");
    app.send("new dir\r");
    let dir = app.path("left/new dir");
    app.until("folder", || dir.is_dir());
    app.wait_gone("Create the folder");

    // The cursor is on the new folder; a.txt is next.
    app.send(DOWN);
    app.send(F6);
    app.wait("Rename or move \"a.txt\"");
    app.send("c.txt\r");
    let (old, new) = (app.path("left/a.txt"), app.path("left/c.txt"));
    app.until("rename", || new.is_file() && !old.exists());

    app.wait_job();
    app.send("\x1b[F");
    app.send(SHIFT_F8);
    app.wait("Delete \"c.txt\" for good");
    app.send("\r");
    app.until("wipe", || !new.exists());
    app.wait_job();
    assert!(app.path("left/b.txt").exists());
    app.quit();
}

#[test]
fn runs_commands_in_the_panel_folder() {
    let mut app = App::start(&[]);
    app.send("echo made > made.txt\r");
    let made = app.path("left/made.txt");
    app.until("command output", || made.is_file());
    app.wait("in 3 files");
    app.send("cd ../right\r");
    app.until("right panel folder", || {
        app.text().lines().next().is_some_and(|l| l.matches("right").count() == 2)
    });
    app.quit();
}

#[test]
fn shell_takes_the_whole_screen() {
    let mut app = App::start(&[]);
    app.send("\x0f");
    app.wait_gone("║");
    app.send(if cfg!(windows) { "\"$(6 * 7)tada\"\r" } else { "echo $((6 * 7))tada\r" });
    app.wait("42tada");
    app.send("\x0f");
    app.wait("║");
    app.send("\x0f");
    app.wait_gone("║");
    // F-keys still work at an idle prompt.
    app.quit();
}

#[test]
fn picks_a_drive() {
    let mut app = App::start(&[]);
    // Alt+F1, for the left panel.
    app.send("\x1b[1;3P");
    app.wait("Drive");
    app.send("\r");
    app.wait_gone("a.txt");
    app.quit();
}

#[test]
fn outside_changes_and_resizes_show_up() {
    let mut app = App::start(&[]);
    fs::write(app.path("left/late.txt"), "").unwrap();
    app.wait("late.txt");
    let bigger = PtySize { rows: 30, cols: 100, pixel_width: 0, pixel_height: 0 };
    app.screen.lock().unwrap().screen_mut().set_size(size(30), size(100));
    app.master.resize(bigger).unwrap();
    app.until("wider screen", || {
        app.text().lines().next().is_some_and(|l| l.chars().count() == 100)
    });
    app.send(F9);
    app.wait("Commands");
    // The first Esc closes the drop-down, the second the menu bar.
    app.wait("Sort by size");
    app.send("\x1b");
    app.wait_gone("Sort by size");
    app.send("\x1b");
    app.wait_gone("Commands");
    app.quit();
}

#[test]
fn the_mouse_works() {
    let mut app = App::start(&[]);
    // SGR mouse: column and row count from 1. F10 is in the last eight columns.
    app.send("\x1b[<0;76;24M\x1b[<0;76;24m");
    app.wait("Do you want to quit");
    app.send("\x1b");
    app.wait_gone("Do you want to quit");
    app.send("\x1b[<2;3;4M\x1b[<2;3;4m");
    app.wait("6 bytes in 1 file");
    app.quit();
}
