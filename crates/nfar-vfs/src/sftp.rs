//! Files on other machines, through the user's own `ssh`.

use crate::files::Files;
use anyhow::{Result, bail};
use std::path::PathBuf;
use std::sync::Arc;

/// Connections that are open, by target.
#[derive(Default)]
pub struct Machines {}

impl Machines {
    /// The open connection, or a new one.
    pub fn connect(&self, _target: &str) -> Result<Arc<dyn Files>> {
        bail!("not yet")
    }

    pub fn home(&self, _target: &str) -> Result<PathBuf> {
        bail!("not yet")
    }
}
