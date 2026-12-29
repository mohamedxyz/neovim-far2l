//! Opening files in Neovim, and what happens when one comes back from it.

use super::*;
use nfar_fs::Renames;
use nfar_nvim::QuickfixItem;
use tempfile::TempPath;

pub(super) struct Editor {
    pub nvim: Nvim,
    file: Option<PathBuf>,
    /// Whether our bottom row is there, and whether it is the viewer's.
    pub keybar: Option<bool>,
    purpose: Purpose,
}

/// What Neovim was started for.
pub(super) enum Purpose {
    /// The one that stays when the panels come back.
    Edit,
    View,
    /// Look at something of ours, removed afterwards.
    Temporary {
        _file: TempPath,
    },
    /// A copy of a file on another machine, sent back if it has changed.
    Remote {
        copy: TempPath,
        origin: PathBuf,
        was: Vec<u8>,
        /// The original, as it was when the copy was made.
        seen: Option<Stamp>,
    },
    Compare {
        _older: TempPath,
    },
    /// Names of entries in `dir`, one on each line.
    Names {
        dir: PathBuf,
        before: Vec<OsString>,
        list: TempPath,
    },
}

/// A comparison that waits for Git.
pub(super) struct Comparing {
    path: PathBuf,
    /// The panel's folder when it was asked for.
    from: PathBuf,
    start: StartAt,
}

/// What to open, beyond the file itself.
struct Opening {
    view_only: bool,
    start: StartAt,
    compare_with: Option<PathBuf>,
    purpose: Purpose,
}

impl App {
    pub(super) fn open_current(&mut self, view: bool) {
        if let Some(file) = self.config.choose.clone().filter(|_| !view) {
            let picked = self.panel().targets();
            let files = picked.iter().filter(|p| !p.is_dir()).cloned().collect::<Vec<_>>();
            if self.only_here("Cannot pick this") {
                return;
            }
            if !files.is_empty() {
                return self.choose(&file, &files);
            }
        }
        let Some(entry) = self.panel().current().cloned() else { return };
        if entry.is_dir {
            return self.enter();
        }
        let path = self.panel().dir.join(&entry.name);
        if self.is_elsewhere(self.active) {
            // What is there now is the old text, which would be saved over the new.
            if !view && self.storing.iter().any(|s| s.0 == path) {
                let why = "This file is still being saved. Try again when that is done.";
                return self.error("Cannot edit yet", why);
            }
            let want = if view { elsewhere::Want::View } else { elsewhere::Want::Edit };
            return self.fetch(path, want);
        }
        if entry.kind == nfar_core::FileKind::Other {
            return self.error("Cannot open", "This is a device, pipe or socket, not a file.");
        }
        if entry.size > BIG_FILE {
            let lines = [
                display_name(&entry.name),
                format!("It is {} MB. Open it anyway?", entry.size >> 20),
            ];
            let dialog = Dialog::message("Big file", &lines, &["&Open", "&Cancel"], false);
            return self.ask(dialog, Ask::BigFile { path, view });
        }
        self.open_editor(path, view, StartAt::Top);
    }

    pub(super) fn open_editor(&mut self, path: PathBuf, view_only: bool, start: StartAt) {
        if let Some(file) = self.config.choose.clone().filter(|_| !view_only) {
            return self.choose(&file, &[path]);
        }
        if view_only {
            return self.start_viewer(path, start);
        }
        let Some(mut editor) = self.kept.take() else {
            let purpose = Purpose::Edit;
            let how = Opening { view_only, start, compare_with: None, purpose };
            return self.start_editor(path, how);
        };
        editor.nvim.open(&path, start);
        editor.file = Some(path);
        self.show_editor(editor);
    }

    fn start_viewer(&mut self, path: PathBuf, start: StartAt) {
        let purpose = Purpose::View;
        self.start_editor(path, Opening { view_only: true, start, compare_with: None, purpose });
    }

    /// Show text that is in no file of the user's.
    fn view_text(&mut self, prefix: &str, suffix: &str, text: &[u8], start: StartAt) {
        match temporary(prefix, suffix, text) {
            Ok(file) => {
                let path = file.to_path_buf();
                let purpose = Purpose::Temporary { _file: file };
                let how = Opening { view_only: true, start, compare_with: None, purpose };
                self.start_editor(path, how);
            }
            Err(e) => self.error("Cannot save a temporary file", e),
        }
    }

    pub(super) fn view_copy(&mut self, copy: TempPath) {
        let path = copy.to_path_buf();
        let purpose = Purpose::Temporary { _file: copy };
        let how = Opening { view_only: true, start: StartAt::Top, compare_with: None, purpose };
        self.start_editor(path, how);
    }

    pub(super) fn edit_copy(&mut self, copy: TempPath, origin: PathBuf, seen: Option<Stamp>) {
        let was = match std::fs::read(&copy) {
            Ok(was) => was,
            Err(e) => return self.error("Cannot read the copy", e),
        };
        let path = copy.to_path_buf();
        let purpose = Purpose::Remote { copy, origin, was, seen };
        let how = Opening { view_only: false, start: StartAt::Top, compare_with: None, purpose };
        self.start_editor(path, how);
    }

    /// The shell's output in the viewer, to search it and copy from it.
    pub(super) fn shell_output(&mut self) {
        match &self.shell {
            Some(shell) => {
                let text = shell.text();
                self.view_text("nfar-shell-", ".txt", text.as_bytes(), StartAt::End);
            }
            None => self.info("Shell", vec!["No command has been run yet.".to_string()]),
        }
    }

    /// The file next to its last committed version.
    pub(super) fn compare(&mut self, path: PathBuf) {
        if self.only_here("Cannot compare") {
            return;
        }
        self.compare_with(path, StartAt::Top, nfar_git::last_committed);
    }

    /// The file next to what `older` gets of it.
    pub(super) fn compare_with(
        &mut self,
        path: PathBuf,
        start: StartAt,
        older: impl FnOnce(&Path) -> anyhow::Result<Vec<u8>> + Send + 'static,
    ) {
        let from = self.panel().dir.clone();
        self.comparing = Some(Comparing { path: path.clone(), from, start });
        self.fetching += 1;
        self.away(move |_| {
            let older = older(&path);
            elsewhere::Report::Committed { path, older }
        });
    }

    /// Git has answered.
    pub(super) fn compared(&mut self, path: PathBuf, older: anyhow::Result<Vec<u8>>) {
        // Another file may have been asked for since.
        let Some(asked) = self.comparing.take_if(|c| c.path == path) else { return };
        if self.moved_on(Some(&asked.from)) {
            return;
        }
        match older {
            Ok(older) => self.show_compared(path, &older, asked.start),
            Err(e) => self.error("Cannot compare", format!("{e:#}")),
        }
    }

    fn show_compared(&mut self, path: PathBuf, older: &[u8], start: StartAt) {
        // The ending tells Neovim how to colour it.
        let suffix = path.extension().map_or(OsString::new(), |e| {
            let mut suffix = OsString::from(".");
            suffix.push(e);
            suffix
        });
        let suffix = suffix.to_string_lossy();
        if !path.exists() {
            return self.view_text("deleted-", &suffix, older, StartAt::Top);
        }
        match temporary("before-", &suffix, older) {
            Ok(file) => {
                let how = Opening {
                    view_only: false,
                    start,
                    compare_with: Some(file.to_path_buf()),
                    purpose: Purpose::Compare { _older: file },
                };
                self.start_editor(path, how);
            }
            Err(e) => self.error("Cannot save a temporary file", e),
        }
    }

    fn start_editor(&mut self, path: PathBuf, how: Opening) {
        let far_keys = self.config.far_keys || self.config.nvim_config == NvimConfig::Bundled;
        let (width, body) = self.body_size();
        let tx = self.events.clone();
        let nvim = Nvim::spawn(
            nfar_nvim::Options {
                program: self.config.nvim_program.clone(),
                config: self.config.nvim_config.clone(),
                far_keys,
                view_only: how.view_only,
                file: Some(path.clone()),
                start: how.start,
                compare_with: how.compare_with,
                cwd: self.local_dir(),
                width,
                height: if far_keys { body } else { self.size.height.max(1) },
            },
            move || {
                let _ = tx.send(AppEvent::Wake);
            },
        );
        match nvim {
            Ok(nvim) => self.show_editor(Editor {
                nvim,
                file: Some(path),
                keybar: far_keys.then_some(how.view_only),
                purpose: how.purpose,
            }),
            Err(e) => self.error("Cannot start Neovim", format!("{e:#}")),
        }
    }

    fn show_editor(&mut self, editor: Editor) {
        self.visit(self.active);
        self.editor = Some(editor);
        // It may have missed a change of size.
        self.resize(self.size);
    }

    /// Let `:cnext` go through what a search found.
    pub(super) fn set_quickfix(&mut self, items: &[QuickfixItem], current: usize) {
        if let Some(editor) = &mut self.editor {
            editor.nvim.set_quickfix("nfar", items, current);
        }
    }

    /// From the editor to the panels and back, without closing anything.
    pub(super) fn switch_editor(&mut self) {
        match self.editor.take() {
            Some(mut editor) if matches!(editor.purpose, Purpose::Edit) => {
                editor.file = editor.nvim.current_file().or(editor.file);
                let file = editor.file.clone();
                self.kept = Some(editor);
                self.back_from_editor(file.as_deref());
            }
            // The others are done with once they are closed.
            Some(editor) => self.editor = Some(editor),
            None => match self.kept.take() {
                Some(editor) => self.show_editor(editor),
                None => self.info("Editor", vec!["No file is open in the editor.".to_string()]),
            },
        }
    }

    fn back_from_editor(&mut self, file: Option<&Path>) {
        // First, so that an error from rereading waits behind the list.
        if let Some((picker, pick)) = self.results.take() {
            self.overlay = Some(Overlay::Picker(picker, pick));
        }
        self.refresh_review();
        self.reread(Side::Left);
        self.reread(Side::Right);
        if let Some(name) =
            file.filter(|f| f.parent() == Some(&self.panel().dir)).and_then(Path::file_name)
        {
            let rows = self.rows(self.active);
            self.panel_mut().cursor_to(name, rows);
        }
    }

    pub(super) fn poll_editors(&mut self) {
        if let Some(status) = self.editor.as_ref().and_then(ended)
            && let Some(editor) = self.editor.take()
        {
            self.back_from_editor(editor.file.as_deref());
            match (status, editor.purpose) {
                // Also after a crash: what was saved until then counts.
                (_, Purpose::Remote { copy, origin, was, seen })
                    if std::fs::read(&copy).is_ok_and(|now| now != was) =>
                {
                    self.store(keep(copy), origin, seen, false)
                }
                (Status::Failed(message), _) => self.error("Neovim stopped", message),
                (_, Purpose::Names { dir, before, list }) => self.names_edited(dir, before, list),
                _ => {}
            }
        }
        if let Some(status) = self.kept.as_ref().and_then(ended) {
            self.kept = None;
            if let Status::Failed(message) = status {
                self.error("Neovim stopped", message);
            }
        }
    }

    /// What closing the kept editor would lose.
    pub(super) fn unsaved(&self) -> Option<String> {
        match self.kept.as_ref()?.nvim.unsaved() {
            None => Some("Neovim is waiting for an answer. F12 shows it.".into()),
            Some(names) if names.is_empty() => None,
            Some(names) => {
                let names: Vec<_> = names
                    .iter()
                    .map(|n| Path::new(n).file_name().map_or("new file".into(), display_name))
                    .collect();
                let more = names.len().saturating_sub(3);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                let shown = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                Some(format!("Not saved, and will be lost: {shown}{more}"))
            }
        }
    }

    // ---- renaming in bulk ----

    pub(super) fn bulk_rename(&mut self) {
        if self.only_here("Cannot edit the names") {
            return;
        }
        let panel = self.panel();
        let entries = panel.entries.iter().filter(|e| !e.is_parent());
        let before: Vec<OsString> = entries
            .filter(|e| panel.selected.is_empty() || panel.is_selected(&e.name))
            .map(|e| e.name.clone())
            .collect();
        if !before.is_empty() {
            self.edit_names(self.panel().dir.clone(), before.clone(), &before);
        }
    }

    /// Edit `now` as text; `before` is what the entries are called.
    fn edit_names(&mut self, dir: PathBuf, before: Vec<OsString>, now: &[OsString]) {
        let mut text = String::new();
        for name in now {
            match name.to_str() {
                Some(name) if !name.contains(['\n', '\r']) => text += &format!("{name}\n"),
                _ => {
                    let name = display_name(name);
                    let why = format!("{name}\nThis name has a line break or is not valid UTF-8.");
                    return self.error("Cannot edit the names", why);
                }
            }
        }
        match temporary("nfar-names-", ".txt", text.as_bytes()) {
            Ok(list) => {
                let path = list.to_path_buf();
                let how = Opening {
                    view_only: false,
                    start: StartAt::Top,
                    compare_with: None,
                    purpose: Purpose::Names { dir, before, list },
                };
                self.start_editor(path, how);
            }
            Err(e) => self.error("Cannot save a temporary file", e),
        }
    }

    fn names_edited(&mut self, dir: PathBuf, before: Vec<OsString>, list: TempPath) {
        let after: Vec<OsString> = match std::fs::read_to_string(&list) {
            Ok(text) => text.lines().map(Into::into).collect(),
            Err(e) => return self.error("Cannot read the names", e),
        };
        match nfar_fs::plan_renames(&dir, &before, &after) {
            Ok(renames) if renames.is_empty() => {}
            Ok(renames) => {
                let mut lines: Vec<String> = renames
                    .iter()
                    .take(RENAMES_SHOWN)
                    .map(|(old, new)| format!("{}  →  {}", display_name(old), display_name(new)))
                    .collect();
                if renames.len() > RENAMES_SHOWN {
                    lines.push(format!("and {} more", renames.len() - RENAMES_SHOWN));
                }
                let title = format!("Rename {}", renames.len());
                let dialog = Dialog::message(&title, &lines, &["&Rename", "&Cancel"], false);
                self.ask_when_free(dialog, Ask::Rename { dir, renames });
            }
            Err(e) => {
                let lines: Vec<String> = format!("{e:#}").lines().map(Into::into).collect();
                let buttons = ["&Edit again", "&Cancel"];
                let dialog = Dialog::message("Cannot rename", &lines, &buttons, true);
                self.ask_when_free(dialog, Ask::EditNames { dir, before, after });
            }
        }
    }

    pub(super) fn edit_names_again(
        &mut self,
        dir: PathBuf,
        before: Vec<OsString>,
        after: &[OsString],
    ) {
        self.edit_names(dir, before, after);
    }

    pub(super) fn rename_many(&mut self, dir: PathBuf, renames: Renames) {
        if self.apply_renames(&dir, &renames) {
            self.done(undo::Step::renamed(dir, renames));
        }
    }

    /// Whether it worked.
    pub(super) fn apply_renames(&mut self, dir: &Path, renames: &Renames) -> bool {
        let result = nfar_fs::rename_many(dir, renames);
        if result.is_ok() {
            for panel in self.panels.iter_mut().filter(|p| p.dir == dir) {
                panel.selected.clear();
            }
        }
        self.reread(Side::Left);
        self.reread(Side::Right);
        if let Err(e) = &result {
            self.error("Cannot rename", format!("{e:#}"));
        }
        result.is_ok()
    }
}

/// Stop the file from being removed, and say where it is.
fn keep(copy: TempPath) -> PathBuf {
    copy.keep().unwrap_or_else(|e| {
        // Could not be marked to stay: never drop it, which would remove it.
        let path = e.path.to_path_buf();
        std::mem::forget(e.path);
        path
    })
}

fn ended(editor: &Editor) -> Option<Status> {
    Some(editor.nvim.status()).filter(|s| *s != Status::Running)
}

/// Readable by us alone: this can hold secrets.
fn temporary(prefix: &str, suffix: &str, content: &[u8]) -> std::io::Result<TempPath> {
    let mut file = tempfile::Builder::new().prefix(prefix).suffix(suffix).tempfile()?;
    file.write_all(content)?;
    Ok(file.into_temp_path())
}
