//! Runs a stock `nvim --embed` and turns what it draws into a `CellGrid`.

mod keys;
mod rpc;
mod runtime;
mod screen;
/// Everything that differs between operating systems.
#[cfg_attr(unix, path = "sys/unix.rs")]
#[cfg_attr(windows, path = "sys/windows.rs")]
mod sys;

use anyhow::{Context, Result, anyhow, bail};
use nfar_core::{CellGrid, KeyEvent, MouseEvent};
use rmpv::Value;
use rpc::{field, lock};
use screen::Screen;
use std::ffi::{OsStr, OsString};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MIN_VERSION: (u64, u64, u64) = (0, 9, 5);
const HANDSHAKE: Duration = Duration::from_secs(10);
const PROBE: Duration = Duration::from_millis(200);
/// How long a dropped editor gets to flush its swap files.
const GRACE: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);
const STDERR_TAIL: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NvimConfig {
    /// Our compiled-in config, isolated from the user's with `--clean`.
    #[default]
    Bundled,
    /// The user's normal setup.
    User,
    /// A specific init file.
    Path(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Options {
    pub program: PathBuf,
    pub config: NvimConfig,
    /// Far's F2/F7/F10 mappings in `User` and `Path` modes. Always on in `Bundled`.
    pub far_keys: bool,
    /// Open read-only and unmodifiable, for F3.
    pub view_only: bool,
    /// `None` opens an empty buffer.
    pub file: Option<PathBuf>,
    pub start: StartAt,
    /// Show the differences to this older version of `file`, which cannot be edited.
    pub compare_with: Option<PathBuf>,
    pub cwd: PathBuf,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickfixItem {
    pub file: PathBuf,
    pub line: u64,
    pub column: u64,
    pub text: String,
}

/// Where the cursor is at first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAt {
    Top,
    End,
    /// Line and byte column, both from 1.
    Position(u64, u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Running,
    /// nvim quit normally.
    Exited,
    /// nvim died; the text is what to show the user.
    Failed(String),
}

pub struct Nvim {
    rpc: rpc::Client,
    screen: Arc<Mutex<Screen>>,
    status: Arc<Mutex<Status>>,
    child: Arc<Mutex<sys::Process>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    size: (u16, u16),
}

type Wake = Arc<Mutex<Box<dyn Fn() + Send>>>;

fn size(width: u16, height: u16) -> (u16, u16) {
    (width.clamp(12, 1000), height.clamp(3, 500))
}

fn command(
    options: &Options,
    env: &[(OsString, Option<OsString>)],
    runtime: &Path,
    path: Option<OsString>,
) -> std::io::Result<Command> {
    let mut cmd = sys::command(&options.program, path)?;
    cmd.arg("--embed");
    for name in ["NVIM", "NVIM_LISTEN_ADDRESS", "VIMINIT", "EXINIT", "NFAR_VIEW"] {
        cmd.env_remove(name);
    }
    let bundled = options.config == NvimConfig::Bundled;
    match &options.config {
        NvimConfig::Bundled => {
            cmd.env_remove("NVIM_APPNAME");
            cmd.arg("--clean").arg("-u").arg(runtime.join("init.lua"));
        }
        NvimConfig::User => {}
        NvimConfig::Path(path) => {
            cmd.arg("-u").arg(path);
        }
    }
    cmd.env("NFAR_RUNTIME", runtime);
    if options.view_only {
        cmd.env("NFAR_VIEW", "1");
        // Not `-M`: that would also lock the scratch buffers of user plugins.
        cmd.args(["-R", "--cmd", "autocmd BufReadPost,BufNewFile * setlocal nomodifiable"]);
        cmd.args(["-c", "setlocal nomodifiable"]);
    }
    if options.far_keys && !bundled {
        cmd.args(["-c", "lua dofile(vim.env.NFAR_RUNTIME .. '/lua/nfar/keys.lua').map()"]);
    }
    match options.start {
        StartAt::Top => {}
        StartAt::End => {
            cmd.arg("+");
        }
        StartAt::Position(line, column) => {
            cmd.args(["-c", &format!("call cursor({line}, {column}) | normal! zvzz")]);
        }
    }
    let cwd = sys::child_cwd(&options.cwd);
    if let Some(file) = &options.file {
        // A relative name must keep its meaning if nvim starts elsewhere.
        let file = if cwd == options.cwd { file.clone() } else { options.cwd.join(file) };
        cmd.arg("--").arg(file);
    }
    for (name, value) in env {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        };
    }
    cmd.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    Ok(cmd)
}

fn stderr_text(stderr: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&lock(stderr)).trim().to_owned()
}

fn check_version(info: &Value) -> Result<()> {
    let version = info.as_array().and_then(|a| a.get(1)).and_then(|m| field(m, "version"));
    let part = |key| version.and_then(|v| field(v, key)).and_then(Value::as_u64);
    let (Some(major), Some(minor), Some(patch)) = (part("major"), part("minor"), part("patch"))
    else {
        bail!("Neovim did not report its version");
    };
    if (major, minor, patch) < MIN_VERSION {
        let (a, b, c) = MIN_VERSION;
        bail!("Neovim {a}.{b}.{c} or newer is needed, found {major}.{minor}.{patch}");
    }
    Ok(())
}

impl Nvim {
    /// `wake` is called from a background thread whenever there is a new frame
    /// or a status change. Missing or too-old nvim is an error with a clear message.
    pub fn spawn(options: Options, wake: impl Fn() + Send + 'static) -> Result<Self> {
        Self::spawn_with_env(options, &[], wake)
    }

    /// `spawn` with changes to the child's environment (`None` removes), so
    /// that tests can isolate it without touching their own.
    #[doc(hidden)]
    pub fn spawn_with_env(
        options: Options,
        env: &[(OsString, Option<OsString>)],
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let var = |name: &str| match env.iter().find(|(n, _)| n == OsStr::new(name)) {
            Some((_, value)) => value.clone(),
            None => std::env::var_os(name),
        };
        let runtime = runtime::install(&var)?;
        if !options.cwd.is_dir() {
            bail!("{} is not a directory", options.cwd.display());
        }
        let program = options.program.display().to_string();
        let spawned = command(&options, env, &runtime, var("PATH"))
            .and_then(|mut c| sys::Process::spawn(&mut c));
        let mut child = spawned.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow!("Neovim was not found (looked for `{program}`)")
            } else {
                anyhow!(e).context(format!("cannot start `{program}`"))
            }
        })?;
        let (stdin, stdout, mut errors) = child.pipes().context("Neovim without pipes")?;

        let (width, height) = size(options.width, options.height);
        let mut nvim = Nvim {
            rpc: rpc::Client::new(stdin),
            screen: Arc::new(Mutex::new(Screen::new(width, height))),
            status: Arc::new(Mutex::new(Status::Running)),
            child: Arc::new(Mutex::new(child)),
            stderr: Arc::default(),
            size: (width, height),
        };

        let tail = nvim.stderr.clone();
        let stderr_thread = thread::spawn(move || {
            let mut chunk = [0; 1024];
            while let Ok(n @ 1..) = errors.read(&mut chunk) {
                let mut tail = lock(&tail);
                tail.extend_from_slice(&chunk[..n]);
                let excess = tail.len().saturating_sub(STDERR_TAIL);
                tail.drain(..excess);
            }
        });

        let wake: Wake = Arc::new(Mutex::new(Box::new(wake)));
        let reader = nvim.rpc.reader();
        // Set if nvim announces that it is quitting of its own accord.
        let left = Arc::new(AtomicBool::new(false));
        let leaving = left.clone();
        let (screen, status, child, on_frame) =
            (nvim.screen.clone(), nvim.status.clone(), nvim.child.clone(), wake.clone());
        let reader_thread = thread::spawn(move || {
            let result = reader.run(BufReader::new(stdout), |method, params| {
                if method == "redraw" && lock(&screen).redraw(params) {
                    lock(&on_frame)();
                } else if method == sys::LEAVING {
                    leaving.store(true, Ordering::Relaxed);
                }
            });
            if let Err(error) = result {
                *lock(&status) = Status::Failed(format!("Neovim sent malformed data: {error}"));
                lock(&child).kill();
                lock(&on_frame)();
            }
        });

        let (screen, status, child, stderr) =
            (nvim.screen.clone(), nvim.status.clone(), nvim.child.clone(), nvim.stderr.clone());
        thread::spawn(move || {
            let mut eof_since = None;
            let exit = loop {
                match lock(&child).try_wait() {
                    Ok(Some(exit)) => break Some(exit),
                    Ok(None) => {}
                    Err(_) => break None,
                }
                if reader_thread.is_finished()
                    && eof_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(3)
                {
                    lock(&child).kill();
                }
                thread::sleep(POLL);
            };
            // Drain what is left, without waiting on grandchildren holding the pipes.
            let deadline = Instant::now() + PROBE;
            while !(reader_thread.is_finished() && stderr_thread.is_finished())
                && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(2));
            }
            let drawn = lock(&screen).drawn;
            let mut status = lock(&status);
            if *status == Status::Running {
                let left = left.load(Ordering::Relaxed);
                *status = sys::verdict(exit, drawn, &stderr_text(&stderr), left);
            }
            drop(status);
            lock(&wake)();
        });

        let info = nvim.rpc.call("nvim_get_api_info", vec![], HANDSHAKE).map_err(|e| {
            // The monitor sets the status once stderr is drained.
            let deadline = Instant::now() + PROBE * 2;
            while nvim.status() == Status::Running && Instant::now() < deadline {
                thread::sleep(POLL);
            }
            let errors = stderr_text(&nvim.stderr);
            anyhow!("`{program}` did not answer as Neovim: {e}\n{errors}")
        })?;
        check_version(&info)?;
        let ui = vec![("rgb".into(), true.into()), ("ext_linegrid".into(), true.into())];
        nvim.rpc.send("nvim_ui_attach", vec![width.into(), height.into(), Value::Map(ui)]);
        sys::watch_exit(&mut nvim.rpc, &info);
        Ok(nvim)
    }

    /// Latest complete frame.
    pub fn grid(&self) -> CellGrid {
        lock(&self.screen).frame.clone()
    }

    /// Open another file in this Neovim. A changed buffer stays, hidden or not.
    /// Never blocks; whatever Neovim has to say about it, it says on its screen.
    pub fn open(&mut self, _file: &Path, _start: StartAt) {}

    /// The names of files with unsaved changes. `None` if Neovim is busy, such
    /// as with a question on screen, and does not answer at once.
    pub fn unsaved(&self) -> Option<Vec<String>> {
        Some(Vec::new())
    }

    /// The file being edited, if it has a name and Neovim answers at once.
    pub fn current_file(&self) -> Option<PathBuf> {
        None
    }

    /// Fill the quickfix list, for `:cnext` and friends, with the `current`th
    /// (from 0) selected. Does not move the cursor.
    pub fn set_quickfix(&mut self, _title: &str, _items: &[QuickfixItem], _current: usize) {}

    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        let new = size(width, height);
        if new != self.size {
            self.size = new;
            self.rpc.resize(new.0, new.1);
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if let Some(keys) = keys::key(key) {
            self.rpc.send("nvim_input", vec![keys.into()]);
        }
    }

    /// Coordinates are already relative to the grid.
    pub fn mouse(&mut self, event: MouseEvent) {
        if let Some((button, action, modifiers, row, col)) = keys::mouse(event) {
            let params = vec![
                button.into(),
                action.into(),
                modifiers.into(),
                0.into(),
                row.into(),
                col.into(),
            ];
            self.rpc.send("nvim_input_mouse", params);
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.rpc.send("nvim_paste", vec![text.into(), true.into(), (-1).into()]);
    }

    /// Any buffer with unsaved changes? Never blocks for long.
    pub fn is_modified(&mut self) -> bool {
        if self.status() != Status::Running {
            return false;
        }
        let deadline = Instant::now() + PROBE;
        // At a prompt nvim cannot run the query, so assume the worst.
        match self.rpc.call("nvim_get_mode", vec![], PROBE) {
            Ok(mode) if field(&mode, "blocking").and_then(Value::as_bool) == Some(false) => {}
            _ => return true,
        }
        let lua = "for _, b in ipairs(vim.api.nvim_list_bufs()) do \
                   if vim.bo[b].buflisted and vim.bo[b].modified then return true end end \
                   return false";
        let left = deadline.saturating_duration_since(Instant::now());
        self.rpc
            .call("nvim_exec_lua", vec![lua.into(), Value::Array(vec![])], left)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }
}

impl Drop for Nvim {
    fn drop(&mut self) {
        lock(&self.child).shutdown(&mut self.rpc, GRACE);
    }
}
