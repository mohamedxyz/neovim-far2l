use crate::{clock, draw, strings, theme};
use nfar_core::{FileEntry, FileKind, Mark, PanelState, SortMode, ViewMode, text};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::ffi::OsStr;

/// Top border, column titles, divider, status row and bottom border.
const CHROME: u16 = 5;
/// Owner and group columns in the status row.
const OWNER: usize = 6;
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
    let dir = text::display_name(state.dir.as_os_str());
    title(area, buf, &dir, active, reserve);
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

/// The top border's title, shortened from the start.
pub(crate) fn title(area: Rect, buf: &mut Buffer, path: &str, active: bool, reserve: usize) {
    let inner = usize::from(area.width - 2);
    if inner < 5 {
        return;
    }
    let mut name = draw::shorten_start(path, inner - 4);
    let mut pad = (inner - text::width(&name) - 2) / 2;
    // Keep a stretch of border between the title and whatever is reserved.
    if reserve > 0 && pad + text::width(&name) + 2 >= inner.saturating_sub(reserve) {
        let room = inner.saturating_sub(reserve);
        name = draw::shorten_start(path, room.saturating_sub(4));
        pad = room.saturating_sub(text::width(&name) + 2) / 2;
    }
    let style = if active { theme::PANEL_TITLE_ACTIVE } else { theme::PANEL_TITLE };
    let x = area.x + 1 + pad as u16;
    let title = format!(" {name} ");
    draw::put(buf, x, area.y, &title, inner - pad, style);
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
            // A Git tree keeps the last two columns for a gap and the mark.
            let marked = !state.note.is_empty() && col.width > 2;
            let room = col.width - if marked { 2 } else { 0 };
            let mut name = text::display_name(&e.name);
            if details {
                name = align_extension(e, name, room);
            }
            draw::put(buf, col.x, y, &name, room, style);
            if let Some(&mark) = state.marks.get(&e.name).filter(|_| marked && !e.is_parent()) {
                let (symbol, style) = mark_cell(mark, cursor);
                draw::put(buf, col.x + col.width as u16 - 1, y, symbol, 1, style);
            }
            if text::width(&name) > room && col.width > 0 {
                let x = col.x + col.width as u16;
                draw::put(buf, x, y, "}", 1, theme::PANEL_SELECTED);
            }
            if details {
                detail_cells(buf, col.x + col.width as u16 + 1, y, e, style);
            }
        }
    }
}

fn mark_cell(mark: Mark, cursor: bool) -> (&'static str, Style) {
    let (symbol, style) = match mark {
        Mark::Conflict => return ("!", theme::MARK_CONFLICT),
        Mark::Modified => ("*", theme::MARK_MODIFIED),
        Mark::Staged => ("+", theme::MARK_STAGED),
        Mark::Untracked if cursor => return ("?", theme::MARK_UNTRACKED_CURSOR),
        Mark::Untracked => ("?", theme::MARK_UNTRACKED),
    };
    let bar = theme::PANEL_CURSOR.bg.filter(|_| cursor);
    (symbol, bar.map_or(style, |bg| style.bg(bg)))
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

/// The status row's text: name, owner and group, then size, date and time
/// unless the columns above already show them.
fn status_line(e: &FileEntry, width: usize, details: bool) -> String {
    let mut name = text::display_name(&e.name);
    if let (FileKind::Symlink, Some(target)) = (e.kind, &e.link_target) {
        name = format!("{name} ->{}", text::display_name(target.as_os_str()));
    }
    let owner = text::fit(&text::display_name(e.owner.as_ref()), OWNER);
    let group = text::fit(&text::display_name(e.group.as_ref()), OWNER);
    let mut rest = format!(" {owner} {group}");
    if !details {
        let [(size_w, _), (date_w, _), (time_w, _)] = DETAILS;
        let size = match kind_label(e) {
            Some(label) => text::fit(label, size_w),
            None => format!("{:>size_w$}", size_in(e.size, size_w)),
        };
        let (date, time) = e.modified.and_then(clock::date_time).unwrap_or_default();
        rest.push_str(&format!(" {size} {date:date_w$} {time:time_w$}"));
    }
    // Like Far, the name gives way first, down to its last column.
    let room = width.saturating_sub(text::width(&rest)).max(1);
    let name = text::fit(draw::tail(&name, room), room);
    format!("{name}{rest}")
}

fn status(area: Rect, buf: &mut Buffer, state: &PanelState, cols: &[Column], details: bool) {
    let sep = area.bottom() - 3;
    let inner = usize::from(area.width - 2);
    draw::divider(buf, area, sep, theme::PANEL);
    separators(buf, sep, cols, details, "┴", theme::PANEL);
    if !state.selected.is_empty() {
        let line = totals_line(
            state.entries.iter().filter(|e| !e.is_parent() && state.is_selected(&e.name)),
        );
        let style = theme::PANEL_TOTAL_SELECTED;
        draw::centered(buf, area.x + 1, sep, inner, &line, style);
    }
    if let Some(e) = state.current() {
        let line = status_line(e, inner, details);
        draw::put(buf, area.x + 1, sep + 1, &line, inner, theme::PANEL);
    }
}

fn totals_line<'a>(entries: impl Iterator<Item = &'a FileEntry>) -> String {
    let (bytes, files) =
        entries.fold((0u64, 0), |(bytes, files), e| (bytes.saturating_add(e.size), files + 1));
    format!(" {} ", strings::totals(&draw::grouped(bytes), files))
}

/// The fewest letters of a branch name that still tell which it is.
const NAME_KEPT: usize = 6;

/// `note` in at most `room` columns: its first word, the branch name, gives way
/// with `…` while enough of it stays. `None` if it cannot be shown.
fn fit_note(note: &str, room: usize) -> Option<String> {
    if note.is_empty() {
        return None;
    }
    if text::width(note) <= room {
        return Some(note.to_owned());
    }
    let (name, rest) = note.split_at(note.find(' ').unwrap_or(note.len()));
    let kept = text::clip(name, room.checked_sub(text::width(rest) + 1)?);
    (text::width(kept) >= NAME_KEPT).then(|| format!("{kept}…{rest}"))
}

/// The folder's own totals on the bottom border, and the note at its left.
fn totals(area: Rect, buf: &mut Buffer, state: &PanelState) {
    let line = totals_line(state.entries.iter().filter(|e| !e.is_dir));
    let inner = usize::from(area.width - 2);
    let y = area.bottom() - 1;
    let note = text::display_name(OsStr::new(&state.note));
    let room = inner.checked_sub(text::width(&line) + 2);
    let Some(note) = room.and_then(|room| fit_note(&note, room)) else {
        draw::centered(buf, area.x + 1, y, inner, &line, theme::PANEL);
        return;
    };
    let taken = text::width(&note) + 2;
    // A stretch of border leads up to the note, unless that costs its place.
    let lead = (inner - taken - text::width(&line)).min(1);
    draw::put(buf, area.x + 1 + lead as u16, y, &format!(" {note} "), taken, theme::PANEL);
    // The totals stay in the middle unless the note reaches that far.
    let at = ((inner - text::width(&line)) / 2).max(lead + taken);
    draw::put(buf, area.x + 1 + at as u16, y, &line, inner - at, theme::PANEL);
}
