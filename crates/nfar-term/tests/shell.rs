//! Against real `/bin/sh` and `bash`, with a throwaway HOME.
//! `powershell.rs` is the Windows counterpart.
#![cfg(unix)]

use nfar_core::{KeyCode, KeyEvent, KeyModifiers as Mods, Rgb};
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
    let env: Vec<(OsString, Option<OsString>)> = [
        ("HOME", Some(home.path().into())),
        ("PS1", Some("READY$ ".into())),
        ("LC_ALL", Some(locale.into())),
        ("ENV", None),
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
    for program in SHELLS {
        let mut t = start(program);
        for name in &names {
            let dir = t.path(name);
            fs::create_dir(&dir).unwrap();
            t.shell.run(&dir, "echo here >mark");
            t.wrote(&dir.join("mark"), b"here\n");
        }
    }
}

#[test]
fn a_failed_cd_runs_nothing() {
    for program in SHELLS {
        let mut t = start(program);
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
    for program in SHELLS {
        let mut t = start(program);
        t.typed("touch oops ");
        t.see("touch oops");
        t.shell.run(&t.path(""), "echo fine >ok");
        t.wrote(&t.path("ok"), b"fine\n");
        assert!(!t.path("oops").exists() && !t.path("cd").exists(), "{program}");
    }
}

#[test]
fn an_unfinished_quote_cannot_turn_a_directory_name_into_commands() {
    for program in SHELLS {
        let mut t = start(program);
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
    for program in SHELLS {
        let home = tempfile::tempdir().unwrap();
        let mut script = OsString::from("printf %s ");
        script.push(quote(&odd));
        let out = std::process::Command::new(program)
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
    for program in SHELLS {
        let mut t = start(program);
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
    for program in SHELLS {
        let mut t = start(program);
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
