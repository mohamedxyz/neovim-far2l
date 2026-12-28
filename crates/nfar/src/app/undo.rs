//! Taking back moves and renames.

use super::*;

/// How many steps can be taken back.
const STEPS: usize = 50;

pub(super) enum Step {
    Moved(Vec<Moved>),
    Renamed(PathBuf, Vec<Renamed>),
}

/// From where to where, and what arrived there.
pub(super) type Moved = (PathBuf, PathBuf, Option<Id>);

/// Old name, new name, and what has it.
pub(super) type Renamed = (OsString, OsString, Option<Id>);

/// What tells a file or folder from another that later takes its name.
#[cfg(unix)]
pub(super) type Id = (u64, u64);
#[cfg(not(unix))]
pub(super) type Id = (u64, Option<std::time::SystemTime>, std::fs::FileType);

fn identify(path: &Path) -> Option<Id> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    Some((meta.len(), meta.modified().ok(), meta.file_type()))
}

/// Whether `path` still leads to what was noted.
fn still(path: &Path, id: &Option<Id>) -> bool {
    id.is_some() && identify(path) == *id
}

impl Step {
    /// To be called right after the move, while the paths say what arrived.
    pub(super) fn moved(moves: Vec<(PathBuf, PathBuf)>) -> Self {
        let noted = |(from, to): (PathBuf, PathBuf)| {
            let id = identify(&to);
            (from, to, id)
        };
        Step::Moved(moves.into_iter().map(noted).collect())
    }

    /// As `moved`, for renames in `dir`.
    pub(super) fn renamed(dir: PathBuf, renames: Renames) -> Self {
        let noted = |(old, new): (OsString, OsString)| {
            let id = identify(&dir.join(&new));
            (old, new, id)
        };
        let renames = renames.into_iter().map(noted).collect();
        Step::Renamed(dir, renames)
    }
}

impl App {
    pub(super) fn done(&mut self, step: Step) {
        if self.steps.len() == STEPS {
            self.steps.remove(0);
        }
        self.steps.push(step);
        self.stepped += 1;
    }

    pub(super) fn ask_undo(&mut self) {
        // What it restores is not there to be looked at yet.
        if !self.undoing.is_empty() {
            return self.info("Undo", vec!["The last undo is still under way.".into()]);
        }
        let Some(step) = self.steps.last() else {
            let lines = [
                "Nothing to undo. This takes back moves and renames,",
                "made since nfar was started. For deleted files,",
                "look in the system's trash.",
            ];
            return self.info("Undo", lines.map(String::from).to_vec());
        };
        // One below the other, since long paths are shortened to fit.
        let lines = |from: &OsStr, to: &OsStr| {
            vec![display_name(from), "goes back to".into(), display_name(to)]
        };
        let (count, first) = match step {
            Step::Moved(moves) => {
                let first =
                    moves.first().map(|(from, to, _)| lines(to.as_os_str(), from.as_os_str()));
                (moves.len(), first)
            }
            Step::Renamed(_, renames) => {
                (renames.len(), renames.first().map(|(old, new, _)| lines(new, old)))
            }
        };
        let mut lines = first.unwrap_or_default();
        if count > 1 {
            lines.push(format!("and {} more", count - 1));
        }
        let dialog = Dialog::message("Undo", &lines, &["&Undo", "&Cancel"], false);
        self.ask(dialog, Ask::Undo(self.stepped));
    }

    pub(super) fn undo(&mut self) {
        match self.steps.pop() {
            Some(Step::Moved(moves)) => {
                let (moves, others): (Vec<_>, Vec<_>) =
                    moves.into_iter().partition(|(_, to, id)| still(to, id));
                self.left_alone(others.iter().map(|(_, to, _)| to.clone()).collect());
                if moves.is_empty() {
                    return;
                }
                // Last in, first out: a later one may depend on an earlier one.
                let back = moves.iter().rev().map(|(from, to, _)| (to.clone(), from.clone()));
                let back = back.collect();
                self.undoing.push_back(moves);
                self.start_job(JobRequest::MoveBack { moves: back });
            }
            Some(Step::Renamed(dir, renames)) => {
                let (renames, others): (Vec<_>, Vec<_>) =
                    renames.into_iter().partition(|(_, new, id)| still(&dir.join(new), id));
                self.left_alone(others.iter().map(|(_, new, _)| dir.join(new)).collect());
                let back: Renames =
                    renames.iter().map(|(old, new, _)| (new.clone(), old.clone())).collect();
                if !back.is_empty() && !self.apply_renames(&dir, &back) {
                    self.steps.push(Step::Renamed(dir, renames));
                }
            }
            None => {}
        }
    }

    /// The job that takes a step back has ended, having `moved` these.
    pub(super) fn undone(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let Some(step) = self.undoing.pop_front() else { return };
        self.note_again(moved);
        // What did not get back can be tried again.
        let left: Vec<Moved> = step
            .into_iter()
            .filter(|(_, to, _)| !moved.iter().any(|(source, _)| source == to))
            .collect();
        if !left.is_empty() {
            self.steps.push(Step::Moved(left));
        }
    }

    /// Going back to another disk makes a new file of it, which earlier steps
    /// must know as the same one.
    fn note_again(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let restored = |path: &Path| moved.iter().any(|(_, to)| path.starts_with(to));
        for step in &mut self.steps {
            match step {
                Step::Moved(moves) => {
                    for (_, to, id) in moves.iter_mut().filter(|m| restored(&m.1)) {
                        *id = identify(to);
                    }
                }
                Step::Renamed(dir, renames) => {
                    for (_, new, id) in renames {
                        let path = dir.join(new);
                        if restored(&path) {
                            *id = identify(&path);
                        }
                    }
                }
            }
        }
    }

    fn left_alone(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let mut lines = vec!["Left as it is, because it is not what was moved:".to_string()];
        lines.extend(paths.iter().take(RENAMES_SHOWN).map(|p| display_name(p.as_os_str())));
        if paths.len() > RENAMES_SHOWN {
            lines.push(format!("and {} more", paths.len() - RENAMES_SHOWN));
        }
        self.error("Undo", lines.join("\n"));
    }
}
