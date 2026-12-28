//! Panel shortcuts: the usual ones, and changes from `[keys]` in config.toml.

use anyhow::{Result, bail};
use nfar_core::{Command, KeyCode, KeyEvent, KeyModifiers, Side, SortMode, ViewMode};
use std::collections::{BTreeMap, HashMap};

type Key = (KeyModifiers, KeyCode);
type Action = (Command, Option<Side>);

/// Every name that may be bound, and what the bottom row calls it.
const COMMANDS: [(&str, Action, &str); 49] = {
    use Command::*;
    const LEFT: Option<Side> = Some(Side::Left);
    const RIGHT: Option<Side> = Some(Side::Right);
    [
        ("help", (Help, None), "Help"),
        ("user_menu", (UserMenu, None), "UserMn"),
        ("view", (View, None), "View"),
        ("edit", (Edit, None), "Edit"),
        ("edit_new", (EditNew, None), "New"),
        ("open", (Open, None), "Open"),
        ("copy", (Copy, None), "Copy"),
        ("move", (Move, None), "RenMov"),
        ("make_folder", (MakeFolder, None), "MkFold"),
        ("delete", (Delete, None), "Delete"),
        ("wipe", (Wipe, None), "Wipe"),
        ("menu", (TopMenu, None), "ConfMn"),
        ("quit", (Quit, None), "Quit"),
        ("switch_panel", (SwitchPanel, None), "Panel"),
        ("swap_panels", (SwapPanels, None), "Swap"),
        ("toggle_panels", (TogglePanels, None), "Shell"),
        ("toggle_left", (ToggleLeft, None), "Left"),
        ("toggle_right", (ToggleRight, None), "Right"),
        ("shell_output", (ShellOutput, None), "Output"),
        ("jobs", (Jobs, None), "Job"),
        ("reread", (Reread, None), "Reread"),
        ("toggle_hidden", (ToggleHidden, None), "Hidden"),
        ("view_brief", (SetView(ViewMode::Brief), None), "Brief"),
        ("view_medium", (SetView(ViewMode::Medium), None), "Medium"),
        ("view_full", (SetView(ViewMode::Full), None), "Full"),
        ("sort_name", (SetSort(SortMode::Name), None), "Name"),
        ("sort_extension", (SetSort(SortMode::Extension), None), "Extens"),
        ("sort_modified", (SetSort(SortMode::Modified), None), "Modifn"),
        ("sort_size", (SetSort(SortMode::Size), None), "Size"),
        ("unsorted", (SetSort(SortMode::Unsorted), None), "Unsort"),
        ("select", (SelectGroup, None), "Select"),
        ("unselect", (UnselectGroup, None), "Unsel"),
        ("invert_selection", (InvertSelection, None), "Invert"),
        ("drive_left", (ChangeDrive, LEFT), "DriveL"),
        ("drive_right", (ChangeDrive, RIGHT), "DriveR"),
        ("go_root", (GoRoot, None), "Root"),
        ("go_home", (GoHome, None), "Home"),
        ("sync_other", (SyncOther, None), "Sync"),
        ("find_file", (FindFile, None), "Find"),
        ("search_text", (SearchText, None), "Search"),
        ("folders", (Folders, None), "Foldrs"),
        ("changes", (Changes, None), "Change"),
        ("diff", (Diff, None), "Diff"),
        ("bulk_rename", (BulkRename, None), "Names"),
        ("switch_editor", (SwitchEditor, None), "Editor"),
        ("quick_view", (QuickView, None), "Quick"),
        ("undo", (Undo, None), "Undo"),
        ("connect", (Connect, None), "SSH"),
        ("bookmark", (Bookmark, None), "Bookmk"),
    ]
};

/// Where a command has several keys, the one to show comes first.
const DEFAULTS: [(&str, &str); 49] = [
    ("f1", "help"),
    ("f2", "user_menu"),
    ("f3", "view"),
    ("f4", "edit"),
    ("shift-f4", "edit_new"),
    ("shift-enter", "open"),
    ("f5", "copy"),
    ("f6", "move"),
    ("f7", "make_folder"),
    ("f8", "delete"),
    ("shift-f8", "wipe"),
    ("shift-delete", "wipe"),
    ("f9", "menu"),
    ("f10", "quit"),
    ("tab", "switch_panel"),
    ("ctrl-u", "swap_panels"),
    ("ctrl-o", "toggle_panels"),
    ("ctrl-f1", "toggle_left"),
    ("ctrl-f2", "toggle_right"),
    ("shift-f2", "shell_output"),
    ("ctrl-b", "jobs"),
    ("ctrl-r", "reread"),
    ("ctrl-h", "toggle_hidden"),
    ("ctrl-1", "view_brief"),
    ("ctrl-2", "view_medium"),
    ("ctrl-3", "view_full"),
    ("ctrl-f3", "sort_name"),
    ("ctrl-f4", "sort_extension"),
    ("ctrl-f5", "sort_modified"),
    ("ctrl-f6", "sort_size"),
    ("ctrl-f7", "unsorted"),
    ("alt-f1", "drive_left"),
    ("alt-f2", "drive_right"),
    ("ctrl-\\", "go_root"),
    // Terminals without the kitty protocol send Ctrl+\ as Ctrl+4.
    ("ctrl-4", "go_root"),
    ("ctrl-`", "go_home"),
    ("ctrl-p", "find_file"),
    // Some desktops keep the Alt keys for themselves.
    ("alt-f7", "search_text"),
    ("ctrl-f", "search_text"),
    ("alt-f12", "folders"),
    ("ctrl-g", "folders"),
    ("ctrl-d", "bookmark"),
    ("ctrl-q", "quick_view"),
    ("ctrl-z", "undo"),
    ("alt-s", "connect"),
    ("alt-g", "changes"),
    ("alt-d", "diff"),
    ("shift-f6", "bulk_rename"),
    ("f12", "switch_editor"),
];

const NAMED: [(&str, KeyCode); 15] = [
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("down", KeyCode::Down),
    ("end", KeyCode::End),
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("home", KeyCode::Home),
    ("insert", KeyCode::Insert),
    ("left", KeyCode::Left),
    ("pagedown", KeyCode::PageDown),
    ("pageup", KeyCode::PageUp),
    ("right", KeyCode::Right),
    ("space", KeyCode::Char(' ')),
    ("tab", KeyCode::Tab),
    ("up", KeyCode::Up),
];

#[derive(Debug, Clone)]
pub struct Keymap {
    keys: HashMap<Key, Action>,
    /// The user's changes, in words.
    changes: Vec<(Key, String)>,
}

impl Keymap {
    /// The usual keys with `changes` (key to command, or to `none`) on top.
    pub fn new(changes: &BTreeMap<String, String>) -> Result<Self> {
        let mut map = Keymap { keys: HashMap::new(), changes: Vec::new() };
        for (key, name) in DEFAULTS {
            map.bind(parse(key)?, name)?;
        }
        for (key, name) in changes {
            let parsed = parse(key)?;
            if map.changes.iter().any(|(k, _)| *k == parsed) {
                bail!("the key {key:?} is given twice");
            }
            map.bind(parsed, name)?;
            map.changes.push((parsed, name.clone()));
        }
        Ok(map)
    }

    fn bind(&mut self, key: Key, name: &str) -> Result<()> {
        if name == "none" {
            self.keys.remove(&key);
            return Ok(());
        }
        let Some((_, action, _)) = COMMANDS.iter().find(|(n, ..)| *n == name) else {
            let names: Vec<_> = COMMANDS.iter().map(|(n, ..)| *n).collect();
            bail!("no command is called {name:?}; there are: none, {}", names.join(", "));
        };
        self.keys.insert(key, *action);
        Ok(())
    }

    /// The command for a key, and the panel it is aimed at if not the active one.
    pub fn command(&self, key: KeyEvent) -> Option<Action> {
        self.keys.get(&canonical(key.modifiers, key.code)).copied()
    }

    /// The key to show for a command, such as `Ctrl-O`. Empty if it has none.
    pub fn shown(&self, action: Action) -> String {
        let usual = DEFAULTS.iter().filter_map(|(key, _)| parse(key).ok());
        let mut candidates = self.changes.iter().map(|(key, _)| *key).chain(usual);
        candidates.find(|key| self.keys.get(key) == Some(&action)).map(label).unwrap_or_default()
    }

    /// What the menu must show instead of the usual keys.
    pub fn menu_shortcuts(&self) -> Vec<nfar_ui::menu::Shortcut> {
        if self.changes.is_empty() {
            return Vec::new();
        }
        // The menu mentions the numeric pad for selecting; keep that unless changed.
        COMMANDS
            .iter()
            .map(|(_, action, _)| (action.0, action.1, self.shown(*action)))
            .filter(|(command, _, key)| {
                use Command::{InvertSelection, SelectGroup, UnselectGroup};
                !key.is_empty() || !matches!(command, SelectGroup | UnselectGroup | InvertSelection)
            })
            .collect()
    }

    /// Labels for F1 to F12, if they are not the usual ones.
    pub fn labels(&self) -> Option<[&'static str; 12]> {
        let plain = |key: &Key| key.0.is_empty() && matches!(key.1, KeyCode::F(1..=12));
        if !self.changes.iter().any(|(key, _)| plain(key)) {
            return None;
        }
        Some(std::array::from_fn(|i| {
            let action = self.keys.get(&(KeyModifiers::NONE, KeyCode::F(i as u8 + 1)));
            action.and_then(|a| COMMANDS.iter().find(|(_, b, _)| a == b)).map_or("", |c| c.2)
        }))
    }

    /// The user's changes for the help window.
    pub fn changes(&self) -> impl Iterator<Item = String> {
        self.changes.iter().map(|(key, name)| format!("{} {name}", label(*key)))
    }
}

fn canonical(modifiers: KeyModifiers, code: KeyCode) -> Key {
    match code {
        KeyCode::Char(c) => (modifiers, KeyCode::Char(c.to_ascii_lowercase())),
        KeyCode::BackTab => (modifiers | KeyModifiers::SHIFT, KeyCode::Tab),
        code => (modifiers, code),
    }
}

/// `ctrl-shift-f5`, `alt-x`, `f12`: any case, `-` or `+` between the parts.
fn parse(text: &str) -> Result<Key> {
    let lower = text.to_lowercase();
    let mut rest = lower.as_str();
    let mut modifiers = KeyModifiers::NONE;
    'parts: loop {
        for (name, modifier) in [
            ("ctrl", KeyModifiers::CONTROL),
            ("alt", KeyModifiers::ALT),
            ("shift", KeyModifiers::SHIFT),
        ] {
            let after = rest.strip_prefix(name).and_then(|r| r.strip_prefix(['-', '+']));
            if let Some(after) = after.filter(|r| !r.is_empty()) {
                modifiers |= modifier;
                rest = after;
                continue 'parts;
            }
        }
        break;
    }
    let mut chars = rest.chars();
    let code = if let Some((_, code)) = NAMED.iter().find(|(name, _)| *name == rest) {
        *code
    } else if let (Some(c), None) = (chars.next(), chars.next()) {
        KeyCode::Char(c)
    } else if let Some(n @ 1..=24) = rest.strip_prefix('f').and_then(|n| n.parse().ok()) {
        KeyCode::F(n)
    } else {
        bail!("no key is called {text:?}; write it like \"f5\", \"ctrl-g\" or \"alt-shift-enter\"");
    };
    if matches!(code, KeyCode::Char(_)) && (modifiers - KeyModifiers::SHIFT).is_empty() {
        bail!("{text:?} is needed for typing commands; add ctrl or alt to it");
    }
    Ok((modifiers, code))
}

fn label((modifiers, code): Key) -> String {
    let mut out = String::new();
    for (modifier, name) in [
        (KeyModifiers::CONTROL, "Ctrl-"),
        (KeyModifiers::ALT, "Alt-"),
        (KeyModifiers::SHIFT, "Shift-"),
    ] {
        if modifiers.contains(modifier) {
            out += name;
        }
    }
    match (NAMED.iter().find(|(_, c)| *c == code), code) {
        (Some((name, _)), _) => {
            out += &name[..1].to_uppercase();
            out += &name[1..];
        }
        (None, KeyCode::Char(c)) => out.extend(c.to_uppercase()),
        (None, KeyCode::F(n)) => out += &format!("F{n}"),
        _ => {}
    }
    out
}

/// On Windows, AltGr arrives as Ctrl+Alt with the finished character. Make it
/// plain text, or `@`, `\` and friends could not be typed on many keyboards.
pub fn normalize(mut key: KeyEvent) -> KeyEvent {
    let alt_gr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if cfg!(windows)
        && key.modifiers.contains(alt_gr)
        && matches!(key.code, KeyCode::Char(c) if !c.is_ascii_alphanumeric())
    {
        key.modifiers -= alt_gr;
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keymap(changes: &[(&str, &str)]) -> Result<Keymap> {
        Keymap::new(&changes.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    fn event(key: &str) -> KeyEvent {
        let (modifiers, code) = parse(key).unwrap();
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn usual_keys() {
        let map = keymap(&[]).unwrap();
        assert_eq!(map.command(event("F5")), Some((Command::Copy, None)));
        assert_eq!(map.command(event("alt-f2")), Some((Command::ChangeDrive, Some(Side::Right))));
        let shouted = KeyEvent::new(KeyCode::Char('O'), KeyModifiers::CONTROL);
        assert_eq!(map.command(shouted), Some((Command::TogglePanels, None)));
        assert_eq!(map.command(event("f11")), None);
        assert_eq!(map.shown((Command::GoRoot, None)), "Ctrl-\\");
        assert!(map.labels().is_none() && map.menu_shortcuts().is_empty());
    }

    #[test]
    fn changed_keys() {
        let map = keymap(&[("Ctrl+G", "copy"), ("f5", "none"), ("f11", "quit")]).unwrap();
        assert_eq!(map.command(event("ctrl-g")), Some((Command::Copy, None)));
        assert_eq!(map.command(event("f5")), None);
        assert_eq!(map.shown((Command::Copy, None)), "Ctrl-G");
        assert_eq!(map.shown((Command::Quit, None)), "F11");
        let labels = map.labels().unwrap();
        assert_eq!((labels[4], labels[9], labels[10]), ("", "Quit", "Quit"));
        assert_eq!(map.shown((Command::Folders, None)), "Alt-F12");
        let shown = map.menu_shortcuts();
        assert!(shown.contains(&(Command::Copy, None, "Ctrl-G".into())));
        assert!(!shown.iter().any(|(c, ..)| *c == Command::SelectGroup));
    }

    #[test]
    fn mistakes_are_explained() {
        for (key, command, why) in [
            ("ctrl-g", "cpoy", "no command is called"),
            ("hyper-g", "copy", "no key is called"),
            ("ctrl-", "copy", "no key is called"),
            ("f25", "copy", "no key is called"),
            ("x", "copy", "needed for typing"),
            ("shift-x", "copy", "needed for typing"),
        ] {
            let error = keymap(&[(key, command)]).unwrap_err().to_string();
            assert!(error.contains(why), "{key}: {error}");
        }
        assert!(keymap(&[("ctrl-g", "copy"), ("Ctrl+G", "move")]).is_err());
        assert_eq!(parse("ctrl--").unwrap().1, KeyCode::Char('-'));
    }
}
