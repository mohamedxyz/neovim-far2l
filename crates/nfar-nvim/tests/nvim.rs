//! Against a real `nvim`, isolated in temp XDG dirs.

use crossterm::event::{KeyModifiers as Mods, MouseButton, MouseEventKind};
use nfar_core::{CellGrid, CursorShape, KeyCode, KeyEvent, MouseEvent, Rgb};
use nfar_nvim::{Nvim, NvimConfig, Options, Status};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BLUE: Rgb = Rgb(0, 0, 0x80);
const DEADLINE: Duration = Duration::from_secs(15);

struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("config/nvim")).unwrap();
        fs::create_dir(dir.path().join("work")).unwrap();
        Sandbox { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn work(&self) -> PathBuf {
        self.root().join("work")
    }

    fn file(&self, name: impl AsRef<OsStr>, content: &str) -> PathBuf {
        let path = self.work().join(name.as_ref());
        fs::write(&path, content).unwrap();
        path
    }

    fn user_config(&self, name: &str, lua: &str) {
        let path = self.root().join("config/nvim").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, lua).unwrap();
    }

    fn env(&self) -> Vec<(OsString, Option<OsString>)> {
        let mut env: Vec<(OsString, Option<OsString>)> = [
            ("HOME", ""),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
        ]
        .map(|(k, v)| (k.into(), Some(self.root().join(v).into())))
        .into();
        for name in ["NVIM_APPNAME", "XDG_CONFIG_DIRS", "XDG_DATA_DIRS", "DISPLAY", "TMUX"] {
            env.push((name.into(), None));
        }
        env
    }

    fn options(&self, config: NvimConfig, file: Option<PathBuf>) -> Options {
        Options {
            program: "nvim".into(),
            config,
            far_keys: false,
            view_only: false,
            file,
            cwd: self.work(),
            width: 80,
            height: 24,
        }
    }

    fn spawn(&self, options: Options) -> Editor {
        Editor(Nvim::spawn_with_env(options, &self.env(), || {}).unwrap())
    }

    fn open(&self, file: PathBuf) -> Editor {
        self.spawn(self.options(NvimConfig::Bundled, Some(file)))
    }
}

struct Editor(Nvim);

fn text(grid: &CellGrid) -> String {
    (0..grid.height).map(|y| grid.row_text(y) + "\n").collect()
}

fn wait<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(start.elapsed() < DEADLINE, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Editor {
    fn see(&self, needle: &str) -> CellGrid {
        let start = Instant::now();
        loop {
            let grid = self.0.grid();
            if text(&grid).contains(needle) {
                return grid;
            }
            assert!(
                start.elapsed() < DEADLINE,
                "no {needle:?} on screen ({:?}):\n{}",
                self.0.status(),
                text(&grid)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn press(&mut self, code: KeyCode, mods: Mods) {
        self.0.key(KeyEvent::new(code, mods));
    }

    fn key(&mut self, code: KeyCode) {
        self.press(code, Mods::NONE);
    }

    fn typed(&mut self, s: &str) {
        for c in s.chars() {
            match c {
                '\n' => self.key(KeyCode::Enter),
                '\x1b' => self.key(KeyCode::Esc),
                c => self.key(KeyCode::Char(c)),
            }
        }
    }

    fn exit(&self) -> Status {
        let start = Instant::now();
        while self.0.status() == Status::Running {
            assert!(start.elapsed() < DEADLINE, "still running:\n{}", text(&self.0.grid()));
            std::thread::sleep(Duration::from_millis(5));
        }
        self.0.status()
    }

    /// Wait until everything typed so far has been carried out.
    fn sync(&mut self, id: u32) {
        // Spelled so that the typed command line does not match.
        self.typed(&format!(":echo 'sync' .. {id}\n"));
        self.see(&format!("sync{id}"));
        self.typed(":echo ''\n");
        wait("the marker to clear", || {
            (!text(&self.0.grid()).contains(&format!("sync{id}"))).then_some(())
        });
    }

    /// The frame once it has stopped changing.
    fn settled(&self) -> CellGrid {
        let mut last = self.0.grid();
        let mut since = Instant::now();
        wait("a quiet screen", || {
            let grid = self.0.grid();
            if grid != last {
                (last, since) = (grid, Instant::now());
            }
            (since.elapsed() > Duration::from_millis(300)).then(|| last.clone())
        })
    }

    fn pid(&mut self, sandbox: &Sandbox) -> libc::pid_t {
        let path = sandbox.root().join("pid");
        self.typed(&format!("\x1b:call writefile([getpid()], '{}')\n", path.display()));
        wait("the pid file", || fs::read_to_string(&path).ok()?.trim().parse().ok())
    }
}

fn content(path: &Path, want: &str) {
    wait(&format!("{path:?} to contain {want:?}"), || {
        (fs::read_to_string(path).ok()? == want).then_some(())
    });
}

fn gone(pid: libc::pid_t) -> bool {
    // A zombie would still accept signal 0.
    unsafe { libc::kill(pid, 0) == -1 }
}

#[test]
fn edit_save_and_quit() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "one\n");
    let mut e = s.open(file.clone());
    let grid = e.see("one");
    assert!(grid.row_text(0).contains("a.txt") && grid.row_text(0).contains("Line 1/1"));
    assert_eq!(grid.get(0, 0).unwrap().bg, Rgb(0, 0x80, 0x80));
    let cell = grid.get(0, 1).unwrap();
    assert_eq!((cell.fg, cell.bg), (Rgb(0, 0xff, 0xff), BLUE));
    assert_eq!((grid.cursor, grid.cursor_shape), (Some((0, 1)), CursorShape::Block));
    assert!(!e.0.is_modified());

    e.typed("Otwo <");
    wait("a bar cursor", || (e.0.grid().cursor_shape == CursorShape::Bar).then_some(()));
    e.see("two <");
    assert!(e.0.is_modified());
    assert!(e.0.grid().row_text(0).contains("a.txt *"));
    e.key(KeyCode::F(2));
    content(&file, "two <\none\n");
    assert!(!e.0.is_modified());
    e.key(KeyCode::F(10));
    assert_eq!(e.exit(), Status::Exited);
    assert!(!e.0.is_modified());
}

#[test]
fn quitting_with_changes_asks_first() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "one\n");
    let mut e = s.open(file.clone());
    e.see("one");
    e.typed("Anew\x1b");
    e.key(KeyCode::Esc);
    e.key(KeyCode::Esc);
    e.see("Save changes");
    assert!(e.0.is_modified(), "a prompt counts as modified");
    e.typed("c");
    // Cancelling flushes typeahead, so wait for the dialog to go.
    wait("the dialog to close", || (!text(&e.0.grid()).contains("Save changes")).then_some(()));
    e.settled();
    e.typed("A!\x1b");
    e.see("onenew!");
    assert_eq!(e.0.status(), Status::Running);
    e.key(KeyCode::F(10));
    e.see("Save changes");
    e.typed("y");
    assert_eq!(e.exit(), Status::Exited);
    content(&file, "onenew!\n");
}

#[test]
fn unnamed_buffer_is_asked_for_a_name() {
    let s = Sandbox::new();
    let mut e = s.spawn(s.options(NvimConfig::Bundled, None));
    e.see("[No Name]");
    e.typed("ihello");
    e.key(KeyCode::F(2));
    e.see("Save file as:");
    e.typed("my file.txt\n");
    content(&s.work().join("my file.txt"), "hello\n");
    assert!(!e.settled().row_text(23).contains("Press ENTER"));
    assert!(!e.0.is_modified());

    e.typed("\x1b:enew\niagain");
    e.key(KeyCode::F(10));
    e.see("Save changes to the new file?");
    e.typed("y");
    e.see("Save file as:");
    e.typed("b.txt\n");
    assert_eq!(e.exit(), Status::Exited);
    content(&s.work().join("b.txt"), "again\n");
    assert!(!s.work().join("Untitled").exists());
}

#[test]
fn search_keys() {
    let s = Sandbox::new();
    let mut e = s.open(s.file("a.txt", "x\nfoo 1\nfoo 2\n"));
    e.see("foo 2");
    e.typed("i");
    e.key(KeyCode::F(7));
    e.typed("foo\n");
    wait("first match", || (e.0.grid().cursor == Some((0, 2))).then_some(()));
    e.press(KeyCode::F(7), Mods::SHIFT);
    wait("next match", || (e.0.grid().cursor == Some((0, 3))).then_some(()));
    assert_eq!(e.0.grid().cursor_shape, CursorShape::Bar, "still inserting");
}

#[test]
fn resize_paste_and_mouse() {
    let s = Sandbox::new();
    let mut e = s.open(s.file("a.txt", "abcdef\nghijkl\n"));
    e.see("ghijkl");
    e.0.resize(40, 10);
    e.0.resize(100, 30);
    e.0.resize(60, 12);
    wait("the new size", || {
        let g = e.0.grid();
        (g.width == 60 && g.height == 12 && g.row_text(1).starts_with("abcdef")).then_some(())
    });
    e.0.resize(0, 0);
    wait("the minimum size", || (e.0.grid().width == 12).then_some(()));
    e.0.resize(60, 12);
    wait("the new size", || (e.0.grid().width == 60).then_some(()));

    let click = |kind| MouseEvent { kind, column: 3, row: 2, modifiers: Mods::NONE };
    e.0.mouse(click(MouseEventKind::Down(MouseButton::Left)));
    e.0.mouse(click(MouseEventKind::Up(MouseButton::Left)));
    wait("the click", || (e.0.grid().cursor == Some((3, 2))).then_some(()));
    e.typed("i");
    // A paste can overtake keys nvim has not processed yet.
    wait("insert mode", || (e.0.grid().cursor_shape == CursorShape::Bar).then_some(()));
    e.0.paste("<Esc> pasted\n  literally");
    e.see("ghi<Esc> pasted");
    e.see("  literallyjkl");
}

#[test]
fn wide_characters() {
    let s = Sandbox::new();
    let e = s.open(s.file("a.txt", "日本x e\u{301}!\n"));
    let grid = e.see("x e\u{301}!");
    let cells: Vec<&str> = (0..6).map(|x| grid.get(x, 1).unwrap().text.as_str()).collect();
    assert_eq!(cells, ["日", "", "本", "", "x", " "]);
}

#[test]
fn scrolled_screen_matches_a_full_redraw() {
    let s = Sandbox::new();
    let lines: String =
        (0..400).map(|i| format!("line {i} 漢 {}\n", "ab".repeat(i % 37))).collect();
    let mut e = s.open(s.file("a.lua", &lines));
    e.see("line 1 ");
    let mut seed = 12345u32;
    for round in 0..6 {
        for _ in 0..80 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            match (seed >> 16) % 12 {
                0 => e.press(KeyCode::Char('d'), Mods::CONTROL),
                1 => e.press(KeyCode::Char('u'), Mods::CONTROL),
                2 => e.press(KeyCode::Char('e'), Mods::CONTROL),
                3 => e.press(KeyCode::Char('y'), Mods::CONTROL),
                4 => e.typed("dd"),
                5 => e.typed("p"),
                6 => e.typed("Onew\x1b"),
                7 => e.typed("7j"),
                8 => e.typed("3k"),
                9 => e.press(KeyCode::Char('f'), Mods::CONTROL),
                10 => e.typed("J"),
                _ => e.typed("yyP"),
            }
        }
        e.typed("\x1b");
        e.sync(round * 2);
        let incremental = e.settled();
        e.typed(":mode\n");
        e.sync(round * 2 + 1);
        let full = e.settled();
        assert_eq!(text(&incremental), text(&full), "round {round}");
        assert!(incremental == full, "colours differ in round {round}");
    }
}

#[test]
fn odd_file_names() {
    let names = ["-x", "+q", "a b", "new\nline", "%#$HOME", "-"].map(OsString::from);
    // macOS rejects names that are not valid UTF-8.
    let invalid = cfg!(target_os = "linux")
        .then(|| std::os::unix::ffi::OsStringExt::from_vec(b"bad\xff\xfe".to_vec()));
    for name in names.into_iter().chain(invalid) {
        let s = Sandbox::new();
        let path = s.file(&name, "body\n");
        let mut e = s.open(PathBuf::from(&name));
        e.see("body");
        e.typed("Amore\x1b");
        e.key(KeyCode::F(2));
        content(&path, "bodymore\n");
        let grid = e.see("more");
        assert!(!text(&grid).contains("Press ENTER"), "{name:?}:\n{}", text(&grid));
        // Nothing else may stay behind. nvim can keep a backup while it writes.
        let start = Instant::now();
        loop {
            let entries = fs::read_dir(s.work()).unwrap();
            let names: Vec<_> = entries.map(|e| e.unwrap().file_name()).collect();
            if names == [name.as_os_str()] {
                break;
            }
            assert!(start.elapsed() < DEADLINE, "{name:?} left {names:?}:\n{}", text(&e.0.grid()));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn view_only_cannot_modify() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "one\ntwo\n");
    for config in [NvimConfig::Bundled, NvimConfig::User] {
        let mut options = s.options(config, Some(file.clone()));
        options.view_only = true;
        options.far_keys = true;
        let mut e = s.spawn(options);
        e.see("two");
        e.typed("ddixx\x1b");
        e.see("E21");
        // Dismiss any hit-enter prompt the errors left.
        e.key(KeyCode::Esc);
        e.settled();
        e.key(KeyCode::F(2));
        assert!(!e.0.is_modified());
        assert!(text(&e.0.grid()).contains("one"));
        e.key(KeyCode::F(3));
        assert_eq!(e.exit(), Status::Exited);
        content(&file, "one\ntwo\n");
    }
}

const PLANTED: &str = "vim.api.nvim_set_hl(0, 'Normal', { fg = '#112233', bg = '#445566' })\n\
                       vim.keymap.set('n', '<F2>', 'ofrom user<Esc>')\n";

#[test]
fn bundled_ignores_the_user_config() {
    let s = Sandbox::new();
    let marker = s.root().join("leaked");
    let leak = format!("io.open([[{}]], 'w'):write('x')\n", marker.display());
    for name in ["init.lua", "plugin/p.lua", "after/plugin/p.lua", "ftplugin/text.lua"] {
        s.user_config(name, &format!("{leak}{PLANTED}"));
    }
    let e = s.open(s.file("a.txt", "one\n"));
    let grid = e.see("one");
    assert_eq!(grid.get(10, 5).unwrap().bg, BLUE);
    e.settled();
    assert!(!marker.exists(), "user config ran");
}

#[test]
fn user_and_path_configs_keep_their_colours_and_mappings() {
    let s = Sandbox::new();
    s.user_config("init.lua", PLANTED);
    let other = s.root().join("other.lua");
    fs::write(&other, PLANTED).unwrap();
    for config in [NvimConfig::User, NvimConfig::Path(other)] {
        let file = s.file("a.txt", "one\n");
        let mut options = s.options(config, Some(file));
        options.far_keys = true;
        let mut e = s.spawn(options);
        let grid = e.see("one");
        let cell = grid.get(0, 0).unwrap();
        assert_eq!((cell.fg, cell.bg), (Rgb(0x11, 0x22, 0x33), Rgb(0x44, 0x55, 0x66)));
        e.key(KeyCode::F(2));
        e.see("from user");
        e.key(KeyCode::F(10));
        e.see("Save changes");
        e.typed("n");
        assert_eq!(e.exit(), Status::Exited);
    }
}

#[test]
fn no_far_keys_in_user_mode_by_default() {
    let s = Sandbox::new();
    let mut e = s.spawn(s.options(NvimConfig::User, Some(s.file("a.txt", "one\n"))));
    e.see("one");
    e.key(KeyCode::F(10));
    e.typed("Ax\x1b");
    e.see("onex");
    assert_eq!(e.0.status(), Status::Running);
}

#[test]
fn startup_prompt_can_be_answered() {
    let s = Sandbox::new();
    let answer = s.root().join("answer");
    s.user_config(
        "init.lua",
        &format!(
            "local a = vim.fn.input('PROMPT> ')\nlocal f = io.open([[{}]], 'w'); f:write(a); f:close()\n",
            answer.display()
        ),
    );
    let mut e = s.spawn(s.options(NvimConfig::User, None));
    e.see("PROMPT>");
    e.typed("yes\n");
    content(&answer, "yes");
}

#[test]
fn colon_cq_is_a_normal_exit() {
    let s = Sandbox::new();
    let mut e = s.open(s.file("a.txt", "one\n"));
    e.see("one");
    e.typed(":cq\n");
    assert_eq!(e.exit(), Status::Exited);
}

#[test]
fn a_crash_is_reported() {
    for signal in [libc::SIGKILL, libc::SIGTERM] {
        let s = Sandbox::new();
        let mut e = s.open(s.file("a.txt", "one\n"));
        e.see("one");
        let pid = e.pid(&s);
        unsafe { libc::kill(pid, signal) };
        assert!(matches!(e.exit(), Status::Failed(_)), "{signal}: {:?}", e.0.status());
        wait("the process to be reaped", || gone(pid).then_some(()));
    }
}

#[test]
fn drop_leaves_no_process_and_keeps_unsaved_work() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "one\n");
    let mut e = s.open(file.clone());
    e.see("one");
    let pid = e.pid(&s);
    e.typed("Aprecious\x1b");
    e.see("oneprecious");
    assert!(e.0.is_modified());
    drop(e);
    assert!(gone(pid));
    content(&file, "one\n");

    // The swap file left behind gives a prompt that keys can answer.
    // Tall enough that long temporary paths don't bring up the pager first.
    let mut e =
        s.spawn(Options { height: 50, ..s.options(NvimConfig::Bundled, Some(file.clone())) });
    e.see("(R)ecover");
    e.typed("r");
    e.see("Press ENTER");
    e.typed("\n");
    e.see("oneprecious");
}

#[test]
fn drop_at_a_prompt() {
    let s = Sandbox::new();
    s.user_config("init.lua", "vim.fn.input('PROMPT> ')");
    let e = s.spawn(s.options(NvimConfig::User, None));
    e.see("PROMPT>");
    let start = Instant::now();
    drop(e);
    assert!(start.elapsed() < Duration::from_secs(3));
}

fn spawn_error(s: &Sandbox, program: &Path) -> String {
    let mut options = s.options(NvimConfig::Bundled, None);
    options.program = program.into();
    Nvim::spawn_with_env(options, &s.env(), || {}).err().expect("spawn should fail").to_string()
}

#[test]
fn missing_old_and_broken_programs() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    assert_eq!(
        spawn_error(&s, Path::new("nfar-no-such-nvim")),
        "Neovim was not found (looked for `nfar-no-such-nvim`)"
    );

    // A reply sent before the request would be dropped, so read first.
    // Response 1: [channel, {version: {major: 0, minor: 8, patch: 0}}]
    let reply = "\\224\\001\\001\\300\\222\\001\\201\\247version\\203\
                 \\245major\\000\\245minor\\010\\245patch\\000";
    let script = |name: &str, body: String| {
        let path = s.root().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let old = script("old", format!("head -c1 >/dev/null; printf '{reply}'; exec sleep 5"));
    // Another thread's fork can briefly hold the script open for writing.
    let error = wait("the script to run", || {
        Some(spawn_error(&s, &old)).filter(|e| !e.contains("cannot start"))
    });
    assert_eq!(error, "Neovim 0.9.5 or newer is needed, found 0.8.0");

    let broken = script("broken", "echo kaboom >&2; exit 3".into());
    let error = wait("the script to run", || {
        Some(spawn_error(&s, &broken)).filter(|e| !e.contains("cannot start"))
    });
    assert!(error.contains("did not answer") && error.contains("kaboom"), "{error}");
}
