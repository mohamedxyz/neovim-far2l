//! Drives the real binary in a pseudo-terminal, with real Neovim and a real shell.

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::ffi::OsStr;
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
const F8: &str = "\x1b[19~";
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
    root: Arc<TempDir>,
}

impl App {
    /// `left` has a.txt and b.txt; `right` is empty.
    fn start(args: &[&str]) -> Self {
        Self::start_with(args, |_| {})
    }

    fn start_reviewing(setup: impl FnOnce(&Path)) -> Self {
        Self::start_with(&["--review"], setup)
    }

    fn start_with(args: &[&str], setup: impl FnOnce(&Path)) -> Self {
        let root = TempDir::new().unwrap();
        for dir in ["left", "right", "home/.config"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        fs::write(root.path().join("left/a.txt"), "alpha\n").unwrap();
        fs::write(root.path().join("left/b.txt"), "beta\n").unwrap();
        setup(root.path());
        let dirs = [root.path().join("left"), root.path().join("right")];
        let mut args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        args.extend(dirs.iter().map(|d| d.as_os_str()));
        Self::launch(Arc::new(root), "", &args)
    }

    /// Start in the folder `cwd` of an `App` that has quit.
    fn launch(root: Arc<TempDir>, cwd: &str, args: &[&OsStr]) -> Self {
        let reviews = args.contains(&OsStr::new("--review"));
        let pty = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_nfar"));
        command.args(args);
        command.cwd(root.path().join(cwd));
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
            command.env("LOCALAPPDATA", root.path().join("home"));
        } else {
            command.env("SHELL", "/bin/sh");
        }
        // A stand-in that needs no network; see `ssh_server`.
        let ssh = root.path().join("ssh");
        if ssh.exists() {
            command.env("NFAR_SSH", ssh);
        }
        // Programs that stand in for the real ones.
        let stand_ins = root.path().join("bin");
        if stand_ins.exists() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let both = std::iter::once(stand_ins).chain(std::env::split_paths(&path));
            command.env("PATH", std::env::join_paths(both).unwrap());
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
        app.wait(if reviews { "10Close" } else { "10Quit" });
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
    /// Returns the folder with everything in it, to look at or start again in.
    fn quit(mut self) -> Arc<TempDir> {
        self.send(F10);
        self.wait("Do you want to quit");
        self.send("\r");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                return self.root.clone();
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

/// The folder named in the title of the left panel.
fn left_title(app: &App) -> String {
    app.text().lines().next().unwrap_or_default().split('╗').next().unwrap_or_default().to_owned()
}

fn settings(text: &'static str) -> impl FnOnce(&Path) {
    move |root: &Path| {
        // Windows looks in APPDATA, which the tests point at the home folder,
        // unless XDG_CONFIG_HOME is set, which it is.
        let dir = root.join("home/.config/nfar");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }
}

/// An opener that writes down what it was given, and fails.
#[cfg(unix)]
fn noting_opener(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let opener = root.join("opener");
    fs::write(&opener, "#!/bin/sh\necho \"$1\" >\"$HOME/opened\"\nexit 3\n").unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
    settings("")(root);
    let config = format!("opener = '{}'\n", opener.display());
    fs::write(root.join("home/.config/nfar/config.toml"), config).unwrap();
}

#[cfg(unix)]
#[test]
fn enter_runs_programs_and_scripts() {
    use std::os::unix::fs::PermissionsExt;
    let mut app = App::start_with(&[], |root| {
        let scripts = [
            // May be run, but is no program: for the desktop.
            ("a.txt", "touch ran_a\n", 0o777),
            ("b.txt", "#!/bin/sh\ntouch ran_b\n", 0o777),
            // A script that nobody marked as a program.
            ("c d.sh", "touch ran_c\n", 0o644),
        ];
        for (name, text, mode) in scripts {
            let path = root.join("left").join(name);
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        }
        noting_opener(root);
    });
    app.send(DOWN);
    app.send("\r");
    app.wait("Cannot open");
    app.send("\r");
    app.wait_gone("Cannot open");
    assert!(app.path("home/opened").exists());
    for ran in ["ran_b", "ran_c"] {
        app.send(DOWN);
        app.send("\r");
        app.until(ran, || app.path("left").join(ran).exists());
        app.wait(ran);
        app.wait("5Copy");
    }
    assert!(!app.path("left/ran_a").exists());
    app.quit();
}

#[cfg(unix)]
#[test]
fn other_files_go_to_the_desktop() {
    let mut app = App::start_with(&[], |root| {
        fs::write(root.join("left/0 pic.png"), b"\x89PNG\r\n\x1a\n\0\0").unwrap();
        fs::write(root.join("left/1.txt"), "words\n").unwrap();
        noting_opener(root);
    });
    let opened = app.path("home/opened");
    for name in ["0 pic.png", "1.txt"] {
        let path = app.path("left").join(name);
        app.send(DOWN);
        app.send("\r");
        app.until("the opener", || {
            fs::read_to_string(&opened).is_ok_and(|t| t == format!("{}\n", path.display()))
        });
        app.wait("Cannot open");
        app.send("\r");
        app.wait_gone("Cannot open");
    }
    app.quit();
}

/// Ctrl with one of h, j, k and l, as terminals send it. Windows would take the
/// plain byte of Ctrl+J for Ctrl+Enter; its terminals send whole key events:
/// key, scan code, character, down or up, Ctrl, count.
fn ctrl(key: char) -> String {
    let n = "hjkl".find(key).unwrap();
    let byte = key as usize - 0x60;
    if !cfg!(windows) {
        return char::from(byte as u8).to_string();
    }
    let (code, scan) = (key.to_ascii_uppercase() as usize, 35 + n);
    [1, 0].map(|down| format!("\x1b[{code};{scan};{byte};{down};8;1_")).concat()
}

/// The file under the cursor is named in the panel's last line.
#[test]
fn ctrl_and_hjkl_move_like_the_arrows() {
    let mut app = App::start_with(&[], |root| {
        for i in 10..60 {
            fs::write(root.join(format!("left/n{i}")), "").unwrap();
        }
    });
    let at = |app: &App| {
        let text = app.text();
        let line = text.lines().rfind(|l| l.starts_with('║')).unwrap_or_default();
        line.chars().take(39).collect::<String>()
    };
    for (key, arrow) in [('j', DOWN), ('l', "\x1b[C"), ('k', "\x1b[A"), ('h', "\x1b[D")] {
        // From one place, the letter and the arrow lead to one file.
        let mut ends = Vec::new();
        for press in [&ctrl(key), arrow] {
            app.send("\x1b[H");
            app.send(&DOWN.repeat(25));
            std::thread::sleep(Duration::from_millis(300));
            let before = at(&app);
            app.send(press);
            app.until("a move", || at(&app) != before);
            ends.push(at(&app));
        }
        assert_eq!(ends[0], ends[1], "{key:?}");
    }
    app.quit();
}

#[test]
fn panels_and_shell_follow_each_other() {
    let mut app = App::start_with(&[], |root| fs::create_dir(root.join("left/sub")).unwrap());
    app.send("\x0f");
    app.wait_gone("║");
    app.send("cd sub\r");
    app.send(if cfg!(windows) { "\"at$(1 + 1)\"\r" } else { "echo at$((1 + 1))\r" });
    app.wait("at2");
    // The prompt comes just after.
    std::thread::sleep(Duration::from_millis(500));
    app.send("\x0f");
    app.until("the panel in sub", || left_title(&app).contains("sub"));

    // Now the panel moves, by its own command line.
    app.send("cd ../../right\r");
    app.until("the panel in right", || left_title(&app).contains("right"));
    app.send("\x0f");
    app.wait_gone("║");
    app.send("echo x > here.txt\r");
    let here = app.path("right/here.txt");
    app.until("a file in right", || here.is_file());
    app.quit();
}

#[test]
fn jobs_run_in_the_background_and_queue_up() {
    // Must still be on its way when the second copy joins the queue.
    let size = if cfg!(windows) { 1 << 30 } else { 200 << 20 };
    let mut app = App::start_with(&[], |root| {
        let big = fs::File::create(root.join("left/0.bin")).unwrap();
        big.set_len(size).unwrap();
        fs::write(root.join("right/a.txt"), "keep me").unwrap();
    });
    app.send(DOWN);
    app.send(F5);
    app.wait("Copy \"0.bin\" to");
    // The second key arrives while the first is still being acted on.
    app.send("\rb");
    app.wait_job();
    app.send(DOWN);
    app.send(F5);
    app.wait("Copy \"a.txt\" to");
    app.send("\r");
    // Its question does not get in the way until asked for.
    app.wait("Copy has a question: Ctrl-B");
    assert_eq!(app.path("right/0.bin").metadata().unwrap().len(), size);
    app.send("echo typing on");
    app.wait("echo typing on");
    app.send(F10);
    app.wait("will be cancelled");
    // Enter means No here.
    app.send("\r");
    app.wait_gone("will be cancelled");
    app.send("\x02");
    app.wait("already exists");
    app.send("o");
    let copy = app.path("right/a.txt");
    app.until("the copy", || fs::read(&copy).is_ok_and(|t| t == b"alpha\n"));
    app.wait_gone("has a question");
    // Quitting any earlier would ask about the job.
    app.wait_gone("% ");
    app.quit();
}

#[test]
fn quitting_mid_copy_leaves_nothing_behind() {
    let mut app = App::start_with(&[], |root| {
        let big = fs::File::create(root.join("left/0.bin")).unwrap();
        big.set_len(400 << 20).unwrap();
    });
    app.send(DOWN);
    app.send(F5);
    app.wait("Copy \"0.bin\" to");
    app.send("\rb");
    // Quits whether or not the copy has finished by now.
    app.send(F10);
    app.send("y");
    let deadline = Instant::now() + DEADLINE;
    while app.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "did not quit\n{}", app.text());
        std::thread::sleep(Duration::from_millis(10));
    }
    let left: Vec<_> =
        fs::read_dir(app.path("right")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.is_empty() || left == ["0.bin"], "{left:?}");
}

#[cfg(unix)]
#[test]
fn quitting_names_what_is_still_running() {
    let mut app = App::start(&[]);
    app.send("sleep 30\r");
    app.wait_gone("║");
    app.send("\x0f");
    app.wait("║");
    app.send(F10);
    app.wait("will be stopped");
    if cfg!(target_os = "linux") {
        app.wait("sleep 30");
    }
    // Enter means No here.
    app.send("\r");
    app.wait_gone("will be stopped");
    app.send(F10);
    app.wait("will be stopped");
    app.send("y");
    let deadline = Instant::now() + DEADLINE;
    while app.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "did not quit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn shell_output_opens_in_neovim() {
    let mut app = App::start(&[]);
    app.send("\x0f");
    app.wait_gone("║");
    app.send(if cfg!(windows) {
        "1..60 | % { \"line $_.\" }\r"
    } else {
        "i=0; while [ $i -lt 60 ]; do i=$((i+1)); echo line $i.; done\r"
    });
    app.wait("line 60.");
    std::thread::sleep(Duration::from_millis(500));
    // Shift+F2
    app.send("\x1b[1;2Q");
    app.wait("nfar-shell-");
    app.wait("line 60.");
    app.send("/line 1[.]\r");
    app.wait("line 1.");
    app.send(F3);
    // Back in the shell, not in the panels.
    app.wait("5Copy");
    assert!(!app.text().contains('║'), "{}", app.text());
    app.quit();
}

#[test]
fn keys_can_be_changed() {
    let change = settings("[keys]\n\"ctrl-g\" = \"make_folder\"\nf7 = \"none\"\nf11 = \"quit\"\n");
    let mut app = App::start_with(&[], change);
    assert!(!app.text().contains("MkFold"), "{}", app.text());
    app.send(F7);
    app.send("\x07");
    app.wait("Create the folder");
    app.send("\x1b");
    app.wait_gone("Create the folder");
    app.send(F9);
    app.wait("Commands");
    app.send("\x1b[C");
    app.wait("Ctrl-G");
    app.send("\x1b");
    app.wait_gone("Ctrl-G");
    app.send("\x1b");
    app.wait_gone("Commands");
    app.quit();
}

#[test]
fn chooses_files_for_other_programs() {
    let picked = TempDir::new().unwrap();
    let list = picked.path().join("list");
    let mut app = App::start(&["--choose", list.to_str().unwrap()]);
    app.send(DOWN);
    app.send(INSERT);
    app.send(INSERT);
    app.wait("in 2 files");
    app.send(F4);
    app.until("the list", || fs::read(&list).is_ok_and(|l| l.ends_with(b"\0")));
    let list = fs::read_to_string(&list).unwrap();
    let names: Vec<_> = list.split_terminator('\0').map(PathBuf::from).collect();
    assert_eq!(names, [app.path("left/a.txt"), app.path("left/b.txt")]);
}

const CTRL_F: &str = "\x06";
const CTRL_G: &str = "\x07";
const CTRL_P: &str = "\x10";

/// A small project below the left panel's folder.
fn project(root: &Path) {
    for (name, text) in [
        ("src/deep/engine_room.rs", "fn main() {\n    let needle = 1;\n}\n"),
        ("src/other.rs", "// needle in a comment\n// NEEDLE\n"),
        ("built/engine_room.rs", "needle\n"),
        (".gitignore", "/built\n"),
    ] {
        let path = root.join("left").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

#[test]
fn finds_a_file_by_a_few_letters() {
    let mut app = App::start_with(&[], project);
    app.send(CTRL_P);
    app.wait("Find a file");
    // In one go, as people type.
    app.send("enroom\r");
    app.wait_gone("Find a file");
    app.until("the folder", || left_title(&app).contains("deep"));
    app.send(CTRL_P);
    app.wait("Find a file");
    app.send("nothinglikethis\r");
    app.wait("nothinglikethis");
    app.wait("0 of ");
    app.send("\x1b");
    app.wait_gone("Find a file");
    // The cursor is on the file.
    app.send(F4);
    app.wait("let needle");
    app.send(F10);
    app.wait("5Copy");
    app.quit();
}

#[test]
fn searches_in_files_and_opens_at_the_line() {
    let mut app = App::start_with(&[], project);
    app.send(CTRL_F);
    app.wait("Search in files");
    app.send("needle\r");
    app.wait("3 lines");
    app.wait("let needle = 1;");
    assert!(!app.text().contains("built/"), "{}", app.text());
    // Enter on every hit: the editor comes up, and the list is back afterwards.
    app.send("\r");
    app.wait("Line ");
    app.wait("eedle");
    app.send(F10);
    app.wait("3 lines");
    app.send("\t");
    app.wait_gone("3 lines");
    app.until("the folder", || left_title(&app).contains("src"));

    // What was typed is still there; a bad expression is explained.
    app.send(CTRL_F);
    app.wait("needle");
    app.send("(\x1br\r");
    app.wait("Cannot search");
    app.send("\r");
    app.wait_gone("Cannot search");
    app.quit();
}

#[test]
fn search_puts_the_cursor_on_the_match() {
    let mut app = App::start_with(&[], project);
    app.send(CTRL_F);
    app.wait("Search in files");
    app.send("let needle\r");
    app.wait("1 line in");
    app.send("\r");
    app.wait("Line 2/3");
    app.wait("Col 5");
    app.send(F10);
    app.wait("1 line in");
    app.send("\x1b");
    app.wait_gone("1 line in");
    app.quit();
}

#[test]
fn remembers_folders_commands_and_sorting() {
    let mut app = App::start_with(&[], |root| {
        fs::create_dir_all(root.join("left/faraway/spot")).unwrap();
    });
    app.send("cd faraway/spot\r");
    app.until("the folder", || left_title(&app).contains("spot"));
    // Ctrl+D
    app.send("\x04");
    app.wait("Bookmarked:");
    app.send("\r");
    app.wait_gone("Bookmarked:");
    app.send("echo remember-me\r");
    app.wait_gone("║");
    app.wait("║");
    app.send("cd ..\r");
    app.until("the parent", || !left_title(&app).contains("spot"));
    // Ctrl+F5: by date
    app.send("\x1b[15;5~");
    let root = app.quit();

    let mut app = App::launch(root, "left", &[]);
    app.send("\x05");
    app.wait("cd ..");
    app.send("\x05");
    app.wait("echo remember-me");
    app.send("\x1b");
    app.wait_gone("echo remember-me");
    app.send(CTRL_G);
    app.wait("Folders");
    app.wait("bookmark");
    app.send("spot\r");
    app.wait_gone("Folders");
    app.until("the bookmark", || left_title(&app).contains("spot"));
    app.quit();
}

#[test]
fn brings_back_the_panels_when_started_at_home() {
    let mut app = App::start_with(&[], |root| {
        fs::create_dir_all(root.join("left/one")).unwrap();
        fs::create_dir_all(root.join("right/two")).unwrap();
    });
    app.send("cd one\r");
    app.until("one", || left_title(&app).contains("one"));
    app.send("\t");
    app.send("cd two\r");
    app.wait("two ═");
    let root = app.quit();
    let app = App::launch(root, "home", &[]);
    app.wait("one ═");
    app.wait("two ═");
    let root = app.quit();
    // Anywhere else, the left panel shows where one is.
    let app = App::launch(root, "left", &[]);
    app.until("the current folder", || left_title(&app).contains("left ═"));
    app.wait("two ═");
    app.quit();
}

#[test]
fn leaves_word_of_the_last_folder() {
    let place = TempDir::new().unwrap();
    let file = place.path().join("cd");
    let mut app = App::start_with(&["--cd-file", file.to_str().unwrap()], |root| {
        fs::create_dir(root.join("left/sub")).unwrap();
    });
    app.send("cd sub\r");
    app.until("the folder", || left_title(&app).contains("sub"));
    let root = app.quit();
    let sub = root.path().join("left/sub");
    assert_eq!(PathBuf::from(fs::read_to_string(&file).unwrap()), sub);
}

const F12: &str = "\x1b[24~";
const ALT_D: &str = "\x1bd";
const ALT_G: &str = "\x1bg";
const CTRL_Q: &str = "\x11";
const CTRL_Z: &str = "\x1a";
const SHIFT_F6: &str = "\x1b[17;2~";

fn git(dir: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
}

fn repository(root: &Path) {
    let left = root.join("left");
    git(&left, &["init", "-q"]);
    git(&left, &["add", "."]);
    git(&left, &["commit", "-qm", "first"]);
    fs::write(left.join("a.txt"), "changed\n").unwrap();
    fs::write(left.join("new.txt"), "new\n").unwrap();
}

#[test]
fn git_shows_in_the_panels_and_compares() {
    let mut app = App::start_with(&[], repository);
    app.wait(" main * ");
    app.until("the marks", || {
        let text = app.text();
        let marked = |name: &str, mark| {
            text.lines().any(|l| l.contains(name) && l.split('│').next().unwrap().contains(mark))
        };
        marked("a.txt", '*') && marked("new.txt", '?') && !marked("b.txt", '*')
    });
    // A commit from the shell shows when the panels come back.
    app.send(ALT_G);
    app.wait("main since last commit");
    app.wait("1- alpha");
    app.wait("1+ changed");
    // What can't be had leaves what there was.
    for _ in 0..2 {
        app.send(F6);
        app.wait("Changes since");
        app.send("s");
        app.wait("no main or master");
        app.send("\r");
        app.wait_gone("no main or master");
        app.wait("1+ changed");
    }
    // Into the lines, and from there to Neovim.
    app.send("\r");
    app.wait_gone("reviewed");
    app.send("\r");
    app.wait_gone("10Close");
    app.wait("alpha");
    app.wait("changed");
    app.send(F10);
    app.wait("10Close");
    app.send("p");
    app.wait("5Copy");
    // The cursor is on the file that was picked.
    app.send(ALT_D);
    app.wait("alpha");
    app.send(F10);
    app.wait("5Copy");
    app.send("git checkout -q a.txt\r");
    app.wait_gone("║");
    app.wait("║");
    app.until("the marks to go", || {
        !app.text().lines().any(|l| l.contains("a.txt") && l.contains('*'))
    });
    app.quit();
}

/// Work of an agent on a branch: one commit, and something not committed yet.
fn agents_work(root: &Path) {
    let left = root.join("left");
    let lines: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    fs::write(left.join("c.txt"), &lines).unwrap();
    git(&left, &["init", "-q"]);
    // For the git that nfar runs, too.
    git(&left, &["config", "core.autocrlf", "false"]);
    git(&left, &["add", "."]);
    git(&left, &["commit", "-qm", "first"]);
    git(&left, &["checkout", "-qb", "agent"]);
    fs::write(left.join("b.txt"), "beta\ngamma\n").unwrap();
    git(&left, &["commit", "-qam", "Add gamma"]);
    fs::write(left.join("c.txt"), lines.replace(" 3\n", " three\n").replace(" 25\n", " 5²\n"))
        .unwrap();
    git(&left, &["worktree", "add", "-q", "-b", "other", "../tree", "main"]);
}

#[test]
fn a_review_reads_rejects_and_notes() {
    let mut app = App::start_reviewing(agents_work);
    app.wait("agent since main");
    app.wait("0 of 2 reviewed");
    app.wait("2+ gamma");
    // Reviewed: on to the next one.
    app.send(" ");
    app.wait("1 of 2 reviewed");
    app.wait("3+ line three");

    // The last of the two changes in it.
    let file = app.path("left/c.txt");
    let is = |changed: &[(&str, &str)]| {
        let mut text: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        for (from, to) in changed {
            text = text.replace(&format!(" {from}\n"), &format!(" {to}\n"));
        }
        fs::read_to_string(&file).is_ok_and(|t| t == text)
    };
    assert!(is(&[("3", "three"), ("25", "5²")]));
    app.send("\r");
    app.wait_gone("reviewed");
    app.send("]");
    app.send(F8);
    app.wait("Put back this one change? +1 -1");
    app.send("\r");
    app.until("the change to go", || is(&[("3", "three")]));
    app.wait_gone("5²");
    app.wait_gone("Reading");
    app.send("u");
    app.until("the change to come back", || is(&[("3", "three"), ("25", "5²")]));
    app.wait("5²");
    app.wait_gone("Reading");

    // A note on the line, in a file for the agent.
    app.send("[\x1b[B\x1b[B\x1b[B");
    app.send("n");
    app.wait("About: line 3");
    app.send("Say 3\r");
    app.wait_gone("About:");
    app.wait("Say 3");
    app.send(F5);
    app.wait("1 note");
    app.send("s");
    app.wait("from the top of");
    app.send("\r");
    app.wait("Do you still need them");
    app.send("\r");
    app.wait_gone("Do you still");
    let notes = fs::read_to_string(app.path("left/review-notes.md")).unwrap();
    assert!(notes.contains("## c.txt\n\n- Removed line 3, `line 3`: Say 3\n"), "{notes}");

    // While the user reads, the agent goes on.
    // In one step: nfar refuses to touch a file that it saw half written.
    fs::write(app.path("b.new"), "beta\ndelta\n").unwrap();
    fs::rename(app.path("b.new"), app.path("left/b.txt")).unwrap();
    app.send("\x1b");
    app.wait("0 of 3 reviewed, 1 note");
    // The whole file. The commit stays as it is.
    app.send("\x1b[H");
    app.wait("2+ delta");
    app.send(F8);
    app.wait("All its changes since main go.");
    app.send("\r");
    let rejected = app.path("left/b.txt");
    app.until("the old version", || fs::read(&rejected).is_ok_and(|t| t == b"beta\n"));
    app.wait("of 2 reviewed, 1 note");
    app.send("\x1b");
    app.wait("5Copy");

    // What was noted is still there.
    app.send(ALT_G);
    app.wait("of 2 reviewed, 1 note");
    app.send(F7);
    app.wait("other, no changes");
    app.send("\x1b");
    app.wait_gone("other, no changes");
    app.send(F6);
    app.wait("Changes since");
    app.send("l");
    app.wait("agent since last commit");
    app.send(F10);
    app.wait("5Copy");
    app.quit();
}

#[test]
fn a_review_needs_a_repository() {
    let mut app = App::start(&[]);
    app.send(ALT_G);
    app.wait("not in a Git repository");
    app.send("\r");
    app.wait("5Copy");
    app.quit();
}

#[test]
fn the_editor_stays_open_behind_the_panels() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(F4);
    app.wait("alpha");
    app.send("iNOTSAVED ");
    app.wait("NOTSAVED alpha");
    app.send(F12);
    app.wait("5Copy");
    // Another file goes to the same Neovim.
    app.send(DOWN);
    app.send(F4);
    app.wait("beta");
    app.send(F12);
    app.wait("5Copy");
    app.send(F12);
    app.wait("beta");
    app.send(F12);
    app.wait("5Copy");
    app.send(F10);
    app.wait("Not saved, and will be lost: a.txt");
    // Enter means No here.
    app.send("\r");
    app.wait_gone("Not saved");
    app.send(F12);
    app.wait("beta");
    app.send(":buffer 1\r");
    app.wait("NOTSAVED alpha");
    app.send(F2);
    let file = app.path("left/a.txt");
    app.until("the file to be saved", || fs::read(&file).is_ok_and(|t| t == b"NOTSAVED alpha\n"));
    app.send(F10);
    app.wait("5Copy");
    app.quit();
}

#[test]
fn renames_in_bulk_and_takes_it_back() {
    let mut app = App::start(&[]);
    app.send(SHIFT_F6);
    app.wait("a.txt");
    app.wait("6");
    app.wait_gone("5Copy");
    // Swap the two by editing: a.txt becomes b.txt and the other way round.
    app.send(":%s/^a/X/ | %s/^b/a/ | %s/^X/b/\r");
    app.until("the edit", || {
        let text = app.text();
        // Below the title, where the name of the temporary file may also fit.
        let text = text.split_once('\n').map_or("", |(_, rest)| rest);
        text.find("b.txt").is_some_and(|b| text.find("a.txt").is_some_and(|a| b < a))
    });
    app.send(F2);
    app.send(F10);
    app.wait("Rename 2");
    app.wait("a.txt  →  b.txt");
    app.send("\r");
    let (a, b) = (app.path("left/a.txt"), app.path("left/b.txt"));
    app.until("the new names", || {
        fs::read(&a).is_ok_and(|t| t == b"beta\n") && fs::read(&b).is_ok_and(|t| t == b"alpha\n")
    });
    app.wait_gone("Rename 2");

    app.send(CTRL_Z);
    app.wait("Undo");
    app.wait("and 1 more");
    app.send("\r");
    app.until("the old names", || {
        fs::read(&a).is_ok_and(|t| t == b"alpha\n") && fs::read(&b).is_ok_and(|t| t == b"beta\n")
    });

    // Two equal names are refused, with a way back to the text.
    app.send(SHIFT_F6);
    app.wait_gone("5Copy");
    app.wait("\na.txt");
    app.send(":%s/^a/b/\r");
    app.wait_gone("\na.txt");
    app.send(F2);
    app.send(F10);
    app.wait("Cannot rename");
    app.send("\x1b");
    app.wait_gone("Cannot rename");
    assert_eq!(fs::read(&a).unwrap(), b"alpha\n");
    app.quit();
}

#[test]
fn a_move_can_be_taken_back() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(F6);
    app.wait("Rename or move");
    app.send("\r");
    let (here, there) = (app.path("left/a.txt"), app.path("right/a.txt"));
    app.until("the move", || there.exists() && !here.exists());
    app.wait_job();
    app.send(CTRL_Z);
    app.wait("Undo");
    app.send("\r");
    app.until("the way back", || here.exists() && !there.exists());
    app.wait_job();
    app.send(CTRL_Z);
    app.wait("Nothing to undo");
    app.send("\r");
    app.wait_gone("Nothing to undo");
    app.quit();
}

#[test]
fn project_commands_run_only_once_allowed() {
    let mut app = App::start_with(&[], |root| {
        let menu =
            "[[menu]]\ntitle = \"Leave a trace\"\ncommand = \"echo hi > trace.txt; sleep 1\"\n";
        fs::write(root.join("left/.nfar.toml"), menu).unwrap();
    });
    let trace = app.path("left/trace.txt");
    app.send(F2);
    app.wait("Project menu");
    // Enter only shows the file.
    app.send("\r");
    app.wait("echo hi");
    app.send(F3);
    app.wait("5Copy");
    app.send(F2);
    app.wait("Project menu");
    app.send("n");
    app.wait("The menu is empty");
    app.send("\r");
    app.wait_gone("The menu is empty");
    assert!(!trace.exists());

    app.send(F2);
    app.wait("Project menu");
    app.send("a");
    app.wait("Leave a trace");
    app.send("\r");
    app.until("the trace", || trace.exists());
    app.wait_gone("║");
    app.wait("║");

    // Allowed for good, but only as it was.
    app.send(F2);
    app.wait("Leave a trace");
    app.send("\x1b");
    app.wait_gone("Leave a trace");
    let menu = "[[menu]]\ntitle = \"Other\"\ncommand = \"echo other\"\n";
    fs::write(app.path("left/.nfar.toml"), menu).unwrap();
    app.send(F2);
    app.wait("Project menu");
    app.send("\x1b");
    app.wait_gone("Project menu");
    app.quit();
}

#[test]
fn quick_view_follows_the_cursor() {
    let mut app = App::start(&[]);
    app.send(CTRL_Q);
    app.send(DOWN);
    app.wait("alpha");
    app.send(DOWN);
    app.wait("beta");
    app.wait_gone("alpha");
    app.send("\t");
    app.wait_gone("beta");
    app.quit();
}

/// `tar` comes with every system, Windows included.
fn tar(dir: &Path, args: &[&str]) {
    let done = std::process::Command::new("tar").args(args).current_dir(dir).status();
    assert!(done.unwrap().success());
}

#[test]
fn archives_open_like_folders() {
    let mut app = App::start_with(&[], |root| {
        let left = root.join("left");
        fs::create_dir(left.join("inside")).unwrap();
        fs::write(left.join("inside/deep.txt"), "from the deep\n").unwrap();
        tar(&left, &["czf", "c.tar.gz", "inside", "a.txt"]);
        fs::remove_dir_all(left.join("inside")).unwrap();
    });
    app.wait("c.tar.gz");
    app.send("\x1b[F\r");
    app.until("the archive", || left_title(&app).contains("c.tar.gz"));
    app.wait("inside");
    app.send(DOWN);
    app.send("\r");
    app.wait("deep.txt");
    app.send(DOWN);
    app.send(F3);
    app.wait("from the deep");
    app.send(F10);
    app.wait("5Copy");
    app.send(SHIFT_F8);
    app.wait("Archives can only be read");
    app.send("\r");
    app.wait_gone("Archives can only be read");
    app.send(F5);
    app.wait("Copy \"deep.txt\"");
    app.send("\r");
    let copy = app.path("right/deep.txt");
    app.until("the copy", || fs::read(&copy).is_ok_and(|t| t == b"from the deep\n"));
    app.wait_job();
    // Out again, with the cursor on where we came from.
    app.send("\x1b[H\r");
    app.wait_gone("deep.txt          │                   ║║");
    app.until("the top of the archive", || !left_title(&app).contains("inside"));
    app.send("\x1b[H\r");
    app.until("the folder", || !left_title(&app).contains("c.tar.gz"));
    app.wait("b.txt");
    app.quit();
}

/// An `ssh` that runs OpenSSH's file server right here. False if there is none.
#[cfg(unix)]
fn ssh_server(root: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let places = [
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
    ];
    let Some(server) = places.iter().find(|p| Path::new(p).exists()) else {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "no sftp-server");
        return false;
    };
    let far = root.join("far");
    fs::create_dir(&far).unwrap();
    fs::write(far.join("remote.txt"), "far away\n").unwrap();
    let ssh = root.join("ssh");
    // `exec` keeps the process id, so that a test can hold the server up.
    let id = root.join("server").display().to_string();
    let far = far.display();
    let script = format!("#!/bin/sh\necho $$ > '{id}'\ncd '{far}' && exec {server}\n");
    fs::write(&ssh, script).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    true
}

#[cfg(unix)]
#[test]
fn works_on_other_machines() {
    let mut there = false;
    let mut app = App::start_with(&[], |root| there = ssh_server(root));
    if !there {
        return;
    }
    app.send("\x1bs");
    app.wait("Connect by SSH");
    app.send("me@example\r");
    app.wait("remote.txt");
    app.send("\x1b[F");
    app.send(F4);
    app.wait("far away");
    app.send("iNOT ");
    app.wait("NOT far away");
    app.send(F2);
    app.send(F10);
    app.wait("5Copy");
    let remote = app.path("far/remote.txt");
    app.until("the edit to arrive", || fs::read(&remote).is_ok_and(|t| t == b"NOT far away\n"));

    app.send(F5);
    app.wait("Copy \"remote.txt\"");
    app.send("\r");
    let copy = app.path("right/remote.txt");
    app.until("the download", || fs::read(&copy).is_ok_and(|t| t == b"NOT far away\n"));
    app.wait_job();

    app.send(F7);
    app.wait("Create the folder");
    app.send("made\r");
    app.until("the folder", || app.path("far/made").is_dir());
    app.wait("made ");

    // And from here to there.
    app.send("\t\x1b[F");
    app.send(F6);
    app.wait("move \"remote.txt\"");
    app.send("\r");
    app.wait("already exists");
    app.send("\x1b");
    app.wait_gone("already exists");
    app.wait_job();
    assert!(copy.exists());

    app.send("\t\x1b[F");
    app.send(SHIFT_F8);
    app.wait("for good");
    app.wait("on another machine: me@example");
    app.send("w");
    app.until("the file to go", || !remote.exists());
    // The panel is read again once the job is done.
    app.wait("0 bytes in 0 files");
    app.quit();
}

#[test]
fn undo_takes_back_only_what_it_showed() {
    let mut app = App::start_with(&[], |root| {
        fs::write(root.join("left/c.txt"), "gamma\n").unwrap();
        fs::write(root.join("right/c.txt"), "old\n").unwrap();
    });
    app.send(DOWN);
    app.send(F6);
    app.wait("Rename or move \"a.txt\"");
    app.send("\r");
    let (a, b) = (app.path("right/a.txt"), app.path("right/b.txt"));
    app.until("the first move", || a.exists());
    app.wait_job();

    // A second move, in the background, stops to ask about c.txt.
    app.send("\x1b[H");
    app.send(DOWN);
    app.send(INSERT);
    app.send(INSERT);
    app.send(F6);
    app.wait("Rename or move 2");
    app.send("\rb");
    app.wait("has a question");
    app.send("\x02");
    app.wait("already exists");
    // Undo is asked for before the job has reported that it is done.
    app.send(&format!("s{CTRL_Z}"));
    app.wait("Undo");
    app.until("the second move", || b.exists());
    app.wait_gone("has a question");
    app.wait_gone("% ");

    // Unless the job was quicker than the key, it showed the first move, and
    // must not take back the second unasked.
    app.wait("{ Undo }");
    app.wait("goes back to");
    if !app.text().contains(&format!("{}b.txt", std::path::MAIN_SEPARATOR)) {
        app.send("\r");
        std::thread::sleep(Duration::from_millis(500));
        assert!(b.exists() && a.exists(), "{}", app.text());
        app.wait("Undo");
    }
    app.send("\r");
    app.until("the second move to be taken back", || !b.exists());
    assert!(a.exists());
    app.wait_job();
    app.quit();
}

/// The editor behind the panels, told to die in a moment.
#[cfg(unix)]
fn editor_that_will_die(app: &mut App) {
    app.send(DOWN);
    app.send(F4);
    app.wait("alpha");
    app.send(
        ":lua vim.defer_fn(function() (vim.uv or vim.loop).kill(vim.fn.getpid(), 9) end, 2000)\r",
    );
    app.send(F12);
    app.wait("5Copy");
}

/// A late error must not answer the question of a running job with Cancel.
#[cfg(unix)]
#[test]
fn a_late_error_leaves_the_job_waiting() {
    let mut app = App::start_with(&[], |root| {
        fs::write(root.join("right/a.txt"), "old\n").unwrap();
    });
    editor_that_will_die(&mut app);
    app.send(F5);
    app.wait("Copy \"a.txt\"");
    app.send("\r");
    app.wait("already exists");
    std::thread::sleep(Duration::from_secs(3));
    assert!(app.text().contains("already exists"), "{}", app.text());
    app.send("o");
    let copy = app.path("right/a.txt");
    app.until("the copy", || fs::read(&copy).is_ok_and(|t| t == b"alpha\n"));
    app.wait("Neovim stopped");
    app.send("\r");
    // The error may have covered the window of the job.
    app.wait_gone("Neovim stopped");
    app.wait_job();
    app.quit();
}

/// What is being typed stays on screen; the error has its turn afterwards.
#[cfg(unix)]
#[test]
fn a_late_error_waits_for_what_is_being_typed() {
    let mut app = App::start(&[]);
    editor_that_will_die(&mut app);
    app.send(F7);
    app.wait("Create the folder");
    app.send("ma");
    std::thread::sleep(Duration::from_secs(3));
    app.send("de\r");
    app.until("the folder", || app.path("left/made").is_dir());
    app.wait("Neovim stopped");
    app.send("\r");
    app.wait_gone("Neovim stopped");
    app.quit();
}

/// Send a signal to the far end: `-STOP` holds its answers back, `-CONT` lets them go.
#[cfg(unix)]
fn server(app: &App, signal: &str) {
    let id = fs::read_to_string(app.path("server")).unwrap();
    let sent = std::process::Command::new("kill").args([signal, id.trim()]).status();
    assert!(sent.unwrap().success());
}

/// Connected to a machine with `far/remote.txt` and the folder `far/sub`.
#[cfg(unix)]
fn on_another_machine() -> Option<App> {
    let mut there = false;
    let mut app = App::start_with(&[], |root| {
        there = ssh_server(root);
        if there {
            fs::create_dir(root.join("far/sub")).unwrap();
            fs::write(root.join("far/sub/inner.txt"), "inside\n").unwrap();
        }
    });
    if !there {
        return None;
    }
    app.send("\x1bs");
    app.wait("Connect by SSH");
    app.send("me@example\r");
    app.wait("remote.txt");
    Some(app)
}

#[cfg(unix)]
#[test]
fn a_file_still_being_saved_is_not_opened_for_editing() {
    let Some(mut app) = on_another_machine() else { return };
    app.send("\x1b[F");
    app.send(F4);
    app.wait("far away");
    app.send("iNOT ");
    app.wait("NOT far away");
    app.send("\x1b:w\r");
    server(&app, "-STOP");
    app.send(F10);
    app.wait("Saving");
    // The old content is all there is to read until the new one has arrived.
    app.send(F4);
    app.wait("still being saved");
    app.send("\r");
    server(&app, "-CONT");
    app.wait_gone("Saving");
    assert_eq!(fs::read(app.path("far/remote.txt")).unwrap(), b"NOT far away\n");
    app.quit();
}

#[cfg(unix)]
#[test]
fn a_reread_does_not_drop_the_way_to_another_folder() {
    let Some(mut app) = on_another_machine() else { return };
    server(&app, "-STOP");
    app.send(DOWN);
    app.send("\r");
    app.wait("Reading");
    // Meanwhile, in the other panel.
    app.send("\t");
    app.send(F7);
    app.wait("Create the folder");
    app.send("new\r");
    app.until("the folder", || app.path("right/new").is_dir());
    server(&app, "-CONT");
    app.wait("inner.txt");
    app.quit();
}

#[cfg(unix)]
#[test]
fn a_late_file_does_not_open_once_the_user_moved_on() {
    let Some(mut app) = on_another_machine() else { return };
    app.send("\x1b[F");
    server(&app, "-STOP");
    app.send(F4);
    app.wait("Reading");
    app.send("\t");
    app.wait("right$");
    server(&app, "-CONT");
    app.wait_gone("Reading");
    std::thread::sleep(Duration::from_millis(500));
    assert!(app.text().contains("5Copy"), "{}", app.text());
    app.quit();
}

/// Neovim cannot write there, so what was typed would be lost.
#[test]
fn a_new_file_is_only_made_on_this_computer() {
    let mut app = App::start(&[]);
    app.send("\x1b[1;2S");
    app.wait("File to edit");
    app.send("ssh://me@example/notes\r");
    app.wait("folders on this computer");
    app.send("\r");
    app.wait_gone("folders on this computer");
    app.quit();
}

#[cfg(unix)]
#[test]
fn root_on_another_machine_is_its_own() {
    let Some(mut app) = on_another_machine() else { return };
    app.send("\x1c");
    app.until("the root", || {
        left_title(&app).trim_matches(['═', '╔', '╗', ' ']).ends_with("example")
    });
    app.quit();
}

/// Edit `far/remote.txt` while someone else writes to it, then close the editor.
#[cfg(unix)]
fn edit_while_it_changes_there(app: &mut App, was: &str, theirs: &str) {
    app.send("\x1b[F");
    app.send(F4);
    app.wait(was);
    app.send("iMINE ");
    app.wait(&format!("MINE {was}"));
    fs::write(app.path("far/remote.txt"), theirs).unwrap();
    app.send(F2);
    app.send(F10);
    app.wait("changed on the other machine");
}

#[cfg(unix)]
#[test]
fn a_file_changed_there_is_not_overwritten_unasked() {
    let Some(mut app) = on_another_machine() else { return };
    edit_while_it_changes_there(&mut app, "far away", "theirs, and longer\n");
    // Enter keeps both.
    app.send("\r");
    app.wait("What you wrote is in");
    let far = app.path("far/remote.txt");
    assert_eq!(fs::read(&far).unwrap(), b"theirs, and longer\n");
    let text = app.text();
    let copy = text.split_whitespace().find(|w| w.starts_with('/') && w.ends_with(".txt")).unwrap();
    assert_eq!(fs::read(copy).unwrap(), b"MINE far away\n");
    fs::remove_file(copy).unwrap();
    app.send("\r");
    app.wait_gone("What you wrote is in");

    edit_while_it_changes_there(&mut app, "theirs, and longer", "a third text\n");
    app.send("o");
    app.until("the edit to arrive", || fs::read(&far).is_ok_and(|t| t.starts_with(b"MINE ")));
    app.wait("24 bytes in 1 file");
    app.quit();
}

/// Quit while an upload hangs; `meanwhile` is done to the server during the
/// moment that nfar waits. Says where nfar says the copy is, and what is in it.
#[cfg(unix)]
fn quit_while_saving(meanwhile: Option<&str>) {
    let Some(mut app) = on_another_machine() else { return };
    app.send("\x1b[F");
    app.send(F4);
    app.wait("far away");
    app.send("iMINE ");
    app.wait("MINE far away");
    app.send("\x1b:w\r");
    server(&app, "-STOP");
    app.send(F10);
    app.wait("Saving");
    app.send(F10);
    app.wait("still being saved");
    app.send("y");
    if let Some(signal) = meanwhile {
        std::thread::sleep(Duration::from_secs(1));
        server(&app, signal);
    }
    app.wait("What you wrote is");
    app.until("nfar to quit", || app.text().contains("/remote-") && app.text().contains(".txt"));
    let text = app.text();
    let copy = text.split_whitespace().find(|w| w.starts_with('/') && w.contains("/remote-"));
    let copy = PathBuf::from(copy.unwrap());
    assert_eq!(fs::read(&copy).unwrap(), b"MINE far away\n");
    if meanwhile.is_none() {
        // Unless nfar has done so on its way out.
        let id = fs::read_to_string(app.path("server")).unwrap();
        let _ = std::process::Command::new("kill").args(["-KILL", id.trim()]).output();
    }
    fs::remove_file(copy).unwrap();
}

#[cfg(unix)]
#[test]
fn quitting_says_where_an_unsent_edit_is() {
    quit_while_saving(None);
}

#[cfg(unix)]
#[test]
fn quitting_says_where_an_edit_that_failed_to_arrive_is() {
    quit_while_saving(Some("-KILL"));
}

/// A `git` that does not answer for a committed file while `hold` exists.
#[cfg(unix)]
fn slow_git(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    repository(root);
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path).map(|d| d.join("git")).find(|p| p.is_file()).unwrap();
    let (real, hold) = (real.display(), root.join("hold"));
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *ls-tree*) while [ -e '{}' ]; do sleep 0.05; done;; esac\n\
         exec '{real}' \"$@\"\n",
        hold.display()
    );
    fs::create_dir(root.join("bin")).unwrap();
    fs::write(root.join("bin/git"), script).unwrap();
    fs::set_permissions(root.join("bin/git"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&hold, "").unwrap();
}

#[cfg(unix)]
#[test]
fn a_slow_git_does_not_freeze_comparing() {
    let mut app = App::start_with(&[], slow_git);
    app.send("\x1b[H");
    app.send(DOWN);
    app.send(ALT_D);
    app.wait("Reading");
    app.send("still here");
    app.wait("still here");
    fs::remove_file(app.path("hold")).unwrap();
    app.wait("alpha");
    app.send(F10);
    app.wait("5Copy");

    // Not once the user has gone to the other panel.
    fs::write(app.path("hold"), "").unwrap();
    app.send(ALT_D);
    app.wait("Reading");
    app.send("\t");
    app.wait("right$");
    fs::remove_file(app.path("hold")).unwrap();
    app.wait_gone("Reading");
    std::thread::sleep(Duration::from_millis(500));
    assert!(app.text().contains("5Copy"), "{}", app.text());
    app.quit();
}

/// Move a.txt from the left panel to the right one.
fn move_a_across(app: &mut App) {
    app.send("\x1b[H");
    app.send(DOWN);
    app.send(F6);
    app.wait("Rename or move \"a.txt\"");
    app.send("\r");
    let there = app.path("right/a.txt");
    app.until("the move", || there.exists());
    app.wait_job();
}

fn undo(app: &mut App) {
    app.send(CTRL_Z);
    app.wait("Undo");
    app.send("\r");
}

#[test]
fn undo_leaves_alone_what_is_not_what_was_moved() {
    let mut app = App::start(&[]);
    move_a_across(&mut app);
    // Another file now has its name.
    let there = app.path("right/a.txt");
    fs::write(app.path("other"), "someone else's").unwrap();
    fs::rename(app.path("other"), &there).unwrap();
    undo(&mut app);
    app.wait("not what was moved");
    app.send("\r");
    app.wait_gone("not what was moved");
    assert_eq!(fs::read(&there).unwrap(), b"someone else's");
    assert!(!app.path("left/a.txt").exists());
    app.quit();
}

#[test]
fn an_undo_that_fails_can_be_tried_again() {
    let mut app = App::start(&[]);
    move_a_across(&mut app);
    let (here, there) = (app.path("left/a.txt"), app.path("right/a.txt"));
    // In the way.
    fs::write(&here, "new").unwrap();
    undo(&mut app);
    app.wait("already exists");
    app.send("s");
    app.wait_gone("already exists");
    app.wait_job();
    fs::remove_file(&here).unwrap();
    undo(&mut app);
    app.until("the way back", || here.exists() && !there.exists());
    app.wait_job();

    // The same for a rename.
    app.send("\x1b[H");
    app.send(DOWN);
    app.send(SHIFT_F6);
    app.wait_gone("5Copy");
    app.wait("a.txt");
    app.send(":%s/^a/c/\r");
    app.wait("c.txt");
    app.send(F2);
    app.send(F10);
    app.wait("Rename 1");
    app.send("\r");
    let renamed = app.path("left/c.txt");
    app.until("the new name", || renamed.exists());
    app.wait_gone("Rename 1");
    fs::write(&here, "new").unwrap();
    undo(&mut app);
    app.wait("Cannot rename");
    app.send("\r");
    app.wait_gone("Cannot rename");
    fs::remove_file(&here).unwrap();
    undo(&mut app);
    app.until("the old name", || here.exists() && !renamed.exists());
    app.quit();
}

#[cfg(unix)]
#[test]
fn a_name_like_an_option_is_not_taken_for_one() {
    let menu = "[[menu]]\ntitle = \"Copy\"\ncommand = \"cp {name} one && cat {files} > all\"\n";
    let mut app = App::start_with(&[], |root| {
        settings(menu)(root);
        fs::write(root.join("left/-n"), "dashed\n").unwrap();
    });
    app.send(DOWN);
    app.send(F2);
    app.wait("Copy");
    app.send("\r");
    let (one, all) = (app.path("left/one"), app.path("left/all"));
    app.until("both", || [&one, &all].iter().all(|p| fs::read(p).is_ok_and(|t| t == b"dashed\n")));
}

#[test]
fn a_folder_that_goes_while_a_name_is_typed_is_still_the_one_meant() {
    let mut app = App::start_with(&[], |root| fs::create_dir(root.join("left/sub")).unwrap());
    let sub = app.path("left/sub");
    for (key, asked) in [(F7, "Create the folder"), ("\x1b[1;2S", "File to edit")] {
        app.send("\x1b[H");
        app.send(DOWN);
        app.send("\r");
        app.until("inside", || left_title(&app).contains("sub"));
        app.send(key);
        app.wait(asked);
        // Windows refuses while anything, even a passing look, has it open.
        app.until("the deletion", || fs::remove_dir_all(&sub).is_ok());
        app.until("the panel to leave", || !left_title(&app).contains("sub"));
        app.send("new\r");
        if key == F7 {
            app.until("the folder", || sub.join("new").is_dir());
            assert!(!app.path("left/new").exists());
            app.until("the deletion", || fs::remove_dir(sub.join("new")).is_ok());
            app.send("\x1b[H");
            app.send("\x12");
        } else {
            // Neovim names what it edits at the top.
            app.wait("sub/new");
            app.send(F10);
            app.wait("5Copy");
        }
    }
    app.quit();
}

#[cfg(unix)]
#[test]
fn another_machine_has_no_project_menu() {
    let Some(mut app) = on_another_machine() else { return };
    // In the folder nfar was started from, which is not the one on screen.
    let menu = "[[menu]]\ntitle = \"Here\"\ncommand = \"true\"\n";
    fs::write(app.path(".nfar.toml"), menu).unwrap();
    app.send(F2);
    app.wait("The menu is empty");
    app.send("\r");
    app.wait_gone("The menu is empty");
    app.quit();
}

/// Enough files that reading is still under way when Enter is pressed.
fn big_project(root: &Path) {
    project(root);
    for folder in 0..300 {
        let dir = root.join(format!("left/many/{folder}"));
        fs::create_dir_all(&dir).unwrap();
        for file in 0..100 {
            fs::write(dir.join(format!("{file}.dat")), "").unwrap();
        }
    }
}

#[test]
fn a_file_typed_before_the_tree_is_read_is_still_found() {
    let mut app = App::start_with(&[], big_project);
    // All at once, before anything has been found.
    app.send(&format!("{CTRL_P}enroom\r"));
    app.until("the folder", || left_title(&app).contains("deep"));
    app.quit();
}

#[test]
fn keys_after_choosing_a_file_wait_for_it() {
    let mut app = App::start_with(&[], big_project);
    app.send(&format!("{CTRL_P}enroom{F4}iAHEAD "));
    app.wait("AHEAD");
    app.wait("2Save");
    app.send(F2);
    app.send(F10);
    app.wait("5Copy");
    app.quit();
}

/// A file of root's on a machine where the user is somebody else. Only root can
/// set that up.
#[cfg(target_os = "linux")]
#[test]
fn a_new_owner_is_asked_about() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0);
    if !root || !Path::new("/usr/bin/setpriv").exists() {
        return;
    }
    let mut there = false;
    let mut app = App::start_with(&[], |root| {
        there = ssh_server(root);
        if there {
            let ssh = fs::read_to_string(root.join("ssh")).unwrap();
            let user = "exec setpriv --reuid=65534 --regid=65534 --clear-groups ";
            fs::write(root.join("ssh"), ssh.replace("exec ", user)).unwrap();
            for (name, mode) in [("", 0o755), ("far", 0o777), ("far/remote.txt", 0o666)] {
                fs::set_permissions(root.join(name), fs::Permissions::from_mode(mode)).unwrap();
            }
        }
    });
    if !there {
        return;
    }
    let far = app.path("far/remote.txt");
    app.send("\x1bs");
    app.wait("Connect by SSH");
    app.send("me@example\r");
    app.wait("remote.txt");
    app.send("\x1b[F");
    app.send(F4);
    app.wait("far away");
    app.send("iMINE ");
    app.wait("MINE far away");
    app.send(F2);
    app.send(F10);
    app.wait("It belongs to user 0 and group 0");
    assert_eq!(fs::read(&far).unwrap(), b"far away\n");
    app.send("s");
    app.until("the edit", || fs::read(&far).is_ok_and(|t| t == b"MINE far away\n"));
    assert_eq!(fs::metadata(&far).unwrap().uid(), 65534);
    app.wait("14 bytes in 1 file");
    app.quit();
}

/// Not a zip at all: an archive that is only moved about is never opened.
const ZIP: &[u8] = b"PK\x03\x04 bytes that must arrive as they are \0\xff";

fn with_archive(root: &Path) {
    fs::write(root.join("left/z.zip"), ZIP).unwrap();
}

#[test]
fn an_archive_file_is_moved_and_trashed_like_any_file() {
    let mut app = App::start_with(&[], with_archive);
    let (here, there) = (app.path("left/z.zip"), app.path("right/z.zip"));
    app.wait("z.zip");
    app.send("\x1b[F");
    app.send(F6);
    app.wait("Rename or move \"z.zip\"");
    app.send("\r");
    app.until("the move", || fs::read(&there).is_ok_and(|t| t == ZIP) && !here.exists());
    app.wait_job();
    app.send(CTRL_Z);
    app.wait("Undo");
    app.send("\r");
    app.until("the way back", || here.exists() && !there.exists());
    app.wait_job();

    // Elsewhere it would end up in the real trash of whoever runs the tests.
    if cfg!(target_os = "linux") {
        app.send("\x1b[F");
        app.send(F8);
        app.wait("to the trash");
        app.send("\r");
        app.until("the deletion", || !here.exists());
        app.wait_job();
    }
    app.quit();
}

#[cfg(unix)]
#[test]
fn an_archive_file_goes_to_another_machine_whole() {
    let mut there = false;
    let mut app = App::start_with(&[], |root| {
        there = ssh_server(root);
        with_archive(root);
    });
    if !there {
        return;
    }
    let far = app.path("far");
    app.wait("z.zip");
    app.send("\x1b[F");
    app.send(F5);
    app.wait("Copy \"z.zip\"");
    app.send(&format!("ssh://box{}/\r", far.display()));
    let copy = far.join("z.zip");
    app.until("the copy", || fs::read(&copy).is_ok_and(|t| t == ZIP));
    app.wait_job();
    app.quit();
}

#[test]
fn ctrl_and_hjkl_reach_the_editor() {
    let mut app = App::start(&[]);
    app.send(DOWN);
    app.send(F4);
    app.wait("alpha");
    app.send(":set splitright splitbelow\r:vsplit\r:wincmd h\r:split\r:wincmd k\r");
    for (i, (key, window)) in [('j', 2), ('k', 1), ('l', 3), ('h', 1)].into_iter().enumerate() {
        app.send(&ctrl(key));
        app.send(&format!(":echo 'in{i}-' .. winnr()\r"));
        app.wait(&format!("in{i}-{window}"));
    }
    app.send(F10);
    app.wait("5Copy");
    app.quit();
}
