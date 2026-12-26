//! The shell that lives behind the panels.

use anyhow::Result;
use nfar_core::{CellGrid, KeyEvent};
use std::path::Path;

pub struct Shell {}

impl Shell {
    /// Start `$SHELL` (or `/bin/sh`) in a pty. `wake` is called from a background
    /// thread on output and on exit.
    pub fn spawn(
        _cwd: &Path,
        _width: u16,
        _height: u16,
        _wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        todo!()
    }
    /// Run a command line in `cwd`, exactly as if typed at the prompt. `cwd` is
    /// quoted; `line` is the user's own text and is passed through.
    pub fn run(&mut self, _cwd: &Path, _line: &str) {
        todo!()
    }
    /// Is something other than the shell itself in the foreground?
    pub fn is_busy(&self) -> bool {
        todo!()
    }
    pub fn grid(&self) -> CellGrid {
        todo!()
    }
    pub fn resize(&mut self, _width: u16, _height: u16) {
        todo!()
    }
    pub fn key(&mut self, _key: KeyEvent) {
        todo!()
    }
    pub fn paste(&mut self, _text: &str) {
        todo!()
    }
    pub fn is_alive(&self) -> bool {
        todo!()
    }
}

/// Quote one argument for a POSIX shell.
pub fn quote(_arg: &std::ffi::OsStr) -> std::ffi::OsString {
    todo!()
}
