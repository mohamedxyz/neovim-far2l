//! Against real `/bin/sh`, `bash`, `zsh` and `fish`, with a throwaway HOME.
//! `powershell.rs` is the Windows counterpart.
#![cfg(unix)]

use crossterm::event::MouseEventKind;
use nfar_core::{KeyCode, KeyEvent, KeyModifiers as Mods, MouseEvent, Rgb};
use nfar_term::{Shell, quote};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const SHELLS: [&str; 2] = ["/bin/sh", "/bin/bash"];

/// Those two, and `zsh` and `fish` where installed. GitHub's Linux must have both.
fn shells() -> Vec<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut found: Vec<String> = SHELLS.map(String::from).into();
    for name in ["zsh", "fish"] {
        let at = std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file());
        match at {
            Some(program) => found.push(program.to_str().unwrap().into()),
            None if cfg!(target_os = "linux") => {
                assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "{name} is not installed");
            }
            None => {}
        }
    }
    found
}
const DEADLINE: Duration = Duration::from_secs(15);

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

struct Term {
    shell: Shell,
    home: TempDir,
    wakes: Arc<AtomicUsize>,
}

fn start(program: &str) -> Term {
    start_in(program, "C.UTF-8")
}

fn start_in(program: &str, locale: &str) -> Term {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join(".bashrc"), "PS1='READY$ '\nFROM_RC=loaded\n").unwrap();
    // Ubuntu's own zshrc may otherwise stop to ask about directory permissions.
    fs::write(home.path().join(".zshenv"), "skip_global_compinit=1\n").unwrap();
    fs::write(home.path().join(".zshrc"), "PS1='READY$ '\n").unwrap();
    fs::create_dir_all(home.path().join(".config/fish")).unwrap();
    fs::write(
        home.path().join(".config/fish/config.fish"),
        "set -g fish_greeting\nfunction fish_prompt; echo -n 'READY$ '; end\n",
    )
    .unwrap();
    let env: Vec<(OsString, Option<OsString>)> = [
        ("HOME", Some(home.path().into())),
        ("PS1", Some("READY$ ".into())),
        ("LC_ALL", Some(locale.into())),
        ("ENV", None),
        ("ZDOTDIR", None),
        ("XDG_CONFIG_HOME", None),
        ("XDG_DATA_HOME", None),
        ("INPUTRC", None),
        ("PROMPT_COMMAND", None),
    ]
    .map(|(k, v)| (k.into(), v))
    .into();
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    let shell = Shell::spawn_program(Path::new(program), &env, home.path(), 80, 24, move || {
        count.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    let term = Term { shell, home, wakes };
    term.see("$ ");
    term
}

impl Term {
    fn screen(&self) -> String {
        let g = self.shell.grid();
        (0..g.height).map(|y| g.row_text(y) + "\n").collect()
    }

    fn see(&self, needle: &str) {
        let start = Instant::now();
        while !self.screen().contains(needle) {
            assert!(start.elapsed() < DEADLINE, "no {needle:?} on screen:\n{}", self.screen());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn typed(&mut self, s: &str) {
        for c in s.chars() {
            let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            self.shell.key(KeyEvent::new(code, Mods::NONE));
        }
    }

    fn ctrl(&mut self, c: char) {
        self.shell.key(KeyEvent::new(KeyCode::Char(c), Mods::CONTROL));
    }

    fn wrote(&self, path: &Path, want: &[u8]) {
        let start = Instant::now();
        while fs::read(path).ok().as_deref() != Some(want) {
            assert!(start.elapsed() < DEADLINE, "{path:?} not written:\n{}", self.screen());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn path(&self, name: impl AsRef<OsStr>) -> PathBuf {
        self.home.path().join(name.as_ref())
    }
}

fn gone(pid: libc::pid_t) -> bool {
    unsafe { libc::kill(pid, 0) == -1 }
}

fn pid_in(path: &Path) -> libc::pid_t {
    wait("a pid", || fs::read_to_string(path).ok()?.trim().parse().ok())
}

#[test]
fn runs_commands_in_awkward_directories() {
    let mut names: Vec<OsString> = [
        "plain",
        "a b",
        "it's",
        "-dash",
        "--",
        "new\nline",
        "back\\slash\\\\x\\",
        "$HOME `x` !y \"q\"",
        "*?[a]{b}",
        "каталог 日本",
    ]
    .map(OsString::from)
    .into();
    if cfg!(target_os = "linux") {
        names.push(OsString::from_vec(b"raw\xff".to_vec()));
    }
    for program in shells() {
        let mut t = start(&program);
        for name in &names {
            let dir = t.path(name);
            fs::create_dir(&dir).unwrap();
            if name.to_str().is_none() && !SHELLS.contains(&program.as_str()) {
                // What fish would make of it.
                fs::create_dir(t.path("raw")).unwrap();
                t.shell.run(&dir, "echo here >mark");
                t.see("command not run");
                t.shell.run(&t.path(""), "echo after >ok");
                t.wrote(&t.path("ok"), b"after\n");
                assert!(!t.path("raw").join("mark").exists());
                continue;
            }
            t.shell.run(&dir, "echo here >mark");
            t.wrote(&dir.join("mark"), b"here\n");
        }
    }
}

#[test]
fn knows_where_the_shell_is_and_what_it_runs() {
    for program in shells() {
        let mut t = start(&program);
        fs::create_dir(t.path("some dir")).unwrap();
        let dir = t.path("some dir").canonicalize().unwrap();
        t.typed("cd 'some dir'\n");
        wait("the new directory", || (t.shell.cwd()? == dir).then_some(()));
        assert_eq!(t.shell.foreground(), None);
        t.typed("sleep 30\n");
        wait("a foreground job", || t.shell.is_busy().then_some(()));
        if cfg!(target_os = "linux") {
            wait("its name", || (t.shell.foreground()? == "sleep 30").then_some(()));
        }
    }
}

#[test]
fn output_scrolls_back() {
    let mut t = start("/bin/bash");
    t.typed("seq -f 'line %g.' 1 300\n");
    t.see("line 300.");
    let shift = |code| KeyEvent::new(code, Mods::SHIFT);
    t.shell.key(shift(KeyCode::PageUp));
    assert!(!t.screen().contains("line 300.") && t.shell.grid().cursor.is_none());
    t.shell.key(shift(KeyCode::PageDown));
    t.see("line 300.");
    let wheel = |kind| MouseEvent { kind, column: 0, row: 0, modifiers: Mods::NONE };
    t.shell.mouse(wheel(MouseEventKind::ScrollUp));
    t.shell.scroll(10_000);
    t.see("line 1.");
    t.typed("x");
    t.see("line 300.");
    let text = t.shell.text();
    assert!(text.contains("line 1.\nline 2.\n") && text.contains("line 299.\nline 300.\n"));

    // A pager without mouse support gets arrow keys; one with it, the events.
    t.shell.key(KeyEvent::new(KeyCode::Backspace, Mods::NONE));
    t.typed("printf '\\033[?1049h'; cat -v\n");
    wait("cat", || t.shell.is_busy().then_some(()));
    t.shell.mouse(wheel(MouseEventKind::ScrollDown));
    t.see("^[[B^[[B^[[B");
    t.ctrl('c');
    wait("an idle shell", || (!t.shell.is_busy()).then_some(()));
    std::thread::sleep(Duration::from_millis(100));
    t.typed("printf '\\033[?1000h\\033[?1006hreading'; cat -v\n");
    t.see("reading");
    wait("cat", || t.shell.is_busy().then_some(()));
    t.shell.mouse(wheel(MouseEventKind::ScrollDown));
    t.see("^[[<65;1;1M");
}

#[test]
fn a_failed_cd_runs_nothing() {
    for program in shells() {
        let mut t = start(&program);
        let home = t.path("");
        for line in ["touch bad1", "true; touch bad2", "false || touch bad3", "true & touch bad4"] {
            t.shell.run(&t.path("missing"), line);
        }
        t.shell.run(&home, "echo done >ok; echo two >>ok");
        t.wrote(&home.join("ok"), b"done\ntwo\n");
        let made: Vec<_> = fs::read_dir(&home)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.as_encoded_bytes().starts_with(b"bad"))
            .collect();
        assert!(made.is_empty(), "{program}: {made:?}");
    }
}

#[test]
fn unsafe_directory_is_refused_visibly() {
    let mut t = start("/bin/bash");
    let dir = t.path("a\tb");
    fs::create_dir(&dir).unwrap();
    t.shell.run(&dir, "touch mark");
    t.see("command not run");
    t.shell.run(&t.path(""), "echo after >ok");
    t.wrote(&t.path("ok"), b"after\n");
    assert!(!dir.join("mark").exists() && !t.path("mark").exists());
}

#[test]
fn half_typed_input_is_discarded_before_running() {
    for program in shells() {
        let mut t = start(&program);
        t.typed("touch oops ");
        t.see("touch oops");
        t.shell.run(&t.path(""), "echo fine >ok");
        t.wrote(&t.path("ok"), b"fine\n");
        assert!(!t.path("oops").exists() && !t.path("cd").exists(), "{program}");
    }
}

#[test]
fn an_unfinished_quote_cannot_turn_a_directory_name_into_commands() {
    for program in shells() {
        let mut t = start(&program);
        let dir = t.path("x; touch pwned; y");
        fs::create_dir(&dir).unwrap();
        // Left open by an earlier command line.
        t.shell.run(&t.path(""), "echo 'abc");
        t.shell.run(&dir, "echo one >ok");
        t.wrote(&dir.join("ok"), b"one\n");
        // Left open by hand.
        t.typed("echo 'abc\n");
        t.shell.run(&dir, "echo two >ok");
        t.wrote(&dir.join("ok"), b"two\n");
        assert!(!t.path("pwned").exists() && !dir.join("pwned").exists(), "{program}");
    }
}

#[test]
fn quoting_is_byte_exact() {
    let odd = OsString::from_vec(b"a'b\\c\\\\ $x `y` \"z\"\n\t\xff'".to_vec());
    for program in shells() {
        let home = tempfile::tempdir().unwrap();
        let mut script = OsString::from("printf %s ");
        script.push(quote(&odd));
        let out = std::process::Command::new(&program)
            .arg("-c")
            .arg(script)
            .current_dir(&home)
            .output()
            .unwrap();
        assert_eq!(out.stdout, odd.clone().into_vec(), "{program}");
    }
}

#[test]
fn rc_files_keys_colours_wide_characters_and_size() {
    let mut t = start("/bin/bash");
    assert!(t.wakes.load(Ordering::Relaxed) > 0);
    t.typed("echo rc=$FROM_RC term=$TERM\n");
    t.see("rc=loaded term=xterm-256color");

    t.typed("clear; printf '\\033[31;44;1mX\\033[0;38;5;196mY\\033[48;2;1;2;3mZ\\033[0m日.\\n'\n");
    t.see("XYZ日.");
    let g = t.shell.grid();
    let y = (0..g.height).find(|&y| g.row_text(y).starts_with("XYZ")).unwrap();
    let cell = |x| g.get(x, y).unwrap();
    assert_eq!((cell(0).fg, cell(0).bg, cell(0).bold), (Rgb(0xa0, 0, 0), Rgb(0, 0, 0x80), true));
    assert_eq!((cell(1).fg, cell(1).bg), (Rgb(255, 0, 0), Rgb(0, 0, 0)));
    assert_eq!(cell(2).bg, Rgb(1, 2, 3));
    assert_eq!((cell(3).text.as_str(), cell(4).text.as_str()), ("日", ""));
    assert_eq!(cell(3).fg, Rgb(0xc0, 0xc0, 0xc0));
    assert!(g.cursor.is_some());

    t.shell.resize(100, 30);
    assert_eq!((t.shell.grid().width, t.shell.grid().height), (100, 30));
    t.typed("stty size\n");
    t.see("30 100");
    t.shell.resize(0, 0);
    t.typed("echo 日本語\n");
    t.shell.resize(80, 24);

    t.typed("clear; printf '\\033[6n'; read -rsd R r; echo \"at ${r#?}\"\n");
    t.see("at [1;1");
}

#[test]
fn paste_is_bracketed_for_programs_that_ask() {
    let mut t = start("/bin/sh");
    t.typed("printf '\\033[?2004hrea%s' dy; cat -v\n");
    t.see("ready");
    t.shell.paste("one\x1b[201~two\n");
    t.see("^[[200~onetwo");
    t.typed("\n");
    t.see("^[[201~");
}

// macOS ships bash 3.2, which is too old to know about bracketed paste.
#[cfg(target_os = "linux")]
#[test]
fn paste_does_not_run_in_bash() {
    let mut t = start("/bin/bash");
    t.shell.paste("echo one >p\x1b[201~\necho two >>p\n");
    t.see("echo two >>p");
    assert!(!t.path("p").exists(), "a bracketed paste does not run by itself");
    t.typed("\n");
    t.wrote(&t.path("p"), b"one\ntwo\n");
}

#[test]
fn busy_exit_and_wake() {
    for program in shells() {
        let mut t = start(&program);
        wait("an idle shell", || (!t.shell.is_busy()).then_some(()));
        t.typed("sleep 30\n");
        wait("a foreground job", || t.shell.is_busy().then_some(()));
        // A child that has not reached `exec` yet can swallow the first one.
        wait("an idle shell", || {
            t.ctrl('c');
            std::thread::sleep(Duration::from_millis(50));
            (!t.shell.is_busy()).then_some(())
        });
        assert!(t.shell.is_alive());
        let before = t.wakes.load(Ordering::Relaxed);
        t.typed("exit\n");
        wait("exit", || (!t.shell.is_alive()).then_some(()));
        assert!(!t.shell.is_busy());
        wait("a wake", || (t.wakes.load(Ordering::Relaxed) > before).then_some(()));
        t.shell.run(&t.path(""), "ls");
    }
}

#[test]
fn drop_kills_the_shell_and_its_jobs() {
    for program in SHELLS {
        let mut t = start(program);
        t.typed("echo $$ >shell\n");
        let shell = pid_in(&t.path("shell"));
        // A foreground job that ignores the hangup.
        t.typed("sh -c 'trap \"\" HUP; echo $$ >job; exec sleep 30'\n");
        let job = pid_in(&t.path("job"));
        let Term { shell: owner, home, .. } = t;
        drop(owner);
        assert!(gone(shell), "{program}: shell left behind");
        // The job is not our child, so init reaps it in its own time.
        wait("the job to die", || {
            let state = fs::read_to_string(format!("/proc/{job}/stat")).unwrap_or_default();
            (gone(job) || state.contains(") Z ")).then_some(())
        });
        drop(home);
    }
}

#[test]
fn half_typed_input_survives_drop_unexecuted() {
    for program in shells() {
        let mut t = start(&program);
        t.typed("touch never");
        t.see("touch never");
        let Term { shell, home, .. } = t;
        drop(shell);
        assert!(!home.path().join("never").exists(), "{program}");
    }
}

#[test]
fn a_bad_directory_is_an_error() {
    assert!(Shell::spawn(Path::new("/no/such/dir"), 80, 24, || {}).is_err());
}
