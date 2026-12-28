use crate::{InputLine, draw, keybar, panel, preview, strings, theme};
use nfar_core::{CellGrid, GridCell, KeyModifiers, PanelState, Preview, Rgb, Side, text};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

/// Everything the main screen shows, borrowed from the application.
pub struct ScreenView<'a> {
    pub panels: [&'a PanelState; 2],
    /// Left and right panel visibility.
    pub visible: [bool; 2],
    pub active: Side,
    pub command_line: &'a InputLine,
    /// Shell output shown where panels are hidden.
    pub shell: Option<&'a CellGrid>,
    /// The quick view, and how far it is scrolled, in place of the inactive panel.
    pub preview: Option<(&'a Preview, usize)>,
    pub modifiers: KeyModifiers,
    /// Keybar labels, where they are not the usual ones.
    pub labels: Option<&'a [&'a str; 12]>,
    /// `HH:MM` for the corner clock, and anything to say before it. Passed in so tests are repeatable.
    pub clock: &'a str,
}

/// Areas of the left and right panels within `area`.
pub fn panel_areas(area: Rect) -> [Rect; 2] {
    // The command line and keybar sit below. The left panel takes an odd column.
    let height = area.height.saturating_sub(2);
    let left = area.width.div_ceil(2);
    [
        Rect::new(area.x, area.y, left, height),
        Rect::new(area.x + left, area.y, area.width - left, height),
    ]
}

/// Draw the whole main screen and return the text cursor position.
pub fn draw_screen(area: Rect, buf: &mut Buffer, view: &ScreenView) -> Option<(u16, u16)> {
    let area = area.intersection(buf.area);
    if area.is_empty() {
        return None;
    }
    draw::clear(buf, area, theme::COMMAND_LINE);
    let above_keys = Rect { height: area.height - 1, ..area };
    let shell_cursor = view.shell.and_then(|grid| draw_grid(above_keys, buf, grid));
    let areas = panel_areas(area);
    for side in [Side::Left, Side::Right] {
        let i = side.index();
        if view.visible[i] {
            let reserve =
                if side == Side::Right { text::width(view.clock).saturating_sub(1) } else { 0 };
            let active = side == view.active;
            match view.preview.filter(|_| !active) {
                Some((shown, scroll)) => {
                    preview::draw_reserving(areas[i], buf, shown, scroll, reserve);
                }
                None => panel::draw_reserving(areas[i], buf, view.panels[i], active, reserve),
            }
        }
    }
    if view.visible[1] && areas[1].height > 0 {
        let width = text::width(view.clock);
        if width <= usize::from(areas[1].width) {
            let x = area.right() - width as u16;
            draw::put(buf, x, area.y, view.clock, width, theme::CLOCK);
        }
    }
    let keys = Rect::new(area.x, area.bottom() - 1, area.width, 1);
    match view.labels {
        Some(labels) => keybar::draw_labels(keys, buf, *labels),
        None => keybar::draw(keys, buf, view.modifiers),
    }
    // With both panels hidden the shell has the screen and draws its own prompt.
    if view.visible == [false; 2] {
        return shell_cursor;
    }
    if area.height < 2 {
        return None;
    }
    let row = Rect::new(area.x, area.bottom() - 2, area.width, 1);
    command_line(row, buf, view)
}

fn command_line(row: Rect, buf: &mut Buffer, view: &ScreenView) -> Option<(u16, u16)> {
    draw::clear(buf, row, theme::COMMAND_LINE);
    let half = usize::from(row.width / 2);
    let dir = &view.panels[view.active.index()].dir;
    let max = half.saturating_sub(strings::PROMPT_SUFFIX.len());
    let path = draw::shorten_start(&text::display_name(dir.as_os_str()), max);
    let prompt = format!("{path}{}", strings::PROMPT_SUFFIX);
    let used = draw::put(buf, row.x, row.y, &prompt, half, theme::COMMAND_LINE) as u16;
    let mark = row.right() - 1;
    draw::put(buf, mark, row.y, strings::HISTORY_MARK, 1, theme::COMMAND_LINE);
    let width = (row.width - used).saturating_sub(1);
    let field = Rect::new(row.x + used, row.y, width, 1);
    view.command_line.draw(field, buf, theme::COMMAND_LINE)
}

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

fn cell_style(c: &GridCell) -> Style {
    let mut modifiers = Modifier::empty();
    modifiers.set(Modifier::BOLD, c.bold);
    modifiers.set(Modifier::ITALIC, c.italic);
    modifiers.set(Modifier::UNDERLINED, c.underline);
    modifiers.set(Modifier::CROSSED_OUT, c.strikethrough);
    Style::new().fg(rgb(c.fg)).bg(rgb(c.bg)).add_modifier(modifiers)
}

/// Blit an nvim or shell grid. Returns the cursor position on screen.
pub fn draw_grid(area: Rect, buf: &mut Buffer, grid: &CellGrid) -> Option<(u16, u16)> {
    let area = area.intersection(buf.area);
    let (width, height) = (area.width.min(grid.width), area.height.min(grid.height));
    for y in 0..height {
        draw::split_wide(buf, area.x, area.y + y);
        // Cells still covered by the wide character to the left.
        let mut covered = 0;
        for x in 0..width {
            let Some(c) = grid.get(x, y) else { continue };
            let w = text::width(&c.text);
            let fits = w <= usize::from(width - x) && !c.text.chars().any(char::is_control);
            let symbol = if covered > 0 || w == 0 || !fits { " " } else { &c.text };
            covered = if covered > 0 {
                covered - 1
            } else if fits {
                w.saturating_sub(1)
            } else {
                0
            };
            let cell = &mut buf[(area.x + x, area.y + y)];
            cell.reset();
            cell.set_symbol(symbol).set_style(cell_style(c));
        }
    }
    let (x, y) = grid.cursor?;
    (x < width && y < height).then(|| (area.x + x, area.y + y))
}
