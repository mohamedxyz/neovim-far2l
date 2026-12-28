use crate::{draw, input::Prefilled, strings, theme};
use crossterm::event::{MouseButton, MouseEventKind};
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, Progress, text};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
};
use std::path::Path;

/// Width of the box for dialogs that hold an input line or progress bars.
pub(crate) const WIDE: usize = 70;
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
    Input { prompt: String, input: Prefilled },
    Progress { verb: String, progress: Progress },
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
    Input(&'a Prefilled),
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

pub(crate) struct Palette {
    pub base: Style,
    pub hotkey: Style,
    pub current: Style,
    pub current_hotkey: Style,
}

pub(crate) const PLAIN: Palette = Palette {
    base: theme::DIALOG,
    hotkey: theme::DIALOG_HOTKEY,
    current: theme::DIALOG_BUTTON_CURRENT,
    current_hotkey: theme::DIALOG_BUTTON_CURRENT_HOTKEY,
};

const WARNING: Palette = Palette {
    base: theme::WARN,
    hotkey: theme::WARN_HOTKEY,
    current: theme::WARN_BUTTON_CURRENT,
    current_hotkey: theme::WARN_BUTTON_CURRENT,
};

/// How much of the screen a dialog gets.
pub(crate) struct Space {
    /// Width of the double-line box.
    pub width: u16,
    /// Rows available between its top and bottom borders.
    pub room: usize,
    /// One column of padding inside each border, when there is space for it.
    pub pad: u16,
    margin: (u16, u16),
}

impl Space {
    /// `None` if not even a box fits.
    pub fn new(area: Rect, wanted: usize) -> Option<Self> {
        let mx = if area.width >= 24 { MARGIN.0 } else { 0 };
        let my = if area.height >= 9 { MARGIN.1 } else { 0 };
        let width = wanted.min(usize::from(area.width - 2 * mx)) as u16;
        if width < 2 || area.height < 2 {
            return None;
        }
        let room = usize::from(area.height - 2 * my - 2);
        Some(Space { width, room, pad: u16::from(width >= 6), margin: (mx, my) })
    }

    pub fn text_width(&self) -> usize {
        usize::from(self.width - 2 - 2 * self.pad)
    }

    /// Centre a box `height` rows high: the box with its margin, and the box.
    pub fn place(&self, area: Rect, height: u16) -> (Rect, Rect) {
        let (mx, my) = self.margin;
        let (outer_width, outer_height) = (self.width + 2 * mx, height + 2 * my);
        let outer = Rect::new(
            area.x + (area.width - outer_width) / 2,
            area.y + area.height.saturating_sub(outer_height) / 2,
            outer_width,
            outer_height,
        )
        .intersection(area);
        (outer, Rect::new(outer.x + mx, outer.y + my, self.width, height))
    }
}

/// Shadow, background, double-line box and title.
pub(crate) fn draw_box(buf: &mut Buffer, outer: Rect, rect: Rect, title: &str, style: Style) {
    draw::shadow(buf, outer);
    draw::clear(buf, outer, style);
    draw::frame(buf, rect, style);
    draw::title(buf, rect, title, style);
}

fn button_text(label: &str, default: bool) -> String {
    if default { format!("{{ {label} }}") } else { format!("[ {label} ]") }
}

fn button_width(label: &str) -> usize {
    text::width(&draw::mnemonic(label).0) + 4
}

/// Columns the buttons take side by side.
pub(crate) fn buttons_width(buttons: &[String]) -> usize {
    buttons.iter().map(|b| button_width(b) + 1).sum::<usize>().saturating_sub(1)
}

/// Buttons split into rows that fit `width` columns.
pub(crate) fn button_rows(buttons: &[String], width: usize) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0;
    for (i, b) in buttons.iter().enumerate() {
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

/// Centre each row of buttons in the text column starting at (x, y).
pub(crate) fn place_buttons(
    buttons: &[String],
    rows: Vec<Vec<usize>>,
    x: u16,
    y: u16,
    width: usize,
) -> Vec<(usize, Rect)> {
    let mut places = Vec::new();
    for (y, row) in (y..).zip(rows) {
        let total: usize = row.iter().map(|&i| button_width(&buttons[i]) + 1).sum();
        let mut bx = x + (width.saturating_sub(total - 1) / 2) as u16;
        for i in row {
            let left = width.saturating_sub(usize::from(bx - x));
            let w = button_width(&buttons[i]).min(left) as u16;
            places.push((i, Rect::new(bx, y, w, 1)));
            bx += w + 1;
        }
    }
    places
}

/// Button 0 wears the braces of the default.
pub(crate) fn draw_buttons(
    buf: &mut Buffer,
    buttons: &[String],
    places: &[(usize, Rect)],
    focused: Option<usize>,
    p: &Palette,
) {
    for &(i, r) in places {
        let (style, hot) =
            if focused == Some(i) { (p.current, p.current_hotkey) } else { (p.base, p.hotkey) };
        let label = button_text(&buttons[i], i == 0);
        draw::label(buf, r.x, r.y, &label, usize::from(r.width), style, hot);
    }
}

/// The button with this hotkey.
pub(crate) fn button_of(buttons: &[String], c: char) -> Option<usize> {
    buttons.iter().position(|b| draw::hotkey_of(b).is_some_and(|h| draw::same_letter(h, c)))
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
        let body = Body::Input { prompt: prompt.to_owned(), input: Prefilled::new(value) };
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
            Body::Input { input, .. } => input.text().to_owned(),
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
                    if let Some(i) = button_of(&self.buttons, c) {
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
        if let Body::Input { input, .. } = &mut self.body {
            input.key(key);
        }
    }

    pub fn paste(&mut self, pasted: &str) {
        if let Body::Input { input, .. } = &mut self.body {
            input.paste(pasted);
            self.focus = Focus::Input;
        }
    }

    fn palette(&self) -> &'static Palette {
        if self.warning { &WARNING } else { &PLAIN }
    }

    /// Width of the box, borders included, before clipping to the screen.
    fn wanted_width(&self) -> usize {
        let inner = buttons_width(&self.buttons).max(text::width(&self.title) + 2);
        match &self.body {
            Body::Message(lines) => {
                let inner = lines.iter().map(|l| text::width(l)).fold(inner, usize::max);
                (inner + 4).min(WIDE + 20)
            }
            _ => (inner + 4).max(WIDE),
        }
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
            Body::Input { prompt, input } => {
                let mut rows = texts(std::slice::from_ref(prompt), false);
                rows.truncate(max.saturating_sub(1));
                rows.push(Row::Input(input));
                rows
            }
            Body::Progress { verb, progress } => progress_rows(verb, progress, width),
        };
        rows.truncate(max);
        rows
    }

    fn layout(&self, area: Rect) -> Option<Layout<'_>> {
        let space = Space::new(area, self.wanted_width())?;
        let (room, text_width) = (space.room, space.text_width());
        let mut rows = button_rows(&self.buttons, text_width);
        rows.truncate(room);
        let spare = usize::from(room > rows.len() + 1);
        let body = self.body_rows(text_width, room - rows.len() - spare);
        let divided = !body.is_empty() && spare == 1;
        let height = (body.len() + usize::from(divided) + rows.len() + 2) as u16;

        let (outer, rect) = space.place(area, height);
        let x = rect.x + 1 + space.pad;
        let y = rect.y + 1 + body.len() as u16;
        let divider = divided.then_some(y);
        let buttons = place_buttons(&self.buttons, rows, x, y + u16::from(divided), text_width);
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
        if let (Some(field), Body::Input { input, .. }) = (field, &mut self.body) {
            input.click(usize::from(at.x - field.x), usize::from(field.width));
            self.focus = Focus::Input;
        }
        DialogResult::Open
    }

    /// Draw over `area` and return the text cursor position, if any.
    pub fn draw(&self, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
        let layout = self.layout(area.intersection(buf.area))?;
        let Layout { outer, rect, x, width, .. } = layout;
        let p = self.palette();
        draw_box(buf, outer, rect, &self.title, p.base);

        let mut cursor = None;
        for (y, row) in (rect.y + 1..).zip(&layout.body) {
            match row {
                Row::Text { text, center: true } => {
                    draw::centered(buf, x, y, width, text, p.base);
                }
                Row::Text { text, .. } => {
                    draw::put(buf, x, y, text, width, p.base);
                }
                Row::Input(input) => {
                    let at = input.draw(Rect::new(x, y, width as u16, 1), buf);
                    if self.focus == Focus::Input {
                        cursor = at;
                    }
                }
            }
        }
        if let Some(y) = layout.divider {
            draw::divider(buf, rect, y, p.base);
        }
        let focused = match self.focus {
            Focus::Button(i) => Some(i),
            Focus::Input => None,
        };
        draw_buttons(buf, &self.buttons, &layout.buttons, focused, p);
        cursor
    }
}
