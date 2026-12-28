use crate::{Status, rpc};
use anyhow::{Result, bail};
use nfar_core::KeyModifiers;
use rmpv::Value;
use std::ffi::{OsStr, OsString, c_void};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const LEAVING: &str = "nfar_leave";

/// Where `program` is, looking only at absolute `PATH` entries. The normal
/// Windows search would take an `nvim.exe` planted in the folder being browsed.
fn find(program: &Path, path: Option<OsString>) -> Option<PathBuf> {
    let candidates = |base: PathBuf| {
        let extensions: &[&str] =
            if base.extension().is_some() { &[""] } else { &["exe", "cmd", "bat"] };
        extensions.iter().find_map(move |ext| {
            let mut file = base.clone().into_os_string();
            if !ext.is_empty() {
                file.push(".");
                file.push(ext);
            }
            // Not `is_file`: app execution aliases cannot be followed.
            let file = PathBuf::from(file);
            file.symlink_metadata().is_ok_and(|m| !m.is_dir()).then_some(file)
        })
    };
    if program.components().count() > 1 {
        return program.is_absolute().then(|| candidates(program.to_owned())).flatten();
    }
    std::env::split_paths(&path?)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| candidates(dir.join(program)))
}

pub fn command(program: &Path, path: Option<OsString>) -> io::Result<Command> {
    let program = find(program, path).ok_or(io::ErrorKind::NotFound)?;
    // Rust runs `.cmd` and `.bat` shims through cmd.exe, with safe quoting.
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    // Nor may nvim look for its own helpers in the folder being browsed.
    command.env("NoDefaultCurrentDirectoryInExePath", "1");
    Ok(command)
}

/// A process cannot start in a directory longer than `MAX_PATH`.
/// A file name as nvim gave it, which is UTF-8 here.
pub fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

pub fn child_cwd(cwd: &Path) -> PathBuf {
    if cwd.as_os_str().encode_wide().count() < 258 { cwd.to_owned() } else { std::env::temp_dir() }
}

/// AltGr arrives as Ctrl+Alt along with the character it produced.
pub fn char_mods(c: char, mods: KeyModifiers) -> KeyModifiers {
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if mods.contains(altgr) && !c.is_ascii_alphanumeric() && c != ' ' { mods - altgr } else { mods }
}

/// Killing a process leaves exit code 1, the same as `:cq`. Only nvim knows the
/// difference, so ask it to say when it is leaving.
pub fn watch_exit(rpc: &mut rpc::Client, api_info: &Value) {
    let Some(channel) = api_info.as_array().and_then(|a| a.first()) else { return };
    let lua = "local channel = ... \
               vim.api.nvim_create_autocmd('VimLeavePre', { \
                 group = vim.api.nvim_create_augroup('nfar_leave', {}), \
                 callback = function() pcall(vim.rpcrequest, channel, 'nfar_leave') end })";
    rpc.send("nvim_exec_lua", vec![lua.into(), Value::Array(vec![channel.clone()])]);
}

/// Holds nvim and whatever it starts, so that nothing is orphaned if nfar dies.
struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Self> {
        // SAFETY: no attributes, no name; the handle is checked and then owned.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(unsafe { OwnedHandle::from_raw_handle(handle) });
        job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        Ok(job)
    }

    fn limit(&self, flags: u32) -> io::Result<()> {
        // SAFETY: an all-zero limit structure is valid and means "no limits".
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: the structure matches the class and its size.
        let ok = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast::<c_void>(),
                size_of_val(&info) as u32,
            )
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

pub struct Process {
    child: Child,
    job: Option<Job>,
}

impl Process {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let child = command.spawn()?;
        let job = Job::new().ok().filter(|job| {
            // SAFETY: both handles are open.
            unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) != 0 }
        });
        Ok(Process { child, job })
    }

    pub fn pipes(&mut self) -> Option<(ChildStdin, ChildStdout, ChildStderr)> {
        Some((self.child.stdin.take()?, self.child.stdout.take()?, self.child.stderr.take()?))
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// The whole tree: behind a shim, nvim is a grandchild.
    pub fn kill(&mut self) {
        if let Some(job) = &self.job {
            // SAFETY: the handle is open.
            unsafe { TerminateJobObject(job.0.as_raw_handle(), 1) };
        }
        let _ = self.child.kill();
    }

    /// End it for `Nvim::drop`, without losing unsaved work.
    pub fn shutdown(&mut self, rpc: &mut rpc::Client, grace: Duration) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            // It quit by itself. Programs it started (a browser, say) may stay.
            if let Some(job) = &self.job {
                let _ = job.limit(0);
            }
            return;
        }
        // Get unsaved work into the swap files while nvim still listens. At a
        // prompt it cannot, and the wait is short.
        let lua = "for _, b in ipairs(vim.api.nvim_list_bufs()) do \
                   if vim.bo[b].modified then \
                   pcall(vim.api.nvim_buf_call, b, function() vim.cmd('silent! preserve') end) \
                   end end";
        let _ = rpc.call("nvim_exec_lua", vec![lua.into(), Value::Array(vec![])], grace / 3);
        rpc.close();
        let deadline = Instant::now() + grace;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        self.kill();
        let _ = self.child.wait();
    }
}

pub fn verdict(exit: Option<ExitStatus>, drawn: bool, stderr: &str, left: bool) -> Status {
    let failed = |what: String| {
        Status::Failed(if stderr.is_empty() { what } else { format!("{what}\n{stderr}") })
    };
    match exit.and_then(|e| e.code()).map(|code| code as u32) {
        None => failed("Lost track of Neovim".into()),
        Some(0) => Status::Exited,
        // NTSTATUS errors: access violation and friends.
        Some(code @ 0xC000_0000..) => failed(format!("Neovim crashed (0x{code:08X})")),
        Some(code) if !drawn && !stderr.is_empty() => {
            failed(format!("Neovim failed to start (exit code {code})"))
        }
        // `:cq` says goodbye first; a killed process cannot.
        Some(code) if !left => failed(format!("Neovim stopped unexpectedly (exit code {code})")),
        Some(_) => Status::Exited,
    }
}

pub fn cache_root(env: &dyn Fn(&str) -> Option<OsString>) -> PathBuf {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("LOCALAPPDATA"))
        .or_else(|| absolute("USERPROFILE").map(|home| home.join(OsStr::new("AppData\\Local"))))
        .unwrap_or_else(std::env::temp_dir)
        .join("nfar")
}

/// Create `dir` if needed. The profile it lives in is already per-user.
pub fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    if !fs::symlink_metadata(dir)?.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    Ok(())
}

pub fn new_private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create_new(true).open(path)
}
