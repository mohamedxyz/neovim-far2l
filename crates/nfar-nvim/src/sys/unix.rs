use crate::{Status, rpc};
use anyhow::{Result, bail};
use nfar_core::KeyModifiers;
use rmpv::Value;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

/// Signals tell a crash apart here, so nvim need not announce anything.
pub const LEAVING: &str = "nfar_leave";

pub fn command(program: &Path, _path: Option<OsString>) -> io::Result<Command> {
    Ok(Command::new(program))
}

/// A file name as nvim gave it.
pub fn os_string(bytes: Vec<u8>) -> OsString {
    OsString::from_vec(bytes)
}

pub fn child_cwd(cwd: &Path) -> PathBuf {
    cwd.to_owned()
}

pub fn char_mods(_c: char, mods: KeyModifiers) -> KeyModifiers {
    mods
}

pub fn watch_exit(_rpc: &mut rpc::Client, _api_info: &Value) {}

pub struct Process(Child);

impl Process {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        command.spawn().map(Process)
    }

    pub fn pipes(&mut self) -> Option<(ChildStdin, ChildStdout, ChildStderr)> {
        Some((self.0.stdin.take()?, self.0.stdout.take()?, self.0.stderr.take()?))
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.0.try_wait()
    }

    pub fn kill(&mut self) {
        let _ = self.0.kill();
    }

    /// End it for `Nvim::drop`, without losing unsaved work.
    pub fn shutdown(&mut self, _rpc: &mut rpc::Client, grace: Duration) {
        let child = &mut self.0;
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // SIGTERM rather than only closing the channel: nvim's handler syncs the
        // swap files of modified buffers to disk before it leaves.
        // Safe from pid reuse: not reaped, and we hold the lock that reaps.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let deadline = Instant::now() + grace;
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub fn verdict(exit: Option<ExitStatus>, drawn: bool, stderr: &str, _left: bool) -> Status {
    let failed = |what: String| {
        Status::Failed(if stderr.is_empty() { what } else { format!("{what}\n{stderr}") })
    };
    match exit {
        None => failed("Lost track of Neovim".into()),
        Some(exit) => match (exit.signal(), exit.code()) {
            (Some(signal), _) => failed(format!("Neovim was killed by signal {signal}")),
            // It catches some signals itself and exits with a plain code.
            _ if stderr.contains("Caught deadly signal") => failed("Neovim was stopped".into()),
            // A later non-zero exit is deliberate (`:cq`).
            (_, Some(code)) if code != 0 && !drawn && !stderr.is_empty() => {
                failed(format!("Neovim failed to start (exit code {code})"))
            }
            _ => Status::Exited,
        },
    }
}

pub fn cache_root(env: &dyn Fn(&str) -> Option<OsString>) -> PathBuf {
    let absolute = |name| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(dir) = absolute("XDG_CACHE_HOME") {
        return dir.join("nfar");
    }
    match absolute("HOME") {
        Some(home) if cfg!(target_os = "macos") => home.join("Library/Caches/nfar"),
        Some(home) => home.join(".cache/nfar"),
        None => std::env::temp_dir().join(format!("nfar-{}", unsafe { libc::getuid() })),
    }
}

/// Create `dir` if needed and make sure it is ours alone: we run what is in it.
pub fn private_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } {
        bail!("{} is not a directory owned by you", dir.display());
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn new_private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}
