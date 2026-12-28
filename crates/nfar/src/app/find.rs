//! Jumping to files, searching their contents, and the list of known folders.

use super::*;
use nfar_core::PickItem;
use nfar_find::{FileHit, Finder, Found, LineHit, Search, SearchRequest};
use nfar_git::Change;
use nfar_nvim::QuickfixItem;
use nfar_state::{Place, PlaceKind};
use nfar_ui::{Field, Form, FormResult, PickResult, Picker};

/// The longest that choosing a file waits for the whole tree to be ranked.
const CATCH_UP: Duration = Duration::from_millis(500);
const FIND_KEYS: &str = "Enter goes there, F3 views, F4 edits";
const SEARCH_KEYS: &str = "Enter edits, F3 views, Tab goes there";
const FOLDER_KEYS: &str = "Enter goes there, Shift+Del forgets";

/// What the open picker lists.
pub(super) enum Pick {
    Files { finder: Finder, root: PathBuf, hits: Vec<FileHit> },
    Lines { search: Search, root: PathBuf, hits: Vec<LineHit> },
    Folders { side: Side, places: Vec<Place> },
    Changes { root: PathBuf, all: Vec<Change>, shown: Vec<Change> },
}

/// What the user wants with the item under the cursor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wish {
    Usual,
    GoTo,
    View,
    Edit,
}

/// The search window, as it was last filled in.
#[derive(Clone)]
pub(super) struct SearchForm {
    mask: String,
    text: String,
    regex: bool,
    match_case: bool,
    ignored: bool,
}

impl Default for SearchForm {
    fn default() -> Self {
        SearchForm {
            mask: "*".into(),
            text: String::new(),
            regex: false,
            match_case: false,
            ignored: false,
        }
    }
}

impl App {
    fn found(&self) -> impl Fn() + Send + Sync + 'static {
        let tx = self.events.clone();
        move || {
            let _ = tx.send(AppEvent::Found);
        }
    }

    pub(super) fn find_file(&mut self) {
        if self.only_here("Cannot search") {
            return;
        }
        let root = self.panel().dir.clone();
        let finder = Finder::start(&root, self.panel().show_hidden, self.found());
        let picker = Picker::new("Find a file", "Type part of its name");
        self.overlay =
            Some(Overlay::Picker(Box::new(picker), Pick::Files { finder, root, hits: Vec::new() }));
        self.refresh_picker();
    }

    pub(super) fn ask_search(&mut self) {
        if self.only_here("Cannot search") {
            return;
        }
        let last = &self.search_form;
        let text =
            |label: &str, value: &str| Field::Text { label: label.into(), value: value.into() };
        let check = |label: &str, on| Field::Check { label: label.into(), on };
        let fields = vec![
            text("Text to find:", &last.text),
            text("In files named:", &last.mask),
            check("&Match case", last.match_case),
            check("&Regular expression", last.regex),
            check("&Also what .gitignore leaves out", last.ignored),
        ];
        let form = Form::new("Search in files", fields, &["&Find", "&Cancel"]);
        self.overlay = Some(Overlay::Search(Box::new(form)));
    }

    pub(super) fn search_answered(&mut self, form: &Form, result: &FormResult) {
        let FormResult::Button(0) = result else { return };
        let Ok(
            [
                Field::Text { value: text, .. },
                Field::Text { value: mask, .. },
                Field::Check { on: match_case, .. },
                Field::Check { on: regex, .. },
                Field::Check { on: ignored, .. },
            ],
        ) = <[Field; 5]>::try_from(form.fields())
        else {
            return;
        };
        let mask = if mask.trim().is_empty() { "*".into() } else { mask };
        let wanted = SearchForm { mask, text, regex, match_case, ignored };
        self.search_form = wanted.clone();
        let mask = wanted.mask;
        let root = self.panel().dir.clone();
        let request = SearchRequest {
            root: root.clone(),
            filter: Box::new(move |name| nfar_fs::matches_mask(name, &mask)),
            text: wanted.text.clone(),
            regex: wanted.regex,
            match_case: wanted.match_case,
            hidden: self.panel().show_hidden,
            ignored: wanted.ignored,
        };
        match Search::start(request, self.found()) {
            Ok(search) => {
                let title = format!("Search: {}", display_name(OsStr::new(&wanted.text)));
                let picker = Picker::new(&title, "").without_input();
                let pick = Pick::Lines { search, root, hits: Vec::new() };
                self.overlay = Some(Overlay::Picker(Box::new(picker), pick));
                self.refresh_picker();
            }
            Err(e) => self.error("Cannot search", format!("{e:#}")),
        }
    }

    pub(super) fn show_folders(&mut self, side: Side) {
        self.visit(side);
        let picker = Picker::new("Folders", "Type part of a name").with_delete();
        let mut pick = Pick::Folders { side, places: Vec::new() };
        let mut picker = Box::new(picker);
        self.list_folders(&mut picker, &mut pick, "", true);
        self.overlay = Some(Overlay::Picker(picker, pick));
    }

    fn list_folders(&self, picker: &mut Picker, pick: &mut Pick, query: &str, reset: bool) {
        let Pick::Folders { places, .. } = pick else { return };
        *places = self.state.places(query);
        let items = places.iter().map(|place| PickItem {
            text: display_name(place.path.as_os_str()),
            detail: match place.kind {
                PlaceKind::Bookmark => "bookmark".into(),
                PlaceKind::Visited => String::new(),
            },
            matched: Vec::new(),
        });
        picker.set_items(items.collect(), reset);
        picker.set_status(FOLDER_KEYS);
    }

    pub(super) fn toggle_bookmark(&mut self) {
        let dir = self.panel().dir.clone();
        let added = self.state.toggle_bookmark(&dir);
        let what = if added { "Bookmarked:" } else { "No longer a bookmark:" };
        let key = self.config.keys.shown((Command::Folders, None));
        let lines = vec![
            what.to_string(),
            display_name(dir.as_os_str()),
            format!("{key} lists your folders."),
        ];
        match self.state.save() {
            Ok(()) => self.info("Bookmark", lines),
            Err(e) => self.error("Cannot save the bookmark", format!("{e:#}")),
        }
    }

    /// Show what the background work has found by now.
    pub(super) fn refresh_picker(&mut self) {
        // The list may be waiting behind the editor it opened.
        let shown = match &mut self.overlay {
            Some(Overlay::Picker(picker, pick)) => Some((picker, pick)),
            _ => self.results.as_mut().map(|(picker, pick)| (picker, pick)),
        };
        match shown {
            Some((picker, Pick::Files { finder, hits, .. })) => {
                let Found { hits: new, matches, scanned, done, .. } = finder.results();
                picker.set_items(new.iter().map(file_item).collect(), false);
                *hits = new;
                let reading = if done { "" } else { ", still reading" };
                picker.set_status(&format!("{matches} of {scanned}{reading}. {FIND_KEYS}"));
            }
            Some((picker, Pick::Lines { search, hits, .. })) => {
                let progress = search.progress();
                let new = search.hits(hits.len());
                picker.push_items(new.iter().map(line_item).collect());
                hits.extend(new);
                let mut status = match (progress.done, hits.len()) {
                    (true, 0) => format!("Nothing found in {}", count(progress.files, "file")),
                    (true, n) => {
                        let (lines, files) = (count(n, "line"), count(progress.files, "file"));
                        format!("{lines} in {files}. {SEARCH_KEYS}")
                    }
                    (false, n) => {
                        let (lines, files) = (count(n, "line"), count(progress.files, "file"));
                        format!("{lines}, {files} so far")
                    }
                };
                if progress.truncated {
                    status = format!("Stopped at {} lines. {SEARCH_KEYS}", hits.len());
                }
                if progress.errors > 0 {
                    status += &format!(". {} unreadable", progress.errors);
                }
                picker.set_status(&status);
            }
            _ => {}
        }
    }

    /// Whether what the user typed has its answer, so that they get that and not
    /// what was on top before. `asked` is when they chose.
    fn caught_up(&self, asked: Instant) -> bool {
        let Some(Overlay::Picker(picker, Pick::Files { finder, .. })) = &self.overlay else {
            return true;
        };
        let found = finder.results();
        // Until the tree is read, a better match may still turn up.
        let enough = !found.hits.is_empty() && asked.elapsed() >= CATCH_UP;
        found.query == picker.text() && (found.done || enough)
    }

    /// Carry on with the keys that came before the files were found.
    pub(super) fn catch_up(&mut self) {
        if self.ahead.as_ref().is_some_and(|(asked, _)| self.caught_up(*asked))
            && let Some((_, keys)) = self.ahead.take()
        {
            let mut keys = keys.into_iter();
            keys.next().into_iter().for_each(|key| self.pick_with(key));
            keys.for_each(|key| self.key(key));
        }
    }

    pub(super) fn picker_key(&mut self, key: KeyEvent) {
        // People type a name, press Enter and go on typing in one go.
        match &mut self.ahead {
            Some(_) if key.code == KeyCode::Esc => self.ahead = None,
            Some((_, keys)) => return keys.push(key),
            None => {}
        }
        let now = Instant::now();
        let chooses = matches!(key.code, KeyCode::Enter | KeyCode::Tab | KeyCode::F(3 | 4));
        if chooses && !self.caught_up(now) {
            self.ahead = Some((now, vec![key]));
        } else {
            if chooses {
                self.refresh_picker();
            }
            self.pick_with(key);
        }
    }

    fn pick_with(&mut self, key: KeyEvent) {
        let Some(Overlay::Picker(mut picker, pick)) = self.overlay.take() else { return };
        let wish = match (key.code, &pick) {
            (_, Pick::Folders { .. }) => Wish::Usual,
            (KeyCode::F(3), _) => Wish::View,
            (KeyCode::F(4), _) => Wish::Edit,
            (KeyCode::Tab, _) => Wish::GoTo,
            _ => Wish::Usual,
        };
        // The picker answers Enter with the item under the cursor.
        let key = match wish {
            Wish::Usual => key,
            _ => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        };
        let result = picker.key(key);
        self.picker_result(picker, pick, result, wish);
    }

    pub(super) fn picker_mouse(&mut self, mouse: MouseEvent) {
        self.ahead = None;
        let area = self.area();
        let Some(Overlay::Picker(mut picker, pick)) = self.overlay.take() else { return };
        let result = picker.mouse(area, mouse);
        self.picker_result(picker, pick, result, Wish::Usual);
    }

    pub(super) fn picker_paste(&mut self, text: &str) {
        self.ahead = None;
        let Some(Overlay::Picker(mut picker, pick)) = self.overlay.take() else { return };
        let result = picker.paste(text);
        self.picker_result(picker, pick, result, Wish::Usual);
    }

    fn picker_result(
        &mut self,
        mut picker: Box<Picker>,
        mut pick: Pick,
        result: PickResult,
        wish: Wish,
    ) {
        match result {
            PickResult::Closed => return,
            PickResult::Chosen(index) => return self.picked(picker, pick, index, wish),
            PickResult::Open => {}
            PickResult::Typed(text) => match &mut pick {
                Pick::Files { finder, .. } => finder.query(&text),
                Pick::Folders { .. } => self.list_folders(&mut picker, &mut pick, &text, true),
                Pick::Changes { root, all, shown } => {
                    let (left, items) = git::filter(root, all, &text);
                    picker.set_items(items, true);
                    *shown = left;
                }
                Pick::Lines { .. } => {}
            },
            PickResult::Deleted(index) => {
                if let Pick::Folders { places, .. } = &pick
                    && let Some(place) = places.get(index)
                {
                    self.state.forget(&place.path);
                    let query = picker.text().to_owned();
                    self.list_folders(&mut picker, &mut pick, &query, false);
                }
            }
        }
        self.overlay = Some(Overlay::Picker(picker, pick));
    }

    fn picked(&mut self, picker: Box<Picker>, pick: Pick, index: usize, wish: Wish) {
        match pick {
            Pick::Folders { side, places } => {
                if let Some(place) = places.get(index) {
                    self.go(side, place.path.clone());
                }
            }
            Pick::Changes { root, all, shown } => {
                let Some(change) = shown.get(index) else { return };
                let path = change.path.clone();
                match wish {
                    Wish::GoTo => return self.reveal(&path),
                    Wish::Usual => self.compare(path),
                    // There is only the old version left to see.
                    Wish::View | Wish::Edit if change.deleted => self.compare(path),
                    Wish::View | Wish::Edit => {
                        self.open_editor(path, wish == Wish::View, StartAt::Top)
                    }
                }
                let list = Some((picker, Pick::Changes { root, all, shown }));
                match &mut self.comparing {
                    // Kept until there is something to show.
                    Some(comparing) if self.editor.is_none() => comparing.list = list,
                    _ if self.editor.is_some() => self.results = list,
                    _ => {}
                }
            }
            Pick::Files { root, hits, .. } => {
                let Some(hit) = hits.get(index) else { return };
                let path = root.join(&hit.path);
                self.reveal(&path);
                if !hit.is_dir && matches!(wish, Wish::View | Wish::Edit) {
                    self.open_current(wish == Wish::View);
                }
            }
            Pick::Lines { search, root, hits } => {
                let Some(hit) = hits.get(index) else { return };
                let path = root.join(&hit.path);
                if wish == Wish::GoTo {
                    return self.reveal(&path);
                }
                let start = StartAt::Position(hit.line, hit.column);
                self.open_editor(path, wish == Wish::View, start);
                self.set_quickfix(&quickfix(&root, &hits), index);
                // Back to the list afterwards, for the next one.
                if self.editor.is_some() {
                    self.results = Some((picker, Pick::Lines { search, root, hits }));
                }
            }
        }
    }

    /// Show a file or folder in the panel, under the cursor.
    fn reveal(&mut self, path: &Path) {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return };
        if self.panel().dir != dir {
            self.go(self.active, dir.to_owned());
        }
        if self.panel().dir == dir {
            let rows = self.rows(self.active);
            self.panel_mut().cursor_to(name, rows);
            self.visit(self.active);
        }
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn quickfix(root: &Path, hits: &[LineHit]) -> Vec<QuickfixItem> {
    let item = |hit: &LineHit| QuickfixItem {
        file: root.join(&hit.path),
        line: hit.line,
        column: hit.column,
        text: hit.text.clone(),
    };
    hits.iter().map(item).collect()
}

fn file_item(hit: &FileHit) -> PickItem {
    let detail = if hit.is_dir { "folder".into() } else { String::new() };
    PickItem { text: hit.text.clone(), detail, matched: hit.matched.clone() }
}

fn line_item(hit: &LineHit) -> PickItem {
    PickItem {
        text: hit.text.clone(),
        detail: format!("{}:{}", display_name(hit.path.as_os_str()), hit.line),
        matched: hit.matched.clone(),
    }
}
