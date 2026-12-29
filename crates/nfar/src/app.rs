mod clipboard;
mod editor;
mod elsewhere;
mod find;
mod git;
mod project;
mod quick;
mod review;
mod undo;

use crate::color::Depth;
use crate::config::{Config, MenuItem, ProjectMenu, expand_home, home, normalize};
use crate::keys::{self, Keymap};
use anyhow::{Context, Result};
use crossterm::{
    cursor::SetCursorStyle,
    event::{
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    execute,
};
use editor::Editor;
use nfar_core::{
    CellGrid, Command, ConflictReply, CursorShape, ErrorReply, FileEntry, JobEvent, JobKind,
    JobRequest, PanelState, Progress, Side, text::display_name,
};
use nfar_fs::{OpensAs, Renames, Watcher};
use nfar_git::Git;
use nfar_nvim::{Nvim, NvimConfig, StartAt, Status};
use nfar_state::{PanelMemory, State};
use nfar_term::Shell;
use nfar_ui::{
    Dialog, DialogResult, Form, FormResult, InputLine, ListMenu, ListResult, MenuResult, Picker,
    ScreenView, TopMenu, draw_grid, draw_screen, keybar, panel, screen::panel_areas,
};
use nfar_vfs::{Stamp, Vfs};
use ratatui::{
    DefaultTerminal,
    layout::{Position, Rect, Size},
};
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Files above this size ask before opening in Neovim.
const BIG_FILE: u64 = 64 << 20;
/// How long quitting waits for a cancelled job to tidy up after itself.
const JOB_GRACE: Duration = Duration::from_secs(5);
/// How long quitting waits for an edited file to reach the other machine.
const SAVE_GRACE: Duration = Duration::from_secs(5);
/// How many new names the question before renaming lists.
const RENAMES_SHOWN: usize = 12;
/// A folder one stays in this long counts as visited, even without doing anything.
const STAY: Duration = Duration::from_secs(3);
/// How often what is remembered goes to the disk, in case nfar is killed.
const SAVE_EVERY: Duration = Duration::from_secs(30);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

enum AppEvent {
    Input(Event),
    InputClosed,
    Job(JobEvent),
    Changed(PathBuf),
    /// The desktop could not open something.
    OpenFailed(PathBuf, String),
    /// A search has something new.
    Found,
    /// Git has.
    Git,
    /// The review has.
    Review,
    /// Something in an archive or on another machine is done.
    Elsewhere(elsewhere::Report),
    /// Neovim or the shell has something new to show.
    Wake,
}

/// What to do with the answer to the open dialog.
enum Ask {
    Info,
    /// The button that means yes.
    Quit(usize),
    /// Both with the folder shown when they were asked, which the name is from.
    MakeFolder(PathBuf),
    EditNew(PathBuf),
    Transfer {
        dir: PathBuf,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        shown: String,
        moving: bool,
    },
    Delete {
        paths: Vec<PathBuf>,
        wipe: bool,
    },
    Conflict {
        target: PathBuf,
        reply: Sender<ConflictReply>,
    },
    ConflictName {
        reply: Sender<ConflictReply>,
    },
    JobError {
        reply: Sender<ErrorReply>,
    },
    Group {
        select: bool,
    },
    /// An upload failed; the message says where the edited copy is.
    Unsent(String),
    /// A remote file that is not as it was, and the edited `copy` of it.
    Changed {
        path: PathBuf,
        copy: PathBuf,
        seen: Option<Stamp>,
        new_owner: bool,
        /// What is said of the file if nobody answers.
        why: &'static str,
    },
    /// With the number of steps made when it was shown.
    Undo(u64),
    Connect(Side),
    BigFile {
        path: PathBuf,
        view: bool,
    },
    Rename {
        dir: PathBuf,
        renames: Renames,
    },
    EditNames {
        dir: PathBuf,
        before: Vec<OsString>,
        after: Vec<OsString>,
    },
    Trust(ProjectMenu),
    Review(review::Question),
}

enum Overlay {
    Dialog(Box<Dialog>, Ask),
    Menu(TopMenu),
    /// With the project's folder for commands that come from one.
    UserMenu(ListMenu, Vec<(MenuItem, Option<PathBuf>)>),
    Drives(ListMenu, Side, Vec<PathBuf>),
    /// What a review can be of.
    Choices(ListMenu, Vec<review::Choice>),
    Search(Box<Form>),
    Picker(Box<Picker>, find::Pick),
}

/// What a dialog or menu made of a key or mouse event.
enum Outcome {
    Dialog(DialogResult),
    Menu(MenuResult),
    List(ListResult),
    Form(FormResult),
}

struct Job {
    cancel: Box<dyn Fn()>,
    dialog: Dialog,
    kind: JobKind,
    sources: Vec<PathBuf>,
    percent: u64,
    background: bool,
    /// It was only brought to the front for a question.
    visiting: bool,
    /// It is itself an undo.
    takes_back: bool,
    /// What it wants to know before it can go on.
    question: Option<(Dialog, Ask)>,
}

pub struct App {
    config: Config,
    size: Size,
    depth: Depth,
    panels: [PanelState; 2],
    visible: [bool; 2],
    active: Side,
    command_line: InputLine,
    history: Vec<String>,
    state: State,
    saved: Instant,
    /// When each panel came to its folder.
    arrived: [Instant; 2],
    search_form: find::SearchForm,
    /// Search results waiting behind the editor they opened.
    results: Option<(Box<Picker>, find::Pick)>,
    history_pos: usize,
    overlay: Option<Overlay>,
    /// Errors and questions that came while the user was busy with something.
    waiting: VecDeque<(Dialog, Ask)>,
    job: Option<Job>,
    /// Jobs that start when the running one is done.
    queue: VecDeque<JobRequest>,
    editor: Option<Editor>,
    /// An editor that stays open behind the panels.
    kept: Option<Editor>,
    git: Git,
    quick: Option<quick::QuickView>,
    /// It has the screen while it is open and no editor is.
    review: Option<review::Reviewing>,
    /// What was rejected in reviews, the latest last.
    rejected: Vec<nfar_git::Rejected>,
    vfs: Vfs,
    /// Folders on their way to each panel; an empty path while connecting.
    awaited: [Option<PathBuf>; 2],
    /// A choice in a list of files, and the keys after it, from before the files
    /// were found.
    ahead: Option<(Instant, Vec<KeyEvent>)>,
    comparing: Option<editor::Comparing>,
    /// Files on their way here.
    fetching: usize,
    /// Edited files on their way back, and the local copy of each.
    storing: Vec<(PathBuf, PathBuf)>,
    /// Copies that other programs were given.
    lent: Vec<tempfile::TempPath>,
    /// What can be taken back, the latest last.
    steps: Vec<undo::Step>,
    /// What the jobs that take something back have set out to restore.
    undoing: VecDeque<Vec<undo::Moved>>,
    /// How many steps there have ever been.
    stepped: u64,
    shell: Option<Shell>,
    /// Set while a command started from the command line is running.
    command_started: Option<Instant>,
    /// Where the shell was when the panels were last hidden.
    shell_was_in: Option<PathBuf>,
    last_click: Option<(Instant, Side, usize)>,
    cursor_shape: CursorShape,
    watcher: Option<Watcher>,
    events: Sender<AppEvent>,
    inbox: Receiver<AppEvent>,
    quit: bool,
}

impl App {
    pub fn new(config: Config, size: Size) -> Result<Self> {
        let (events, inbox) = mpsc::channel();
        let tx = events.clone();
        std::thread::Builder::new().name("input".into()).spawn(move || {
            while let Ok(event) = crossterm::event::read() {
                if tx.send(AppEvent::Input(event)).is_err() {
                    return;
                }
            }
            let _ = tx.send(AppEvent::InputClosed);
        })?;
        let tx = events.clone();
        // Panels still work without change notifications; Ctrl+R rereads.
        let watcher = Watcher::new(move |dir| {
            let _ = tx.send(AppEvent::Changed(dir.to_owned()));
        })
        .ok();
        let tx = events.clone();
        let git = Git::new(move || {
            let _ = tx.send(AppEvent::Git);
        });
        let state = config.state_file.as_deref().map(State::load).unwrap_or_default();
        let panels = first_panels(&config, state.panels());
        let history = state.commands();
        let mut app = App {
            size,
            depth: Depth::detect(),
            panels,
            visible: [true; 2],
            active: Side::Left,
            command_line: InputLine::default(),
            history_pos: history.len(),
            history,
            state,
            saved: Instant::now(),
            arrived: [Instant::now(); 2],
            search_form: Default::default(),
            results: None,
            overlay: None,
            waiting: VecDeque::new(),
            job: None,
            queue: VecDeque::new(),
            editor: None,
            kept: None,
            git,
            quick: None,
            review: None,
            rejected: Vec::new(),
            vfs: Vfs::default(),
            awaited: [None, None],
            ahead: None,
            comparing: None,
            fetching: 0,
            storing: Vec::new(),
            lent: Vec::new(),
            steps: Vec::new(),
            undoing: VecDeque::new(),
            stepped: 0,
            shell: None,
            command_started: None,
            shell_was_in: None,
            last_click: None,
            cursor_shape: CursorShape::Bar,
            watcher,
            events,
            inbox,
            quit: false,
            config,
        };
        app.reread(Side::Left);
        app.reread(Side::Right);
        app.rewatch();
        if app.config.review {
            app.open_review();
        }
        Ok(app)
    }

    /// Until the user quits. Returns what should be said once the terminal is back.
    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<Option<String>> {
        while !self.quit {
            self.poll_children();
            self.ask_waiting();
            self.ask_job_question();
            self.update_quick_view();
            self.draw(terminal)?;
            // Tick for the clock, and faster while waiting for a command to end.
            let wait = if self.command_started.is_some() { 50 } else { 1000 };
            match self.inbox.recv_timeout(Duration::from_millis(wait)) {
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => {
                    if self.saved.elapsed() > SAVE_EVERY {
                        // Tried again later, and reported at the end.
                        let _ = self.remember();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // Take what has piled up before drawing, but never starve the screen.
            let deadline = Instant::now() + Duration::from_millis(15);
            while !self.quit && Instant::now() < deadline {
                match self.inbox.try_recv() {
                    Ok(event) => self.handle(event),
                    Err(_) => break,
                }
            }
        }
        let mut trouble = self.unseen();
        self.stop_jobs();
        self.finish_saving();
        trouble.extend(self.unseen());
        for (path, copy) in &self.storing {
            let name = display_name(path.as_os_str());
            let copy = copy.display();
            trouble.push(format!("{name} was still being saved.\nWhat you wrote is in\n{copy}"));
        }
        trouble.extend(self.remember().err().map(|e| format!("cannot save the history: {e:#}")));
        if let Some(file) = &self.config.cd_file {
            let dir = self.panel().dir.as_os_str().as_encoded_bytes();
            if let Err(e) = std::fs::write(file, dir) {
                trouble.push(format!("cannot write {}: {e}", file.display()));
            }
        }
        Ok((!trouble.is_empty()).then(|| trouble.join("\n")))
    }

    /// Give uploads that are under way a moment to end.
    fn finish_saving(&mut self) {
        let deadline = Instant::now() + SAVE_GRACE;
        while !self.storing.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(AppEvent::Elsewhere(report @ elsewhere::Report::Stored { .. })) => {
                    self.report(report)
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }

    /// Where the edited copies are that the user has not been told about yet.
    fn unseen(&mut self) -> Vec<String> {
        let shown = match self.overlay.take() {
            Some(Overlay::Dialog(_, ask)) => Some(ask),
            _ => None,
        };
        let waiting = self.waiting.drain(..).map(|(_, ask)| ask);
        let said = |ask| match ask {
            Ask::Unsent(message) => Some(message),
            Ask::Changed { path, copy, why, .. } => {
                let name = display_name(path.as_os_str());
                let copy = copy.display();
                Some(format!("{name} {why} and was not saved.\nWhat you wrote is in\n{copy}"))
            }
            _ => None,
        };
        shown.into_iter().chain(waiting).filter_map(said).collect()
    }

    /// Save folders, bookmarks and commands for the next run.
    fn remember(&mut self) -> Result<()> {
        self.saved = Instant::now();
        for side in [Side::Left, Side::Right] {
            self.visit_if_stayed(side);
        }
        // Picking a file for another program is a visit, not a session.
        if self.config.choose.is_none() {
            let panels = self.panels.each_ref().map(|p| PanelMemory {
                dir: p.dir.clone(),
                sort: p.sort,
                reverse: p.reverse,
                view: p.view,
            });
            if self.state.panels().as_ref() != Some(&panels) {
                self.state.set_panels(panels);
            }
        }
        if self.config.state_file.is_some() { self.state.save() } else { Ok(()) }
    }

    /// Something was done in this panel's folder.
    fn visit(&mut self, side: Side) {
        self.state.visit(&self.panels[side.index()].dir);
        self.arrived[side.index()] = Instant::now();
    }

    fn visit_if_stayed(&mut self, side: Side) {
        if self.arrived[side.index()].elapsed() > STAY {
            self.visit(side);
        }
    }

    /// Cancel what is running and let it remove its unfinished copy.
    fn stop_jobs(&mut self) {
        self.queue.clear();
        // Answers that will not come any more count as Cancel.
        self.overlay = None;
        let Some(job) = self.job.take() else { return };
        (job.cancel)();
        drop(job.question);
        let deadline = Instant::now() + JOB_GRACE;
        while let Ok(event) =
            self.inbox.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            match event {
                AppEvent::Job(JobEvent::Done { .. }) => return,
                AppEvent::Elsewhere(report @ elsewhere::Report::Stored { .. }) => {
                    self.report(report)
                }
                _ => {}
            }
        }
    }

    fn handle(&mut self, event: AppEvent) {
        match event {
            AppEvent::Input(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                self.key(keys::normalize(key))
            }
            AppEvent::Input(Event::Mouse(mouse)) => self.mouse(mouse),
            AppEvent::Input(Event::Paste(text)) => self.paste(&text),
            AppEvent::Input(Event::Resize(width, height)) => self.resize(Size { width, height }),
            AppEvent::Input(_) | AppEvent::Wake => {}
            AppEvent::InputClosed => self.quit = true,
            AppEvent::Found => {
                self.refresh_picker();
                self.catch_up();
            }
            AppEvent::Elsewhere(report) => self.report(report),
            AppEvent::Git => self.show_marks(),
            AppEvent::Review => self.review_news(),
            AppEvent::Job(event) => self.job_event(event),
            AppEvent::OpenFailed(path, why) => {
                let name = path.file_name().map(display_name).unwrap_or_default();
                let hint = "F3 and F4 open it in Neovim.";
                self.error("Cannot open", format!("{name}\n{why}\n{hint}"));
            }
            AppEvent::Changed(dir) => {
                if self.job.as_ref().is_none_or(|j| j.background) {
                    for side in [Side::Left, Side::Right] {
                        if self.panels[side.index()].dir == dir {
                            self.reread(side);
                        }
                    }
                }
            }
        }
    }

    // ---- drawing ----

    /// The clock, and before it what the background job is doing.
    fn corner(&self) -> String {
        let mut clock = nfar_ui::clock();
        if self.fetching > 0 || self.awaited.iter().any(Option::is_some) {
            clock = format!("Reading… {clock}");
        }
        if !self.storing.is_empty() {
            clock = format!("Saving… {clock}");
        }
        let Some(job) = self.job.as_ref().filter(|j| j.background) else { return clock };
        let (title, _) = labels(job.kind);
        if job.question.is_some() {
            let key = self.config.keys.shown((Command::Jobs, None));
            return format!("{title} has a question: {key} {clock}");
        }
        let more = match self.queue.len() {
            0 => String::new(),
            n => format!(" +{n}"),
        };
        format!("{title} {}%{more} {clock}", job.percent)
    }

    fn draw(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let clock = self.corner();
        let labels = self.config.keys.labels();
        let preview = self.preview();
        let panels = self.visible != [false; 2];
        let mut shape = CursorShape::Bar;
        terminal.draw(|frame| {
            let area = frame.area();
            let buf = frame.buffer_mut();
            let mut cursor;
            if let Some(editor) = &self.editor {
                let grid = editor.nvim.grid();
                shape = grid.cursor_shape;
                let mut body = area;
                if let Some(view_only) = editor.keybar {
                    body.height = body.height.saturating_sub(1);
                    let bar = Rect { y: area.y + body.height, height: area.height.min(1), ..area };
                    keybar::draw_editor(bar, buf, view_only);
                }
                cursor = draw_grid(body, buf, &grid);
            } else if let Some(review) = self.review.as_mut().filter(|_| panels) {
                review.screen.draw(area, buf, &clock);
                cursor = None;
            } else {
                let grid: Option<CellGrid> = (self.visible != [true; 2])
                    .then(|| self.shell.as_ref().map(Shell::grid))
                    .flatten();
                cursor = draw_screen(
                    area,
                    buf,
                    &ScreenView {
                        panels: [&self.panels[0], &self.panels[1]],
                        visible: self.visible,
                        active: self.active,
                        command_line: &self.command_line,
                        shell: grid.as_ref(),
                        preview: preview.as_ref().map(|(p, scroll)| (&**p, *scroll)),
                        modifiers: KeyModifiers::NONE,
                        labels: labels.as_ref(),
                        clock: &clock,
                    },
                );
            }
            match (&self.overlay, &self.job) {
                (Some(Overlay::Dialog(dialog, _)), _) => {
                    cursor = dialog.draw(area, buf);
                    shape = CursorShape::Bar;
                }
                (Some(Overlay::Menu(menu)), _) => {
                    menu.draw(area, buf);
                    cursor = None;
                }
                (
                    Some(
                        Overlay::UserMenu(menu, _)
                        | Overlay::Drives(menu, ..)
                        | Overlay::Choices(menu, _),
                    ),
                    _,
                ) => {
                    menu.draw(area, buf);
                    cursor = None;
                }
                (Some(Overlay::Search(form)), _) => {
                    cursor = form.draw(area, buf);
                    shape = CursorShape::Bar;
                }
                (Some(Overlay::Picker(picker, _)), _) => {
                    cursor = picker.draw(area, buf);
                    shape = CursorShape::Bar;
                }
                (None, Some(job)) if !job.background => cursor = job.dialog.draw(area, buf),
                (None, _) => {}
            }
            self.depth.apply(buf);
            if let Some((x, y)) = cursor {
                frame.set_cursor_position(Position { x, y });
            }
        })?;
        if shape != self.cursor_shape {
            self.cursor_shape = shape;
            let style = match shape {
                CursorShape::Block => SetCursorStyle::SteadyBlock,
                CursorShape::Bar => SetCursorStyle::SteadyBar,
                CursorShape::Underline => SetCursorStyle::SteadyUnderScore,
            };
            execute!(std::io::stdout(), style)?;
        }
        Ok(())
    }

    fn area(&self) -> Rect {
        Rect::new(0, 0, self.size.width, self.size.height)
    }

    /// Size of the Neovim and shell areas: everything above the keybar.
    fn body_size(&self) -> (u16, u16) {
        (self.size.width.max(1), self.size.height.saturating_sub(1).max(1))
    }

    fn resize(&mut self, size: Size) {
        self.size = size;
        let (width, height) = self.body_size();
        if let Some(editor) = &mut self.editor {
            let height = if editor.keybar.is_some() { height } else { size.height.max(1) };
            editor.nvim.resize(width, height);
        }
        if let Some(shell) = &mut self.shell {
            shell.resize(width, height);
        }
        for side in [Side::Left, Side::Right] {
            let rows = self.rows(side);
            self.panels[side.index()].scroll_into_view(rows);
        }
    }

    // ---- input ----

    fn key(&mut self, key: KeyEvent) {
        if self.overlay.is_some() {
            return self.overlay_key(key);
        }
        if let Some(job) = self.job.as_mut().filter(|j| !j.background) {
            let result = job.dialog.key(key);
            return self.job_dialog(&result);
        }
        let command = self.config.keys.command(key).map(|(command, _)| command);
        if let Some(editor) = &mut self.editor {
            if command == Some(Command::SwitchEditor) {
                return self.switch_editor();
            }
            return editor.nvim.key(key);
        }
        if self.visible == [false; 2] {
            let ctrl_o = command == Some(Command::TogglePanels);
            match &mut self.shell {
                // At an idle prompt the F-keys are Far's; a running program gets them all.
                Some(shell)
                    if !ctrl_o
                        && (!matches!(key.code, KeyCode::F(_))
                            || shell.is_busy()
                            || self.command_started.is_some()) =>
                {
                    return shell.key(key);
                }
                // Stays in the shell, unlike the others.
                Some(_) if command == Some(Command::ShellOutput) => return self.shell_output(),
                _ => self.show_panels(),
            }
            if ctrl_o {
                return;
            }
        }
        if self.review.is_some() {
            return self.review_key(key);
        }
        self.panel_key(key);
    }

    fn panel_key(&mut self, key: KeyEvent) {
        if let Some((command, side)) = self.config.keys.command(key) {
            return self.command(command, side);
        }
        let empty = self.command_line.text().is_empty();
        let rows = self.rows(self.active);
        let page = (rows * self.panel().view.columns()).max(1) as isize;
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let shift = key.modifiers == KeyModifiers::SHIFT;
        let mut step = |delta| self.panels[self.active.index()].move_cursor(delta, rows);
        match key.code {
            KeyCode::PageUp if shift => self.scroll_preview(-(rows as isize)),
            KeyCode::PageDown if shift => self.scroll_preview(rows as isize),
            KeyCode::Up if plain => step(-1),
            KeyCode::Down if plain => step(1),
            KeyCode::PageUp if plain => step(-page),
            KeyCode::PageDown if plain => step(page),
            KeyCode::Left if plain && empty => step(-(rows.max(1) as isize)),
            KeyCode::Right if plain && empty => step(rows.max(1) as isize),
            KeyCode::Home if plain && empty => step(isize::MIN),
            KeyCode::End if plain && empty => step(isize::MAX),
            KeyCode::Insert if plain => self.toggle_and_step(1),
            KeyCode::Down if shift => self.toggle_and_step(1),
            KeyCode::Up if shift => self.toggle_and_step(-1),
            KeyCode::Char('+') if empty => self.command(Command::SelectGroup, None),
            KeyCode::Char('-') if empty && plain => self.command(Command::UnselectGroup, None),
            KeyCode::Char('*') if empty => self.command(Command::InvertSelection, None),
            // The arrows, for hands that stay on the letters.
            KeyCode::Char('h') if ctrl => step(-(rows.max(1) as isize)),
            KeyCode::Char('j') if ctrl => step(1),
            KeyCode::Char('k') if ctrl => step(-1),
            KeyCode::Char('l') if ctrl => step(rows.max(1) as isize),
            KeyCode::PageUp if ctrl => self.go_parent(),
            KeyCode::PageDown if ctrl => self.enter(),
            KeyCode::Enter if plain && empty => self.enter(),
            KeyCode::Enter if plain => self.run_command_line(),
            KeyCode::Enter => self.insert_name(),
            KeyCode::Esc => self.command_line.clear(),
            KeyCode::Char('e') if ctrl => self.recall(-1),
            KeyCode::Char('x') if ctrl => self.recall(1),
            _ => {
                self.command_line.key(key);
            }
        }
    }

    fn overlay_key(&mut self, key: KeyEvent) {
        if matches!(self.overlay, Some(Overlay::Picker(..))) {
            return self.picker_key(key);
        }
        self.overlay_input(|overlay| match overlay {
            Overlay::Dialog(dialog, _) => Outcome::Dialog(dialog.key(key)),
            Overlay::Menu(menu) => Outcome::Menu(menu.key(key)),
            Overlay::UserMenu(menu, _) | Overlay::Drives(menu, ..) | Overlay::Choices(menu, _) => {
                Outcome::List(menu.key(key))
            }
            Overlay::Search(form) => Outcome::Form(form.key(key)),
            // Handled above; it needs the rest of the app.
            Overlay::Picker(..) => Outcome::List(ListResult::Open),
        });
    }

    fn overlay_mouse(&mut self, mouse: MouseEvent) {
        if matches!(self.overlay, Some(Overlay::Picker(..))) {
            return self.picker_mouse(mouse);
        }
        let area = self.area();
        self.overlay_input(|overlay| match overlay {
            Overlay::Dialog(dialog, _) => Outcome::Dialog(dialog.mouse(area, mouse)),
            Overlay::Menu(menu) => Outcome::Menu(menu.mouse(area, mouse)),
            Overlay::UserMenu(menu, _) | Overlay::Drives(menu, ..) | Overlay::Choices(menu, _) => {
                Outcome::List(menu.mouse(area, mouse))
            }
            Overlay::Search(form) => Outcome::Form(form.mouse(area, mouse)),
            Overlay::Picker(..) => Outcome::List(ListResult::Open),
        });
    }

    /// Feed input to the open dialog or menu and act on what comes out.
    fn overlay_input(&mut self, feed: impl FnOnce(&mut Overlay) -> Outcome) {
        let Some(mut overlay) = self.overlay.take() else { return };
        match (feed(&mut overlay), overlay) {
            (
                Outcome::Dialog(DialogResult::Open)
                | Outcome::Menu(MenuResult::Open)
                | Outcome::List(ListResult::Open)
                | Outcome::Form(FormResult::Open),
                overlay,
            ) => self.overlay = Some(overlay),
            (Outcome::Dialog(DialogResult::Button(index, text)), Overlay::Dialog(_, ask)) => {
                self.answer(ask, Some((index, text)));
            }
            (Outcome::Dialog(_), Overlay::Dialog(_, ask)) => self.answer(ask, None),
            (Outcome::Form(result), Overlay::Search(form)) => self.search_answered(&form, &result),
            (Outcome::Menu(MenuResult::Chosen(command, side)), _) => self.command(command, side),
            (Outcome::List(ListResult::Chosen(index)), Overlay::Drives(_, side, drives)) => {
                if let Some(drive) = drives.into_iter().nth(index) {
                    self.go(side, drive);
                }
            }
            (Outcome::List(ListResult::Chosen(index)), Overlay::Choices(_, choices)) => {
                if let Some(choice) = choices.into_iter().nth(index) {
                    self.review_other(choice);
                }
            }
            (Outcome::List(ListResult::Chosen(index)), Overlay::UserMenu(_, items)) => {
                if let Some((item, root)) = items.get(index) {
                    self.run_menu_item(item, root.as_deref());
                }
            }
            _ => {}
        }
    }

    fn paste(&mut self, text: &str) {
        match &mut self.overlay {
            Some(Overlay::Dialog(dialog, _)) => dialog.paste(text),
            Some(Overlay::Search(form)) => form.paste(text),
            Some(Overlay::Picker(..)) => self.picker_paste(text),
            Some(_) => {}
            None if self.job.as_ref().is_some_and(|j| !j.background) => {}
            None => {
                if let Some(editor) = &mut self.editor {
                    editor.nvim.paste(text);
                } else if self.visible == [false; 2] {
                    if let Some(shell) = &mut self.shell {
                        shell.paste(text);
                    }
                } else if self.review.is_none() {
                    self.command_line.insert(text);
                }
            }
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        if self.overlay.is_some() {
            return self.overlay_mouse(mouse);
        }
        let area = self.area();
        if let Some(job) = self.job.as_mut().filter(|j| !j.background) {
            let result = job.dialog.mouse(area, mouse);
            return self.job_dialog(&result);
        }
        let (_, body) = self.body_size();
        let has_keybar = self.editor.as_ref().is_none_or(|e| e.keybar.is_some());
        if has_keybar && mouse.row >= body {
            let bar = Rect { y: body, height: 1, ..area };
            if mouse.kind == MouseEventKind::Down(MouseButton::Left)
                && let Some(n) = keybar::hit(bar, mouse.column, mouse.row)
            {
                self.key(KeyEvent::new(KeyCode::F(n), KeyModifiers::NONE));
            }
            return;
        }
        if let Some(editor) = &mut self.editor {
            return editor.nvim.mouse(mouse);
        }
        if self.visible == [false; 2] {
            if let Some(shell) = &mut self.shell {
                shell.mouse(mouse);
            }
            return;
        }
        if self.review.is_some() {
            return self.review_mouse(mouse);
        }
        let areas = panel_areas(area);
        let at = Position { x: mouse.column, y: mouse.row };
        let Some(side) = [Side::Left, Side::Right]
            .into_iter()
            .find(|s| self.visible[s.index()] && areas[s.index()].contains(at))
        else {
            return;
        };
        if self.quick.is_some() && side != self.active {
            return match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll_preview(-3),
                MouseEventKind::ScrollDown => self.scroll_preview(3),
                _ => {}
            };
        }
        let rows = self.rows(side);
        let state = &mut self.panels[side.index()];
        let hit = panel::hit(areas[side.index()], state, at.x, at.y);
        match mouse.kind {
            MouseEventKind::ScrollUp => state.move_cursor(-3, rows),
            MouseEventKind::ScrollDown => state.move_cursor(3, rows),
            MouseEventKind::Down(button) => {
                self.active = side;
                let Some(index) = hit else { return };
                state.cursor = index;
                if button == MouseButton::Right {
                    return state.toggle_current();
                }
                let now = Instant::now();
                let double = self
                    .last_click
                    .is_some_and(|(t, s, i)| s == side && i == index && now - t < DOUBLE_CLICK);
                self.last_click = (!double).then_some((now, side, index));
                if double {
                    self.enter();
                }
            }
            _ => {}
        }
    }

    // ---- commands ----

    fn command(&mut self, command: Command, side: Option<Side>) {
        let side = side.unwrap_or(self.active);
        let index = side.index();
        match command {
            Command::Help => self.info("Help", help(&self.config.keys)),
            Command::UserMenu => self.user_menu(),
            Command::View => self.open_current(true),
            Command::Edit => self.open_current(false),
            Command::EditNew => {
                let dialog = Dialog::input("Editor", "File to edit:", "", &["OK", "Cancel"]);
                self.ask(dialog, Ask::EditNew(self.panel().dir.clone()));
            }
            Command::Open => {
                if let Some(entry) = self.panel().current() {
                    let path = self.panel().dir.join(&entry.name);
                    if !self.is_elsewhere(self.active) {
                        self.open_with_system(normalize(&path));
                    } else if !entry.is_dir {
                        self.fetch(path, elsewhere::Want::OpenWithSystem);
                    }
                }
            }
            Command::Copy => self.ask_transfer(false),
            Command::Move => self.ask_transfer(true),
            Command::MakeFolder => self.ask(
                Dialog::input("Make folder", "Create the folder", "", &["OK", "Cancel"]),
                Ask::MakeFolder(self.panel().dir.clone()),
            ),
            Command::Delete => self.ask_delete(false),
            Command::Wipe => self.ask_delete(true),
            Command::TopMenu => {
                let menu = TopMenu::with_panels(self.active, [&self.panels[0], &self.panels[1]])
                    .with_shortcuts(self.config.keys.menu_shortcuts());
                self.overlay = Some(Overlay::Menu(menu));
            }
            Command::Quit => {
                let mut text = self.unfinished();
                let risky = !text.is_empty();
                text.push("Do you want to quit nfar?".to_string());
                // Enter must not be what stops something.
                let (buttons, yes) =
                    if risky { (["&No", "&Yes"], 1) } else { (["&Yes", "&No"], 0) };
                self.ask(Dialog::message("Quit", &text, &buttons, risky), Ask::Quit(yes));
            }
            Command::ShellOutput => self.shell_output(),
            Command::Jobs => match &mut self.job {
                Some(job) => {
                    job.background = false;
                    job.visiting = job.question.is_some();
                }
                None => self.info("Files", vec!["No file job is running.".to_string()]),
            },
            Command::SwitchPanel => {
                // The other panel comes back when it is wanted.
                self.quick = None;
                if self.visible[self.active.other().index()] {
                    self.active = self.active.other();
                }
            }
            Command::SwapPanels => {
                self.panels.swap(0, 1);
                self.awaited = [None, None];
                self.active = self.active.other();
                self.resize(self.size);
            }
            Command::TogglePanels => self.hide_panels(),
            Command::ToggleLeft => self.toggle_panel(Side::Left),
            Command::ToggleRight => self.toggle_panel(Side::Right),
            Command::Reread => self.reread(side),
            Command::ToggleHidden => {
                let show = !self.panels[index].show_hidden;
                for side in [Side::Left, Side::Right] {
                    self.panels[side.index()].show_hidden = show;
                    self.reread(side);
                }
            }
            Command::SetView(view) => {
                self.panels[index].view = view;
                let rows = self.rows(side);
                self.panels[index].scroll_into_view(rows);
            }
            Command::SetSort(sort) => {
                let panel = &mut self.panels[index];
                panel.reverse = panel.sort == sort && !panel.reverse;
                panel.sort = sort;
                self.reread(side);
            }
            Command::SelectGroup => self.ask_group(true),
            Command::UnselectGroup => self.ask_group(false),
            Command::InvertSelection => {
                let panel = self.panel_mut();
                for entry in panel.entries.iter().filter(|e| !e.is_dir) {
                    if !panel.selected.remove(&entry.name) {
                        panel.selected.insert(entry.name.clone());
                    }
                }
            }
            Command::ChangeDrive => self.choose_drive(side),
            Command::FindFile => self.find_file(),
            Command::SearchText => self.ask_search(),
            Command::Folders => self.show_folders(side),
            Command::Bookmark => self.toggle_bookmark(),
            Command::Changes => self.open_review(),
            Command::Diff => {
                if let Some(entry) = self.panel().current().filter(|e| !e.is_dir) {
                    self.compare(self.panel().dir.join(&entry.name));
                }
            }
            Command::BulkRename => self.bulk_rename(),
            Command::QuickView => self.toggle_quick_view(),
            Command::Undo => self.ask_undo(),
            Command::Connect => self.ask_connect(side),
            Command::SwitchEditor => self.switch_editor(),
            Command::GoRoot => {
                // On Windows, the root of the current drive or share. As far up as
                // `..` goes: by text, another machine's path leads to nothing.
                let dir = self.panels[index].dir.clone();
                let up = std::iter::successors(Some(dir), |dir| elsewhere::parent(dir));
                self.go(side, up.last().unwrap_or_default());
            }
            Command::GoHome => {
                if let Some(home) = home() {
                    self.go(side, home);
                }
            }
            Command::SyncOther => self.go(self.active.other(), self.panel().dir.clone()),
        }
    }

    fn ask(&mut self, dialog: Dialog, ask: Ask) {
        self.overlay = Some(Overlay::Dialog(Box::new(dialog), ask));
    }

    fn info(&mut self, title: &str, lines: Vec<String>) {
        self.ask(Dialog::message(title, &lines, &["OK"], false), Ask::Info);
    }

    /// Errors take their turn: they never replace what is open, or each other.
    fn error(&mut self, title: &str, message: impl std::fmt::Display) {
        self.error_with(title, message, Ask::Info);
    }

    /// An error that is remembered as `ask` until it has been read.
    fn error_with(&mut self, title: &str, message: impl std::fmt::Display, ask: Ask) {
        let lines: Vec<String> = message.to_string().lines().map(Into::into).collect();
        self.ask_when_free(Dialog::message(title, &lines, &["OK"], true), ask);
    }

    /// Ask at once, or else when the user is done with what is in the way.
    fn ask_when_free(&mut self, dialog: Dialog, ask: Ask) {
        self.waiting.push_back((dialog, ask));
        self.ask_waiting();
    }

    fn ask_waiting(&mut self) {
        if self.overlay.is_none()
            && self.editor.is_none()
            && let Some((dialog, ask)) = self.waiting.pop_front()
        {
            self.ask(dialog, ask);
        }
    }

    fn answer(&mut self, ask: Ask, answer: Option<(usize, String)>) {
        match ask {
            Ask::Review(question) => self.review_answer(question, answer),
            Ask::Info | Ask::Unsent(_) => {}
            Ask::Quit(yes) => self.quit = matches!(answer, Some((button, _)) if button == yes),
            Ask::MakeFolder(dir) => {
                let Some((0, name)) = answer else { return };
                if !name.is_empty() {
                    self.make_folder(&dir, &name);
                }
            }
            Ask::EditNew(dir) => {
                let Some((0, name)) = answer else { return };
                if !name.is_empty() {
                    let path = resolve_from(&dir, &name);
                    // Neovim is only given files that it can write.
                    if nfar_vfs::is_virtual(&path) {
                        let why = "This only works in folders on this computer.";
                        return self.error("Cannot edit", why);
                    }
                    self.open_editor(path, false, StartAt::Top);
                }
            }
            Ask::Transfer { dir, sources, dest, shown, moving } => {
                let Some((0, text)) = answer else { return };
                if text.is_empty() {
                    return;
                }
                // The text is a lossy rendering; keep the exact path if untouched.
                let mut dest = if text == shown { dest } else { resolve_from(&dir, &text) };
                let slashed = text.ends_with(std::path::is_separator);
                // The separator says that the inside of the archive is meant.
                if slashed && nfar_vfs::is_archive_file(&dest) {
                    dest.as_mut_os_string().push(std::path::MAIN_SEPARATOR_STR);
                }
                if slashed
                    && !nfar_vfs::is_virtual_target(&dest)
                    && !dest.is_dir()
                    && let Err(e) = nfar_fs::make_folder(&dest)
                {
                    return self.error("Error", format!("{e:#}"));
                }
                self.start_job(if moving {
                    JobRequest::Move { sources, dest }
                } else {
                    JobRequest::Copy { sources, dest }
                });
            }
            Ask::Delete { paths, wipe } => {
                if let Some((0, _)) = answer {
                    self.start_job(if wipe {
                        JobRequest::Wipe { paths }
                    } else {
                        JobRequest::Trash { paths }
                    });
                }
            }
            Ask::Conflict { target, reply } => {
                let choice = match answer {
                    Some((0, _)) => ConflictReply::Overwrite,
                    Some((1, _)) => ConflictReply::OverwriteAll,
                    Some((2, _)) => ConflictReply::Skip,
                    Some((3, _)) => ConflictReply::SkipAll,
                    Some((4, _)) => {
                        let name = target.file_name().map(display_name).unwrap_or_default();
                        let dialog = Dialog::input("Rename", "New name:", &name, &["OK", "Cancel"]);
                        return self.ask(dialog, Ask::ConflictName { reply });
                    }
                    _ => ConflictReply::Cancel,
                };
                let _ = reply.send(choice);
                self.job_answered();
            }
            Ask::ConflictName { reply } => {
                let _ = reply.send(match answer {
                    Some((0, name)) => ConflictReply::Rename(name.into()),
                    _ => ConflictReply::Cancel,
                });
                self.job_answered();
            }
            Ask::JobError { reply } => {
                let _ = reply.send(match answer {
                    Some((0, _)) => ErrorReply::Retry,
                    Some((1, _)) => ErrorReply::Skip,
                    Some((2, _)) => ErrorReply::SkipAll,
                    _ => ErrorReply::Cancel,
                });
                self.job_answered();
            }
            Ask::Group { select } => {
                let Some((0, mask)) = answer else { return };
                let panel = self.panel_mut();
                for entry in panel.entries.iter().filter(|e| !e.is_dir) {
                    if nfar_fs::matches_mask(&entry.name, &mask) {
                        if select {
                            panel.selected.insert(entry.name.clone());
                        } else {
                            panel.selected.remove(&entry.name);
                        }
                    }
                }
            }
            Ask::BigFile { path, view } => {
                if let Some((0, _)) = answer {
                    self.open_editor(path, view, StartAt::Top);
                }
            }
            Ask::Rename { dir, renames } => {
                if let Some((0, _)) = answer {
                    self.rename_many(dir, renames);
                }
            }
            Ask::EditNames { dir, before, after } => {
                if let Some((0, _)) = answer {
                    self.edit_names_again(dir, before, &after);
                }
            }
            Ask::Connect(side) => {
                if let Some((0, target)) = answer.filter(|(_, t)| !t.trim().is_empty()) {
                    self.connect(side, target);
                }
            }
            Ask::Changed { path, copy, seen, new_owner, .. } => {
                if let Some((1, _)) = answer {
                    self.store(copy, path, seen, new_owner);
                } else {
                    let what = "Nothing was saved there. What you wrote is in";
                    self.info("Kept", vec![what.into(), copy.display().to_string()]);
                }
            }
            Ask::Undo(stepped) => {
                if let Some((0, _)) = answer {
                    // A job may have ended meanwhile; then show what is last now.
                    if stepped == self.stepped { self.undo() } else { self.ask_undo() }
                }
            }
            Ask::Trust(project) => {
                self.trust_answered(project, answer.map(|(button, _)| button));
            }
        }
    }

    fn ask_group(&mut self, select: bool) {
        let title = if select { "Select" } else { "Unselect" };
        self.ask(Dialog::input(title, "File mask:", "*", &["OK", "Cancel"]), Ask::Group { select });
    }

    fn ask_transfer(&mut self, moving: bool) {
        let sources = self.panel().targets();
        if sources.is_empty() {
            return;
        }
        let dest = self.panels[self.active.other().index()].dir.clone();
        let mut shown = display_name(dest.as_os_str());
        if !shown.ends_with(std::path::is_separator) {
            shown.push(std::path::MAIN_SEPARATOR);
        }
        let (title, verb) =
            if moving { ("Rename/Move", "Rename or move") } else { ("Copy", "Copy") };
        let prompt = format!("{verb} {} to:", describe(&sources));
        self.ask(
            Dialog::input(title, &prompt, &shown, &[title, "Cancel"]),
            Ask::Transfer { dir: self.panel().dir.clone(), sources, dest, shown, moving },
        );
    }

    fn ask_delete(&mut self, wipe: bool) {
        let paths = self.panel().targets();
        if paths.is_empty() {
            return;
        }
        if self.cannot_change() {
            return;
        }
        // Other machines have no trash.
        let wipe = wipe || self.is_elsewhere(self.active);
        let what = describe(&paths);
        let dialog = if wipe {
            let mut text =
                vec![format!("Delete {what} for good?"), "This cannot be undone.".into()];
            if let nfar_vfs::Place::Machine { target, .. } = nfar_vfs::Place::of(&self.panel().dir)
            {
                text.insert(1, format!("It is on another machine: {target}"));
            }
            Dialog::message("Wipe", &text, &["&Wipe", "&Cancel"], true)
        } else {
            let text = [format!("Move {what} to the trash?")];
            Dialog::message("Delete", &text, &["&Delete", "&Cancel"], false)
        };
        self.ask(dialog, Ask::Delete { paths, wipe });
    }

    fn make_folder(&mut self, dir: &Path, name: &str) {
        let path = resolve_from(dir, name);
        if nfar_vfs::is_virtual(&path) {
            return self.make_folder_elsewhere(path);
        }
        if let Err(e) = nfar_fs::make_folder(&path) {
            return self.error("Error", format!("{e:#}"));
        }
        self.reread(Side::Left);
        self.reread(Side::Right);
        // `a/b/c` puts the cursor on `a`.
        let top = path.strip_prefix(&self.panel().dir).ok().and_then(|p| p.iter().next());
        if let Some(top) = top {
            let rows = self.rows(self.active);
            self.panels[self.active.index()].cursor_to(top, rows);
        }
    }

    // ---- file jobs ----

    /// Start `request`, or queue it behind the job that is running.
    fn start_job(&mut self, request: JobRequest) {
        if self.job.is_some() {
            self.unselect(sources(&request));
            self.queue.push_back(request);
        } else {
            self.launch(request, false);
        }
    }

    fn launch(&mut self, request: JobRequest, background: bool) {
        let kind = request.kind();
        let (title, verb) = labels(kind);
        let (tx, rx) = mpsc::channel();
        let events = self.events.clone();
        let forward = std::thread::Builder::new().name("job-events".into()).spawn(move || {
            for event in rx {
                if events.send(AppEvent::Job(event)).is_err() {
                    return;
                }
            }
        });
        if let Err(e) = forward {
            return self.error("Error", e);
        }
        self.job = Some(Job {
            dialog: Dialog::progress(title, verb, &Progress::default()),
            kind,
            sources: sources(&request).to_vec(),
            percent: 0,
            background,
            visiting: false,
            takes_back: matches!(request, JobRequest::MoveBack { .. }),
            question: None,
            cancel: self.start_right(request, tx),
        });
    }

    /// By the engine for local files, or the one for all others.
    fn start_right(&self, request: JobRequest, events: Sender<JobEvent>) -> Box<dyn Fn()> {
        let dest = match &request {
            JobRequest::Copy { dest, .. } | JobRequest::Move { dest, .. } => Some(dest),
            _ => None,
        };
        // An archive file being copied or deleted stays with the local engine.
        if sources(&request).iter().any(|p| nfar_vfs::is_virtual_item(p))
            || dest.is_some_and(|d| nfar_vfs::is_virtual_target(d))
        {
            let job = self.vfs.start(request, events);
            Box::new(move || job.cancel())
        } else {
            let job = nfar_fs::start(request, events);
            Box::new(move || job.cancel())
        }
    }

    fn job_dialog(&mut self, result: &DialogResult) {
        let Some(job) = &mut self.job else { return };
        match result {
            DialogResult::Open => {}
            DialogResult::Button(1, _) => (job.cancel)(),
            _ => job.background = true,
        }
    }

    /// Put the job's question on screen, unless it is in the background: then
    /// it must not take keys meant for something else.
    fn ask_job_question(&mut self) {
        if self.overlay.is_some() {
            return;
        }
        let Some(job) = self.job.as_mut().filter(|j| !j.background) else { return };
        if let Some((dialog, ask)) = job.question.take() {
            self.ask(dialog, ask);
        }
    }

    fn job_question(&mut self, dialog: Dialog, ask: Ask) {
        if let Some(job) = &mut self.job {
            job.question = Some((dialog, ask));
        }
    }

    fn job_answered(&mut self) {
        if let Some(job) = &mut self.job
            && std::mem::take(&mut job.visiting)
        {
            job.background = true;
        }
    }

    fn unselect(&mut self, paths: &[PathBuf]) {
        for panel in &mut self.panels {
            for path in paths {
                if path.parent() == Some(&panel.dir)
                    && let Some(name) = path.file_name()
                {
                    panel.selected.remove(name);
                }
            }
        }
    }

    /// What quitting now would stop, in words.
    fn unfinished(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(shell) = self.shell.as_ref().filter(|s| s.is_busy() && !s.is_starting()) {
            out.push(match shell.foreground() {
                Some(line) => {
                    let line: String = display_name(&line).chars().take(60).collect();
                    format!("Still running, and will be stopped: {line}")
                }
                None => "A command is still running and will be stopped.".into(),
            });
        }
        out.extend(self.unsaved());
        if !self.storing.is_empty() {
            out.push("A file is still being saved on another machine.".into());
        }
        if let Some(job) = &self.job {
            let (title, _) = labels(job.kind);
            out.push(format!("{title} is at {}% and will be cancelled.", job.percent));
        }
        out
    }

    fn job_event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Progress(_, progress) => {
                if let Some(job) = &mut self.job {
                    job.dialog.set_progress(&progress);
                    let (done, total) = match progress.bytes_total {
                        0 => (progress.files_done, progress.files_total),
                        bytes => (progress.bytes_done, bytes),
                    };
                    job.percent = (done.min(total) * 100).checked_div(total).unwrap_or(0);
                }
            }
            JobEvent::Conflict { target, source, reply, .. } => {
                let lines = [
                    "File already exists".to_string(),
                    display_name(target.as_os_str()),
                    String::new(),
                    file_line("New", &source),
                    file_line("Existing", &target),
                ];
                let buttons = ["&Overwrite", "&All", "&Skip", "S&kip all", "&Rename", "&Cancel"];
                self.job_question(
                    Dialog::message("Warning", &lines, &buttons, true),
                    Ask::Conflict { target, reply },
                );
            }
            JobEvent::Error { path, message, reply, .. } => {
                let lines = [message, display_name(path.as_os_str())];
                let buttons = ["&Retry", "&Skip", "S&kip all", "&Cancel"];
                let dialog = Dialog::message("Error", &lines, &buttons, true);
                self.job_question(dialog, Ask::JobError { reply });
            }
            JobEvent::Done { cancelled, moved, .. } => {
                let done = self.job.take();
                if done.as_ref().is_some_and(|job| job.takes_back) {
                    self.undone(&moved);
                } else if !moved.is_empty() {
                    self.done(undo::Step::moved(moved));
                }
                if let Some(job) = done.filter(|_| !cancelled) {
                    self.unselect(&job.sources);
                }
                if let Some(next) = self.queue.pop_front() {
                    self.launch(next, true);
                }
                self.reread(Side::Left);
                self.reread(Side::Right);
            }
        }
    }

    // ---- panels ----

    fn panel(&self) -> &PanelState {
        &self.panels[self.active.index()]
    }

    fn panel_mut(&mut self) -> &mut PanelState {
        &mut self.panels[self.active.index()]
    }

    fn rows(&self, side: Side) -> usize {
        panel::rows(panel_areas(self.area())[side.index()].height)
    }

    /// A typed path, as seen from the panel's folder.
    fn resolve(&self, text: &str) -> PathBuf {
        resolve_from(&self.panel().dir, text)
    }

    fn toggle_and_step(&mut self, delta: isize) {
        let rows = self.rows(self.active);
        let panel = self.panel_mut();
        panel.toggle_current();
        panel.move_cursor(delta, rows);
    }

    /// Read the panel's directory again, keeping the cursor and selection. If
    /// the directory is gone, climb to the nearest one that still exists.
    fn reread(&mut self, side: Side) {
        if self.is_elsewhere(side) {
            let dir = self.panels[side.index()].dir.clone();
            // Not while on the way to another folder: that listing is still wanted.
            if self.awaited[side.index()].as_ref().is_none_or(|to| *to == dir) {
                self.list(side, dir);
            }
            return;
        }
        let panel = &mut self.panels[side.index()];
        let before = panel.dir.clone();
        while !panel.dir.is_dir() && panel.dir.pop() {}
        let moved = panel.dir != before;
        match nfar_fs::read_dir(&panel.dir, panel.show_hidden) {
            Ok(entries) => self.refill(side, entries),
            Err(e) => self.error("Cannot read the folder", format!("{e:#}")),
        }
        if moved {
            self.rewatch();
        }
        self.look_at_git();
    }

    /// New entries for the folder that the panel is in.
    fn refill(&mut self, side: Side, mut entries: Vec<FileEntry>) {
        let rows = self.rows(side);
        let panel = &mut self.panels[side.index()];
        nfar_fs::sort(&mut entries, panel.sort, panel.reverse);
        let name = panel.current().map(|e| e.name.clone());
        panel.entries = entries;
        let PanelState { selected, entries, .. } = panel;
        if !selected.is_empty() {
            let names: std::collections::HashSet<_> = entries.iter().map(|e| &e.name).collect();
            selected.retain(|n| names.contains(n));
        }
        panel.cursor_to(&name.unwrap_or_default(), rows);
    }

    fn go(&mut self, side: Side, dir: PathBuf) {
        if nfar_vfs::is_virtual(&dir) {
            return self.list(side, dir);
        }
        self.awaited[side.index()] = None;
        match nfar_fs::read_dir(&dir, self.panels[side.index()].show_hidden) {
            Ok(entries) => self.arrive(side, dir, entries),
            Err(e) => self.error("Cannot open the folder", format!("{e:#}")),
        }
    }

    fn arrive(&mut self, side: Side, dir: PathBuf, mut entries: Vec<FileEntry>) {
        let rows = self.rows(side);
        self.visit_if_stayed(side);
        self.arrived[side.index()] = Instant::now();
        let panel = &mut self.panels[side.index()];
        nfar_fs::sort(&mut entries, panel.sort, panel.reverse);
        let came_from = panel.dir.strip_prefix(&dir).ok().and_then(|p| p.iter().next());
        let came_from: OsString = came_from.unwrap_or_default().to_owned();
        panel.dir = dir;
        panel.entries = entries;
        panel.selected.clear();
        (panel.cursor, panel.top) = (0, 0);
        panel.cursor_to(&came_from, rows);
        self.rewatch();
        self.look_at_git();
    }

    fn rewatch(&mut self) {
        if let Some(watcher) = &mut self.watcher {
            let dirs = self.panels.iter().map(|p| p.dir.as_path());
            let dirs: Vec<&Path> = dirs.filter(|d| !nfar_vfs::is_virtual(d)).collect();
            watcher.watch(&dirs);
        }
    }

    fn go_parent(&mut self) {
        match elsewhere::parent(&self.panel().dir) {
            Some(parent) => self.go(self.active, parent),
            // From the top of another machine, back to this one.
            None if self.is_elsewhere(self.active) => self.command(Command::GoHome, None),
            None => {}
        }
    }

    fn enter(&mut self) {
        let Some(entry) = self.panel().current().cloned() else { return };
        let path = self.panel().dir.join(&entry.name);
        if entry.is_parent() {
            self.go_parent();
        } else if entry.is_dir {
            self.go(self.active, path);
        } else if self.config.choose.is_some() {
            self.open_current(false);
        } else if self.is_elsewhere(self.active) {
            self.fetch(path, elsewhere::Want::OpenWithSystem);
        } else if nfar_vfs::is_archive(&entry.name) {
            self.go(self.active, path);
        } else {
            let line = match nfar_fs::opens_as(&path, &entry) {
                OpensAs::Program => nfar_term::launch_line(&entry.name),
                OpensAs::Script(program) => nfar_term::script_line(program, &entry.name),
                OpensAs::Document => return self.open_with_system(path),
            };
            match line {
                Some(line) => self.run_line(&line),
                None => self.error("Cannot run", "This file name cannot be typed."),
            }
        }
    }

    fn open_with_system(&mut self, path: PathBuf) {
        let (opener, events) = (self.config.opener.clone(), self.events.clone());
        let started = std::thread::Builder::new().name("open".into()).spawn(move || {
            if let Err(e) = nfar_fs::open_with_system(&path, opener.as_deref()) {
                let _ = events.send(AppEvent::OpenFailed(path, e.to_string()));
            }
        });
        if let Err(e) = started {
            self.error("Error", e);
        }
    }

    /// Leave the picked files for whoever started us with `--choose`.
    fn choose(&mut self, file: &Path, picked: &[PathBuf]) {
        if !self.unfinished().is_empty() {
            return self.error("Not yet", "Something is still running.");
        }
        let mut list = Vec::new();
        for path in picked {
            list.extend(path.as_os_str().as_encoded_bytes());
            list.push(0);
        }
        match std::fs::write(file, list) {
            Ok(()) => self.quit = true,
            Err(e) => self.error("Cannot write the list of files", e),
        }
    }

    // ---- shell ----

    fn poll_children(&mut self) {
        self.poll_editors();
        if self.shell.as_ref().is_some_and(|s| !s.is_alive()) {
            self.shell = None;
            self.show_panels();
        }
        // Give the shell a moment to start the command before looking.
        let finished =
            self.command_started.is_some_and(|t| t.elapsed() > Duration::from_millis(200))
                && self.shell.as_ref().is_some_and(|s| !s.is_busy());
        if finished {
            self.show_panels();
        }
    }

    fn show_panels(&mut self) {
        self.command_started = None;
        self.visible = [true; 2];
        self.refresh_review();
        self.follow_shell();
        self.reread(Side::Left);
        self.reread(Side::Right);
    }

    /// If the shell has moved while it had the screen, the panel goes after it.
    fn follow_shell(&mut self) {
        let Some(shell) = self.shell.as_ref().filter(|s| !s.is_busy()) else { return };
        let Some(dir) = shell.cwd() else { return };
        // Unmoved, it may be somewhere the panel has long left.
        if self.shell_was_in.as_ref() != Some(&dir)
            && !same_dir(&dir, &self.panel().dir)
            && dir.is_dir()
        {
            self.go(self.active, dir);
        }
    }

    /// And the other way round, when the panels go away.
    fn lead_shell(&mut self) {
        let dir = self.local_dir();
        let Some(shell) = &mut self.shell else { return };
        self.shell_was_in = shell.cwd();
        if !shell.is_busy() && self.shell_was_in.as_ref().is_some_and(|d| !same_dir(d, &dir)) {
            shell.run(&dir, "");
        }
    }

    fn hide_panels(&mut self) {
        match self.ensure_shell() {
            Ok(_) => {
                self.visible = [false; 2];
                self.lead_shell();
            }
            Err(e) => self.error("Cannot start the shell", format!("{e:#}")),
        }
    }

    fn toggle_panel(&mut self, side: Side) {
        let visible = &mut self.visible;
        visible[side.index()] = !visible[side.index()];
        if *visible == [false; 2] {
            return self.hide_panels();
        }
        if !visible[self.active.index()] {
            self.active = self.active.other();
        }
        let _ = self.ensure_shell();
    }

    fn ensure_shell(&mut self) -> Result<&mut Shell> {
        if self.shell.is_none() {
            let (width, height) = self.body_size();
            let tx = self.events.clone();
            let shell = Shell::spawn(&self.local_dir(), width, height, move || {
                let _ = tx.send(AppEvent::Wake);
            })?;
            self.shell = Some(shell);
        }
        self.shell.as_mut().context("no shell")
    }

    fn run_command_line(&mut self) {
        // As in a shell, a space in front keeps a line out of the history.
        let private = self.command_line.text().starts_with(' ');
        let line = self.command_line.text().trim().to_owned();
        self.command_line.clear();
        if line.is_empty() {
            return;
        }
        if self.history.last() != Some(&line) {
            self.history.push(line.clone());
            if !private {
                self.state.add_command(&line);
            }
        }
        self.history_pos = self.history.len();
        match cd_target(&line) {
            Some("") => self.command(Command::GoHome, None),
            Some(dir) => {
                let dir = self.resolve(dir);
                self.go(self.active, dir);
            }
            None => self.run_line(&line),
        }
    }

    fn run_line(&mut self, line: &str) {
        if self.only_here("Cannot run commands") {
            return;
        }
        let dir = self.panel().dir.clone();
        self.visit(self.active);
        match self.ensure_shell() {
            // Typing into whatever is running would feed it the command as input.
            Ok(shell) if shell.is_busy() && !shell.is_starting() => {
                self.error("Shell is busy", "Something is still running. Ctrl+O shows it.")
            }
            Ok(shell) => {
                let was_in = shell.cwd();
                shell.run(&dir, line);
                self.shell_was_in = was_in;
                self.command_started = Some(Instant::now());
                self.visible = [false; 2];
            }
            Err(e) => self.error("Cannot start the shell", format!("{e:#}")),
        }
    }

    fn recall(&mut self, delta: isize) {
        self.history_pos = self.history_pos.saturating_add_signed(delta).min(self.history.len());
        let line = self.history.get(self.history_pos).map_or("", String::as_str);
        self.command_line = InputLine::new(line);
    }

    fn quoted(&self, path: &Path) -> Option<String> {
        nfar_term::quote(path.as_os_str()).into_string().ok()
    }

    fn insert_name(&mut self) {
        let Some(name) = self.panel().current().map(|e| PathBuf::from(&e.name)) else { return };
        match self.quoted(&name) {
            Some(text) => self.command_line.insert(&format!("{text} ")),
            None => self.error("Cannot insert", "The file name is not valid UTF-8."),
        }
    }

    fn choose_drive(&mut self, side: Side) {
        let drives = nfar_fs::drives();
        // A leading `&` in a list item marks its hotkey: here, the drive letter.
        let titles: Vec<String> =
            drives.iter().map(|d| format!("&{}", display_name(d.as_os_str()))).collect();
        self.overlay = Some(Overlay::Drives(ListMenu::new("Drive", &titles), side, drives));
    }
}

/// A typed path, as seen from `dir`.
fn resolve_from(dir: &Path, text: &str) -> PathBuf {
    if let Some(root) = drive_root(text) {
        return root;
    }
    if text.starts_with("ssh://") {
        return normalize(Path::new(text));
    }
    normalize(&dir.join(expand_home(text)))
}

fn sources(request: &JobRequest) -> &[PathBuf] {
    match request {
        JobRequest::Copy { sources, .. } | JobRequest::Move { sources, .. } => sources,
        JobRequest::Trash { paths } | JobRequest::Wipe { paths } => paths,
        JobRequest::MoveBack { .. } => &[],
    }
}

/// The folders asked for, or else where the user is and where they were.
fn first_panels(config: &Config, last: Option<[PanelMemory; 2]>) -> [PanelState; 2] {
    let at_home = home().is_some_and(|home| same_dir(&home, &config.cwd));
    let asked = config.dirs.iter().any(Option::is_some) || config.choose.is_some();
    let mut last = last.unwrap_or_default();
    std::array::from_fn(|i| {
        let was = std::mem::take(&mut last[i]);
        // The left panel shows the current folder, unless that says nothing.
        let back = !asked && (i == 1 || at_home) && was.dir.is_dir();
        let or_else = if back { was.dir } else { config.cwd.clone() };
        PanelState {
            dir: config.dirs[i].clone().unwrap_or(or_else),
            show_hidden: config.show_hidden,
            sort: was.sort,
            reverse: was.reverse,
            view: was.view,
            ..Default::default()
        }
    })
}

/// The shell reports real paths, while a panel may have come through a symlink.
fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn help(keys: &Keymap) -> Vec<String> {
    let mut lines: Vec<String> = HELP.lines().map(Into::into).collect();
    let changes: Vec<String> = keys.changes().collect();
    if !changes.is_empty() {
        lines.push(format!("Changed in config.toml: {}", changes.join(", ")));
    }
    lines
}

/// `D:` alone means the root of that drive on Windows.
fn drive_root(text: &str) -> Option<PathBuf> {
    let drive = matches!(text.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
    (cfg!(windows) && drive).then(|| format!("{text}\\").into())
}

/// The argument of a plain `cd`, which moves the panel instead of the shell.
/// Anything the shell would have to interpret is left to the shell.
fn cd_target(line: &str) -> Option<&str> {
    if drive_root(line).is_some() {
        return Some(line);
    }
    let rest = line.strip_prefix("cd")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = rest.strip_prefix(quote).and_then(|r| r.strip_suffix(quote)) {
            let special = |c| match quote {
                '"' => "\"$`".contains(c) || is_escape(c),
                _ => c == '\'',
            };
            return (!inner.contains(special)).then_some(inner);
        }
    }
    let shell_syntax =
        |c: char| c.is_whitespace() || "&|;<>()$`\"'*?[]{}#!".contains(c) || is_escape(c);
    (rest != "-" && !rest.contains(shell_syntax)).then_some(rest)
}

/// A backslash is an escape in Unix shells and a plain separator on Windows.
fn is_escape(c: char) -> bool {
    c == '\\' && !cfg!(windows)
}

fn describe(paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!("\"{}\"", one.file_name().map(display_name).unwrap_or_default()),
        many => format!("{} items", many.len()),
    }
}

fn file_line(label: &str, path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => format!(
            "{label:<9}{:>14} bytes  {}",
            meta.len(),
            meta.modified().map(nfar_ui::format_time).unwrap_or_default()
        ),
        Err(_) => format!("{label:<9}?"),
    }
}

fn labels(kind: JobKind) -> (&'static str, &'static str) {
    match kind {
        JobKind::Copy => ("Copy", "Copying the file"),
        JobKind::Move => ("Move", "Moving the file"),
        JobKind::Trash => ("Delete", "Moving to the trash"),
        JobKind::Wipe => ("Wipe", "Deleting"),
    }
}

const HELP: &str = "\
F3 view, F4 edit, Shift+F4 edit a new file
F5 copy, F6 rename or move, F7 make a folder
F8 to the trash, Shift+F8 delete for good
Alt+F1 Alt+F2 change drive, left and right
Arrows or Ctrl+H J K L move, Tab panel, Ins select
+ - * select by mask, Alt+H hidden, Ctrl+1..3 view
Ctrl+P find a file, Alt+F7 or Ctrl+F search in files
Alt+G review changes, Alt+D compare with last commit
F12 back to the editor, Shift+F6 edit names as text
Enter runs or opens a file, Alt+S connects by SSH
Ctrl+Q quick view, Ctrl+Z take back a move or rename
Alt+F12 or Ctrl+G folders, Ctrl+D bookmark
Ctrl+PgUp parent folder, Ctrl+\\ root, Ctrl+` home
Ctrl+O shell, Ctrl+U swap panels, Ctrl+R reread
Shift+F2 shell output, Ctrl+F3..F7 sort
Ctrl+B file job in the background, Shift+Enter open
Ctrl+E Ctrl+X command history, Ctrl+Enter insert name
In the editor: F2 save, F7 search, F10 quit";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cd_moves_the_panel_only_when_plain() {
        assert_eq!(cd_target("cd"), Some(""));
        assert_eq!(cd_target("cd src"), Some("src"));
        assert_eq!(cd_target("cd \"a b\""), Some("a b"));
        for line in
            ["cd a && ls", "cd $HOME", "cd -", "cdx", "cd a b", "cd \"$X\"", "cd \"a\" \"b\""]
        {
            assert_eq!(cd_target(line), None, "{line}");
        }
        assert_eq!(cd_target(r"cd a\b"), cfg!(windows).then_some(r"a\b"));
        assert_eq!(cd_target("D:"), cfg!(windows).then_some("D:"));
    }

    #[test]
    fn placeholders_are_filled_once() {
        let values = [("{name}", "'{dir}'".to_string()), ("{dir}", "/x".to_string())];
        assert_eq!(project::fill("a {name} {dir} {z} {", &values), "a '{dir}' /x {z} {");
    }
}
