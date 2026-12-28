use crate::{InputLine, draw, strings, theme};
use crossterm::event::{MouseButton, MouseEventKind};
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, Progress, text};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
};
use std::path::Path;

/// Width of the box for dialogs that hold an input line or progress bars.
const WIDE: usize = 70;
/// Far's blank border in the dialog colour around the box.
const MARGIN: (u16, u16) = (3, 1);

/// A modal dialog. Centred, with Far's shadow, box and buttons.
#[derive(Debug, Clone)]
pub struct Dialog {
    title: String,
    body: Body,
    buttons: Vec<String>,
    warning: bool,
    focus: Focus,
}

#[derive(Debug, Clone)]
enum Body {
    Message(Vec<String>),
    Input {
        prompt: String,
        line: InputLine,
        /// The prefilled value is selected: typing replaces it.
        selected: bool,
    },
    Progress {
        verb: String,
        progress: Progress,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Input,
    Button(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult {
    /// Key consumed, dialog stays open.
    Open,
    /// A button was chosen: its index, and the text of the input line if any.
    Button(usize, String),
    /// Esc.
    Cancelled,
}

/// One row of a dialog's body.
enum Row<'a> {
    Text { text: String, center: bool },
    Input(&'a InputLine, bool),
}

/// Where everything goes, shared by drawing and the mouse.
struct Layout<'a> {
    /// The box with its margin.
    outer: Rect,
    /// The double-line box.
    rect: Rect,
    /// The body, one row each, starting just under the top border.
    body: Vec<Row<'a>>,
    /// Left edge and width of the padded text column.
    x: u16,
    width: usize,
    divider: Option<u16>,
    buttons: Vec<(usize, Rect)>,
}

impl Layout<'_> {
    fn input_field(&self) -> Option<Rect> {
        let row = self.body.iter().position(|r| matches!(r, Row::Input(..)))?;
        let y = self.rect.y + 1 + row as u16;
        Some(Rect::new(self.x, y, self.width as u16, 1))
    }
}

struct Palette {
    base: Style,
    hotkey: Style,
    current: Style,
    current_hotkey: Style,
}

/// Word wrap to `width`. Paths, and words that cannot fit, are cut in the middle.
fn wrap(line: &str, width: usize) -> Vec<String> {
    if text::width(line) <= width {
        return vec![line.to_owned()];
    }
    if line.starts_with(['/', '~', '\\']) || line.get(1..3) == Some(":\\") {
        return vec![draw::shorten(line, width)];
    }
    let mut out = Vec::new();
    let mut row = String::new();
    for word in line.split_whitespace() {
        if !row.is_empty() && text::width(&row) + 1 + text::width(word) > width {
            out.push(std::mem::take(&mut row));
        }
        if !row.is_empty() {
            row.push(' ');
        }
        row.push_str(&draw::shorten(word, width));
    }
    out.push(row);
    out
}

fn percent(done: u64, total: u64) -> u64 {
    if total == 0 { 0 } else { (u128::from(done.min(total)) * 100 / u128::from(total)) as u64 }
}

fn bar(done: u64, total: u64, width: usize) -> String {
    let p = percent(done, total);
    let cells = width.saturating_sub(5);
    let full = cells * p as usize / 100;
    format!("{}{} {p:>3}%", "█".repeat(full), "░".repeat(cells - full))
}

fn progress_rows(verb: &str, p: &Progress, width: usize) -> Vec<Row<'static>> {
    let path = |p: &Path| draw::shorten(&text::display_name(p.as_os_str()), width);
    let (done, total) = (draw::grouped(p.bytes_done), draw::grouped(p.bytes_total));
    [
        verb.to_owned(),
        path(&p.current),
        strings::PROGRESS_TO.to_owned(),
        path(&p.target),
        bar(p.file_done, p.file_total, width),
        strings::progress_total(&done, &total),
        bar(p.bytes_done, p.bytes_total, width),
        strings::progress_files(p.files_done, p.files_total),
    ]
    .into_iter()
    .map(|text| Row::Text { text, center: false })
    .collect()
}

fn button_text(label: &str, default: bool) -> String {
    if default { format!("{{ {label} }}") } else { format!("[ {label} ]") }
}

fn button_width(label: &str) -> usize {
    text::width(&draw::mnemonic(label).0) + 4
}

impl Dialog {
    fn new(title: &str, body: Body, buttons: &[&str], warning: bool) -> Self {
        let focus = match body {
            Body::Input { .. } => Focus::Input,
            _ => Focus::Button(0),
        };
        Dialog {
            title: title.to_owned(),
            body,
            buttons: buttons.iter().map(|b| (*b).to_owned()).collect(),
            warning,
            focus,
        }
    }

    /// Text plus buttons. `warning` picks the red theme.
    /// A `&` in a button label marks its hotkey, as in `"&Overwrite"`.
    pub fn message(title: &str, lines: &[String], buttons: &[&str], warning: bool) -> Self {
        Self::new(title, Body::Message(lines.to_vec()), buttons, warning)
    }

    /// A prompt, an input line pre-filled with `value`, and buttons. Enter in the
    /// input presses button 0.
    pub fn input(title: &str, prompt: &str, value: &str, buttons: &[&str]) -> Self {
        let body = Body::Input {
            prompt: prompt.to_owned(),
            line: InputLine::new(value),
            selected: !value.is_empty(),
        };
        Self::new(title, body, buttons, false)
    }

    /// Copy/move/delete progress with file and total bars. Button 0 sends the job
    /// to the background, button 1 cancels it.
    pub fn progress(title: &str, verb: &str, progress: &Progress) -> Self {
        let body = Body::Progress { verb: verb.to_owned(), progress: progress.clone() };
        Self::new(title, body, &[strings::BUTTON_BACKGROUND, strings::BUTTON_CANCEL], false)
    }

    /// Update a progress dialog in place.
    pub fn set_progress(&mut self, new: &Progress) {
        if let Body::Progress { progress, .. } = &mut self.body {
            progress.clone_from(new);
        }
    }

    fn press(&self, button: usize) -> DialogResult {
        let value = match &self.body {
            Body::Input { line, .. } => line.text().to_owned(),
            _ => String::new(),
        };
        DialogResult::Button(button, value)
    }

    fn move_focus(&mut self, forward: bool) {
        let input = usize::from(matches!(self.body, Body::Input { .. }));
        let n = self.buttons.len() + input;
        if n == 0 {
            return;
        }
        let at = match self.focus {
            Focus::Input => 0,
            Focus::Button(i) => i + input,
        };
        let next = (at + if forward { 1 } else { n - 1 }) % n;
        self.focus = if next < input { Focus::Input } else { Focus::Button(next - input) };
    }

    pub fn key(&mut self, key: KeyEvent) -> DialogResult {
        if key.kind == KeyEventKind::Release {
            return DialogResult::Open;
        }
        let in_input = self.focus == Focus::Input;
        match key.code {
            KeyCode::Esc => return DialogResult::Cancelled,
            KeyCode::Enter => {
                return match self.focus {
                    Focus::Button(i) => self.press(i),
                    Focus::Input => self.press(0),
                };
            }
            KeyCode::Tab => self.move_focus(!key.modifiers.contains(KeyModifiers::SHIFT)),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(false),
            KeyCode::Down => self.move_focus(true),
            KeyCode::Left if !in_input => self.move_focus(false),
            KeyCode::Right if !in_input => self.move_focus(true),
            KeyCode::Char(' ') if !in_input => {
                if let Focus::Button(i) = self.focus {
                    return self.press(i);
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let has_input = matches!(self.body, Body::Input { .. });
                if key.modifiers.contains(KeyModifiers::ALT) || !has_input {
                    let hit = self
                        .buttons
                        .iter()
                        .position(|b| draw::hotkey_of(b).is_some_and(|h| draw::same_letter(h, c)));
                    if let Some(i) = hit {
                        return self.press(i);
                    }
                } else if in_input {
                    self.edit(key);
                }
            }
            _ if in_input => self.edit(key),
            _ => {}
        }
        DialogResult::Open
    }

    fn edit(&mut self, key: KeyEvent) {
        let Body::Input { line, selected, .. } = &mut self.body else {
            return;
        };
        if !line.clone().key(key) {
            return;
        }
        if std::mem::take(selected) {
            match key.code {
                KeyCode::Char(c) if c != 'y' || !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    line.clear();
                }
                KeyCode::Backspace | KeyCode::Delete => return line.clear(),
                _ => {}
            }
        }
        line.key(key);
    }

    pub fn paste(&mut self, pasted: &str) {
        if let Body::Input { line, selected, .. } = &mut self.body {
            if std::mem::take(selected) {
                line.clear();
            }
            line.insert(pasted);
            self.focus = Focus::Input;
        }
    }

    fn palette(&self) -> Palette {
        if self.warning {
            Palette {
                base: theme::WARN,
                hotkey: theme::WARN_HOTKEY,
                current: theme::WARN_BUTTON_CURRENT,
                current_hotkey: theme::WARN_BUTTON_CURRENT,
            }
        } else {
            Palette {
                base: theme::DIALOG,
                hotkey: theme::DIALOG_HOTKEY,
                current: theme::DIALOG_BUTTON_CURRENT,
                current_hotkey: theme::DIALOG_BUTTON_CURRENT_HOTKEY,
            }
        }
    }

    /// Width of the box, borders included, before clipping to the screen.
    fn wanted_width(&self) -> usize {
        let buttons: usize = self.buttons.iter().map(|b| button_width(b) + 1).sum();
        let inner = buttons.saturating_sub(1).max(text::width(&self.title) + 2);
        match &self.body {
            Body::Message(lines) => {
                let inner = lines.iter().map(|l| text::width(l)).fold(inner, usize::max);
                (inner + 4).min(WIDE + 20)
            }
            _ => (inner + 4).max(WIDE),
        }
    }

    /// Buttons split into rows that fit `width` columns.
    fn button_rows(&self, width: usize) -> Vec<Vec<usize>> {
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut used = 0;
        for (i, b) in self.buttons.iter().enumerate() {
            let w = button_width(b);
            match rows.last_mut() {
                Some(row) if used + 1 + w <= width => {
                    row.push(i);
                    used += 1 + w;
                }
                _ => {
                    rows.push(vec![i]);
                    used = w;
                }
            }
        }
        rows
    }

    /// Body rows cut down to `max`, never dropping the input line.
    fn body_rows(&self, width: usize, max: usize) -> Vec<Row<'_>> {
        let texts = |lines: &[String], center| -> Vec<Row<'_>> {
            lines
                .iter()
                .flat_map(|l| wrap(l, width))
                .map(|text| Row::Text { text, center })
                .collect()
        };
        let mut rows = match &self.body {
            Body::Message(lines) => texts(lines, true),
            Body::Input { prompt, line, selected } => {
                let mut rows = texts(std::slice::from_ref(prompt), false);
                rows.truncate(max.saturating_sub(1));
                rows.push(Row::Input(line, *selected));
                rows
            }
            Body::Progress { verb, progress } => progress_rows(verb, progress, width),
        };
        rows.truncate(max);
        rows
    }

    fn layout(&self, area: Rect) -> Option<Layout<'_>> {
        let mx = if area.width >= 24 { MARGIN.0 } else { 0 };
        let my = if area.height >= 9 { MARGIN.1 } else { 0 };
        let width = self.wanted_width().min(usize::from(area.width - 2 * mx)) as u16;
        if width < 2 || area.height < 2 {
            return None;
        }
        let room = usize::from(area.height - 2 * my - 2);
        // One column of padding inside each border, when there is space for it.
        let pad = u16::from(width >= 6);
        let text_width = usize::from(width - 2 - 2 * pad);
        let mut rows = self.button_rows(text_width);
        rows.truncate(room);
        let spare = usize::from(room > rows.len() + 1);
        let body = self.body_rows(text_width, room - rows.len() - spare);
        let divided = !body.is_empty() && spare == 1;
        let height = (body.len() + usize::from(divided) + rows.len() + 2) as u16;

        let (outer_width, outer_height) = (width + 2 * mx, height + 2 * my);
        let outer = Rect::new(
            area.x + (area.width - outer_width) / 2,
            area.y + area.height.saturating_sub(outer_height) / 2,
            outer_width,
            outer_height,
        )
        .intersection(area);
        let rect = Rect::new(outer.x + mx, outer.y + my, width, height);
        let x = rect.x + 1 + pad;
        let mut y = rect.y + 1 + body.len() as u16;
        let divider = divided.then_some(y);
        y += u16::from(divided);
        let mut buttons = Vec::new();
        for row in rows {
            let total: usize = row.iter().map(|&i| button_width(&self.buttons[i]) + 1).sum();
            let mut bx = x + (text_width.saturating_sub(total - 1) / 2) as u16;
            for i in row {
                let left = text_width.saturating_sub(usize::from(bx - x));
                let w = button_width(&self.buttons[i]).min(left) as u16;
                buttons.push((i, Rect::new(bx, y, w, 1)));
                bx += w + 1;
            }
            y += 1;
        }
        Some(Layout { outer, rect, body, x, width: text_width, divider, buttons })
    }

    /// Left click presses a button or places the cursor. `area` is the one given
    /// to `draw`; clicks elsewhere leave the dialog open.
    pub fn mouse(&mut self, area: Rect, event: MouseEvent) -> DialogResult {
        if event.kind != MouseEventKind::Down(MouseButton::Left) {
            return DialogResult::Open;
        }
        let at = Position::new(event.column, event.row);
        let Some(layout) = self.layout(area) else {
            return DialogResult::Open;
        };
        let button = layout.buttons.iter().find(|(_, r)| r.contains(at));
        let button = button.map(|&(i, _)| i);
        let field = layout.input_field().filter(|r| r.contains(at));
        if let Some(i) = button {
            self.focus = Focus::Button(i);
            return self.press(i);
        }
        if let (Some(field), Body::Input { line, selected, .. }) = (field, &mut self.body) {
            line.click(usize::from(at.x - field.x), usize::from(field.width));
            *selected = false;
            self.focus = Focus::Input;
        }
        DialogResult::Open
    }

    /// Draw over `area` and return the text cursor position, if any.
    pub fn draw(&self, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
        let layout = self.layout(area.intersection(buf.area))?;
        let Layout { outer, rect, x, width, .. } = layout;
        let p = self.palette();
        draw::shadow(buf, outer);
        draw::clear(buf, outer, p.base);
        draw::frame(buf, rect, p.base);
        let inner = usize::from(rect.width - 2);
        if inner > 2 && !self.title.is_empty() {
            let title = format!(" {} ", draw::shorten(&self.title, inner - 2));
            draw::centered(buf, rect.x + 1, rect.y, inner, &title, p.base);
        }

        let mut cursor = None;
        for (y, row) in (rect.y + 1..).zip(&layout.body) {
            match row {
                Row::Text { text, center: true } => {
                    draw::centered(buf, x, y, width, text, p.base);
                }
                Row::Text { text, .. } => {
                    draw::put(buf, x, y, text, width, p.base);
                }
                Row::Input(line, selected) => {
                    let field = Rect::new(x, y, width as u16, 1);
                    let at = line.draw(field, buf, theme::DIALOG_INPUT);
                    if *selected {
                        // Show what typing will replace.
                        let used = text::width(line.text()).min(width) as u16;
                        let marked = Rect { width: used, ..field };
                        buf.set_style(marked.intersection(buf.area), theme::MENU_CURRENT);
                    }
                    if self.focus == Focus::Input {
                        cursor = at;
                    }
                }
            }
        }
        if let Some(y) = layout.divider {
            draw::divider(buf, rect, y, p.base);
        }
        for (i, r) in layout.buttons {
            let (style, hot) = if self.focus == Focus::Button(i) {
                (p.current, p.current_hotkey)
            } else {
                (p.base, p.hotkey)
            };
            let label = button_text(&self.buttons[i], i == 0);
            draw::label(buf, r.x, r.y, &label, usize::from(r.width), style, hot);
        }
        cursor
    }
}
