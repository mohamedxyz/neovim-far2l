//! Running `git` so that a repository can't get us to run anything else, and
//! so that it can be stopped.

use anyhow::{Context, Result, bail};
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);
/// How soon a stop or a timeout is noticed.
const POLL: Duration = Duration::from_millis(10);

/// Settings that win over the repository's own, each closing a way to have a
/// program of its choice started.
const SETTINGS: [&str; 5] = [
    "core.fsmonitor=false",
    // Git for Windows knows this name too.
    "core.hooksPath=/dev/null",
    "protocol.allow=never",
    // A bare repository hidden among a project's files is not to be entered.
    "safe.bareRepository=explicit",
    "status.submoduleSummary=false",
];

/// What would point git somewhere other than the folder it runs in.
const UNSET: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
];

const SET: [(&str, &str); 5] = [
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("LC_ALL", "C"),
    ("GIT_TERMINAL_PROMPT", "0"),
    // A partial clone would otherwise fetch what it lacks, running ssh or a
    // helper named by the repository. Older gits only know the second.
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_ALLOW_PROTOCOL", "none"),
];

pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    /// The output of a command that has to succeed.
    pub fn success(self) -> Result<Vec<u8>> {
        if !self.status.success() {
            bail!("git: {}", String::from_utf8_lossy(&self.stderr).trim());
        }
        Ok(self.stdout)
    }
}

/// Stops the git that a `Runner` is running, from another thread.
#[derive(Clone, Default)]
pub struct Stopper {
    running: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
}

impl Stopper {
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(child) = self.child().as_mut() {
            let _ = child.kill();
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn child(&self) -> MutexGuard<'_, Option<Child>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Runs one `git` at a time.
pub struct Runner {
    pub program: PathBuf,
    /// Added to the environment, for tests to shut out the user's settings.
    pub env: Vec<(OsString, OsString)>,
    pub timeout: Duration,
    pub stopper: Stopper,
}

impl Runner {
    pub fn new(program: PathBuf) -> Self {
        Runner { program, env: Vec::new(), timeout: TIMEOUT, stopper: Stopper::default() }
    }

    /// The `git` on the path. Relative entries are passed over, or a `git` lying
    /// in the folder on screen could be run.
    pub fn find() -> Option<Self> {
        let path = env::var_os("PATH")?;
        let name = if cfg!(windows) { "git.exe" } else { "git" };
        env::split_paths(&path)
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(name))
            .find(|program| is_program(program))
            .map(Runner::new)
    }

    pub fn run<S: AsRef<OsStr>>(&self, folder: &Path, args: &[S]) -> Result<Output> {
        if self.stopper.stopped() {
            bail!("git was stopped");
        }
        let mut child = self.command(folder, args).spawn().context("cannot run git")?;
        let (tx, rx) = mpsc::channel();
        if let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) {
            drain_both(out, err, tx);
        }
        *self.stopper.child() = Some(child);
        let result = self.wait(&rx);
        if let Some(mut child) = self.stopper.child().take() {
            if result.is_err() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        result
    }

    fn command<S: AsRef<OsStr>>(&self, folder: &Path, args: &[S]) -> Command {
        let mut command = Command::new(&self.program);
        command.current_dir(folder).arg("--no-pager");
        for setting in SETTINGS {
            command.args(["-c", setting]);
        }
        command.args(args);
        for name in UNSET {
            command.env_remove(name);
        }
        command.envs(SET).envs(self.env.iter().map(|(k, v)| (k, v)));
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        }
        command
    }

    /// Collect the output until both pipes close and git has ended.
    fn wait(&self, pipes: &Receiver<(Pipe, Vec<u8>)>) -> Result<Output> {
        let deadline = Instant::now() + self.timeout;
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        loop {
            if self.stopper.stopped() {
                bail!("git was stopped");
            }
            if Instant::now() > deadline {
                bail!("git took too long");
            }
            match pipes.recv_timeout(POLL) {
                Ok((Pipe::Out, bytes)) => stdout = bytes,
                Ok((Pipe::Err, bytes)) => stderr = bytes,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    let mut child = self.stopper.child();
                    let child = child.as_mut().context("git was lost")?;
                    if let Some(status) = child.try_wait()? {
                        return Ok(Output { status, stdout, stderr });
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Pipe {
    Out,
    Err,
}

/// Each on its own thread, or a full pipe could hold git up for ever.
fn drain_both(out: ChildStdout, err: ChildStderr, tx: Sender<(Pipe, Vec<u8>)>) {
    drain(out, Pipe::Out, tx.clone());
    drain(err, Pipe::Err, tx);
}

fn drain(mut from: impl Read + Send + 'static, pipe: Pipe, tx: Sender<(Pipe, Vec<u8>)>) {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        // What was read before an error is still of use.
        let _ = from.read_to_end(&mut bytes);
        let _ = tx.send((pipe, bytes));
    });
}

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(file: &Path) -> bool {
    file.is_file()
}
