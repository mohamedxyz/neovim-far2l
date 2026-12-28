//! Against real PowerShell in ConPTY: `pwsh` and Windows PowerShell, whichever
//! are there. The counterpart of `shell.rs`. Failures print the screen.
#![cfg(windows)]

use nfar_core::{KeyCode, KeyEvent, KeyModifiers as Mods, Rgb};
use nfar_term::{Shell, launch_line, quote};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
const DEADLINE: Duration = Duration::from_secs(60);

fn shells() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let windows = Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    let found: Vec<PathBuf> = std::env::split_paths(&path)
        .map(|d| d.join("pwsh.exe"))
        .find(|p| p.symlink_metadata().is_ok())
        .into_iter()
        .chain(Some(windows).filter(|p| p.is_file()))
        .collect();
    assert!(!found.is_empty(), "no PowerShell at all");
    found
}

struct Term {
    shell: Shell,
    home: TempDir,
    name: String,
    wakes: Arc<AtomicUsize>,
}

/// Spawned but not necessarily at its first prompt yet.
fn spawn(program: &Path) -> Term {
    let home = tempfile::tempdir().unwrap();
    let env: Vec<(OsString, Option<OsString>)> = [
        ("POWERSHELL_UPDATECHECK", Some("Off")),
        ("POWERSHELL_TELEMETRY_OPTOUT", Some("1")),
        // One inherited from `pwsh` breaks Windows PowerShell's own modules.
        ("PSModulePath", None),
    ]
    .map(|(k, v)| (k.into(), v.map(OsString::from)))
    .into();
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    let shell = Shell::spawn_program(program, &env, home.path(), 120, 30, move || {
        count.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    let name = program.file_name().unwrap().to_string_lossy().into_owned();
    println!("--- {name}");
    Term { shell, home, name, wakes }
}

fn start(program: &Path) -> Term {
    let term = spawn(program);
    term.idle();
    term
}

impl Term {
    fn screen(&self) -> String {
        let g = self.shell.grid();
        (0..g.height).map(|y| g.row_text(y).trim_end().to_owned() + "\n").collect()
    }

    fn until(&self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < DEADLINE,
                "{}: timed out waiting for {what} (alive {}, busy {}, starting {}):\n{}",
                self.name,
                self.shell.is_alive(),
                self.shell.is_busy(),
                self.shell.is_starting(),
                self.screen()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn see(&self, needle: &str) {
        self.until(&format!("{needle:?} on screen"), |t| t.screen().contains(needle));
    }

    fn idle(&self) {
        self.until("a prompt", |t| !t.shell.is_busy());
    }

    fn wrote(&self, path: &Path, want: &str) {
        self.until(&format!("{path:?} to hold {want:?}"), |_| {
            fs::read_to_string(path).is_ok_and(|s| s.trim_start_matches('\u{feff}') == want)
        });
        self.idle();
    }

    fn run(&mut self, dir: &Path, line: &str) {
        self.shell.run(dir, line);
    }

    fn key(&mut self, code: KeyCode, mods: Mods) {
        self.shell.key(KeyEvent::new(code, mods));
    }

    fn typed(&mut self, s: &str) {
        for c in s.chars() {
            let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            self.key(code, Mods::NONE);
        }
    }

    fn path(&self, name: impl AsRef<OsStr>) -> PathBuf {
        self.home.path().join(name.as_ref())
    }
}

/// Command text that writes `text` to `file` in the current directory.
fn write(file: &str, text: &str) -> String {
    format!("Set-Content -NoNewline -Encoding utf8 -LiteralPath {file} -Value {text}")
}

fn gone(pid: u32) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return true;
        }
        let running = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        CloseHandle(process);
        !running
    }
}

#[test]
fn a_line_run_right_after_spawn_waits_for_the_prompt() {
    for program in shells() {
        let mut t = spawn(&program);
        assert!(t.shell.is_busy() && t.shell.is_starting(), "{}", t.screen());
        let home = t.path("");
        t.run(&home, &write("early", "yes"));
        t.wrote(&t.path("early"), "yes");
    }
}

#[test]
fn runs_commands_in_awkward_directories() {
    let names = [
        "plain",
        "a b",
        "it's",
        "-dash",
        "--",
        "[1]",
        "{x}",
        "a;b & (c)",
        "$HOME `x` %PATH% #y @(1) a,b",
        "x'; New-Item pwned; '",
        "\u{2018}a\u{2019} \u{201a}b\u{201b}; New-Item pwned; \u{2019}",
        "каталог 日本",
    ];
    for program in shells() {
        let mut t = start(&program);
        for name in names {
            let dir = t.path(name);
            fs::create_dir(&dir).unwrap();
            println!("in {name:?}");
            t.run(&dir, &write("mark", "here"));
            t.wrote(&dir.join("mark"), "here");
            assert!(!dir.join("pwned").exists() && !t.path("pwned").exists(), "{}", t.screen());
        }
    }
}

#[test]
fn a_directory_outside_the_basic_plane() {
    for program in shells() {
        let mut t = start(&program);
        let dir = t.path("rocket 🚀");
        fs::create_dir(&dir).unwrap();
        t.run(&dir, &write("mark", "here"));
        t.wrote(&dir.join("mark"), "here");
    }
}

#[test]
fn a_failed_cd_runs_nothing() {
    for program in shells() {
        let mut t = start(&program);
        for line in [
            "New-Item bad1",
            "1; New-Item bad2",
            "}; New-Item bad3; {",
            "New-Item bad4 |\n Out-Null",
        ] {
            t.run(&t.path("missing"), line);
            t.idle();
        }
        t.run(&t.path(""), &write("ok", "done"));
        t.wrote(&t.path("ok"), "done");
        let made: Vec<_> = fs::read_dir(t.path(""))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().starts_with("bad"))
            .collect();
        assert!(made.is_empty(), "{made:?}\n{}", t.screen());
    }
}

#[test]
fn several_statements_and_lines_keep_their_variables() {
    for program in shells() {
        let mut t = start(&program);
        let line = format!("$a = 'mu'\r\n$b = \"it's\"; {}", write("multi", "\"$a $b\""));
        t.run(&t.path(""), &line);
        t.wrote(&t.path("multi"), "mu it's");
        t.run(&t.path(""), &write("again", "$a"));
        t.wrote(&t.path("again"), "mu");
    }
}

#[test]
fn unfinished_input_cannot_turn_a_directory_name_into_commands() {
    for program in shells() {
        let mut t = start(&program);
        let dir = t.path("x'; New-Item pwned; '");
        fs::create_dir(&dir).unwrap();
        // Left open by an earlier command line.
        t.run(&t.path(""), "Write-Output 'abc");
        t.idle();
        t.run(&dir, &write("ok", "one"));
        t.wrote(&dir.join("ok"), "one");
        // Half typed by hand.
        t.typed("New-Item oops ");
        t.see("New-Item oops");
        t.run(&dir, &write("ok", "two"));
        t.wrote(&dir.join("ok"), "two");
        // Left open by hand: the shell stays busy until Ctrl+C.
        t.typed("Write-Output 'abc\n");
        t.see(">>");
        assert!(t.shell.is_busy(), "{}", t.screen());
        t.key(KeyCode::Char('c'), Mods::CONTROL);
        t.idle();
        t.run(&dir, &write("ok", "three"));
        t.wrote(&dir.join("ok"), "three");
        for bad in ["pwned", "oops"] {
            assert!(!t.path(bad).exists() && !dir.join(bad).exists(), "{}", t.screen());
        }
    }
}

#[test]
fn an_unsafe_line_is_refused_visibly() {
    for program in shells() {
        let mut t = start(&program);
        t.run(&t.path(""), "New-Item\tbad");
        t.see("command not run");
        assert!(!t.path("bad").exists());
    }
}

#[test]
fn quoting_and_launching() {
    let odd = "a'b \u{2018}c\u{2019} \u{201a}d\u{201b} $x `y` \"z\" \u{201c}w\u{201d}";
    for program in shells() {
        let mut t = start(&program);
        let value = quote(OsStr::new(odd)).into_string().unwrap();
        t.run(&t.path(""), &write("q", &value));
        t.wrote(&t.path("q"), odd);

        fs::write(t.path("it's a test.cmd"), "@echo hi>launched\r\n").unwrap();
        let line = launch_line(OsStr::new("it's a test.cmd")).unwrap();
        t.run(&t.path(""), &line);
        t.wrote(&t.path("launched"), "hi\r\n");
    }
}

#[test]
fn busy_covers_cmdlets_and_loops() {
    for program in shells() {
        let mut t = start(&program);
        for round in 0..20 {
            let command = ["Start-Sleep 300", "while ($true) { }"][round % 2];
            // Until the command runs, Ctrl+C is a key for the line editor. So wait
            // for a sign of life: a fixed pause is not enough on a busy machine.
            t.typed(&format!("Write-Host ('r' + {round} + 'n'); {command}\n"));
            t.see(&format!("r{round}n"));
            std::thread::sleep(Duration::from_millis(300));
            assert!(t.shell.is_busy(), "{command}:\n{}", t.screen());
            t.key(KeyCode::Char('c'), Mods::CONTROL);
            t.idle();
        }
        // An empty line comes straight back.
        t.key(KeyCode::Enter, Mods::NONE);
        t.idle();
    }
}

#[test]
fn the_original_prompt_is_kept_and_sees_the_last_result() {
    for program in shells() {
        let mut t = start(&program);
        t.see("PS ");
        t.typed("$global:__nfarPrompt = { 'last={0}> ' -f $global:? }\n");
        t.see("last=True>");
        t.typed("Get-Item no-such-item\n");
        t.see("last=False>");
        t.idle();
    }
}

#[test]
fn keys_colours_wide_characters_and_size() {
    for program in shells() {
        let mut t = start(&program);
        assert!(t.wakes.load(Ordering::Relaxed) > 0);
        t.typed("Clear-Host; Write-Host -ForegroundColor Red ('XY' + 'Z日.')\n");
        t.see("XYZ日.");
        let g = t.shell.grid();
        let y = (0..g.height).find(|&y| g.row_text(y).starts_with("XYZ")).unwrap();
        assert_eq!(g.get(0, y).unwrap().fg, Rgb(255, 0, 0), "{}", t.screen());
        assert_eq!(g.get(3, y).unwrap().text, "日", "{}", t.screen());
        assert_eq!(g.get(4, y).unwrap().text, "", "{}", t.screen());
        t.idle();

        // Up recalls the last command.
        t.typed("Add-Content -NoNewline -LiteralPath up -Value x\n");
        t.wrote(&t.path("up"), "x");
        t.key(KeyCode::Up, Mods::NONE);
        t.key(KeyCode::Enter, Mods::NONE);
        t.wrote(&t.path("up"), "xx");

        // AltGr arrives as Ctrl+Alt with the character.
        t.typed("Set-Content -NoNewline -Encoding utf8 -LiteralPath at -Value 'a");
        t.key(KeyCode::Char('@'), Mods::CONTROL | Mods::ALT);
        t.typed("ż'\n");
        t.wrote(&t.path("at"), "a@ż");

        t.shell.resize(100, 30);
        assert_eq!(t.shell.grid().width, 100);
        t.typed("'w=' + $Host.UI.RawUI.WindowSize.Width\n");
        t.see("w=100");
    }
}

#[test]
fn a_paste_without_a_newline_does_not_run() {
    for program in shells() {
        let mut t = start(&program);
        // Short enough not to wrap. With the switch first, PowerShell takes
        // `yes` for the file name.
        t.shell.paste("Set-Content pasted yes -NoNewline");
        t.see("pasted yes");
        std::thread::sleep(Duration::from_secs(1));
        assert!(!t.path("pasted").exists(), "{}", t.screen());
        t.typed("\n");
        t.wrote(&t.path("pasted"), "yes");
    }
}

#[test]
fn exit_is_noticed() {
    for program in shells() {
        let mut t = start(&program);
        let before = t.wakes.load(Ordering::Relaxed);
        t.typed("exit\n");
        t.until("exit", |t| !t.shell.is_alive());
        assert!(!t.shell.is_busy() && !t.shell.is_starting());
        t.until("a wake", |t| t.wakes.load(Ordering::Relaxed) > before);
        let home = t.path("");
        t.run(&home, "Get-Item .");
    }
}

#[test]
fn drop_leaves_no_process_behind_even_amid_output() {
    for program in shells() {
        let mut t = start(&program);
        t.typed("$c = Start-Process ping -ArgumentList '-n','60','127.0.0.1' -PassThru ");
        t.typed("-NoNewWindow -RedirectStandardOutput ping.log\n");
        t.idle();
        t.run(&t.path(""), &write("pids", "\"$PID $($c.Id)\""));
        t.until("the pids", |t| fs::read_to_string(t.path("pids")).is_ok_and(|s| s.contains(' ')));
        let pids: Vec<u32> = fs::read_to_string(t.path("pids"))
            .unwrap()
            .trim_start_matches('\u{feff}')
            .split_whitespace()
            .map(|p| p.parse().unwrap())
            .collect();
        assert!(pids.iter().all(|&p| !gone(p)), "{pids:?}");
        t.idle();
        t.typed("while ($true) { 'spam' * 20 }\n");
        t.see("spamspam");

        let Term { shell, home, .. } = t;
        let start = Instant::now();
        drop(shell);
        assert!(start.elapsed() < Duration::from_secs(10), "drop took {:?}", start.elapsed());
        for pid in pids {
            while !gone(pid) {
                assert!(start.elapsed() < DEADLINE, "{pid} left behind");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        drop(home);
    }
}

#[test]
fn programs_with_their_own_window_outlive_the_shell() {
    for program in shells() {
        let mut t = start(&program);
        t.typed("$c = Start-Process ping -ArgumentList '-n','60','127.0.0.1' -PassThru ");
        t.typed("-WindowStyle Minimized\n");
        t.idle();
        t.run(&t.path(""), &write("pid", "\"$($c.Id)\""));
        t.until("the pid", |t| fs::read_to_string(t.path("pid")).is_ok_and(|s| !s.is_empty()));
        t.idle();
        let pid = fs::read_to_string(t.path("pid")).unwrap();
        let pid: u32 = pid.trim_start_matches('\u{feff}').trim().parse().unwrap();
        drop(t);
        std::thread::sleep(Duration::from_secs(1));
        assert!(!gone(pid));
        let mut kill = std::process::Command::new("taskkill");
        assert!(kill.args(["/F", "/PID", &pid.to_string()]).status().unwrap().success());
    }
}

#[test]
fn a_bad_directory_is_an_error() {
    assert!(Shell::spawn(Path::new("Z:\\no\\such\\dir"), 80, 24, || {}).is_err());
}

#[test]
fn knows_where_the_shell_is_and_scrolls_back() {
    for program in shells() {
        let mut t = start(&program);
        let dir = t.path("some; dir \u{436}");
        fs::create_dir(&dir).unwrap();
        t.run(&dir, "1..200 | ForEach-Object { \"line $_.\" }");
        t.see("line 200.");
        t.idle();
        // Short 8.3 names in the temporary path are kept or not; compare the end.
        t.until("the new directory", |t| {
            t.shell.cwd().is_some_and(|d| d.file_name() == dir.file_name())
        });
        t.key(KeyCode::PageUp, Mods::SHIFT);
        assert!(!t.screen().contains("line 200."), "{}", t.screen());
        t.key(KeyCode::PageDown, Mods::SHIFT);
        t.see("line 200.");
        let text = t.shell.text();
        assert!(text.contains("line 1.\nline 2.\n"), "{text}");
        t.typed("cd HKCU:\\\n");
        t.until("no directory", |t| t.shell.cwd().is_none());
    }
}
