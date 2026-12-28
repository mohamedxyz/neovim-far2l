//! Panels inside archives and on other machines. Everything there can take as
//! long as a network does, so it happens on threads that report back.

use super::*;
use nfar_vfs::{Place, Vfs};
use tempfile::TempPath;

/// How the work on such a folder ended.
pub(super) enum Report {
    Listed { side: Side, dir: PathBuf, entries: Result<Vec<nfar_core::FileEntry>> },
    Connected { side: Side, home: Result<PathBuf> },
    Fetched { path: PathBuf, want: Want, copy: Result<TempPath> },
    Stored { path: PathBuf, copy: TempPath, result: Result<()> },
    MadeFolder { side: Side, result: Result<()> },
}

/// What a file is brought here for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Want {
    View,
    Edit,
    OpenWithSystem,
}

const READ_ONLY: &str = "Archives can only be read. Copy the files out with F5.";

impl App {
    /// Whether the panel shows something that is not a folder of this computer.
    pub(super) fn is_elsewhere(&self, side: Side) -> bool {
        nfar_vfs::is_virtual(&self.panels[side.index()].dir)
    }

    /// Somewhere to start programs in: the panel's folder, if it is a real one.
    pub(super) fn local_dir(&self) -> PathBuf {
        match Place::of(&self.panel().dir) {
            Place::Local => self.panel().dir.clone(),
            Place::Archive { file, .. } => file.parent().map(Path::to_owned).unwrap_or_default(),
            Place::Machine { .. } => home().unwrap_or_else(|| self.config.cwd.clone()),
        }
    }

    /// Say no to what works on real folders only. True if it did.
    pub(super) fn only_here(&mut self, what: &str) -> bool {
        let elsewhere = self.is_elsewhere(self.active);
        if elsewhere {
            self.error(what, "This only works in folders on this computer.");
        }
        elsewhere
    }

    fn away(&mut self, work: impl FnOnce(&Vfs) -> Report + Send + 'static) {
        let (vfs, events) = (self.vfs.clone(), self.events.clone());
        let started = std::thread::Builder::new().name("elsewhere".into()).spawn(move || {
            let _ = events.send(AppEvent::Elsewhere(work(&vfs)));
        });
        if let Err(e) = started {
            self.error("Error", e);
        }
    }

    /// Read a folder; the panel goes there once that has worked.
    pub(super) fn list(&mut self, side: Side, dir: PathBuf) {
        self.awaited[side.index()] = Some(dir.clone());
        let hidden = self.panels[side.index()].show_hidden;
        self.away(move |vfs| {
            let entries = vfs.read_dir(&dir, hidden);
            Report::Listed { side, dir, entries }
        });
    }

    pub(super) fn ask_connect(&mut self, side: Side) {
        let prompt = "Machine, as for ssh (user@host, or a name from ~/.ssh/config):";
        let dialog = Dialog::input("Connect by SSH", prompt, "", &["OK", "Cancel"]);
        self.ask(dialog, Ask::Connect(side));
    }

    pub(super) fn connect(&mut self, side: Side, target: String) {
        self.awaited[side.index()] = Some(PathBuf::new());
        self.away(move |vfs| Report::Connected { side, home: vfs.home(target.trim()) });
    }

    /// Bring a file here, and then do what was wanted with it.
    pub(super) fn fetch(&mut self, path: PathBuf, want: Want) {
        self.fetching += 1;
        self.away(move |vfs| {
            let copy = vfs.fetch(&path);
            Report::Fetched { path, want, copy }
        });
    }

    /// An edited copy goes back to where it came from.
    pub(super) fn store(&mut self, copy: TempPath, path: PathBuf) {
        self.storing.push(path.clone());
        self.away(move |vfs| {
            let result = vfs.store(&copy, &path);
            Report::Stored { path, copy, result }
        });
    }

    pub(super) fn make_folder_elsewhere(&mut self, path: PathBuf) {
        let side = self.active;
        self.away(move |vfs| Report::MadeFolder { side, result: vfs.make_folder(&path) });
    }

    pub(super) fn report(&mut self, report: Report) {
        match report {
            Report::Listed { side, dir, entries } => {
                // The user may have gone somewhere else in the meantime.
                if self.awaited[side.index()].as_ref() != Some(&dir) {
                    return;
                }
                self.awaited[side.index()] = None;
                match entries {
                    Ok(entries) if self.panels[side.index()].dir == dir => {
                        self.refill(side, entries);
                    }
                    Ok(entries) => self.arrive(side, dir, entries),
                    Err(e) => self.error("Cannot open the folder", format!("{e:#}")),
                }
            }
            Report::Connected { side, home } => {
                if self.awaited[side.index()].take().is_some_and(|d| d.as_os_str().is_empty()) {
                    match home {
                        Ok(home) => self.list(side, home),
                        Err(e) => self.error("Cannot connect", format!("{e:#}")),
                    }
                }
            }
            Report::Fetched { path, want, copy } => {
                self.fetching -= 1;
                match copy {
                    Ok(copy) => self.fetched(path, want, copy),
                    Err(e) => self.error("Cannot read the file", format!("{e:#}")),
                }
            }
            Report::Stored { path, copy, result } => {
                if let Some(at) = self.storing.iter().position(|p| *p == path) {
                    self.storing.remove(at);
                }
                match result {
                    Ok(()) => self.reread(self.active),
                    // The work of the user must not vanish with the copy.
                    Err(e) => {
                        let kept = match copy.keep() {
                            Ok(kept) => kept.display().to_string(),
                            Err(e) => e.to_string(),
                        };
                        let name = display_name(path.as_os_str());
                        let lines = format!("{name}\n{e:#}\nWhat you wrote is still in\n{kept}");
                        self.error("Cannot save the file", lines);
                    }
                }
            }
            Report::MadeFolder { side, result } => match result {
                Ok(()) => self.reread(side),
                Err(e) => self.error("Cannot make the folder", format!("{e:#}")),
            },
        }
    }

    fn fetched(&mut self, path: PathBuf, want: Want, copy: TempPath) {
        if want == Want::OpenWithSystem {
            self.open_with_system(copy.to_path_buf());
            // The program may read it at any time until we are gone.
            self.lent.push(copy);
            return;
        }
        // Something else has come up, or the user has gone elsewhere, while it was
        // on its way. An editor now would take keys meant for something else.
        if self.editor.is_some()
            || self.overlay.is_some()
            || self.visible == [false; 2]
            || self.job.as_ref().is_some_and(|job| !job.background)
            || path.parent() != Some(&self.panel().dir)
        {
            return;
        }
        let read_only = matches!(Place::of(&path), Place::Archive { .. });
        if want == Want::View || read_only {
            self.view_copy(copy);
        } else {
            self.edit_copy(copy, path);
        }
    }

    /// Delete for good, as there is no trash there.
    pub(super) fn cannot_change(&mut self) -> bool {
        let archive = matches!(Place::of(&self.panel().dir), Place::Archive { .. });
        if archive {
            self.error("Archive", READ_ONLY);
        }
        archive
    }
}

/// Where one gets to with `..`, or `None` at the top of another machine.
pub(super) fn parent(dir: &Path) -> Option<PathBuf> {
    match Place::of(dir) {
        Place::Machine { path, .. } if path == b"/" => None,
        _ => dir.parent().map(Path::to_owned),
    }
}
