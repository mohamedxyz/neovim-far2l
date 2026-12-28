//! Deciding what a path is, and reading it if that is safe.

use crate::{folder, format, image, title};
use nfar_core::Preview;
use std::fs::{self, File, FileType};
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// The most read of one file.
const LIMIT: usize = 256 * 1024;
/// A NUL this early means the file is not text.
const SNIFF: usize = 8 * 1024;

/// Read `path` and hand each state of its preview to `show`. False if `stale`
/// stopped the work before it was finished.
pub fn preview(path: &Path, stale: &dyn Fn() -> bool, show: &mut dyn FnMut(Preview)) -> bool {
    let mut preview = Preview { title: title(path), ..Preview::default() };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => {
            preview.info = unreadable(&e);
            show(preview);
            return true;
        }
    };
    let mut kind = meta.file_type();
    // Said in front of whatever is found at the other end.
    let mut link = String::new();
    if kind.is_symlink() {
        let target = fs::read_link(path).unwrap_or_default();
        let target = format::clean(&target.to_string_lossy());
        match fs::metadata(path) {
            Ok(found) => {
                kind = found.file_type();
                link = format!("link to {target}, ");
            }
            Err(e) => {
                preview.info = if e.kind() == ErrorKind::NotFound {
                    format!("broken link to {target}")
                } else {
                    format!("link to {target}, {}", unreadable(&e))
                };
                show(preview);
                return true;
            }
        }
    }
    let mut show_linked = |mut preview: Preview| {
        preview.info.insert_str(0, &link);
        show(preview);
    };
    if kind.is_dir() {
        return folder::preview(path, preview, stale, &mut show_linked);
    }
    if let Err(e) = file(path, kind, &mut preview) {
        preview.info = unreadable(&e);
    }
    show_linked(preview);
    true
}

pub fn unreadable(e: &io::Error) -> String {
    format!("cannot read: {e}")
}

/// Pipes, sockets and devices are named and never opened.
fn special(kind: FileType) -> Option<&'static str> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if kind.is_fifo() {
            return Some("named pipe");
        } else if kind.is_socket() {
            return Some("socket");
        } else if kind.is_char_device() {
            return Some("character device");
        } else if kind.is_block_device() {
            return Some("block device");
        }
    }
    (!kind.is_file()).then_some("special file")
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    // Should a pipe take the file's place just now, opening it must not wait.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

fn file(path: &Path, kind: FileType, preview: &mut Preview) -> io::Result<()> {
    if let Some(what) = special(kind) {
        preview.info = what.into();
        return Ok(());
    }
    let file = open(path)?;
    let meta = file.metadata()?;
    if let Some(what) = special(meta.file_type()) {
        preview.info = what.into();
        return Ok(());
    }
    let mut data = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
    let more = data.len() > LIMIT;
    data.truncate(LIMIT);
    // Some files, such as those in /proc, claim to be empty.
    let size = format::size(meta.len().max(data.len() as u64));
    describe(&data, more, &size, preview);
    Ok(())
}

/// Fill in the lines and the facts from the start of a file.
fn describe(data: &[u8], more: bool, size: &str, preview: &mut Preview) {
    let head = &data[..data.len().min(SNIFF)];
    let pdf = data.starts_with(b"%PDF");
    // UTF-16 is full of NULs, so its mark is looked for first.
    let utf16 = data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]);
    let binary = !utf16 && (pdf || image::is_surely(data) || head.contains(&0));
    if !binary {
        (preview.lines, preview.cut) = format::lines(&format::decode(data, more));
        preview.cut |= more;
        preview.info = format!("text, {size}");
        return;
    }
    preview.info = if pdf {
        format!("PDF document, {size}")
    } else {
        match image::identify(data) {
            Some((name, Some((width, height)))) => {
                format!("{name} image, {width} x {height}, {size}")
            }
            Some((name, None)) => format!("{name} image, {size}"),
            None => format!("binary, {size}"),
        }
    };
    preview.lines = format::hex_dump(data);
    preview.cut = more || data.len() > format::DUMPED;
}
