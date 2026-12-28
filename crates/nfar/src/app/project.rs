//! The F2 menu: the user's own commands, and those a project brings along.

use super::*;

impl App {
    pub(super) fn user_menu(&mut self) {
        // The path of a folder elsewhere would be read as one from our own folder.
        let found = match self.is_elsewhere(self.active) {
            true => Ok(None),
            false => ProjectMenu::find(&self.panel().dir),
        };
        let project = match found {
            Ok(project) => project,
            Err(e) => return self.error("Bad project menu", format!("{e:#}")),
        };
        match project {
            // Whoever wrote the project must not get to run things unasked.
            Some(project) if !self.state.trusts(&project.file, &project.content) => {
                self.ask_trust(project)
            }
            project => self.show_menu(project.map(|p| (p.root, p.items))),
        }
    }

    fn ask_trust(&mut self, project: ProjectMenu) {
        let lines = [
            display_name(project.file.as_os_str()),
            format!("This project brings {} commands of its own.", project.items.len()),
            "They can do anything you can. Look at the file first".into(),
            "if you don't know who wrote it.".into(),
        ];
        let buttons = ["&Look at it", "&Allow", "&No"];
        self.ask(Dialog::message("Project menu", &lines, &buttons, true), Ask::Trust(project));
    }

    pub(super) fn trust_answered(&mut self, project: ProjectMenu, answer: Option<usize>) {
        match answer {
            Some(0) => self.open_editor(project.file, true, StartAt::Top),
            Some(1) => {
                self.state.trust(&project.file, &project.content);
                // The answer counts now even if it cannot be kept.
                let _ = self.state.save();
                self.show_menu(Some((project.root, project.items)));
            }
            Some(_) => self.show_menu(None),
            None => {}
        }
    }

    fn show_menu(&mut self, project: Option<(PathBuf, Vec<MenuItem>)>) {
        let own = self.config.menu.iter().map(|item| (item.clone(), None));
        let items: Vec<(MenuItem, Option<PathBuf>)> = match project {
            Some((root, items)) => {
                items.into_iter().map(|item| (item, Some(root.clone()))).chain(own).collect()
            }
            None => own.collect(),
        };
        if items.is_empty() {
            let lines = USER_MENU_HELP.lines().map(Into::into).collect();
            return self.info("User menu", lines);
        }
        let titles: Vec<String> =
            items.iter().map(|(item, _)| display_name(OsStr::new(&item.title))).collect();
        self.overlay = Some(Overlay::UserMenu(ListMenu::new("User menu", &titles), items));
    }

    /// `root` is the project's folder, for its own commands.
    pub(super) fn run_menu_item(&mut self, item: &MenuItem, root: Option<&Path>) {
        let panel = self.panel();
        let targets = panel.targets();
        let files: Vec<PathBuf> =
            targets.iter().filter_map(|p| p.file_name()).map(argument).collect();
        let name = panel.current().map(|e| argument(&e.name)).unwrap_or_default();
        let other = &self.panels[self.active.other().index()].dir;
        let files: Option<Vec<String>> = files.iter().map(|f| self.quoted(f)).collect();
        let values = (|| {
            Some([
                ("{name}", self.quoted(&name)?),
                ("{files}", files?.join(" ")),
                ("{dir}", self.quoted(&panel.dir)?),
                ("{other}", self.quoted(other)?),
                ("{root}", self.quoted(root.unwrap_or(&panel.dir))?),
            ])
        })();
        match values {
            Some(values) => self.run_line(&fill(&item.command, &values)),
            None => self.error("Cannot run", "A file name is not valid UTF-8."),
        }
    }
}

/// A file name as a command takes it: one that starts with `-` must not be read
/// as an option.
fn argument(name: &OsStr) -> PathBuf {
    if name.as_encoded_bytes().starts_with(b"-") { Path::new(".").join(name) } else { name.into() }
}

/// Replace placeholders in one pass, so a file named `{dir}` stays itself.
pub(super) fn fill(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        match values.iter().find(|(key, _)| rest.starts_with(key)) {
            Some((key, value)) => {
                out.push_str(value);
                rest = &rest[key.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

const USER_MENU_HELP: &str = "\
The menu is empty. Add commands to config.toml:

[[menu]]
title = \"Pack selected files\"
command = \"tar czf files.tar.gz -- {files}\"";
