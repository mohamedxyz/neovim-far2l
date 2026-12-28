//! Reads the beginning of whatever is under the cursor, in the background.

use nfar_core::Preview;
use std::path::Path;
use std::sync::Arc;

/// Dropping it stops the work without waiting.
pub struct Previewer {}

impl Previewer {
    /// `wake` is called from a background thread when there is something new to show.
    pub fn new(_wake: impl Fn() + Send + Sync + 'static) -> Self {
        Previewer {}
    }

    /// Show this from now on. Never blocks. The same path again rereads it only if it has changed.
    pub fn show(&self, _path: &Path) {}

    /// For the path last given to `show`, once it has been read. Until then
    /// the previous one, so that moving the cursor does not flicker.
    pub fn current(&self) -> Option<Arc<Preview>> {
        None
    }
}
