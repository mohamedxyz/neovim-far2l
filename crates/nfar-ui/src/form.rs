//! A dialog with several fields.

use crate::dialog::{self, PLAIN, Space, WIDE};
use crate::{draw, input::Prefilled};
use crossterm::event::{MouseButton, MouseEventKind};
use nfar_core::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, text};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    /// Label above, and an input line with this value.
    Text { label: String, value: String },
    /// `[x] label`. A `&` in the label marks its hotkey (Alt+letter).
    Check { label: String, on: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormResult {
    Open,
    /// The button pressed; read the values with `fields`. Enter in a field presses button 0.
    Button(usize),
    Cancelled,
}

#[derive(Debug, Clone)]
enum Control {
    Text { label: String, input: Prefilled },
    Check { label: String, on: bool },
}

/// One row above the buttons, with the index of its field.
#[derive(Debug, Clone, Copy)]
enum Row {
    Label(usize),
    Input(usize),
    Check(usize),
}

/// Where everything goes, shared by drawing and the mouse.
struct Layout {
    /// The box with its margin.
    outer: Rect,
    /// The double-line box.
    rect: Rect,
    /// The fields' visible rows and where each one is.
    rows: Vec<(Row, Rect)>,
    divider: Option<u16>,
    buttons: Vec<(usize, Rect)>,
}

/// Looks and behaves like `Dialog`, in the same colours.
#[derive(Debug, Clone)]
pub struct Form {
    title: String,
    controls: Vec<Control>,
    buttons: Vec<String>,
    /// The fields come first, then the buttons.
    focus: usize,
}

fn check_text(label: &str, on: bool) -> String {
    format!("[{}] {label}", if on { 'x' } else { ' ' })
}

fn check_width(label: &str) -> usize {
    text::width(&draw::mnemonic(&check_text(label, false)).0)
}

impl Form {
    /// The first field has the focus.
    pub fn new(title: &str, fields: Vec<Field>, buttons: &[&str]) -> Self {
        let controls = fields
            .into_iter()
            .map(|f| match f {
                Field::Text { label, value } => {
                    Control::Text { label, input: Prefilled::new(&value) }
                }
                Field::Check { label, on } => Control::Check { label, on },
            })
            .collect();
        let buttons = buttons.iter().map(|b| (*b).to_owned()).collect();
        Form { title: title.to_owned(), controls, buttons, focus: 0 }
    }

    /// The fields with their current values, in the order given to `new`.
    pub fn fields(&self) -> Vec<Field> {
        self.controls
            .iter()
            .map(|c| match c {
                Control::Text { label, input } => {
                    Field::Text { label: label.clone(), value: input.text().to_owned() }
                }
                Control::Check { label, on } => Field::Check { label: label.clone(), on: *on },
            })
            .collect()
    }

    /// The button that has the focus.
    fn focused_button(&self) -> Option<usize> {
        self.focus.checked_sub(self.controls.len())
    }

    fn move_focus(&mut self, forward: bool) {
        let n = self.controls.len() + self.buttons.len();
        if n > 0 {
            self.focus = (self.focus + if forward { 1 } else { n - 1 }) % n;
        }
    }

    fn toggle(&mut self, i: usize) {
        if let Some(Control::Check { on, .. }) = self.controls.get_mut(i) {
            *on = !*on;
            self.focus = i;
        }
    }

    /// Alt+letter, or the letter alone when there is nowhere to type it.
    fn hotkey(&mut self, c: char, alt: bool) -> FormResult {
        let typing = self.controls.iter().any(|c| matches!(c, Control::Text { .. }));
        if typing && !alt {
            return FormResult::Open;
        }
        let check = self.controls.iter().position(|control| match control {
            Control::Check { label, .. } => {
                draw::hotkey_of(label).is_some_and(|h| draw::same_letter(h, c))
            }
            Control::Text { .. } => false,
        });
        if let Some(i) = check {
            self.toggle(i);
        } else if let Some(i) = dialog::button_of(&self.buttons, c) {
            return FormResult::Button(i);
        }
        FormResult::Open
    }

    /// Tab, Shift+Tab, Up and Down move between fields and buttons; Space toggles a check.
    pub fn key(&mut self, key: KeyEvent) -> FormResult {
        if key.kind == KeyEventKind::Release {
            return FormResult::Open;
        }
        let in_text = matches!(self.controls.get(self.focus), Some(Control::Text { .. }));
        match key.code {
            KeyCode::Esc => return FormResult::Cancelled,
            KeyCode::Enter => return FormResult::Button(self.focused_button().unwrap_or(0)),
            KeyCode::Tab => self.move_focus(!key.modifiers.contains(KeyModifiers::SHIFT)),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(false),
            KeyCode::Down => self.move_focus(true),
            KeyCode::Left if !in_text => self.move_focus(false),
            KeyCode::Right if !in_text => self.move_focus(true),
            KeyCode::Char(' ') if !in_text => match self.focused_button() {
                Some(i) => return FormResult::Button(i),
                None => self.toggle(self.focus),
            },
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let alt = key.modifiers.contains(KeyModifiers::ALT);
                if alt || !in_text {
                    return self.hotkey(c, alt);
                }
                self.edit(key);
            }
            _ => self.edit(key),
        }
        FormResult::Open
    }

    fn edit(&mut self, key: KeyEvent) {
        if let Some(Control::Text { input, .. }) = self.controls.get_mut(self.focus) {
            input.key(key);
        }
    }

    pub fn paste(&mut self, pasted: &str) {
        if let Some(Control::Text { input, .. }) = self.controls.get_mut(self.focus) {
            input.paste(pasted);
        }
    }

    fn wanted_width(&self) -> usize {
        let fields = self.controls.iter().map(|c| match c {
            Control::Text { label, .. } => text::width(label),
            Control::Check { label, .. } => check_width(label),
        });
        let inner = dialog::buttons_width(&self.buttons).max(text::width(&self.title) + 2);
        let inner = fields.fold(inner, usize::max);
        (inner + 4).clamp(WIDE, WIDE + 20)
    }

    fn all_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (i, control) in self.controls.iter().enumerate() {
            match control {
                Control::Text { .. } => rows.extend([Row::Label(i), Row::Input(i)]),
                Control::Check { .. } => rows.push(Row::Check(i)),
            }
        }
        rows
    }

    /// At most `max` rows, scrolled so that the focused field shows. On a
    /// button, that is the end of the fields.
    fn visible_rows(&self, max: usize) -> Vec<Row> {
        let mut rows = self.all_rows();
        let at = rows.iter().position(|r| match r {
            Row::Input(i) | Row::Check(i) => *i == self.focus,
            Row::Label(_) => false,
        });
        let end = at.map_or(rows.len(), |i| i + 1).max(max.min(rows.len()));
        rows.truncate(end);
        rows.split_off(end.saturating_sub(max))
    }

    fn layout(&self, area: Rect) -> Option<Layout> {
        let space = Space::new(area, self.wanted_width())?;
        let (room, width) = (space.room, space.text_width());
        let mut button_rows = dialog::button_rows(&self.buttons, width);
        // A field row matters more than the buttons on a very low screen.
        button_rows.truncate(room.saturating_sub(usize::from(!self.controls.is_empty())));
        let spare = usize::from(room > button_rows.len() + 1);
        let rows = self.visible_rows(room - button_rows.len() - spare);
        let divided = !rows.is_empty() && spare == 1;
        let height = (rows.len() + usize::from(divided) + button_rows.len() + 2) as u16;

        let (outer, rect) = space.place(area, height);
        let x = rect.x + 1 + space.pad;
        let y = rect.y + 1 + rows.len() as u16;
        let rows = (rect.y + 1..)
            .zip(rows)
            .map(|(y, row)| (row, Rect::new(x, y, width as u16, 1)))
            .collect();
        let divider = divided.then_some(y);
        let y = y + u16::from(divided);
        let buttons = dialog::place_buttons(&self.buttons, button_rows, x, y, width);
        Some(Layout { outer, rect, rows, divider, buttons })
    }

    /// `area` is the one given to `draw`.
    pub fn mouse(&mut self, area: Rect, event: MouseEvent) -> FormResult {
        if event.kind != MouseEventKind::Down(MouseButton::Left) {
            return FormResult::Open;
        }
        let at = Position::new(event.column, event.row);
        let Some(layout) = self.layout(area) else {
            return FormResult::Open;
        };
        if let Some(&(i, _)) = layout.buttons.iter().find(|(_, r)| r.contains(at)) {
            self.focus = self.controls.len() + i;
            return FormResult::Button(i);
        }
        let Some(&(row, rect)) = layout.rows.iter().find(|(_, r)| r.contains(at)) else {
            return FormResult::Open;
        };
        let column = usize::from(at.x - rect.x);
        match row {
            Row::Input(i) => {
                if let Control::Text { input, .. } = &mut self.controls[i] {
                    input.click(column, usize::from(rect.width));
                    self.focus = i;
                }
            }
            // Only the words themselves, not the blank rest of the row.
            Row::Check(i) => {
                if let Control::Check { label, .. } = &self.controls[i]
                    && column < check_width(label)
                {
                    self.toggle(i);
                }
            }
            Row::Label(_) => {}
        }
        FormResult::Open
    }

    /// Returns the text cursor position.
    pub fn draw(&self, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
        let layout = self.layout(area.intersection(buf.area))?;
        let p = &PLAIN;
        dialog::draw_box(buf, layout.outer, layout.rect, &self.title, p.base);
        let mut cursor = None;
        for &(row, rect) in &layout.rows {
            let (Row::Label(i) | Row::Input(i) | Row::Check(i)) = row;
            let width = usize::from(rect.width);
            let focused = self.focus == i;
            match (row, &self.controls[i]) {
                (Row::Label(_), Control::Text { label, .. }) => {
                    draw::put(buf, rect.x, rect.y, &draw::shorten(label, width), width, p.base);
                }
                (Row::Input(_), Control::Text { input, .. }) => {
                    let at = input.draw(rect, buf);
                    if focused {
                        cursor = at;
                    }
                }
                (Row::Check(_), Control::Check { label, on }) => {
                    let (style, hot) =
                        if focused { (p.current, p.current_hotkey) } else { (p.base, p.hotkey) };
                    let marked = check_text(label, *on);
                    draw::label(buf, rect.x, rect.y, &marked, width, style, hot);
                    // As in Far, the cursor sits inside the brackets.
                    if focused && width > 1 {
                        cursor = Some((rect.x + 1, rect.y));
                    }
                }
                _ => {}
            }
        }
        if let Some(y) = layout.divider {
            draw::divider(buf, layout.rect, y, p.base);
        }
        dialog::draw_buttons(buf, &self.buttons, &layout.buttons, self.focused_button(), p);
        cursor
    }
}
