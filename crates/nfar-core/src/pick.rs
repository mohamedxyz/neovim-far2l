//! Rows of a list that is picked from while typing.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PickItem {
    /// Already safe to show: no control characters.
    pub text: String,
    /// Shown dimmed at the right, such as a line number or "bookmark".
    pub detail: String,
    /// Byte ranges of `text` to highlight, ascending, on character boundaries.
    pub matched: Vec<Range<usize>>,
}
