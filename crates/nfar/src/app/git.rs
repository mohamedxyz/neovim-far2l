//! What Git says about the panels' files.

use super::*;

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
}
