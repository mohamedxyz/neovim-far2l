use crate::{clock, draw, strings, theme};
use nfar_core::{FileEntry, FileKind, PanelState, SortMode, ViewMode, text};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::path::Path;

/// Top border, column titles, divider, status row and bottom border.
const CHROME: u16 = 5;
/// Full view's size, date and time columns.
const DETAILS: [(usize, &str); 3] =
    [(6, strings::COL_SIZE), (8, strings::COL_DATE), (5, strings::COL_TIME)];

/// Rows available to one column of names in a panel of this height.
pub fn rows(height: u16) -> usize {
    usize::from(height.saturating_sub(CHROME))
}

struct Column {
    x: u16,
    width: usize,
}

/// Name columns, and whether the size, date and time columns follow them.
fn columns(area: Rect, view: ViewMode) -> (Vec<Column>, bool) {
    let inner = usize::from(area.width.saturating_sub(2));
    let start = area.x.saturating_add(1);
    if view == ViewMode::Full {
        let taken: usize = DETAILS.iter().map(|(w, _)| w + 1).sum();
        let details = inner >= taken + 4;
        let width = if details { inner - taken } else { inner };
        return (vec![Column { x: start, width }], details);
    }
    // Narrow panels drop columns rather than show empty slivers.
    let n = view.columns().min(inner.div_ceil(2)).max(1);
    let width = inner.saturating_sub(n - 1) / n;
    let mut x = start;
    let cols = (0..n)
        .map(|i| {
            let w = if i + 1 == n { inner.saturating_sub((width + 1) * (n - 1)) } else { width };
            let col = Column { x, width: w };
            x = x.saturating_add(w as u16 + 1);
            col
        })
        .collect();
    (cols, false)
}

/// Entry index under a screen position, for the mouse.
pub fn hit(area: Rect, state: &PanelState, x: u16, y: u16) -> Option<usize> {
    let rows = rows(area.height);
    let row = usize::from(y.checked_sub(area.y.checked_add(2)?)?);
    if row >= rows || x <= area.x || x >= area.right().saturating_sub(1) {
        return None;
    }
    let (cols, details) = columns(area, state.view);
    let col = if details {
        0
    } else {
        cols.iter().position(|c| x >= c.x && usize::from(x - c.x) < c.width)?
    };
    let i = state.top.saturating_add(col * rows + row);
    (i < state.entries.len()).then_some(i)
}

pub fn draw(area: Rect, buf: &mut Buffer, state: &PanelState, active: bool) {
    draw_reserving(area, buf, state, active, 0);
}

/// `reserve` columns at the right of the top border belong to someone else.
pub(crate) fn draw_reserving(
    area: Rect,
    buf: &mut Buffer,
    state: &PanelState,
    active: bool,
    reserve: usize,
) {
    draw::clear(buf, area, theme::PANEL);
    if area.width < 2 || area.height < 2 {
        return;
    }
    draw::frame(buf, area, theme::PANEL);
    title(area, buf, &state.dir, active, reserve);
    if area.height < 3 {
        return;
    }
    let (cols, details) = columns(area, state.view);
    header(area, buf, state, &cols, details);
    names(area, buf, state, active, &cols, details);
    if area.height >= CHROME {
        status(area, buf, state, &cols, details);
    }
    totals(area, buf, state);
}

fn title(area: Rect, buf: &mut Buffer, dir: &Path, active: bool, reserve: usize) {
    let inner = usize::from(area.width - 2);
    let max = inner.saturating_sub(4);
    if max == 0 {
        return;
    }
    let mut name = draw::shorten(&text::display_name(dir.as_os_str()), max);
    let mut pad = inner.saturating_sub(text::width(&name) + 2) / 2;
    let room = inner.saturating_sub(reserve);
    if pad + text::width(&name) + 2 > room {
        name = draw::shorten(&name, room.saturating_sub(3));
        pad = room.saturating_sub(text::width(&name) + 2) / 2;
    }
    let style = if active { theme::PANEL_TITLE_ACTIVE } else { theme::PANEL_TITLE };
    let x = area.x + 1 + pad as u16;
    draw::put(buf, x, area.y, &format!(" {name} "), room, style);
}

fn sort_letter(state: &PanelState) -> String {
    let c = match state.sort {
        SortMode::Name => 'n',
        SortMode::Extension => 'x',
        SortMode::Modified => 'm',
        SortMode::Size => 's',
        SortMode::Unsorted => 'u',
    };
    if state.reverse { c.to_ascii_uppercase() } else { c }.to_string()
}

/// `│` at every column boundary on row `y`, or another glyph.
fn separators(buf: &mut Buffer, y: u16, cols: &[Column], details: bool, glyph: &str, style: Style) {
    for c in &cols[..cols.len() - 1] {
        draw::put(buf, c.x + c.width as u16, y, glyph, 1, style);
    }
    if details {
        let mut x = cols[0].x + cols[0].width as u16;
        for (w, _) in DETAILS {
            draw::put(buf, x, y, glyph, 1, style);
            x += w as u16 + 1;
        }
    }
}

fn header(area: Rect, buf: &mut Buffer, state: &PanelState, cols: &[Column], details: bool) {
    let y = area.y + 1;
    let style = theme::PANEL_COLUMN_TITLE;
    separators(buf, y, cols, details, "│", theme::PANEL);
    for c in cols {
        draw::centered(buf, c.x, y, c.width, strings::COL_NAME, style);
    }
    if details {
        let mut x = cols[0].x + cols[0].width as u16 + 1;
        for (w, name) in DETAILS {
            draw::centered(buf, x, y, w, name, style);
            x += w as u16 + 1;
        }
    }
    if cols[0].width > 0 {
        draw::put(buf, cols[0].x, y, &sort_letter(state), 1, style);
    }
}

fn entry_style(e: &FileEntry, selected: bool, cursor: bool) -> Style {
    let base = if selected {
        theme::PANEL_SELECTED
    } else if e.is_hidden() {
        theme::PANEL_HIDDEN
    } else if e.is_parent() {
        theme::PANEL
    } else if e.is_dir {
        theme::PANEL_DIR
    } else if e.is_executable() && e.kind == FileKind::File {
        theme::PANEL_EXEC
    } else {
        theme::PANEL
    };
    if !cursor {
        base
    } else if base == theme::PANEL || base == theme::PANEL_HIDDEN {
        theme::PANEL_CURSOR
    } else {
        // Highlighted files keep their text colour under the cursor.
        base.bg(theme::PANEL_CURSOR.bg.unwrap_or_default())
    }
}

/// Far lines extensions up in the full view.
fn align_extension(e: &FileEntry, name: String, width: usize) -> String {
    if e.is_dir {
        return name;
    }
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && text::width(ext) <= 4
                && text::width(&name) <= width =>
        {
            let gap = width - text::width(stem) - text::width(ext);
            format!("{stem}{:gap$}{ext}", "")
        }
        _ => name,
    }
}

/// Exact while it fits, then in K, M, G and so on.
fn size_in(size: u64, width: usize) -> String {
    let mut out = size.to_string();
    let mut n = size;
    for unit in ["K", "M", "G", "T", "P", "E"] {
        if out.len() <= width {
            break;
        }
        n /= 1024;
        out = format!("{n} {unit}");
    }
    out
}

fn kind_label(e: &FileEntry) -> Option<&'static str> {
    match e.kind {
        FileKind::Parent => Some(strings::SIZE_UP),
        FileKind::Symlink => Some(strings::SIZE_SYMLINK),
        _ => e.is_dir.then_some(strings::SIZE_FOLDER),
    }
}

fn names(
    area: Rect,
    buf: &mut Buffer,
    state: &PanelState,
    active: bool,
    cols: &[Column],
    details: bool,
) {
    let rows = rows(area.height);
    for row in 0..rows {
        let y = area.y + 2 + row as u16;
        separators(buf, y, cols, details, "│", theme::PANEL);
    }
    for (c, col) in cols.iter().enumerate() {
        for row in 0..rows {
            let i = state.top.saturating_add(c * rows + row);
            let Some(e) = state.entries.get(i) else {
                continue;
            };
            let y = area.y + 2 + row as u16;
            let cursor = active && i == state.cursor;
            let style = entry_style(e, state.is_selected(&e.name), cursor);
            if cursor {
                // The full view's bar spans its columns, separators included.
                let span = if details { usize::from(area.width - 2) } else { col.width };
                draw::run(buf, col.x, y, " ", span, style);
                if details {
                    separators(buf, y, cols, details, "│", style);
                }
            }
            let mut name = text::display_name(&e.name);
            if details {
                name = align_extension(e, name, col.width);
            }
            draw::put(buf, col.x, y, &name, col.width, style);
            if text::width(&name) > col.width && col.width > 0 {
                let x = col.x + col.width as u16;
                draw::put(buf, x, y, "}", 1, theme::PANEL_SELECTED);
            }
            if details {
                detail_cells(buf, col.x + col.width as u16 + 1, y, e, style);
            }
        }
    }
}

fn detail_cells(buf: &mut Buffer, mut x: u16, y: u16, e: &FileEntry, style: Style) {
    let [(size_w, _), (date_w, _), (time_w, _)] = DETAILS;
    let size = match kind_label(e) {
        Some(label) => text::clip(label, size_w).to_owned(),
        None => format!("{:>size_w$}", size_in(e.size, size_w)),
    };
    draw::put(buf, x, y, &size, size_w, style);
    x += size_w as u16 + 1;
    if let Some((date, time)) = e.modified.and_then(clock::date_time) {
        draw::put(buf, x, y, &date, date_w, style);
        draw::put(buf, x + date_w as u16 + 1, y, &time, time_w, style);
    }
}

fn status(area: Rect, buf: &mut Buffer, state: &PanelState, cols: &[Column], details: bool) {
    let sep = area.bottom() - 3;
    let y = sep + 1;
    draw::divider(buf, area, sep, theme::PANEL);
    separators(buf, sep, cols, details, "┴", theme::PANEL);
    let Some(e) = state.current() else {
        return;
    };
    let inner = usize::from(area.width - 2);
    let size = match kind_label(e) {
        Some(label) => label.to_owned(),
        None => format!("{:>6}", size_in(e.size, 12)),
    };
    let (date, time) =
        e.modified.and_then(clock::date_time).unwrap_or_else(|| (" ".repeat(8), " ".repeat(5)));
    let right = format!("{size} {date} {time}");
    let name = text::display_name(&e.name);
    let x = area.x + 1;
    match inner.checked_sub(text::width(&right) + 1) {
        Some(room) if room >= 4 => {
            draw::put(buf, x, y, &name, room, theme::PANEL);
            if text::width(&name) > room {
                draw::put(buf, x + room as u16, y, "}", 1, theme::PANEL_SELECTED);
            }
            let rx = area.right() - 1 - text::width(&right) as u16;
            draw::put(buf, rx, y, &right, inner, theme::PANEL);
        }
        _ => {
            draw::put(buf, x, y, &name, inner, theme::PANEL);
        }
    }
}

fn totals(area: Rect, buf: &mut Buffer, state: &PanelState) {
    let selecting = !state.selected.is_empty();
    let (bytes, files) = state
        .entries
        .iter()
        .filter(|e| !e.is_parent())
        .filter(|e| if selecting { state.is_selected(&e.name) } else { !e.is_dir })
        .fold((0u64, 0), |(bytes, files), e| {
            let size = if e.is_dir { 0 } else { e.size };
            (bytes.saturating_add(size), files + 1)
        });
    let line = format!(" {} ", strings::totals(&draw::grouped(bytes), files));
    let style = if selecting { theme::PANEL_TOTAL_SELECTED } else { theme::PANEL };
    let inner = usize::from(area.width - 2);
    draw::centered(buf, area.x + 1, area.bottom() - 1, inner, &line, style);
}
