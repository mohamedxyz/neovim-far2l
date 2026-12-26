use crate::{draw, strings, theme};
use nfar_core::{KeyModifiers, text};
use ratatui::{buffer::Buffer, layout::Rect};

/// Narrowest slot: two digits and a six-letter label.
const SLOT: u16 = 8;

/// The bottom row, F1 to F12, for the modifiers currently held.
pub fn draw(area: Rect, buf: &mut Buffer, modifiers: KeyModifiers) {
    let labels = if modifiers.contains(KeyModifiers::CONTROL) {
        strings::KEYS_CTRL
    } else if modifiers.contains(KeyModifiers::ALT) {
        strings::KEYS_ALT
    } else if modifiers.contains(KeyModifiers::SHIFT) {
        strings::KEYS_SHIFT
    } else {
        strings::KEYS_PLAIN
    };
    row(area, buf, labels);
}

/// The bottom row under the editor or viewer.
pub fn draw_editor(area: Rect, buf: &mut Buffer, view_only: bool) {
    let labels = if view_only { strings::KEYS_VIEW } else { strings::KEYS_EDIT };
    row(area, buf, labels);
}

fn row(area: Rect, buf: &mut Buffer, labels: [&str; 12]) {
    if area.is_empty() {
        return;
    }
    draw::clear(buf, Rect { height: 1, ..area }, theme::KEYBAR_NUMBER);
    let count = u32::from(area.width / SLOT).clamp(1, 12);
    let start = |i: u32| area.x + (i * u32::from(area.width) / count) as u16;
    for (i, label) in (0..count).zip(labels) {
        let (x, end) = (start(i), start(i + 1));
        let number = (i + 1).to_string();
        let room = usize::from(end - x);
        let used = draw::put(buf, x, area.y, &number, room, theme::KEYBAR_NUMBER);
        let gap = u16::from(i + 1 < count);
        let width = usize::from((end - x).saturating_sub(used as u16 + gap));
        let label = text::fit(label, width);
        let at = x + used as u16;
        draw::put(buf, at, area.y, &label, width, theme::KEYBAR_LABEL);
    }
}
