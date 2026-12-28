//! Types shared by every nfar crate. No I/O happens here.

pub mod grid;
pub mod job;
pub mod panel;
pub mod pick;
pub mod preview;
pub mod text;

pub use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
pub use grid::{CellGrid, CursorShape, GridCell, Rgb};
pub use job::{ConflictReply, ErrorReply, JobEvent, JobId, JobKind, JobRequest, Progress};
pub use panel::{FileEntry, FileKind, Mark, PanelState, SortMode, ViewMode};
pub use pick::PickItem;
pub use preview::Preview;

/// Everything the panels screen can ask the application to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    Help,
    UserMenu,
    View,
    Edit,
    EditNew,
    /// Hand the entry to the desktop's own application.
    Open,
    Copy,
    Move,
    MakeFolder,
    /// Move to trash.
    Delete,
    /// Delete permanently.
    Wipe,
    TopMenu,
    Quit,
    SwitchPanel,
    SwapPanels,
    TogglePanels,
    ToggleLeft,
    ToggleRight,
    /// The shell's output so far, in the viewer.
    ShellOutput,
    /// Bring the background file job to the front.
    Jobs,
    Reread,
    ToggleHidden,
    SetView(ViewMode),
    SetSort(SortMode),
    SelectGroup,
    UnselectGroup,
    InvertSelection,
    /// Pick a drive (Windows) or a well-known place for a panel.
    ChangeDrive,
    /// Jump to a file below the panel's folder by typing part of its name.
    FindFile,
    /// Search the contents of files below the panel's folder.
    SearchText,
    /// Bookmarked, recent and frequent folders.
    Folders,
    /// The files Git sees as changed.
    Changes,
    /// Compare the file with the last commit, in Neovim.
    Diff,
    /// Edit the names of the selected files as text.
    BulkRename,
    /// Go back to the editor that was left open, or from it to the panels.
    SwitchEditor,
    /// Show what is under the cursor in the other panel.
    QuickView,
    /// Take back the last move or rename.
    Undo,
    /// Open a folder on another machine.
    Connect,
    /// Bookmark the panel's folder, or remove its bookmark.
    Bookmark,
    GoRoot,
    GoHome,
    /// Point the other panel at this panel's directory.
    SyncOther,
}

/// Which panel a top-menu command is aimed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Side {
    #[default]
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}
