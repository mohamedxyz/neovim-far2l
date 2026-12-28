//! Taking back moves and renames.

use super::*;

/// How many steps can be taken back.
const STEPS: usize = 50;

pub(super) enum Step {
    /// From where to where.
    Moved(Vec<(PathBuf, PathBuf)>),
    Renamed(PathBuf, Renames),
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
        let Some(step) = self.steps.last() else {
            let lines = [
                "Nothing to undo. This takes back moves and renames,",
                "made since nfar was started. For deleted files,",
                "look in the system's trash.",
            ];
            return self.info("Undo", lines.map(String::from).to_vec());
        };
        let line =
            |from: &OsStr, to: &OsStr| format!("{}  →  {}", display_name(from), display_name(to));
        let (count, first) = match step {
            Step::Moved(moves) => {
                let first = moves.first().map(|(from, to)| line(to.as_os_str(), from.as_os_str()));
                (moves.len(), first)
            }
            Step::Renamed(_, renames) => {
                (renames.len(), renames.first().map(|(old, new)| line(new, old)))
            }
        };
        let mut lines: Vec<String> = first.into_iter().collect();
        if count > 1 {
            lines.push(format!("and {} more", count - 1));
        }
        let dialog = Dialog::message("Undo", &lines, &["&Undo", "&Cancel"], false);
        self.ask(dialog, Ask::Undo(self.stepped));
    }

    pub(super) fn undo(&mut self) {
        match self.steps.pop() {
            Some(Step::Moved(moves)) => {
                // Last in, first out: a later one may depend on an earlier one.
                let moves = moves.into_iter().rev().map(|(from, to)| (to, from)).collect();
                self.start_job(JobRequest::MoveBack { moves });
            }
            Some(Step::Renamed(dir, renames)) => {
                let back = renames.into_iter().map(|(old, new)| (new, old)).collect();
                self.apply_renames(&dir, &back);
            }
            None => {}
        }
    }
}
