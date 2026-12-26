//! Everything that differs between platforms. `unix.rs` and `windows.rs`
//! offer the same items.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

use std::io;

/// What a job may do with an entry. Nothing but `Dir` is ever descended into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// Pipes, sockets and devices; on Windows junctions and unknown reparse points.
    Opaque,
}

#[derive(Debug)]
pub enum CopyError {
    /// The temporary name is taken.
    Exists,
    Cancelled,
    Source(io::Error),
    Target(io::Error),
}
