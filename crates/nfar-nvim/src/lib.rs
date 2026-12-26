//! Runs a stock `nvim --embed` and turns what it draws into a `CellGrid`.

use anyhow::Result;
use nfar_core::{CellGrid, KeyEvent, MouseEvent};
use std::path::PathBuf;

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
    pub cwd: PathBuf,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Running,
    /// nvim quit normally.
    Exited,
    /// nvim died; the text is what to show the user.
    Failed(String),
}

pub struct Nvim {}

impl Nvim {
    /// `wake` is called from a background thread whenever there is a new frame
    /// or a status change. Missing or too-old nvim is an error with a clear message.
    pub fn spawn(_options: Options, _wake: impl Fn() + Send + 'static) -> Result<Self> {
        todo!()
    }
    /// Latest complete frame.
    pub fn grid(&self) -> CellGrid {
        todo!()
    }
    pub fn status(&self) -> Status {
        todo!()
    }
    pub fn resize(&mut self, _width: u16, _height: u16) {
        todo!()
    }
    pub fn key(&mut self, _key: KeyEvent) {
        todo!()
    }
    /// Coordinates are already relative to the grid.
    pub fn mouse(&mut self, _event: MouseEvent) {
        todo!()
    }
    pub fn paste(&mut self, _text: &str) {
        todo!()
    }
    /// Any buffer with unsaved changes? Never blocks for long.
    pub fn is_modified(&mut self) -> bool {
        todo!()
    }
}
