use crate::{draw, strings as s, theme};
use crossterm::event::{MouseButton, MouseEventKind};
use nfar_core::{
    Command, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, PanelState, Side, SortMode,
    ViewMode, text,
};
use ratatui::{buffer::Buffer, layout::Position, layout::Rect};
use std::borrow::Cow;

/// Label, shortcut and command. `None` is a divider.
type Item = Option<(&'static str, Cow<'static, str>, Command)>;

/// A command, the panel it is aimed at if not the active one, and its key.
pub type Shortcut = (Command, Option<Side>, String);

const MENUS: usize = 5;
const TITLES: [&str; MENUS] =
    [s::MENU_LEFT, s::MENU_FILES, s::MENU_COMMANDS, s::MENU_OPTIONS, s::MENU_RIGHT];

/// An item with its usual shortcut.
type Fixed = Option<(&'static str, &'static str, Command)>;

fn side_menu(toggle: Command, shortcut: &'static str, drive: &'static str) -> Vec<Fixed> {
    use Command::{SetSort, SetView};
    let sort = |label, key, mode| Some((label, key, SetSort(mode)));
    vec![
        Some((s::ITEM_BRIEF, "Ctrl-1", SetView(ViewMode::Brief))),
        Some((s::ITEM_MEDIUM, "Ctrl-2", SetView(ViewMode::Medium))),
        Some((s::ITEM_FULL, "Ctrl-3", SetView(ViewMode::Full))),
        None,
        sort(s::ITEM_SORT_NAME, "Ctrl-F3", SortMode::Name),
        sort(s::ITEM_SORT_EXTENSION, "Ctrl-F4", SortMode::Extension),
        sort(s::ITEM_SORT_MODIFIED, "Ctrl-F5", SortMode::Modified),
        sort(s::ITEM_SORT_SIZE, "Ctrl-F6", SortMode::Size),
        sort(s::ITEM_UNSORTED, "Ctrl-F7", SortMode::Unsorted),
        None,
        Some((s::ITEM_REREAD, "Ctrl-R", Command::Reread)),
        Some((s::ITEM_PANEL_TOGGLE, shortcut, toggle)),
        Some((s::ITEM_DRIVE, drive, Command::ChangeDrive)),
    ]
}

fn fixed_items(menu: usize) -> Vec<Fixed> {
    use Command as C;
    match menu {
        0 => side_menu(C::ToggleLeft, "Ctrl-F1", "Alt-F1"),
        1 => vec![
            Some((s::ITEM_VIEW, "F3", C::View)),
            Some((s::ITEM_EDIT, "F4", C::Edit)),
            Some((s::ITEM_DIFF, "Alt-D", C::Diff)),
            Some((s::ITEM_COPY, "F5", C::Copy)),
            Some((s::ITEM_MOVE, "F6", C::Move)),
            Some((s::ITEM_BULK_RENAME, "Shift-F6", C::BulkRename)),
            Some((s::ITEM_MKDIR, "F7", C::MakeFolder)),
            Some((s::ITEM_DELETE, "F8", C::Delete)),
            Some((s::ITEM_WIPE, "Shift-Del", C::Wipe)),
            Some((s::ITEM_UNDO, "Ctrl-Z", C::Undo)),
            None,
            Some((s::ITEM_SELECT, "Gray +", C::SelectGroup)),
            Some((s::ITEM_UNSELECT, "Gray -", C::UnselectGroup)),
            Some((s::ITEM_INVERT, "Gray *", C::InvertSelection)),
        ],
        2 => vec![
            Some((s::ITEM_USER_MENU, "F2", C::UserMenu)),
            None,
            Some((s::ITEM_SWAP, "Ctrl-U", C::SwapPanels)),
            Some((s::ITEM_PANELS, "Ctrl-O", C::TogglePanels)),
            Some((s::ITEM_QUICK_VIEW, "Ctrl-Q", C::QuickView)),
            Some((s::ITEM_SYNC, "", C::SyncOther)),
            None,
            Some((s::ITEM_OPEN, "Shift-Enter", C::Open)),
            Some((s::ITEM_OUTPUT, "Shift-F2", C::ShellOutput)),
            Some((s::ITEM_JOBS, "Ctrl-B", C::Jobs)),
            Some((s::ITEM_EDITOR, "F12", C::SwitchEditor)),
            None,
            Some((s::ITEM_FIND_FILE, "Ctrl-P", C::FindFile)),
            Some((s::ITEM_SEARCH_TEXT, "Alt-F7", C::SearchText)),
            Some((s::ITEM_FOLDERS, "Alt-F12", C::Folders)),
            Some((s::ITEM_BOOKMARK, "Ctrl-D", C::Bookmark)),
            Some((s::ITEM_CHANGES, "Alt-G", C::Changes)),
            Some((s::ITEM_CONNECT, "Alt-S", C::Connect)),
            Some((s::ITEM_HOME, "", C::GoHome)),
            Some((s::ITEM_ROOT, "", C::GoRoot)),
        ],
        3 => vec![
            Some((s::ITEM_HIDDEN, "Ctrl-H", C::ToggleHidden)),
            None,
            Some((s::ITEM_HELP, "F1", C::Help)),
            Some((s::ITEM_QUIT, "F10", C::Quit)),
        ],
        _ => side_menu(C::ToggleRight, "Ctrl-F2", "Alt-F2"),
    }
}

/// The F9 menu: Left, Files, Commands, Options, Right.
#[derive(Debug, Clone)]
pub struct TopMenu {
    menu: usize,
    item: usize,
    dropped: bool,
    active: Side,
    /// View, sort and hidden-files setting of each panel, for the check marks.
    panels: Option<[(ViewMode, SortMode, bool); 2]>,
    /// Replace the usual shortcuts of these commands.
    shortcuts: Vec<Shortcut>,
}

/// The title bar's clickable span for each menu, left to right.
fn titles(area: Rect) -> impl Iterator<Item = Rect> {
    TITLES.iter().scan(area.x.saturating_add(2), move |x, title| {
        let width = text::width(&draw::mnemonic(title).0) as u16 + 4;
        let rect = Rect::new(*x, area.y, width, 1);
        *x = x.saturating_add(width);
        Some(rect)
    })
}

/// Widest label and widest shortcut.
fn column_widths(items: &[Item]) -> (usize, usize) {
    items.iter().flatten().fold((0, 0), |(l, k), (label, key, _)| {
        let label = text::width(&draw::mnemonic(label).0);
        (l.max(label), k.max(text::width(key)))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuResult {
    Open,
    /// `Some(side)` for items in the Left and Right menus, `None` for the rest.
    Chosen(Command, Option<Side>),
    Closed,
}

impl TopMenu {
    pub fn new(active: Side) -> Self {
        TopMenu {
            menu: match active {
                Side::Left => 0,
                Side::Right => MENUS - 1,
            },
            item: 0,
            dropped: true,
            active,
            panels: None,
            shortcuts: Vec::new(),
        }
    }

    /// Like `new`, with check marks showing each panel's current settings.
    pub fn with_panels(active: Side, panels: [&PanelState; 2]) -> Self {
        TopMenu {
            panels: Some(panels.map(|p| (p.view, p.sort, p.show_hidden))),
            ..Self::new(active)
        }
    }

    /// Show these keys instead of the usual ones; an empty one shows nothing.
    pub fn with_shortcuts(self, shortcuts: Vec<Shortcut>) -> Self {
        TopMenu { shortcuts, ..self }
    }

    fn items(&self) -> Vec<Item> {
        let side = self.side();
        let key = |command, usual| {
            let mine = |(c, s, _): &&Shortcut| *c == command && (s.is_none() || *s == side);
            match self.shortcuts.iter().find(mine) {
                Some((.., key)) => key.clone().into(),
                None => Cow::Borrowed(usual),
            }
        };
        let fixed = fixed_items(self.menu).into_iter();
        fixed.map(|item| item.map(|(label, usual, c)| (label, key(c, usual), c))).collect()
    }

    fn side(&self) -> Option<Side> {
        match self.menu {
            0 => Some(Side::Left),
            4 => Some(Side::Right),
            _ => None,
        }
    }

    fn checked(&self, command: Command) -> bool {
        let Some(panels) = self.panels else {
            return false;
        };
        let (view, sort, hidden) = panels[self.side().unwrap_or(self.active).index()];
        match command {
            Command::SetView(v) => v == view,
            Command::SetSort(m) => m == sort,
            Command::ToggleHidden => hidden,
            _ => false,
        }
    }

    fn open(&mut self, menu: usize) {
        self.menu = menu;
        self.item = 0;
    }

    fn step(&mut self, forward: bool) {
        let items = self.items();
        let n = items.len();
        loop {
            self.item = (self.item + if forward { 1 } else { n - 1 }) % n;
            if items[self.item].is_some() {
                break;
            }
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> MenuResult {
        if key.kind == KeyEventKind::Release {
            return MenuResult::Open;
        }
        match key.code {
            KeyCode::F(9 | 10) => return MenuResult::Closed,
            KeyCode::Esc if self.dropped => self.dropped = false,
            KeyCode::Esc => return MenuResult::Closed,
            KeyCode::Left => self.open((self.menu + MENUS - 1) % MENUS),
            KeyCode::Right => self.open((self.menu + 1) % MENUS),
            KeyCode::Down | KeyCode::Up | KeyCode::Enter if !self.dropped => {
                self.dropped = true;
                self.item = 0;
            }
            KeyCode::Down => self.step(true),
            KeyCode::Up => self.step(false),
            KeyCode::Home if self.dropped => self.item = 0,
            KeyCode::End if self.dropped => self.item = self.items().len() - 1,
            KeyCode::Enter => {
                if let Some((_, _, command)) = self.items()[self.item] {
                    return MenuResult::Chosen(command, self.side());
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let is =
                    |label: &str| draw::hotkey_of(label).is_some_and(|h| draw::same_letter(h, c));
                if self.dropped {
                    let hit = self.items().into_iter().flatten().find(|(label, ..)| is(label));
                    if let Some((_, _, command)) = hit {
                        return MenuResult::Chosen(command, self.side());
                    }
                } else if let Some(i) = TITLES.iter().position(|t| is(t)) {
                    self.open(i);
                    self.dropped = true;
                }
            }
            _ => {}
        }
        MenuResult::Open
    }

    /// `area` is the one given to `draw`.
    pub fn mouse(&mut self, area: Rect, event: MouseEvent) -> MenuResult {
        match event.kind {
            MouseEventKind::ScrollUp if self.dropped => self.step(false),
            MouseEventKind::ScrollDown if self.dropped => self.step(true),
            MouseEventKind::Down(MouseButton::Left) => {
                let at = Position::new(event.column, event.row);
                if let Some(i) = titles(area).position(|r| r.contains(at)) {
                    self.open(i);
                    self.dropped = true;
                    return MenuResult::Open;
                }
                let Some((rect, first)) = self.drop_layout(area).filter(|(r, _)| r.contains(at))
                else {
                    return MenuResult::Closed;
                };
                // Borders and dividers do nothing.
                let inside = at.x > rect.x && at.x < rect.right() - 1;
                if inside && at.y > rect.y && at.y < rect.bottom() - 1 {
                    let i = first + usize::from(at.y - rect.y - 1);
                    if let Some(Some((_, _, command))) = self.items().get(i) {
                        self.item = i;
                        return MenuResult::Chosen(*command, self.side());
                    }
                }
            }
            _ => {}
        }
        MenuResult::Open
    }

    /// The open drop-down's box and the index of its first visible item.
    fn drop_layout(&self, area: Rect) -> Option<(Rect, usize)> {
        if !self.dropped || area.is_empty() {
            return None;
        }
        let items = self.items();
        let (labels, shortcuts) = column_widths(&items);
        let width = ((labels + shortcuts + 6) as u16).min(area.width);
        let height = (items.len() as u16 + 2).min(area.height - 1);
        if width < 2 || height < 2 {
            return None;
        }
        let title = titles(area).nth(self.menu)?;
        let x = title.x.min(area.right() - width);
        let visible = usize::from(height - 2);
        let first = (self.item + 1).saturating_sub(visible.max(1));
        Some((Rect::new(x, area.y + 1, width, height), first))
    }

    pub fn draw(&self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        draw::clear(buf, Rect { height: 1, ..area }, theme::MENU_BAR);
        for (i, (title, rect)) in TITLES.iter().zip(titles(area)).enumerate() {
            let (style, hot) = if i == self.menu {
                (theme::MENU_CURRENT, theme::MENU_CURRENT_HOTKEY)
            } else {
                (theme::MENU_BAR, theme::MENU_HOTKEY)
            };
            if rect.x < area.right() {
                let room = usize::from(rect.width.min(area.right() - rect.x));
                let width = usize::from(rect.width - 2);
                draw::run(buf, rect.x, area.y, " ", room, style);
                draw::label(buf, rect.x + 2, area.y, title, width, style, hot);
            }
        }
        self.draw_drop(area, buf);
    }

    fn draw_drop(&self, area: Rect, buf: &mut Buffer) {
        let Some((rect, first)) = self.drop_layout(area) else {
            return;
        };
        let items = self.items();
        let (labels, _) = column_widths(&items);
        draw::shadow(buf, rect);
        draw::clear(buf, rect, theme::MENU);
        draw::frame(buf, rect, theme::MENU);
        let inner = usize::from(rect.width - 2);
        let visible = usize::from(rect.height - 2);
        let x = rect.x;
        let shown = items.iter().enumerate().skip(first).take(visible);
        for (row, (i, item)) in shown.enumerate() {
            let y = rect.y + 1 + row as u16;
            let Some((label, shortcut, command)) = item else {
                draw::divider(buf, rect, y, theme::MENU);
                continue;
            };
            let (style, hot) = if i == self.item {
                (theme::MENU_CURRENT, theme::MENU_CURRENT_HOTKEY)
            } else {
                (theme::MENU, theme::MENU_HOTKEY)
            };
            draw::run(buf, x + 1, y, " ", inner, style);
            if self.checked(*command) {
                draw::put(buf, x + 1, y, "√", inner, style);
            }
            draw::label(buf, x + 2, y, label, inner.saturating_sub(1), style, hot);
            let at = labels + 2;
            if at < inner {
                draw::put(buf, x + 1 + at as u16, y, shortcut, inner - at, style);
            }
        }
        // Say so when a low screen leaves items out.
        let right = rect.right() - 1;
        if visible > 0 && first > 0 {
            draw::put(buf, right, rect.y + 1, "▲", 1, theme::MENU);
        }
        if visible > 0 && first + visible < items.len() {
            draw::put(buf, right, rect.bottom() - 2, "▼", 1, theme::MENU);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListResult {
    Open,
    /// Index of the chosen item.
    Chosen(usize),
    Closed,
}

/// A centred list to pick from, such as the user menu. An item starting with
/// `&` has the following letter as its hotkey.
#[derive(Debug, Clone)]
pub struct ListMenu {
    title: String,
    items: Vec<String>,
    current: usize,
}

/// An item's shown text and hotkey. Only a leading `&` counts, so shell text
/// such as `make && run` stays intact.
fn entry(item: &str) -> (&str, Option<char>) {
    match item.strip_prefix('&') {
        Some(rest) => (rest, rest.chars().next()),
        None => (item, None),
    }
}

impl ListMenu {
    pub fn new(title: &str, items: &[String]) -> Self {
        ListMenu { title: title.to_owned(), items: items.to_vec(), current: 0 }
    }

    pub fn key(&mut self, key: KeyEvent) -> ListResult {
        if key.kind == KeyEventKind::Release {
            return ListResult::Open;
        }
        let n = self.items.len();
        match key.code {
            KeyCode::Esc | KeyCode::F(10) => return ListResult::Closed,
            KeyCode::Enter if n > 0 => return ListResult::Chosen(self.current),
            KeyCode::Up if n > 0 => self.current = (self.current + n - 1) % n,
            KeyCode::Down if n > 0 => self.current = (self.current + 1) % n,
            KeyCode::Home | KeyCode::PageUp => self.current = 0,
            KeyCode::End | KeyCode::PageDown => self.current = n.saturating_sub(1),
            KeyCode::Char(c) => {
                let hit = self
                    .items
                    .iter()
                    .position(|i| entry(i).1.is_some_and(|h| draw::same_letter(h, c)));
                if let Some(i) = hit {
                    return ListResult::Chosen(i);
                }
            }
            _ => {}
        }
        ListResult::Open
    }

    /// The popup's box and the index of its first visible item.
    fn layout(&self, area: Rect) -> Option<(Rect, usize)> {
        let widest = self.items.iter().map(|i| text::width(entry(i).0)).max();
        let wanted = widest.unwrap_or(0).max(text::width(&self.title) + 2) + 4;
        let width = wanted.min(usize::from(area.width.saturating_sub(6))) as u16;
        let rows = self.items.len().min(usize::from(area.height.saturating_sub(4)));
        if width < 2 || rows == 0 {
            return None;
        }
        let height = rows as u16 + 2;
        let x = area.x + (area.width - width) / 2;
        let y = area.y + (area.height - height) / 2;
        let first = (self.current + 1).saturating_sub(rows);
        Some((Rect::new(x, y, width, height), first))
    }

    /// `area` is the one given to `draw`.
    pub fn mouse(&mut self, area: Rect, event: MouseEvent) -> ListResult {
        match event.kind {
            MouseEventKind::ScrollUp => self.current = self.current.saturating_sub(1),
            MouseEventKind::ScrollDown => {
                self.current = (self.current + 1).min(self.items.len().saturating_sub(1));
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let at = Position::new(event.column, event.row);
                let Some((rect, first)) = self.layout(area).filter(|(r, _)| r.contains(at)) else {
                    return ListResult::Closed;
                };
                let inside = at.x > rect.x && at.x < rect.right() - 1;
                if inside && at.y > rect.y && at.y < rect.bottom() - 1 {
                    let i = first + usize::from(at.y - rect.y - 1);
                    if i < self.items.len() {
                        self.current = i;
                        return ListResult::Chosen(i);
                    }
                }
            }
            _ => {}
        }
        ListResult::Open
    }

    pub fn draw(&self, area: Rect, buf: &mut Buffer) {
        let Some((rect, first)) = self.layout(area) else {
            return;
        };
        let Rect { x, y, width, height } = rect;
        let rows = usize::from(height - 2);
        draw::shadow(buf, rect);
        draw::clear(buf, rect, theme::MENU);
        draw::frame(buf, rect, theme::MENU);
        let inner = usize::from(width - 2);
        if !self.title.is_empty() {
            let title = draw::shorten(&self.title, inner.saturating_sub(2));
            draw::centered(buf, x + 1, y, inner, &format!(" {title} "), theme::MENU);
        }
        let shown = self.items.iter().enumerate().skip(first).take(rows);
        for (row, (i, item)) in shown.enumerate() {
            let y = y + 1 + row as u16;
            let (style, hot) = if i == self.current {
                (theme::MENU_CURRENT, theme::MENU_CURRENT_HOTKEY)
            } else {
                (theme::MENU, theme::MENU_HOTKEY)
            };
            draw::run(buf, x + 1, y, " ", inner, style);
            let (label, hotkey) = entry(item);
            let used = draw::put(buf, x + 2, y, label, inner.saturating_sub(2), style);
            if let Some(h) = hotkey {
                draw::put(buf, x + 2, y, h.encode_utf8(&mut [0; 4]), used, hot);
            }
        }
    }
}
