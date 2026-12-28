//! What Enter does with a file, and handing files to the desktop.

use crate::sys;
use nfar_core::FileEntry;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};

/// How much of a file is looked at to tell text from binary.
const SAMPLE: u64 = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpensAs {
    /// Something the system can run.
    Program,
    /// Text, or nothing we can tell.
    Text,
    /// Pictures, documents, archives: for the desktop's own applications.
    Binary,
}

/// Decide by content. The execute bit alone proves nothing: on drives without
/// Unix permissions every file has it.
pub fn opens_as(path: &Path, entry: &FileEntry) -> OpensAs {
    // Opening a pipe would hang.
    if !path.metadata().is_ok_and(|m| m.is_file()) {
        return OpensAs::Text;
    }
    let mut head = Vec::new();
    let read = File::open(path).and_then(|f| f.take(SAMPLE).read_to_end(&mut head));
    if entry.is_executable() && (read.is_err() || sys::is_program(&entry.name, &head)) {
        OpensAs::Program
    } else if is_binary(&head) {
        OpensAs::Binary
    } else {
        OpensAs::Text
    }
}

fn is_binary(head: &[u8]) -> bool {
    let utf16 = head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]);
    head.starts_with(b"%PDF-") || (head.contains(&0) && !utf16)
}

/// Open `path` with `opener`, or else with whatever the desktop has set for it.
/// Waits for the opener, which may be as long as the application runs.
pub fn open_with_system(path: &Path, opener: Option<&Path>) -> io::Result<()> {
    match opener {
        Some(program) => run(Command::new(program).arg(path)),
        None => sys::open_with_system(path),
    }
}

/// Run a program that must not touch our terminal.
pub(crate) fn run(command: &mut Command) -> io::Result<()> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    sys::detach(command);
    let name = command.get_program().to_string_lossy().into_owned();
    let status = command.status().map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("{name}: {status}"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_or_text() {
        for text in [&b""[..], b"plain", b"\xe9t\xe9", b"\xff\xfea\0b\0", b"\xfe\xff\0a"] {
            assert!(!is_binary(text), "{text:?}");
        }
        for binary in [&b"\x89PNG\r\n\x1a\n\0\0"[..], b"%PDF-1.7\n", b"PK\x03\x04\x14\0"] {
            assert!(is_binary(binary), "{binary:?}");
        }
    }
}
