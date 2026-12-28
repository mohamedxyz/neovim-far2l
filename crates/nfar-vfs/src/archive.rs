//! Looking into zip and tar files.

use crate::files::Files;
use anyhow::{Result, bail};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

/// By its ending, in any case: zip and its relatives (jar, docx and the like are
/// documents, not folders), tar, and tar with gzip, bzip2, xz or zstd.
pub fn is_archive(_name: &OsStr) -> bool {
    false
}

/// The tables of contents of archives that were looked into lately.
#[derive(Default)]
pub struct Archives {}

impl Archives {
    /// Reads the table of contents again if the file has changed since.
    pub fn open(&self, _file: &Path) -> Result<Arc<dyn Files>> {
        bail!("not yet")
    }
}
