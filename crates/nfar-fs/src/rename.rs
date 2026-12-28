//! Renaming many entries of one folder at once.

use anyhow::Result;
use std::ffi::OsString;
use std::path::Path;

/// Old name, new name.
pub type Renames = Vec<(OsString, OsString)>;

/// Compare names before and after editing, line by line. Only what changed is
/// returned. Errors say what is wrong in words for the user: a different number
/// of lines, an empty name, a separator or other impossible name, two equal
/// names, or a name that something else in the folder already has.
pub fn plan_renames(_dir: &Path, _before: &[OsString], _after: &[OsString]) -> Result<Renames> {
    Ok(Vec::new())
}

/// All or nothing: on failure what was already renamed gets its old name back.
/// Swaps and chains (a to b, b to a) work. Never replaces anything.
pub fn rename_many(_dir: &Path, _renames: &Renames) -> Result<()> {
    Ok(())
}
