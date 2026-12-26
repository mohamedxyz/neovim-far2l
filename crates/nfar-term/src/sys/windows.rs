use crate::pwsh;
use crate::screen::Prompt;
use anyhow::{Context, Result};
use nfar_core::KeyModifiers;
use portable_pty::{Child, CommandBuilder, MasterPty};
use std::ffi::{OsStr, OsString, c_void};
use std::io::{self, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, AtomicUsize};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

const CLOSE_WAIT: Duration = Duration::from_secs(2);
pub const DRAIN_ON_CLOSE: bool = true;

/// `pwsh` from an absolute `PATH` entry (never the current directory), else
/// Windows PowerShell from the system directory.
pub fn default_shell() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("pwsh.exe"))
        // Not `is_file`: app execution aliases cannot be followed.
        .find(|p| p.symlink_metadata().is_ok_and(|m| !m.is_dir()));
    found.unwrap_or_else(|| system_directory().join("WindowsPowerShell\\v1.0\\powershell.exe"))
}

fn system_directory() -> PathBuf {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer and its length match.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    match buffer.get(..len) {
        Some(dir) if len > 0 => OsString::from_wide(dir).into(),
        _ => "C:\\Windows\\System32".into(),
    }
}

/// portable-pty loads `conpty.dll` by bare name if there is one; take the
/// current directory out of the search so a planted one is not it.
pub fn prepare() {
    static ONCE: Once = Once::new();
    let empty = [0u16];
    // SAFETY: a terminated, empty string.
    ONCE.call_once(|| unsafe {
        SetDllDirectoryW(empty.as_ptr());
    });
}

/// Returns the token the prompt will announce itself with.
pub fn configure(command: &mut CommandBuilder) -> Option<String> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let token = format!("{:x}-{time:x}-{count:x}", std::process::id());
    command.args(["-NoLogo", "-NoExit", "-Command", &pwsh::hook(&token)]);
    Some(token)
}

pub fn writer(master: &dyn MasterPty) -> Result<Box<dyn Write + Send>> {
    master.take_writer()
}

/// AltGr arrives as Ctrl+Alt along with the character it produced.
pub fn char_mods(c: char, mods: KeyModifiers) -> KeyModifiers {
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if mods.contains(altgr) && !c.is_ascii_alphanumeric() && c != ' ' { mods - altgr } else { mods }
}

/// Escape clears PSReadLine's line, and the console's own editor's. It needs a
/// pause after it, or it reads as Alt plus the next key.
pub fn discard(writer: &mut Box<dyn Write + Send>, _output: &AtomicUsize) -> io::Result<bool> {
    thread::sleep(Duration::from_millis(50));
    writer.write_all(&[0x1b])?;
    thread::sleep(Duration::from_millis(200));
    Ok(true)
}

pub fn command_line(cwd: &Path, line: &str) -> Result<Vec<u8>, &'static str> {
    if !cwd.is_absolute() {
        return Err("the directory is not an absolute path");
    }
    let dir = cwd.to_str().ok_or("the directory name is not valid Unicode")?;
    pwsh::command_line(dir, line)
}

pub fn launch_line(name: &OsStr) -> Option<String> {
    pwsh::launch_line(name.to_str()?)
}

/// Unit by unit, so that even unpaired surrogates survive.
pub fn quote(arg: &OsStr) -> OsString {
    let quote = u16::from(b'\'');
    let mut out = vec![quote];
    for unit in arg.encode_wide() {
        out.push(unit);
        if pwsh::is_quote(unit.into()) {
            out.push(unit);
        }
    }
    out.push(quote);
    OsString::from_wide(&out)
}

/// A job holding the shell and everything it starts.
pub struct Process(Option<OwnedHandle>);

fn job_for(child: &(dyn Child + Send + Sync)) -> Option<OwnedHandle> {
    // SAFETY: no attributes, no name; the handle is checked and then owned.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return None;
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    // SAFETY: an all-zero limit structure is valid and means "no limits".
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the structure matches the class and its size; both handles are open.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const info).cast::<c_void>(),
            size_of_val(&info) as u32,
        ) != 0
            && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()?) != 0
    };
    ok.then_some(job)
}

impl Process {
    pub fn new(child: &(dyn Child + Send + Sync)) -> Result<Self> {
        child.process_id().context("shell without a process id")?;
        Ok(Process(job_for(child)))
    }

    /// There are no process groups, and a loop or a cmdlet starts no process;
    /// only the prompt knows.
    pub fn is_busy(&self, _master: &dyn MasterPty, prompt: &Prompt) -> bool {
        prompt.busy
    }

    pub fn shutdown(
        &self,
        master: Box<dyn MasterPty + Send>,
        child: &mut (dyn Child + Send + Sync),
    ) {
        if let Some(job) = &self.0 {
            // SAFETY: the handle is open.
            unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
        }
        let _ = child.kill();
        let _ = child.wait();
        // Closing the console can block until its output is read. The reader
        // thread does that, but do not let a stuck console hang the program.
        let (done, closed) = mpsc::channel();
        thread::spawn(move || {
            drop(master);
            let _ = done.send(());
        });
        let _ = closed.recv_timeout(CLOSE_WAIT);
    }
}
