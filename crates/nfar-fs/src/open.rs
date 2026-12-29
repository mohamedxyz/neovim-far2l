//! What Enter does with a file, and handing files to the desktop.

use crate::sys;
use nfar_core::FileEntry;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};

/// How much of a file is looked at to tell a program.
const SAMPLE: u64 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpensAs {
    /// Something the system can run.
    Program,
    /// Something to run with this program.
    Script(&'static str),
    /// All the rest is for the desktop's own applications.
    Document,
}

/// The execute bit alone proves nothing: on drives without Unix permissions
/// every file has it.
pub fn opens_as(path: &Path, entry: &FileEntry) -> OpensAs {
    // Opening a pipe would hang.
    if !path.metadata().is_ok_and(|m| m.is_file()) {
        return OpensAs::Document;
    }
    let mut head = Vec::new();
    let read = File::open(path).and_then(|f| f.take(SAMPLE).read_to_end(&mut head));
    if entry.is_executable() && (read.is_err() || sys::is_program(&entry.name, &head)) {
        OpensAs::Program
    } else {
        interpreter(&entry.name, &head).map_or(OpensAs::Document, OpensAs::Script)
    }
}

/// What runs a script that the system would not run by itself.
fn interpreter(name: &OsStr, head: &[u8]) -> Option<&'static str> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "sh" => {
            let first = head.split(|&b| b == b'\n').next().unwrap_or_default();
            let bash = first.starts_with(b"#!") && first.windows(4).any(|w| w == b"bash");
            if bash { "bash" } else { "sh" }
        }
        "bash" => "bash",
        "zsh" => "zsh",
        "fish" => "fish",
        "py" if cfg!(windows) => "python",
        "py" => "python3",
        "js" | "mjs" | "cjs" => "node",
        "rb" => "ruby",
        "pl" => "perl",
        "lua" => "lua",
        _ => return None,
    })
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
    fn scripts_have_their_program() {
        let run = |name: &str, head: &str| interpreter(OsStr::new(name), head.as_bytes());
        assert_eq!(run("a.sh", "echo"), Some("sh"));
        assert_eq!(run("a.SH", "#!/usr/bin/env bash\n"), Some("bash"));
        assert_eq!(run("a.sh", "#!/bin/sh\nbash x\n"), Some("sh"));
        assert_eq!(run("a.b.js", ""), Some("node"));
        for document in ["notes.txt", "sh", ".sh", "main.rs", "pic.png"] {
            assert_eq!(run(document, "#!/bin/bash\n"), None, "{document}");
        }
    }
}
