//! Windows lets a process ignore Ctrl+C, and its children inherit that. Git Bash
//! starts programs this way. Alone in its file because the flag belongs to the
//! whole process.
#![cfg(windows)]

use nfar_core::{KeyCode, KeyEvent, KeyModifiers};
use nfar_term::Shell;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

#[test]
fn ctrl_c_works_even_if_our_parent_ignored_it() {
    // SAFETY: no handler, only the flag.
    assert_ne!(unsafe { SetConsoleCtrlHandler(None, 1) }, 0);
    let home = tempfile::tempdir().unwrap();
    let mut shell = Shell::spawn(home.path(), 120, 30, || {}).unwrap();
    let wait = |shell: &Shell, what: &str, limit: u64, done: &dyn Fn(&Shell, &str) -> bool| {
        let start = Instant::now();
        loop {
            let g = shell.grid();
            let screen: String =
                (0..g.height).map(|y| g.row_text(y).trim_end().to_owned() + "\n").collect();
            if done(shell, &screen) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(limit), "no {what}:\n{screen}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&shell, "prompt", 60, &|s, _| !s.is_busy());
    shell.run(home.path(), "Write-Host ('r' + 1 + 'n'); Start-Sleep 300");
    wait(&shell, "command", 60, &|_, screen| screen.contains("r1n"));
    std::thread::sleep(Duration::from_millis(500));
    shell.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    wait(&shell, "prompt after Ctrl+C", 30, &|s, _| !s.is_busy());
}
