//! Going through what somebody else has changed: reading it, putting parts of it
//! back, and writing down what to tell them.

use super::*;
use nfar_git::{
    Against, Commit, File, Kind, Line, LineKind, Patch, Rejected, Review, Reviewer, Worktree,
};
use nfar_state::{Note, Reviews};
use nfar_ui::{LineLook, ReviewLine, ReviewRow, ReviewScreen, ReviewSpot};
use std::collections::HashMap;
use std::sync::Arc;

/// How many rejections can be taken back.
const REJECTED: usize = 50;
const TAB: usize = 4;
const NOTES_FILE: &str = "review-notes.md";

pub(super) struct Reviewing {
    reviewer: Reviewer,
    pub screen: ReviewScreen,
    /// What is on the screen.
    review: Option<Arc<Review>>,
    patch: Option<Arc<Patch>>,
    /// What each line of the screen is.
    places: Vec<Place>,
    memory: Reviews,
    /// What the user chose to compare with has not worked out.
    failed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A line of the patch.
    Line(usize),
    Note(usize),
    Nothing,
}

/// Questions about a review.
pub(super) enum Question {
    Reject {
        review: Arc<Review>,
        file: File,
        hunk: Option<Vec<Line>>,
    },
    /// The note as it was, if there was one, and about what it is.
    Note {
        was: Option<Note>,
        note: Note,
    },
    HandOver,
    SaveNotes(PathBuf),
    /// Whether to keep them, now that they are handed over.
    KeepNotes,
}

/// Something to look at instead.
pub(super) enum Choice {
    Since(Against),
    Tree(PathBuf),
}

/// What the background work has come to.
pub(super) enum Done {
    Rejected(Result<Rejected>),
    TakenBack(Rejected, Result<()>),
    /// How many were asked for, and how many were left alone.
    Staged(usize, Result<usize>),
    Commits(Result<Vec<Commit>>),
    Trees(Result<Vec<Worktree>>),
}

impl Reviewing {
    fn current(&self) -> Option<&File> {
        self.review.as_ref()?.files.get(self.screen.row)
    }

    fn place(&self) -> Place {
        self.places.get(self.screen.line).copied().unwrap_or(Place::Nothing)
    }

    fn save(&mut self) -> Result<()> {
        self.memory.save()
    }

    /// The list and its borders.
    fn relist(&mut self) {
        let Some(review) = &self.review else {
            self.screen.title = "Review".into();
            return;
        };
        let memory = &self.memory;
        let row = |file: &File| ReviewRow {
            mark: match file.kind {
                Kind::Changed => "M",
                Kind::New => "A",
                Kind::Deleted => "D",
                Kind::Renamed => "R",
                Kind::Conflict => "!",
                Kind::Repository => "@",
            },
            name: display_name(file.path.as_os_str()),
            counts: match file.lines {
                None | Some((0, 0)) => String::new(),
                Some((added, 0)) => format!("+{added}"),
                Some((0, removed)) => format!("-{removed}"),
                Some((added, removed)) => format!("+{added} -{removed}"),
            },
            reviewed: memory.is_seen(&file.path, file.print),
            noted: memory.notes.iter().any(|n| n.file == file.path),
            warning: file.kind == Kind::Conflict,
        };
        self.screen.rows = review.files.iter().map(row).collect();
        let done = self.screen.rows.iter().filter(|r| r.reviewed).count();
        let mut totals = format!("{done} of {} reviewed", self.screen.rows.len());
        if !memory.notes.is_empty() {
            totals += &format!(", {}", notes(memory.notes.len()));
        }
        self.screen.totals = totals;
        let since = review.since.trim_start_matches("the ");
        let title = format!("{} since {since}", review.branch);
        self.screen.title = display_name(OsStr::new(&title));
    }

    /// The lines of the file under the cursor, with the notes among them.
    fn reline(&mut self) {
        let say = |lines: &[&str]| {
            let line = |text: &&str| ReviewLine { text: (*text).into(), ..ReviewLine::default() };
            lines.iter().map(line).collect::<Vec<_>>()
        };
        self.places.clear();
        self.screen.lines.clear();
        let Some(review) = &self.review else {
            self.screen.name.clear();
            self.screen.lines = say(&["Reading…"]);
            return;
        };
        let Some(file) = review.files.get(self.screen.row) else {
            self.screen.name.clear();
            self.screen.reading = false;
            let nothing = format!("Nothing has changed since {}.", review.since);
            let hints =
                [&nothing, "", "F6 compares with something else.", "F7 shows the other worktrees."];
            self.screen.lines = say(&hints);
            return;
        };
        self.screen.name = display_name(file.path.as_os_str());
        if let Some(was) = &file.was {
            self.screen.name += &format!(" (was {})", display_name(was.as_os_str()));
        }
        let Some(patch) = self.patch.as_ref().filter(|p| p.path == file.path) else { return };

        let mut lines: Vec<(Place, ReviewLine)> = Vec::new();
        // Which line of the patch each note goes under; the others come first.
        let mut under: HashMap<usize, Vec<usize>> = HashMap::new();
        let shown = |lines: &mut Vec<_>, at: usize, text: String| {
            lines.push((Place::Note(at), ReviewLine { look: LineLook::Note, number: None, text }));
        };
        let clean: Vec<String> = patch.lines.iter().map(|l| clean(&l.text)).collect();
        for (at, note) in self.memory.notes.iter_mut().enumerate() {
            if note.file != file.path {
                continue;
            }
            match find_line(patch, &clean, note) {
                Some(line) => {
                    let number =
                        if note.removed { patch.lines[line].old } else { patch.lines[line].new };
                    note.line = number.or(note.line);
                    under.entry(line).or_default().push(at);
                }
                None if note.line.is_some() => {
                    let text = format!("{} (was on: {})", note.text, note.quote.trim());
                    shown(&mut lines, at, text);
                }
                None => shown(&mut lines, at, note.text.clone()),
            }
        }
        // Line ends are only worth a look where they differ.
        let returns = |l: &&Line| l.kind != LineKind::Hunk && l.text.ends_with(b"\r\n");
        let returning = patch.lines.iter().filter(returns).count();
        let mixed = returning > 0
            && returning < patch.lines.iter().filter(|l| l.kind != LineKind::Hunk).count();
        for (at, (line, text)) in patch.lines.iter().zip(clean).enumerate() {
            let (look, number) = match line.kind {
                LineKind::Hunk => (LineLook::Hunk, None),
                LineKind::Same => (LineLook::Same, line.new),
                LineKind::Added => (LineLook::Added, line.new),
                LineKind::Removed => (LineLook::Removed, line.old),
            };
            let text = if mixed && returns(&line) { text + "^M" } else { text };
            lines.push((Place::Line(at), ReviewLine { look, number, text }));
            for &note in under.get(&at).into_iter().flatten() {
                shown(&mut lines, note, self.memory.notes[note].text.clone());
            }
        }
        let mut last = say(&[]);
        if !patch.remark.is_empty() {
            last = say(&[&display_name(OsStr::new(&patch.remark))]);
        }
        if patch.cut {
            last = say(&["", "There is more, but too much for here. F4 opens the file."]);
        }
        lines.extend(last.into_iter().map(|line| (Place::Nothing, line)));
        (self.places, self.screen.lines) = lines.into_iter().unzip();
    }

    /// Another file is under the cursor.
    fn select(&mut self) {
        let path = self.current().map(|f| f.path.clone());
        self.reviewer.show(path.as_deref());
        self.patch = self.reviewer.patch();
        self.screen.rewind();
        self.reline();
    }

    /// To the next file that has not been reviewed, if there is one.
    fn next_file(&mut self) {
        let rows = &self.screen.rows;
        let at = self.screen.row;
        let next = (at + 1..rows.len()).chain(0..at).find(|&i| !rows[i].reviewed);
        if let Some(next) = next {
            self.screen.row = next;
            self.select();
        }
    }

    /// The line of the file, as it is now, that is under the cursor or next to it.
    fn number(&self) -> Option<u32> {
        let (Place::Line(at), Some(patch)) = (self.place(), &self.patch) else { return None };
        let after = patch.lines[at..].iter().find_map(|l| l.new);
        after.or_else(|| patch.lines[..at].iter().rev().find_map(|l| l.new))
    }

    fn start(&self) -> StartAt {
        match self.number().filter(|_| self.screen.reading) {
            Some(line) => StartAt::Position(line.max(1).into(), 1),
            None => StartAt::Top,
        }
    }
}

impl App {
    pub(super) fn open_review(&mut self) {
        if !self.only_here("Cannot review") {
            self.review_at(&self.panel().dir.clone());
        }
    }

    fn review_at(&mut self, dir: &Path) {
        let tx = self.events.clone();
        let wake = move || _ = tx.send(AppEvent::Review);
        let Some(reviewer) = Reviewer::start(dir, wake) else {
            return self.error("Cannot review", "There is no git program on the path.");
        };
        let mut review = Reviewing {
            reviewer,
            screen: ReviewScreen::default(),
            review: None,
            patch: None,
            places: Vec::new(),
            memory: Reviews::default(),
            failed: false,
        };
        review.relist();
        review.reline();
        self.review = Some(review);
    }

    fn close_review(&mut self) {
        self.review = None;
        self.reread(Side::Left);
        self.reread(Side::Right);
    }

    /// The files may have been changed by what the user has just done.
    pub(super) fn refresh_review(&self) {
        if let Some(open) = &self.review {
            open.reviewer.refresh();
        }
    }

    /// Something has changed in the tree.
    pub(super) fn review_news(&mut self) {
        let folder = self.config.state_file.as_ref().map(|f| f.with_file_name("reviews"));
        let Some(open) = &mut self.review else { return };
        match open.reviewer.review() {
            Some(Err(why)) => {
                // Back to what has worked, if that still does.
                match open.review.as_ref().filter(|_| !open.failed) {
                    Some(review) => {
                        open.failed = true;
                        open.reviewer.compare_with(review.against.clone());
                    }
                    None => self.close_review(),
                }
                return self.error("Review", why);
            }
            Some(Ok(review)) if open.review.as_ref() != Some(&review) => {
                let was = open.current().map(|f| f.path.clone());
                if open.review.is_none() {
                    open.memory = Reviews::load(folder.as_deref(), &review.root);
                }
                let at = was.as_ref().and_then(|w| review.files.iter().position(|f| f.path == *w));
                let last = review.files.len().saturating_sub(1);
                open.screen.row = at.unwrap_or(open.screen.row.min(last));
                open.review = Some(review);
                open.relist();
                if at.is_none() {
                    open.select();
                }
            }
            _ => {}
        }
        if matches!(open.reviewer.review(), Some(Ok(_))) {
            open.failed = false;
        }
        let patch = open.reviewer.patch();
        if open.patch != patch {
            // The old lines stay until there are new ones.
            open.patch = patch.or(open.patch.take());
        }
        open.reline();
    }

    pub(super) fn review_key(&mut self, key: KeyEvent) {
        let command = self.config.keys.command(key).map(|(command, _)| command);
        match command {
            Some(Command::TogglePanels) => return self.hide_panels(),
            Some(Command::SwitchEditor) => return self.switch_editor(),
            _ => {}
        }
        let area = self.area();
        let Some(open) = &mut self.review else { return };
        let page = open.screen.page(area) as isize;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let alt = key.modifiers == KeyModifiers::ALT;
        let reading = open.screen.reading;
        let row = open.screen.row;
        match key.code {
            KeyCode::Down if alt => _ = open.screen.reading && open.screen.step_hunk(true),
            KeyCode::Up if alt => _ = open.screen.reading && open.screen.step_hunk(false),
            KeyCode::Up => open.screen.step(-1),
            KeyCode::Down => open.screen.step(1),
            KeyCode::PageUp => open.screen.step(-page),
            KeyCode::PageDown => open.screen.step(page),
            KeyCode::Home => open.screen.step(isize::MIN),
            KeyCode::End => open.screen.step(isize::MAX),
            KeyCode::Left => open.screen.shift(-8),
            KeyCode::Right => open.screen.shift(8),
            KeyCode::Tab | KeyCode::BackTab => open.screen.reading = !reading,
            KeyCode::Esc if reading => open.screen.reading = false,
            KeyCode::Esc | KeyCode::F(10) => return self.close_review(),
            KeyCode::Enter if reading => return self.compare_reviewed(),
            KeyCode::Enter => match open.current() {
                Some(file) if file.kind == Kind::Repository => {
                    let path = open.review.as_ref().map(|r| r.root.join(&file.path));
                    return self.review_tree(&path.unwrap_or_default());
                }
                file => open.screen.reading = file.is_some(),
            },
            KeyCode::F(1) => {
                return self.info("Review", HELP.lines().map(Into::into).collect());
            }
            KeyCode::F(2) => return self.stage_reviewed(),
            KeyCode::F(3) => return self.open_reviewed(true),
            KeyCode::F(4) => return self.open_reviewed(false),
            KeyCode::F(5) => return self.hand_over(),
            KeyCode::F(6) => return self.ask_since(),
            KeyCode::F(7) => return self.ask_tree(),
            KeyCode::F(8) | KeyCode::Delete => return self.ask_reject(),
            KeyCode::Char(c) => match (c.to_ascii_lowercase(), ctrl) {
                ('j', _) => open.screen.step(1),
                ('k', _) => open.screen.step(-1),
                ('h', _) => open.screen.shift(-8),
                ('l', _) => open.screen.shift(8),
                ('r', true) => open.reviewer.refresh(),
                ('z', true) | ('u', false) => return self.take_back_rejected(),
                (' ', false) => return self.toggle_reviewed(),
                ('n', false) => return self.ask_note(),
                (']', false) => _ = reading && open.screen.step_hunk(true),
                ('[', false) => _ = reading && open.screen.step_hunk(false),
                ('p', false) => return self.leave_for_panel(),
                ('q', false) => return self.close_review(),
                _ => {}
            },
            _ => {}
        }
        if open.screen.row != row {
            open.select();
        }
    }

    pub(super) fn review_mouse(&mut self, mouse: MouseEvent) {
        let area = self.area();
        let Some(open) = &mut self.review else { return };
        let Some(spot) = open.screen.hit(area, mouse.column, mouse.row) else { return };
        let in_list = matches!(spot, ReviewSpot::File(_) | ReviewSpot::Empty { list: true });
        let (row, reading) = (open.screen.row, open.screen.reading);
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let delta = if mouse.kind == MouseEventKind::ScrollUp { -3 } else { 3 };
                // What is under the pointer moves, wherever the keys go.
                open.screen.reading = !in_list;
                open.screen.step(delta);
                open.screen.reading = reading;
            }
            MouseEventKind::Down(MouseButton::Left) => match spot {
                ReviewSpot::File(at) => (open.screen.reading, open.screen.row) = (false, at),
                ReviewSpot::Line(at) if open.current().is_some() => {
                    (open.screen.reading, open.screen.line) = (true, at);
                }
                _ => {}
            },
            _ => {}
        }
        if open.screen.row != row {
            open.select();
        }
    }

    // ---- reading ----

    /// Mark the file as reviewed, or no longer so.
    fn toggle_reviewed(&mut self) {
        let Some(open) = &mut self.review else { return };
        let Some(file) = open.current().cloned() else { return };
        let was = open.memory.is_seen(&file.path, file.print);
        // What the user has read may already be out of date.
        let read = open.patch.as_ref().filter(|p| p.path == file.path);
        let print = read.map_or(file.print, |p| p.print);
        open.memory.set_seen(&file.path, print, !was);
        open.relist();
        if !was {
            open.next_file();
        }
        self.save_review();
    }

    fn save_review(&mut self) {
        if let Some(Err(e)) = self.review.as_mut().map(Reviewing::save) {
            self.error("Cannot save the review", format!("{e:#}"));
        }
    }

    fn open_reviewed(&mut self, view: bool) {
        let Some(open) = &self.review else { return };
        let (Some(review), Some(file)) = (&open.review, open.current()) else { return };
        match file.kind {
            // There is only the old version left to see.
            Kind::Deleted => self.compare_reviewed(),
            Kind::Repository => {}
            _ => self.open_editor(review.root.join(&file.path), view, open.start()),
        }
    }

    fn compare_reviewed(&mut self) {
        let Some(open) = &self.review else { return };
        let (Some(review), Some(file)) = (open.review.clone(), open.current()) else { return };
        if matches!(file.kind, Kind::New | Kind::Repository) {
            return self.open_reviewed(false);
        }
        let (path, start, file) = (review.root.join(&file.path), open.start(), file.clone());
        self.compare_with(path, start, move |_| review.older(&file));
    }

    /// Close this with the file under the cursor of the panel.
    fn leave_for_panel(&mut self) {
        let Some(open) = &self.review else { return };
        let (Some(review), Some(file)) = (&open.review, open.current()) else { return };
        let path = review.root.join(&file.path);
        // The folder of a deleted file may be gone as well.
        let there = path.ancestors().find(|p| std::fs::symlink_metadata(p).is_ok());
        let there = there.map(Path::to_owned);
        self.close_review();
        if let Some(path) = there {
            self.reveal(&path);
        }
    }

    // ---- background work ----

    /// Run git in the background. Not while something is under way already: what is
    /// on the screen may be about to change.
    fn review_work(&mut self, work: impl FnOnce(Arc<Review>) -> Done + Send + 'static) {
        let review = self.review.as_ref().and_then(|open| open.review.clone());
        if let Some(review) = review.filter(|_| self.fetching == 0) {
            self.fetching += 1;
            self.away(move |_| elsewhere::Report::Review(work(review)));
        }
    }

    pub(super) fn review_done(&mut self, done: Done) {
        self.refresh_review();
        match done {
            Done::Rejected(Ok(rejected)) => {
                if self.rejected.len() == REJECTED {
                    self.rejected.remove(0);
                }
                self.rejected.push(rejected);
            }
            Done::Rejected(Err(e)) => self.error("Cannot reject this", format!("{e:#}")),
            Done::TakenBack(_, Ok(())) => {}
            Done::TakenBack(rejected, Err(e)) => {
                // The ones before it should get their turn.
                self.rejected.insert(0, rejected);
                self.error("Cannot undo this", format!("{e:#}"));
            }
            Done::Staged(asked, Ok(left)) => {
                let mut lines = Vec::new();
                if asked > left {
                    lines.push(format!("Staged for the next commit: {}.", files(asked - left)));
                    let shell = self.config.keys.shown((Command::TogglePanels, None));
                    lines.push(format!("{shell} and `git commit` make it one."));
                }
                if left > 0 {
                    lines.push(format!("Left out, changed since you looked: {}.", files(left)));
                }
                self.ask_when_free(Dialog::message("Stage", &lines, &["OK"], false), Ask::Info);
            }
            Done::Staged(_, Err(e)) => self.error("Cannot stage", format!("{e:#}")),
            Done::Commits(Ok(commits)) => self.choose_since(commits),
            Done::Trees(Ok(trees)) => self.choose_tree(trees),
            Done::Commits(Err(e)) | Done::Trees(Err(e)) => {
                self.error("Cannot ask git", format!("{e:#}"));
            }
        }
    }

    fn stage_reviewed(&mut self) {
        let Some(open) = &self.review else { return };
        let all = open.review.iter().flat_map(|r| &r.files);
        let seen: Vec<File> =
            all.filter(|f| open.memory.is_seen(&f.path, f.print)).cloned().collect();
        if seen.is_empty() {
            let lines = [
                "This stages the files you have reviewed.",
                "Space marks the one under the cursor as reviewed.",
            ];
            return self.info("Stage", lines.map(String::from).to_vec());
        }
        self.review_work(move |review| Done::Staged(seen.len(), review.stage(&seen)));
    }

    // ---- rejecting ----

    /// The file from the list, the hunk or the note from the lines.
    fn ask_reject(&mut self) {
        let Some(open) = &mut self.review else { return };
        let (Some(review), Some(file)) = (open.review.clone(), open.current().cloned()) else {
            return;
        };
        let mut hunk = None;
        if open.screen.reading {
            match (open.place(), &open.patch) {
                (Place::Note(at), _) => {
                    open.memory.notes.remove(at);
                    open.relist();
                    open.reline();
                    return self.save_review();
                }
                (Place::Line(at), Some(patch))
                    if matches!(file.kind, Kind::Changed | Kind::Renamed) =>
                {
                    let Some(lines) = patch.hunk(at) else {
                        return self.error("Cannot reject this", "The rest of it is not here.");
                    };
                    hunk = Some(lines.to_vec());
                }
                _ => {}
            }
        }
        let old = |path: &Option<PathBuf>| {
            path.as_ref().map(|p| display_name(p.as_os_str())).unwrap_or_default()
        };
        let what = match (&hunk, file.kind) {
            (Some(lines), _) => {
                let count = |kind| lines.iter().filter(|l| l.kind == kind).count();
                let (added, removed) = (count(LineKind::Added), count(LineKind::Removed));
                format!("Put back this one change? +{added} -{removed}")
            }
            (None, Kind::New) => "It is new, and goes to the trash.".into(),
            (None, Kind::Deleted) => "It was deleted, and comes back.".into(),
            (None, Kind::Renamed) => format!("It becomes {} again, as it was.", old(&file.was)),
            (None, _) => format!("All its changes since {} go.", review.since),
        };
        let lines = [display_name(file.path.as_os_str()), what, "U undoes it.".into()];
        let dialog = Dialog::message("Reject", &lines, &["&Reject", "&Cancel"], true);
        self.ask(dialog, Ask::Review(Question::Reject { review, file, hunk }));
    }

    fn take_back_rejected(&mut self) {
        let ready = self.review.as_ref().is_some_and(|open| open.review.is_some());
        if !ready || self.fetching > 0 {
            return;
        }
        match self.rejected.pop() {
            Some(rejected) => self.review_work(move |_| {
                let result = rejected.take_back();
                Done::TakenBack(rejected, result)
            }),
            None => {
                self.info("Undo", vec!["Nothing has been rejected since nfar was started.".into()])
            }
        }
    }

    // ---- notes ----

    fn ask_note(&mut self) {
        let Some(open) = &self.review else { return };
        let Some(file) = open.current() else { return };
        let mut note = Note { file: file.path.clone(), ..Note::default() };
        let mut was = None;
        let mut about = format!("About {}", self::name(&file.path));
        if open.screen.reading {
            match (open.place(), &open.patch) {
                (Place::Note(at), _) => was = open.memory.notes.get(at).cloned(),
                (Place::Line(at), Some(patch)) => {
                    // A hunk's header stands for its first line.
                    let at = at + usize::from(patch.lines[at].kind == LineKind::Hunk);
                    if let Some(line) = patch.lines.get(at) {
                        note.removed = line.kind == LineKind::Removed;
                        note.line = if note.removed { line.old } else { line.new };
                        note.quote = clean(&line.text);
                        about = format!("About: {}", note.quote.trim());
                    }
                }
                _ => {}
            }
        }
        let same =
            |n: &&Note| (&n.file, n.line, n.removed) == (&note.file, note.line, note.removed);
        let was = was.or_else(|| open.memory.notes.iter().find(same).cloned());
        let text = was.as_ref().map(|n| n.text.clone()).unwrap_or_default();
        let note = was.clone().unwrap_or(note);
        let dialog = Dialog::input("Note", &about, &text, &["OK", "Cancel"]);
        self.ask(dialog, Ask::Review(Question::Note { was, note }));
    }

    fn write_note(&mut self, was: Option<Note>, mut note: Note, text: &str) {
        let Some(open) = &mut self.review else { return };
        let at = was.and_then(|was| open.memory.notes.iter().position(|n| *n == was));
        note.text = text.trim().to_owned();
        match at {
            Some(at) if note.text.is_empty() => _ = open.memory.notes.remove(at),
            Some(at) => open.memory.notes[at] = note,
            None if note.text.is_empty() => return,
            None => open.memory.notes.push(note),
        }
        open.relist();
        open.reline();
        self.save_review();
    }

    fn hand_over(&mut self) {
        let Some(open) = &self.review else { return };
        let count = open.memory.notes.len();
        if count == 0 {
            let lines = [
                "There are no notes yet.",
                "N writes one about the line or file under the cursor.",
                "This then hands them all to whoever made the changes.",
            ];
            return self.info("Notes", lines.map(String::from).to_vec());
        }
        let lines = [
            format!("You have written {}.", notes(count)),
            "Copy them, and paste them to the agent.".into(),
        ];
        let buttons = ["&Copy", "&Save as a file", "C&ancel"];
        self.ask(
            Dialog::message("Notes", &lines, &buttons, false),
            Ask::Review(Question::HandOver),
        );
    }

    fn handed_over(&mut self, how: &str) {
        let lines = [how.to_owned(), "Do you still need them here?".into()];
        let dialog = Dialog::message("Notes", &lines, &["&Keep", "&Delete"], false);
        self.ask(dialog, Ask::Review(Question::KeepNotes));
    }

    pub(super) fn review_answer(&mut self, question: Question, answer: Option<(usize, String)>) {
        let Some((button, text)) = answer else { return };
        let Some(open) = &mut self.review else { return };
        match (question, button) {
            (Question::Reject { review, file, hunk }, 0) => {
                self.review_work(move |_| {
                    Done::Rejected(match hunk {
                        Some(hunk) => review.reject_hunk(&file, &hunk),
                        None => review.reject(&file, |path| Ok(nfar_fs::system_trash(path)?)),
                    })
                });
            }
            (Question::Note { was, note }, 0) => self.write_note(was, note, &text),
            (Question::HandOver, 0) => {
                let text = open.review.as_ref().map(|r| markdown(r, &open.memory.notes));
                match clipboard::copy(&text.unwrap_or_default()) {
                    Ok(()) => self.handed_over("They should be on the clipboard now."),
                    Err(e) => self.error("Cannot copy", e),
                }
            }
            (Question::HandOver, 1) => {
                let Some(review) = &open.review else { return };
                let root = review.root.clone();
                let prompt = "File, from the top of the repository:";
                let dialog = Dialog::input("Save the notes", prompt, NOTES_FILE, &["OK", "Cancel"]);
                self.ask(dialog, Ask::Review(Question::SaveNotes(root)));
            }
            (Question::SaveNotes(root), 0) if !text.is_empty() => {
                let Some(review) = &open.review else { return };
                let notes = markdown(review, &open.memory.notes);
                let path = resolve_from(&root, &text);
                // Never over something else.
                let made = std::fs::File::create_new(&path);
                match made.and_then(|mut file| file.write_all(notes.as_bytes())) {
                    Ok(()) => {
                        self.refresh_review();
                        self.handed_over(&format!("They are in {}.", self::name(&path)));
                    }
                    Err(e) => self.error("Cannot save the notes", e),
                }
            }
            (Question::KeepNotes, 1) => {
                open.memory.notes.clear();
                open.relist();
                open.reline();
                self.save_review();
            }
            _ => {}
        }
    }

    // ---- what else to look at ----

    fn ask_since(&mut self) {
        self.review_work(|review| Done::Commits(review.commits()));
    }

    fn choose_since(&mut self, commits: Vec<Commit>) {
        let mut titles = vec!["&Last commit".to_string(), "&Start of this branch".into()];
        let mut choices = vec![Choice::Since(Against::LastCommit), Choice::Since(Against::Branch)];
        // The last one has its own entry.
        for commit in commits.into_iter().skip(1) {
            let subject = display_name(OsStr::new(&commit.subject));
            titles.push(format!("{} {subject}", commit.id.get(..7).unwrap_or(&commit.id)));
            choices.push(Choice::Since(Against::Commit(commit.id)));
        }
        self.choose_view("Changes since", &titles, choices);
    }

    fn ask_tree(&mut self) {
        self.review_work(|review| Done::Trees(review.worktrees()));
    }

    fn choose_tree(&mut self, trees: Vec<Worktree>) {
        let title = |tree: &Worktree| {
            let commits = match tree.commits {
                None | Some(0) => String::new(),
                Some(1) => ", 1 commit".into(),
                Some(n) => format!(", {n} commits"),
            };
            let changes = match tree.changes {
                None => commits,
                Some(0) if commits.is_empty() => ", no changes".into(),
                Some(0) => commits,
                Some(n) => format!("{commits}, {} changed", files(n)),
            };
            let (branch, path) = (display_name(OsStr::new(&tree.branch)), &tree.path);
            format!("{branch}{changes}  {}", display_name(path.as_os_str()))
        };
        let titles: Vec<String> = trees.iter().map(title).collect();
        let choices = trees.into_iter().map(|tree| Choice::Tree(tree.path)).collect();
        self.choose_view("Worktrees", &titles, choices);
    }

    fn choose_view(&mut self, title: &str, titles: &[String], choices: Vec<Choice>) {
        // The user may have gone on to something else while git was busy.
        if self.review.is_some() && self.overlay.is_none() && self.editor.is_none() {
            self.overlay = Some(Overlay::Choices(ListMenu::new(title, titles), choices));
        }
    }

    pub(super) fn review_other(&mut self, choice: Choice) {
        match choice {
            Choice::Since(against) => {
                if let Some(open) = &mut self.review {
                    open.failed = false;
                    open.reviewer.compare_with(against);
                }
            }
            Choice::Tree(path) => self.review_tree(&path),
        }
    }

    /// The panel goes along, and with it the shell.
    fn review_tree(&mut self, path: &Path) {
        self.go(self.active, path.to_owned());
        self.review_at(path);
    }
}

fn name(path: &Path) -> String {
    path.file_name().map(display_name).unwrap_or_default()
}

fn notes(n: usize) -> String {
    format!("{n} {}", if n == 1 { "note" } else { "notes" })
}

fn files(n: usize) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

/// A line of a file, ready to draw.
fn clean(text: &[u8]) -> String {
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut column = 0;
    for c in String::from_utf8_lossy(text).chars() {
        match c {
            '\t' => {
                let spaces = TAB - column % TAB;
                out.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
                continue;
            }
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
        column += 1;
    }
    out
}

/// Where a note belongs now: the nearest line that reads as it did then. `clean` are
/// the lines of the patch, ready to draw.
fn find_line(patch: &Patch, clean: &[String], note: &Note) -> Option<usize> {
    let wanted = note.line?;
    let number = |line: &Line| match (line.kind, note.removed) {
        (LineKind::Removed, true) => line.old,
        (LineKind::Same | LineKind::Added, false) => line.new,
        _ => None,
    };
    let numbered = patch.lines.iter().zip(clean).enumerate();
    let same = numbered.filter(|(_, (_, text))| **text == note.quote);
    let near = same.filter_map(|(at, (line, _))| Some((number(line)?.abs_diff(wanted), at)));
    near.min().map(|(_, at)| at)
}

/// The notes as text, for a person or an agent.
fn markdown(review: &Review, notes: &[Note]) -> String {
    let mut notes: Vec<&Note> = notes.iter().collect();
    notes.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    let mut out = format!("Review of the changes on `{}` since {}.\n", review.branch, review.since);
    let mut file = None;
    for note in notes {
        if file != Some(&note.file) {
            file = Some(&note.file);
            out += &format!("\n## {}\n\n", display_name(note.file.as_os_str()));
        }
        out += "- ";
        if let Some(line) = note.line {
            let what = if note.removed { "Removed line" } else { "Line" };
            out += &format!("{what} {line}");
            let quote = note.quote.trim();
            if !quote.is_empty() {
                // Code may have single quotes of this kind in it.
                let marks = if quote.contains('`') { ("`` ", " ``") } else { ("`", "`") };
                out += &format!(", {}{quote}{}", marks.0, marks.1);
            }
            out += ": ";
        }
        out += &format!("{}\n", note.text);
    }
    out
}

const HELP: &str = "\
Enter reads a file, and there shows it beside the old one
Tab goes to the lines and back, Esc back or out
Space marks a file as reviewed, until it changes again
Alt+Down Alt+Up or ] [ go to the next change, the last one
F8 in the list rejects the file, in the lines one change
U takes back what was rejected
N writes a note about the line or the file
F5 copies or saves the notes, for the agent
F2 stages the reviewed files for the next commit
F3 views, F4 edits the file at this line
F6 compares with another commit, or the branch's start
F7 goes to another worktree
P shows the file in the panel, Ctrl+O the shell";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_safe_to_draw() {
        assert_eq!(clean(b"\tif x {\r\n"), "    if x {");
        assert_eq!(clean(b"a\tb\x1b[2J\xff\n"), "a   b?[2J\u{fffd}");
    }

    #[test]
    fn notes_read_well_elsewhere() {
        let review = Review {
            root: "/x".into(),
            branch: "agent".into(),
            commit: String::new(),
            since: "main".into(),
            against: Against::Branch,
            files: Vec::new(),
        };
        let note = |file: &str, line, quote: &str, text: &str| Note {
            file: file.into(),
            line,
            quote: quote.into(),
            removed: false,
            text: text.into(),
        };
        let gone = Note { removed: true, ..note("b.rs", Some(4), "check();", "Why?") };
        let all = [
            gone,
            note("a.md", Some(12), "  see `x`", "Say more."),
            note("a.md", None, "", "Too long."),
        ];
        assert_eq!(
            markdown(&review, &all),
            "Review of the changes on `agent` since main.\n\n\
             ## a.md\n\n- Too long.\n- Line 12, `` see `x` ``: Say more.\n\n\
             ## b.rs\n\n- Removed line 4, `check();`: Why?\n"
        );
    }

    #[test]
    fn notes_follow_their_line() {
        let line = |new, text: &str| Line {
            kind: LineKind::Added,
            old: None,
            new: Some(new),
            text: text.into(),
        };
        let patch =
            Patch { lines: vec![line(1, "}"), line(5, "x"), line(9, "}")], ..Patch::default() };
        let text: Vec<String> = patch.lines.iter().map(|l| clean(&l.text)).collect();
        let on = |line, quote: &str| Note { line, quote: quote.into(), ..Note::default() };
        assert_eq!(find_line(&patch, &text, &on(Some(7), "}")), Some(2));
        assert_eq!(find_line(&patch, &text, &on(Some(1), "x")), Some(1));
        assert_eq!(find_line(&patch, &text, &on(Some(1), "y")), None);
        assert_eq!(find_line(&patch, &text, &on(None, "x")), None);
    }
}
