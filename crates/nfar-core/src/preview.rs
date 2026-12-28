//! What the quick view shows of a file.

/// Ready to draw: no control characters, tabs already spaces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Preview {
    /// The name of the file or folder.
    pub title: String,
    /// Facts for the bottom border, such as `text, 12 KB` or `PNG image, 640 x 480`.
    pub info: String,
    pub lines: Vec<String>,
    /// The file goes on after `lines`.
    pub cut: bool,
}
