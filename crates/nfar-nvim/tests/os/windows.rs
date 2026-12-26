use super::*;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

/// The exit code to kill with: 1 is what Task Manager uses, and what `:cq` uses;
/// the other is an access violation.
pub const KILLS: [u32; 2] = [1, 0xC000_0005];

pub fn kill(pid: u32, code: u32) {
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!process.is_null(), "cannot open {pid}");
        assert_ne!(TerminateProcess(process, code), 0);
        CloseHandle(process);
    }
}

pub fn gone(pid: u32) -> bool {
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

pub fn odd_names() -> Vec<OsString> {
    ["-x", "+q", "a b", "%PATH%", "$HOME", "[1]", "{x}", "it's", "a&b^c!", "ünï 日本 🚀", "-"]
        .map(OsString::from)
        .to_vec()
}

fn find_nvim() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("nvim.exe"))
        .find(|p| p.is_file())
        .expect("nvim.exe on PATH")
}

fn edit(s: &Sandbox, program: PathBuf) {
    let file = s.file("a b.txt", "one\n");
    let mut options = s.options(NvimConfig::Bundled, Some(file.clone()));
    options.program = program;
    let mut e = s.spawn(options);
    e.see("one");
    e.typed("Atwo\x1b");
    e.key(KeyCode::F(2));
    content(&file, "onetwo\n");
    e.key(KeyCode::F(10));
    assert_eq!(e.exit(), Status::Exited);
}

#[test]
fn a_cmd_shim_works() {
    let s = Sandbox::new();
    let shim = s.root().join("shim.cmd");
    fs::write(&shim, format!("@\"{}\" %*\r\n", find_nvim().display())).unwrap();
    edit(&s, shim);
}

#[test]
fn a_program_planted_in_the_browsed_folder_does_not_run() {
    let s = Sandbox::new();
    s.file("nvim.exe", "not a program");
    s.file("nfar-planted.cmd", "@echo planted\r\n");
    edit(&s, "nvim".into());
    assert_eq!(
        spawn_error(&s, Path::new("nfar-planted")),
        "Neovim was not found (looked for `nfar-planted`)"
    );
}

#[test]
fn a_broken_program_shows_its_error() {
    let s = Sandbox::new();
    let broken = s.root().join("broken.cmd");
    fs::write(&broken, "@echo kaboom 1>&2\r\n@exit /b 3\r\n").unwrap();
    let error = spawn_error(&s, &broken);
    assert!(error.contains("did not answer") && error.contains("kaboom"), "{error}");
}

#[test]
fn drop_leaves_nothing_of_a_shim_behind() {
    let s = Sandbox::new();
    let shim = s.root().join("shim.cmd");
    fs::write(&shim, format!("@\"{}\" %*\r\n", find_nvim().display())).unwrap();
    let mut options = s.options(NvimConfig::Bundled, Some(s.file("a.txt", "one\n")));
    options.program = shim;
    let mut e = s.spawn(options);
    e.see("one");
    let pid = e.pid(&s);
    drop(e);
    wait("nvim behind the shim to die", || gone(pid).then_some(()));
}

/// Neovim needs long paths enabled in the registry for this, so only report.
#[test]
fn a_path_longer_than_260_characters() {
    let s = Sandbox::new();
    let mut dir = s.work();
    while dir.as_os_str().len() < 300 {
        dir.push("a-rather-long-directory-name");
    }
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("deep.txt");
    fs::write(&file, "deep\n").unwrap();
    let options = Options { cwd: dir, ..s.options(NvimConfig::Bundled, Some(file)) };
    let e = s.spawn(options);
    let grid = e.settled();
    println!("long path: opened = {}\n{}", text(&grid).contains("deep"), text(&grid));
    assert_eq!(e.0.status(), Status::Running, "{}", text(&grid));
}
