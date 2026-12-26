//! Panel shortcuts.

use nfar_core::{Command, KeyCode, KeyEvent, KeyModifiers, SortMode, ViewMode};

pub fn command(key: KeyEvent) -> Option<Command> {
    use Command::*;
    const NONE: KeyModifiers = KeyModifiers::NONE;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    let code = match key.code {
        KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
        other => other,
    };
    Some(match (key.modifiers, code) {
        (NONE, KeyCode::F(1)) => Help,
        (NONE, KeyCode::F(2)) => UserMenu,
        (NONE, KeyCode::F(3)) => View,
        (NONE, KeyCode::F(4)) => Edit,
        (SHIFT, KeyCode::F(4)) => EditNew,
        (NONE, KeyCode::F(5)) => Copy,
        (NONE, KeyCode::F(6)) => Move,
        (NONE, KeyCode::F(7)) => MakeFolder,
        (NONE, KeyCode::F(8)) => Delete,
        (SHIFT, KeyCode::F(8) | KeyCode::Delete) => Wipe,
        (NONE, KeyCode::F(9)) => TopMenu,
        (NONE, KeyCode::F(10)) => Quit,
        (NONE, KeyCode::Tab) => SwitchPanel,
        (CTRL, KeyCode::F(1)) => ToggleLeft,
        (CTRL, KeyCode::F(2)) => ToggleRight,
        (CTRL, KeyCode::F(3)) => SetSort(SortMode::Name),
        (CTRL, KeyCode::F(4)) => SetSort(SortMode::Extension),
        (CTRL, KeyCode::F(5)) => SetSort(SortMode::Modified),
        (CTRL, KeyCode::F(6)) => SetSort(SortMode::Size),
        (CTRL, KeyCode::F(7)) => SetSort(SortMode::Unsorted),
        (CTRL, KeyCode::Char('1')) => SetView(ViewMode::Brief),
        (CTRL, KeyCode::Char('2')) => SetView(ViewMode::Medium),
        (CTRL, KeyCode::Char('3')) => SetView(ViewMode::Full),
        (CTRL, KeyCode::Char('u')) => SwapPanels,
        (CTRL, KeyCode::Char('o')) => TogglePanels,
        (CTRL, KeyCode::Char('r')) => Reread,
        (CTRL, KeyCode::Char('h')) => ToggleHidden,
        // Terminals without the kitty protocol send Ctrl+\ as Ctrl+4.
        (CTRL, KeyCode::Char('\\' | '4')) => GoRoot,
        (CTRL, KeyCode::Char('`')) => GoHome,
        _ => return None,
    })
}
