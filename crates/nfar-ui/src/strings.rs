//! All user-visible text that belongs to the UI.
//! A `&` marks the hotkey letter that follows it.

pub const COL_NAME: &str = "Name";
pub const COL_SIZE: &str = "Size";
pub const COL_DATE: &str = "Date";
pub const COL_TIME: &str = "Time";

pub const SIZE_UP: &str = "  Up  ";
pub const SIZE_FOLDER: &str = "Folder";
pub const SIZE_SYMLINK: &str = "Symlink";

pub fn totals(bytes: &str, files: usize) -> String {
    let noun = if files == 1 { "file" } else { "files" };
    format!("{bytes} bytes in {files} {noun}")
}

pub const HISTORY_MARK: &str = "↑";
pub const PROMPT_SUFFIX: &str = if cfg!(windows) { ">" } else { "$ " };

// Keybar, F1 to F12.
pub const KEYS_PLAIN: [&str; 12] = [
    "Help", "UserMn", "View", "Edit", "Copy", "RenMov", "MkFold", "Delete", "ConfMn", "Quit", "",
    "",
];
pub const KEYS_SHIFT: [&str; 12] = ["", "", "", "New", "", "", "", "Wipe", "", "", "", ""];
pub const KEYS_CTRL: [&str; 12] =
    ["Left", "Right", "Name", "Extens", "Modifn", "Size", "Unsort", "", "", "", "", ""];
pub const KEYS_ALT: [&str; 12] = [""; 12];
pub const KEYS_EDIT: [&str; 12] = ["", "Save", "", "", "", "", "Search", "", "", "Quit", "", ""];
pub const KEYS_VIEW: [&str; 12] = ["", "", "Quit", "", "", "", "Search", "", "", "Quit", "", ""];
pub const KEYS_REVIEW: [&str; 12] =
    ["Help", "Stage", "View", "Edit", "Notes", "Since", "Trees", "Reject", "", "Close", "", ""];

// Top menu.
pub const MENU_LEFT: &str = "&Left";
pub const MENU_FILES: &str = "&Files";
pub const MENU_COMMANDS: &str = "&Commands";
pub const MENU_OPTIONS: &str = "&Options";
pub const MENU_RIGHT: &str = "&Right";

pub const ITEM_BRIEF: &str = "&Brief";
pub const ITEM_MEDIUM: &str = "&Medium";
pub const ITEM_FULL: &str = "&Full";
pub const ITEM_SORT_NAME: &str = "Sort by &name";
pub const ITEM_SORT_EXTENSION: &str = "Sort by e&xtension";
pub const ITEM_SORT_MODIFIED: &str = "Sort by mo&dified";
pub const ITEM_SORT_SIZE: &str = "Sort by &size";
pub const ITEM_UNSORTED: &str = "&Unsorted";
pub const ITEM_REREAD: &str = "&Re-read";
pub const ITEM_DRIVE: &str = "&Change drive";
pub const ITEM_PANEL_TOGGLE: &str = "&Panel On/Off";
pub const ITEM_VIEW: &str = "&View";
pub const ITEM_EDIT: &str = "&Edit";
pub const ITEM_COPY: &str = "&Copy";
pub const ITEM_MOVE: &str = "&Rename or move";
pub const ITEM_MKDIR: &str = "&Make folder";
pub const ITEM_DELETE: &str = "&Delete";
pub const ITEM_WIPE: &str = "&Wipe";
pub const ITEM_SELECT: &str = "&Select group";
pub const ITEM_UNSELECT: &str = "U&nselect group";
pub const ITEM_INVERT: &str = "&Invert selection";
pub const ITEM_USER_MENU: &str = "&User menu";
pub const ITEM_SWAP: &str = "&Swap panels";
pub const ITEM_PANELS: &str = "&Panels On/Off";
pub const ITEM_SYNC: &str = "Sync &other panel";
pub const ITEM_OPEN: &str = "Open in its &app";
pub const ITEM_OUTPUT: &str = "Shell ou&tput";
pub const ITEM_JOBS: &str = "File &job";
pub const ITEM_FIND_FILE: &str = "&Find a file";
pub const ITEM_SEARCH_TEXT: &str = "Search &in files";
pub const ITEM_FOLDERS: &str = "Fo&lders";
pub const ITEM_BOOKMARK: &str = "&Bookmark this folder";
pub const ITEM_CHANGES: &str = "Review chan&ges";
pub const ITEM_DIFF: &str = "C&ompare with last commit";
pub const ITEM_BULK_RENAME: &str = "Edit names as &text";
pub const ITEM_EDITOR: &str = "Back to the &editor";
pub const ITEM_UNDO: &str = "&Undo move or rename";
pub const ITEM_CONNECT: &str = "Co&nnect by SSH";
pub const ITEM_QUICK_VIEW: &str = "&Quick view";
pub const ITEM_HOME: &str = "Go &home";
pub const ITEM_ROOT: &str = "Go to &root";
pub const ITEM_HIDDEN: &str = "Show &hidden files";
pub const ITEM_HELP: &str = "H&elp";
pub const ITEM_QUIT: &str = "&Quit";

// Dialogs.
pub const BUTTON_CANCEL: &str = "&Cancel";
pub const BUTTON_BACKGROUND: &str = "&Background";
pub const PROGRESS_TO: &str = "to";

/// Which lines of a file the quick view shows; `more` when it was not read to the end.
pub fn preview_lines(first: usize, last: usize, total: usize, more: bool) -> String {
    format!("line {first}-{last} of {total}{}", if more { "…" } else { "" })
}

pub fn progress_total(done: &str, total: &str) -> String {
    format!("Total: {done} of {total} bytes")
}

pub fn progress_files(done: u64, total: u64) -> String {
    format!("Files: {done} of {total}")
}
