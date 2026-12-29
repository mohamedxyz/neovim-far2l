//! Against a real `nvim`, isolated in temp XDG dirs.

#[cfg_attr(unix, path = "os/unix.rs")]
#[cfg_attr(windows, path = "os/windows.rs")]
mod os;

use crossterm::event::{KeyModifiers as Mods, MouseButton, MouseEventKind};
use nfar_core::{CellGrid, CursorShape, KeyCode, KeyEvent, MouseEvent, Rgb};
use nfar_nvim::{Nvim, NvimConfig, Options, QuickfixItem, StartAt, Status};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BLUE: Rgb = Rgb(0, 0, 0x80);
// Process start-up is much slower on Windows.
const DEADLINE: Duration = Duration::from_secs(if cfg!(windows) { 45 } else { 15 });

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
        fs::write(&path, content).unwrap_or_else(|e| panic!("cannot write {path:?}: {e}"));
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
            // Windows looks here rather than at HOME.
            ("USERPROFILE", ""),
            ("LOCALAPPDATA", "local"),
            ("APPDATA", "roaming"),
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
            start: StartAt::Top,
            compare_with: None,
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

    fn pid(&mut self, sandbox: &Sandbox) -> u32 {
        let path = sandbox.root().join("pid");
        self.typed(&format!("\x1b:call writefile([getpid()], '{}')\n", path.display()));
        wait("the pid file", || fs::read_to_string(&path).ok()?.trim().parse().ok())
    }
}

/// New files get CRLF line ends on Windows.
fn content(path: &Path, want: &str) {
    let start = Instant::now();
    loop {
        let got = fs::read_to_string(path).map(|c| c.replace("\r\n", "\n"));
        if got.as_deref().ok() == Some(want) {
            return;
        }
        assert!(start.elapsed() < DEADLINE, "{path:?} has {got:?}, not {want:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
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
    wait("word of the save", || (!e.0.is_modified()).then_some(()));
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
    // Where there is no usable clipboard, yanking would report it on screen.
    e.typed(":set clipboard=\n");
    let parsing = "luaeval('tostring((vim.treesitter.highlighter.active\
                   [vim.api.nvim_get_current_buf()] or {}).parsing or false)')";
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
        // Newer versions of Neovim parse in the background, and colour the text
        // once that is done. This one is no real Lua, which takes a while.
        // (This types an Esc first. Two of them would close the editor.)
        e.expect(&s, parsing, "false");
        e.sync(round * 2);
        let incremental = e.settled();
        e.typed(":mode\n");
        e.sync(round * 2 + 1);
        let full = e.settled();
        assert_eq!(text(&incremental), text(&full), "round {round}");
        for y in 0..full.height {
            for x in 0..full.width {
                let (was, is) = (incremental.get(x, y), full.get(x, y));
                assert_eq!(was, is, "round {round}, column {x}:\n{}", full.row_text(y));
            }
        }
    }
}

#[test]
fn odd_file_names() {
    for name in os::odd_names() {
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
    for how in os::KILLS {
        let s = Sandbox::new();
        let mut e = s.open(s.file("a.txt", "one\n"));
        e.see("one");
        let pid = e.pid(&s);
        os::kill(pid, how);
        assert!(matches!(e.exit(), Status::Failed(_)), "{how}: {:?}", e.0.status());
        wait("the process to be gone", || os::gone(pid).then_some(()));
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
    assert!(os::gone(pid));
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
fn missing_program() {
    let s = Sandbox::new();
    assert_eq!(
        spawn_error(&s, Path::new("nfar-no-such-nvim")),
        "Neovim was not found (looked for `nfar-no-such-nvim`)"
    );
}

impl Editor {
    /// The value of a Vim expression, asked for from normal mode.
    fn eval(&mut self, sandbox: &Sandbox, expression: &str) -> String {
        let path = sandbox.root().join("value");
        let _ = fs::remove_file(&path);
        self.typed(&format!("\x1b:call writefile([{expression}], '{}')\n", path.display()));
        let start = Instant::now();
        loop {
            if let Ok(value) = fs::read_to_string(&path)
                && value.ends_with('\n')
            {
                return value.trim_end_matches(['\r', '\n']).to_owned();
            }
            assert!(
                start.elapsed() < DEADLINE,
                "no value of {expression} ({:?}):\n{}",
                self.0.status(),
                text(&self.0.grid())
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Ask until `expression` has the value `want`: requests and typed keys are
    /// not carried out in the order they were sent.
    fn expect(&mut self, sandbox: &Sandbox, expression: &str, want: &str) {
        wait(want, || (self.eval(sandbox, expression) == want).then_some(()));
    }

    fn command(&mut self, command: &str) {
        self.typed(&format!("\x1b:{command}\n"));
    }

    /// Wait for `open` to have arrived at `path`.
    fn at(&self, path: &Path) {
        let start = Instant::now();
        loop {
            let current = self.0.current_file();
            if current.as_ref().is_some_and(|c| same_file(c, path)) {
                return;
            }
            assert!(
                start.elapsed() < DEADLINE,
                "at {current:?}, not {path:?}:\n{}",
                text(&self.0.grid())
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn cursor_line(&mut self, sandbox: &Sandbox) -> String {
        self.eval(sandbox, "line('.') .. ':' .. col('.')")
    }
}

/// The same name in the same folder, however the folder was reached.
fn same_file(a: &Path, b: &Path) -> bool {
    let folder = |p: &Path| p.parent().and_then(|d| fs::canonicalize(d).ok());
    a.file_name() == b.file_name() && folder(a) == folder(b)
}

fn gone_from_screen(e: &Editor, needle: &str) {
    wait("it to leave the screen", || (!text(&e.0.grid()).contains(needle)).then_some(()));
}

#[test]
fn open_takes_any_name_literally() {
    let s = Sandbox::new();
    let mut names = os::odd_names();
    names.extend(["#", "%", "a#b%c", "[x]", "{a,b}", "~x", "`true`"].map(OsString::from));
    if cfg!(unix) {
        names.extend(
            ["a|b", "x|quit", "*", "a?", "end ", "back\\slash", "++ff=dos"].map(OsString::from),
        );
    }
    let mut e = s.open(s.file("start", "start here\n"));
    e.see("start here");
    for (i, name) in names.iter().enumerate() {
        let path = s.file(name, &format!("body number {i}.\n"));
        e.0.open(Path::new(name), StartAt::Top);
        e.see(&format!("body number {i}."));
        e.at(&path);
        let shown = e.0.grid();
        assert!(!text(&shown).contains("Press ENTER"), "{name:?}:\n{}", text(&shown));
    }
    // Each one was opened as itself, so saving makes nothing new.
    e.command("silent wall!");
    let count = fs::read_dir(s.work()).unwrap().count();
    assert_eq!(count, names.len() + 1);
    assert_eq!(e.0.status(), Status::Running);
}

#[test]
fn open_keeps_changes_and_places_the_cursor() {
    for config in [NvimConfig::Bundled, NvimConfig::User] {
        // Each leaves unsaved work and its swap file behind.
        let s = Sandbox::new();
        s.user_config("init.lua", "vim.o.hidden = false\nvim.o.startofline = false\n");
        let lines: String = (1..=100).map(|i| format!("a{i} text\n")).collect();
        let a = s.file("a.txt", &lines);
        let b = s.file("b.txt", "bee one\nbee two\nbee three\n");
        let mut e = s.spawn(s.options(config, Some(a.clone())));
        e.see("a1 text");
        e.typed("40G4|");
        e.typed("iCHANGED\x1b");
        e.see("CHANGED");
        e.0.open(&b, StartAt::Position(2, 3));
        e.see("bee two");
        e.at(&b);
        assert_eq!(e.cursor_line(&s), "2:3");
        assert!(!text(&e.0.grid()).contains("E37"));
        assert_eq!(e.0.unsaved().map(|n| n.len()), Some(1));

        e.0.open(&a, StartAt::Top);
        e.at(&a);
        e.see("CHANGED");
        assert_eq!(e.cursor_line(&s), "40:10", "the cursor is where it was");
        e.0.open(&b, StartAt::End);
        e.at(&b);
        assert_eq!(e.cursor_line(&s), "3:1");
        // Again, while already there.
        e.0.open(&b, StartAt::Position(1, 5));
        // Without a winbar the first line is at the very top.
        wait("the cursor", || e.0.grid().cursor.filter(|c| c.0 == 4));
        e.0.open(Path::new("new.txt"), StartAt::Top);
        e.at(&s.work().join("new.txt"));
        assert!(!s.work().join("new.txt").exists());
    }
}

#[test]
fn open_leaves_any_mode() {
    let s = Sandbox::new();
    let mut e = s.open(s.file("a.txt", "one\n"));
    e.see("one");
    let into: [(&str, &str); 7] = [
        (":echo \"two\\nlines\"\n", "-- hit-enter prompt"),
        ("i", "-- in insert"),
        ("V", "-- visual"),
        (":echo 'half", "-- command line"),
        ("cc", "-- changing"),
        (":terminal\ni", "-- terminal"),
        ("q:", "-- command window"),
    ];
    for (i, (keys, what)) in into.into_iter().enumerate() {
        let body = format!("file for case {i}.");
        let path = s.file(format!("{i}.txt"), &format!("{body}\n"));
        e.typed("\x1b");
        e.typed(keys);
        e.settled();
        e.0.open(&path, StartAt::Top);
        e.see(&body);
        wait(what, || (e.0.grid().cursor_shape == CursorShape::Block).then_some(()));
        e.at(&path);
        assert_eq!(e.eval(&s, "mode()"), "n", "{what}");
    }
}

#[test]
fn open_uses_or_makes_a_normal_window() {
    let s = Sandbox::new();
    let mut e = s.open(s.file("a.txt", "one\n"));
    e.see("one");
    let mut cases = vec![
        "copen",
        "enew | setlocal buftype=nofile bufhidden=hide",
        "only | enew | setlocal buftype=nofile",
        "call nvim_open_win(nvim_create_buf(v:false, v:true), v:true, \
         {'relative': 'editor', 'row': 12, 'col': 30, 'width': 20, 'height': 5})",
    ];
    if e.eval(&s, "exists('+winfixbuf')") == "1" {
        cases.push("only | setlocal winfixbuf");
    }
    for (i, setup) in cases.into_iter().enumerate() {
        e.command("silent! only!");
        e.command(setup);
        let special = e.eval(&s, "win_getid()");
        let body = format!("file for case {i}.");
        let path = s.file(format!("{i}.txt"), &format!("{body}\n"));
        e.0.open(&path, StartAt::Top);
        e.see(&body);
        e.at(&path);
        assert_eq!(e.eval(&s, "&buftype .. '.' .. win_gettype()"), ".", "{setup}");
        if i == 0 {
            assert_ne!(e.eval(&s, "win_getid()"), special);
        }
    }
}

#[test]
fn a_swap_file_question_on_open_reaches_the_user() {
    let s = Sandbox::new();
    let b = s.file("b.txt", "bee\n");
    let mut first = s.open(b.clone());
    first.see("bee");
    first.typed("Aprecious\x1b");
    first.see("beeprecious");
    assert!(first.0.is_modified());
    drop(first);

    let a = s.file("a.txt", "one\n");
    let mut e = s.spawn(Options { height: 50, ..s.options(NvimConfig::Bundled, Some(a)) });
    e.see("one");
    let start = Instant::now();
    e.0.open(&b, StartAt::Top);
    assert!(start.elapsed() < Duration::from_secs(1), "open waited");
    e.see("(R)ecover");
    // Neovim 0.9 cannot answer at a question; later ones can.
    let start = Instant::now();
    assert!(e.0.unsaved().is_none_or(|names| names.is_empty()));
    e.0.current_file();
    assert!(start.elapsed() < Duration::from_secs(2));
    e.typed("r");
    e.see("Press ENTER");
    // Recovering has more than one thing to say.
    wait("the recovered text", || {
        let screen = text(&e.0.grid());
        if screen.contains("Press ENTER") {
            e.key(KeyCode::Enter);
        }
        screen.contains("beeprecious").then_some(())
    });
    e.at(&b);
}

#[test]
fn unsaved_and_current_file() {
    let s = Sandbox::new();
    let a = s.file("a.txt", "one\n");
    let mut e = s.open(a.clone());
    e.see("one");
    assert_eq!(e.0.unsaved(), Some(Vec::new()));
    e.at(&a);
    e.typed("Ax\x1b");
    e.see("onex");
    e.command("enew");
    assert_eq!(wait("an answer", || e.0.current_file().is_none().then_some(1)), 1);
    e.typed("iunnamed\x1b");
    e.see("unnamed");
    e.command("new | setlocal buftype=nofile | call setline(1, 'scratch')");
    e.see("scratch");
    assert_eq!(e.0.current_file(), None);
    let names = wait("the names", || e.0.unsaved().filter(|n| n.len() == 2));
    assert!(names.iter().any(|n| same_file(Path::new(n), &a)), "{names:?}");
    assert!(names.contains(&String::new()), "{names:?}");
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_name_that_is_not_utf8_comes_back_exactly() {
    use std::os::unix::ffi::OsStringExt;
    let s = Sandbox::new();
    let name = OsString::from_vec(b"bad\xff\xfe.txt".to_vec());
    let path = s.file(&name, "odd body\n");
    let e = s.open(path.clone());
    e.see("odd body");
    e.at(&path);
}

fn items(s: &Sandbox, count: usize) -> Vec<QuickfixItem> {
    (0..count)
        .map(|i| QuickfixItem {
            file: s.work().join(format!("f{}.txt", i % 2000)),
            line: i as u64 % 3 + 1,
            column: 2,
            text: format!("found {i}\0 here"),
        })
        .collect()
}

#[test]
fn quickfix_is_filled_without_moving() {
    let s = Sandbox::new();
    s.file("f1.txt", "uno\ndos\ntres\n");
    let mut e = s.open(s.file("a.txt", "one\ntwo\n"));
    // At once: the editor may still be starting.
    e.0.set_quickfix("search 'x'", &items(&s, 5), 1);
    e.see("two");
    let list = "getqflist({'idx': 0, 'size': 0, 'title': 0}).";
    let summary = format!("{list}idx .. ' ' .. {list}size .. ' ' .. {list}title");
    e.expect(&s, &summary, "2 5 search 'x'");
    assert_eq!(e.eval(&s, "winnr('$') .. ' ' .. line('.') .. ' ' .. expand('%:t')"), "1 1 a.txt");
    // Neovim has `]q` itself only from 0.11; the bundled config fills the gap.
    e.typed("[q]q");
    e.see("dos");
    assert_eq!(e.cursor_line(&s), "2:2");

    let many = items(&s, 10_000);
    let start = Instant::now();
    e.0.set_quickfix("many", &many, 20_000);
    assert!(start.elapsed() < Duration::from_secs(1), "set_quickfix waited");
    e.expect(&s, &summary, "10000 10000 many");
    println!("10000 quickfix items in {:?}", start.elapsed());
    e.0.set_quickfix("none", &[], 0);
    e.expect(&s, &format!("{list}size"), "0");
}

/// A file and its older version, both differing from line 30 on.
fn versions(s: &Sandbox) -> (PathBuf, PathBuf) {
    let lines = |changed: &str| -> String {
        (1..=60).map(|i| if i == 30 { changed.to_owned() } else { format!("line {i}\n") }).collect()
    };
    (s.file("now.txt", &lines("the new one\n")), s.file("older.txt", &lines("the old one\n")))
}

fn compare(s: &Sandbox, config: NvimConfig) -> (Editor, PathBuf) {
    let (now, older) = versions(s);
    let mut options = s.options(config, Some(now.clone()));
    options.compare_with = Some(older);
    options.far_keys = true;
    let e = s.spawn(options);
    e.see("the old one");
    e.see("the new one");
    (e, now)
}

#[test]
fn compare_goes_to_the_line_asked_for() {
    let s = Sandbox::new();
    let (now, older) = versions(&s);
    // The last is of a file that has got shorter since.
    for (line, shown) in [(1, "1:1"), (33, "33:1"), (100, "60:1")] {
        let mut options = s.options(NvimConfig::Bundled, Some(now.clone()));
        options.compare_with = Some(older.clone());
        options.start = StartAt::Position(line, 1);
        let mut e = s.spawn(options);
        e.at(&now);
        assert_eq!(e.cursor_line(&s), shown);
        e.command("q");
        assert_eq!(e.exit(), Status::Exited);
    }
}

#[test]
fn compare_shows_the_older_version_on_the_left() {
    for config in [NvimConfig::Bundled, NvimConfig::User] {
        let s = Sandbox::new();
        let (mut e, now) = compare(&s, config);
        e.at(&now);
        assert_eq!(e.cursor_line(&s), "30:1");
        let shape = "winnr() .. winnr('$') .. &diff .. &modifiable";
        assert_eq!(e.eval(&s, shape), "2211");
        let older = "getwinvar(1, '&diff') .. getbufvar(winbufnr(1), '&modifiable') .. \
                     getbufvar(winbufnr(1), '&readonly') .. getbufvar(winbufnr(1), '&buflisted') \
                     .. getbufvar(winbufnr(1), '&bufhidden') .. bufname(winbufnr(1))";
        let older = e.eval(&s, older);
        assert!(older.starts_with("1010wipe") && older.ends_with("older.txt"), "{older}");
        e.command("q");
        assert_eq!(e.exit(), Status::Exited);
    }
}

#[test]
fn compare_ends_whole() {
    for way in ["F10", ":q of a changed file", ":close", ":wq"] {
        let s = Sandbox::new();
        let (mut e, now) = compare(&s, NvimConfig::Bundled);
        match way {
            "F10" => e.key(KeyCode::F(10)),
            ":q of a changed file" => {
                e.typed("Amore\x1b");
                e.command("q");
                e.see("Save changes");
                e.typed("y");
            }
            ":close" => e.command("close"),
            _ => e.command("wq"),
        }
        assert_eq!(e.exit(), Status::Exited, "{way}");
        assert_eq!(fs::read_to_string(&now).unwrap().contains("more"), way.ends_with("file"));
    }
}

#[test]
fn closing_the_older_version_ends_the_comparison() {
    let s = Sandbox::new();
    let (mut e, now) = compare(&s, NvimConfig::Bundled);
    e.command("wincmd h");
    e.command("q");
    gone_from_screen(&e, "the old one");
    e.at(&now);
    assert_eq!(e.eval(&s, "winnr('$') .. &diff"), "10");
}

#[test]
fn f10_asks_about_every_unsaved_buffer() {
    let s = Sandbox::new();
    let a = s.file("a.txt", "one\n");
    let b = s.file("b.txt", "two\n");
    let mut e = s.spawn(s.options(NvimConfig::Bundled, None));
    e.see("[No Name]");
    e.typed("ino name yet\x1b");
    e.see("no name yet");
    e.0.open(&a, StartAt::Top);
    e.at(&a);
    e.typed("Ax\x1b");
    e.see("onex");
    e.0.open(&b, StartAt::Top);
    e.at(&b);
    e.typed("Ay\x1b");
    e.see("twoy");
    e.key(KeyCode::F(10));
    e.see("Save changes to the new file?");
    e.typed("y");
    e.see("Save file as:");
    e.typed("c.txt\n");
    let mut asked = 0;
    while e.0.status() == Status::Running && asked < 5 {
        e.settled();
        if text(&e.0.grid()).contains("[Y]es") {
            e.typed("y");
            asked += 1;
            e.settled();
        }
    }
    assert_eq!(asked, 2, "one question for each named file");
    assert_eq!(e.exit(), Status::Exited);
    content(&s.work().join("c.txt"), "no name yet\n");
    content(&a, "onex\n");
    content(&b, "twoy\n");
}

/// Printed with `--nocapture`, in release for numbers worth quoting.
#[test]
fn time_to_a_frame() {
    let s = Sandbox::new();
    let a = s.file("a.txt", "first file\n");
    let b = s.file("b.txt", "second file\n");
    let start = Instant::now();
    let mut e = s.open(a);
    e.see("first file");
    println!("spawn to first frame with the file: {:?}", start.elapsed());
    e.settled();
    let start = Instant::now();
    e.0.open(&b, StartAt::Top);
    e.see("second file");
    println!("open in a running editor: {:?}", start.elapsed());
}

/// The list is below the line being typed, with a word at the end of a row.
fn suggested(e: &Editor, word: &str) {
    wait(&format!("{word} in the list"), || {
        let grid = e.0.grid();
        (grid.cursor?.1 + 1..grid.height)
            .any(|y| grid.row_text(y).trim().ends_with(word))
            .then_some(())
    });
}

#[test]
fn words_are_suggested_while_typing() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "elephant elegant\n");
    let mut e = s.open(file.clone());
    e.see("elephant");
    // From the first letter on, and nothing is put in unasked.
    e.typed("oe");
    suggested(&e, "elegant");
    e.typed("le");
    suggested(&e, "elegant");
    e.typed("\nele");
    e.see("Line 3/3  Col 4");
    suggested(&e, "elegant");
    e.key(KeyCode::Tab);
    e.see("Col 9");
    e.typed("s ");
    // Without a list, Tab is a Tab.
    e.key(KeyCode::Tab);
    e.typed("|\x1b");
    e.key(KeyCode::F(2));
    content(&file, "elephant elegant\nele\nelephants   |\n");
}

/// Typing faster than the list appears loses nothing.
#[test]
fn suggestions_do_not_get_in_the_way() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "wonder\n");
    let mut e = s.open(file.clone());
    e.see("wonder");
    let fast = "wonderful wondering wonder wont ".repeat(20);
    e.typed(&format!("ggdGi{fast}\nwon\n\x1b"));
    e.key(KeyCode::F(2));
    content(&file, &format!("{fast}\nwon\n\n"));
    // Saved in the middle of a word, it stays saved.
    e.typed("Gowonde");
    e.key(KeyCode::F(2));
    content(&file, &format!("{fast}\nwon\n\nwonde\n"));
    e.settled();
    assert!(!e.0.is_modified());
}

#[test]
fn a_repeated_edit_is_the_same_with_suggestions() {
    let s = Sandbox::new();
    let file = s.file("a.txt", "wonder\n1\n2\n");
    let mut e = s.open(file.clone());
    e.see("wonder");
    e.typed("jA won");
    suggested(&e, "wonder");
    e.key(KeyCode::Tab);
    e.see("1 wonder");
    // Takes the choice, and starts no line.
    e.key(KeyCode::Enter);
    e.typed("\x1bj.");
    e.key(KeyCode::F(2));
    content(&file, "wonder\n1 wonder\n2 wonder\n");
}

#[test]
fn ctrl_and_hjkl_change_windows() {
    let s = Sandbox::new();
    let mut e = s.open(s.file("a.txt", "one\n"));
    e.see("one");
    // Two on the left, one on the right; the first is top left.
    e.typed(":set splitright splitbelow\n:vsplit\n:wincmd h\n:split\n:wincmd k\n");
    for (i, (key, window)) in
        [('j', 2), ('k', 1), ('l', 3), ('h', 1), ('h', 1)].into_iter().enumerate()
    {
        e.press(KeyCode::Char(key), Mods::CONTROL);
        e.typed(&format!(":echo 'in{i}-' .. winnr()\n"));
        e.see(&format!("in{i}-{window}"));
    }
}

#[test]
fn a_users_own_config_gets_neither() {
    let s = Sandbox::new();
    s.user_config("init.lua", "");
    let mut e = s.spawn(s.options(NvimConfig::User, Some(s.file("a.txt", "one\n"))));
    e.see("one");
    e.typed(":echo 'own' .. len(maparg('<C-h>', 'n')) .. exists('#nfar_complete')\n");
    e.see("own00");
}
