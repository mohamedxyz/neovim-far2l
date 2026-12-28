//! What Git says about the panels' files, and the list of what has changed.

use super::*;
use nfar_core::{Mark, PickItem};
use nfar_git::Change;
use nfar_ui::Picker;

const CHANGE_KEYS: &str = "Enter compares, F4 edits, Tab goes there";

impl App {
    /// Ask again about the folders on screen.
    pub(super) fn look_at_git(&mut self) {
        let dirs = self.panels.iter().map(|p| p.dir.as_path());
        let dirs: Vec<&Path> = dirs.filter(|d| !nfar_vfs::is_virtual(d)).collect();
        self.git.look(&dirs);
        self.show_marks();
    }

    /// Put what is known by now on the panels.
    pub(super) fn show_marks(&mut self) {
        for panel in &mut self.panels {
            let tree = self.git.tree(&panel.dir);
            let Some(tree) = tree else {
                panel.marks.clear();
                panel.note.clear();
                continue;
            };
            panel.marks = panel
                .entries
                .iter()
                .filter(|e| !e.is_parent())
                .filter_map(|e| Some((e.name.clone(), tree.mark(&panel.dir.join(&e.name))?)))
                .collect();
            panel.note = tree.summary();
        }
    }

    pub(super) fn show_changes(&mut self) {
        let Some(tree) = self.git.tree(&self.panel().dir) else {
            return self.info("Changes", vec!["This folder is not in a Git repository.".into()]);
        };
        if tree.changes.is_empty() {
            return self.info("Changes", vec!["Nothing has changed since the last commit.".into()]);
        }
        let title = format!("Changes: {}", tree.summary());
        let mut picker = Picker::new(&title, "Type part of a name");
        let changes = tree.changes.clone();
        picker.set_items(changes.iter().map(|c| item(&tree.root, c)).collect(), true);
        picker.set_status(CHANGE_KEYS);
        let pick =
            find::Pick::Changes { root: tree.root.clone(), shown: changes.clone(), all: changes };
        self.overlay = Some(Overlay::Picker(Box::new(picker), pick));
    }
}

pub(super) fn filter(root: &Path, all: &[Change], query: &str) -> (Vec<Change>, Vec<PickItem>) {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    all.iter()
        .map(|change| (change.clone(), item(root, change)))
        .filter(|(_, item)| {
            let text = item.text.to_lowercase();
            words.iter().all(|word| text.contains(word))
        })
        .unzip()
}

fn item(root: &Path, change: &Change) -> PickItem {
    let shown = |path: &Path| display_name(path.strip_prefix(root).unwrap_or(path).as_os_str());
    let state = match change.mark {
        Mark::Conflict => "conflict",
        Mark::Modified if change.deleted => "deleted",
        Mark::Modified => "modified",
        Mark::Staged if change.deleted => "deleted, staged",
        Mark::Staged => "staged",
        Mark::Untracked => "new",
    };
    let detail = match &change.was {
        Some(was) => format!("was {}, {state}", shown(was)),
        None => state.to_string(),
    };
    PickItem { text: shown(&change.path), detail, matched: Vec::new() }
}
