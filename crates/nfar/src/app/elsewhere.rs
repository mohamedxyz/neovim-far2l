//! Panels inside archives and on other machines. Everything there can take as
//! long as a network does, so it happens on threads that report back.

use super::*;
use nfar_vfs::{NewOwner, Place, Stamp, Vfs};
use tempfile::TempPath;

/// How the work on such a folder ended.
pub(super) enum Report {
    Listed {
        side: Side,
        dir: PathBuf,
        entries: Result<Vec<nfar_core::FileEntry>>,
    },
    Connected {
        side: Side,
        home: Result<PathBuf>,
    },
    Fetched {
        path: PathBuf,
        want: Want,
        copy: Result<(TempPath, Option<Stamp>)>,
    },
    Stored {
        path: PathBuf,
        copy: PathBuf,
        result: Result<bool>,
        seen: Option<Stamp>,
    },
    MadeFolder {
        side: Side,
        result: Result<()>,
    },
    /// What Git has of a file, to compare it with. Slow disks make Git slow too.
    Committed {
        path: PathBuf,
        older: Result<Vec<u8>>,
    },
    Review(review::Done),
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

    pub(super) fn away(&mut self, work: impl FnOnce(&Vfs) -> Report + Send + 'static) {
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

    /// An edited copy goes back to where it came from, unless the file there is
    /// no longer as it was `seen`. The copy stays until it is known to have arrived.
    pub(super) fn store(
        &mut self,
        copy: PathBuf,
        path: PathBuf,
        seen: Option<Stamp>,
        new_owner: bool,
    ) {
        self.storing.push((path.clone(), copy.clone()));
        self.away(move |vfs| {
            let result = vfs.store(&copy, &path, seen, new_owner);
            Report::Stored { path, copy, seen, result }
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
                    Ok((copy, seen)) => self.fetched(path, want, copy, seen),
                    Err(e) => self.error("Cannot read the file", format!("{e:#}")),
                }
            }
            Report::Stored { path, copy, seen, result } => {
                if let Some(at) = self.storing.iter().position(|s| s.1 == copy) {
                    self.storing.remove(at);
                }
                match result {
                    Ok(true) => {
                        let _ = std::fs::remove_file(copy);
                        self.reread(self.active);
                    }
                    Ok(false) => self.ask_overwrite(copy, path),
                    Err(e) if e.is::<NewOwner>() => {
                        if let Some(old) = e.downcast_ref() {
                            self.ask_new_owner(copy, path, seen, old);
                        }
                    }
                    // The work of the user must not vanish with the copy.
                    Err(e) => {
                        let (name, copy) = (display_name(path.as_os_str()), copy.display());
                        let lines = format!("{name}\n{e:#}\nWhat you wrote is still in\n{copy}");
                        let ask = Ask::Unsent(lines.clone());
                        self.error_with("Cannot save the file", lines, ask);
                    }
                }
            }
            Report::MadeFolder { side, result } => match result {
                Ok(()) => self.reread(side),
                Err(e) => self.error("Cannot make the folder", format!("{e:#}")),
            },
            Report::Committed { path, older } => {
                self.fetching -= 1;
                self.compared(path, older);
            }
            Report::Review(done) => {
                self.fetching -= 1;
                self.review_done(done);
            }
        }
    }

    fn ask_overwrite(&mut self, copy: PathBuf, path: PathBuf) {
        let lines = [
            display_name(path.as_os_str()),
            "It was changed on the other machine while you edited it,".into(),
            "or is no longer there.".into(),
        ];
        let buttons = ["&Keep my copy", "&Overwrite"];
        let dialog = Dialog::message("Not saved", &lines, &buttons, true);
        let why = "changed there";
        self.ask_when_free(dialog, Ask::Changed { path, copy, seen: None, new_owner: false, why });
    }

    fn ask_new_owner(&mut self, copy: PathBuf, path: PathBuf, seen: Option<Stamp>, old: &NewOwner) {
        let lines = [
            display_name(path.as_os_str()),
            format!("It belongs to user {} and group {}.", old.owner, old.group),
            "The machine does not let you keep that when saving.".into(),
        ];
        let buttons = ["&Keep my copy", "&Save as mine"];
        let dialog = Dialog::message("Not saved", &lines, &buttons, true);
        let why = "belongs to someone else";
        self.ask_when_free(dialog, Ask::Changed { path, copy, seen, new_owner: true, why });
    }

    fn fetched(&mut self, path: PathBuf, want: Want, copy: TempPath, seen: Option<Stamp>) {
        if want == Want::OpenWithSystem {
            self.open_with_system(copy.to_path_buf());
            // The program may read it at any time until we are gone.
            self.lent.push(copy);
            return;
        }
        if self.moved_on(path.parent()) {
            return;
        }
        let read_only = matches!(Place::of(&path), Place::Archive { .. });
        if want == Want::View || read_only {
            self.view_copy(copy);
        } else {
            self.edit_copy(copy, path, seen);
        }
    }

    /// Whether something else has come up, or the user has left `dir`, while a
    /// file from there was on its way. An editor now would take keys meant for
    /// something else.
    pub(super) fn moved_on(&self, dir: Option<&Path>) -> bool {
        self.editor.is_some()
            || self.overlay.is_some()
            || self.visible == [false; 2]
            || self.job.as_ref().is_some_and(|job| !job.background)
            || dir != Some(&self.panel().dir)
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
