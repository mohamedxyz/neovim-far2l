//! Types shared by every nfar crate. No I/O happens here.

pub mod grid;
pub mod job;
pub mod panel;
pub mod text;

pub use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
pub use grid::{CellGrid, CursorShape, GridCell, Rgb};
pub use job::{ConflictReply, ErrorReply, JobEvent, JobId, JobKind, JobRequest, Progress};
pub use panel::{FileEntry, FileKind, PanelState, SortMode, ViewMode};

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
