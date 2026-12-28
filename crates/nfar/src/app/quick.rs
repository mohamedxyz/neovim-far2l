//! The quick view: the other panel shows what is under the cursor.

use super::*;
use nfar_core::Preview;
use nfar_preview::Previewer;
use std::sync::Arc;

pub(super) struct QuickView {
    previewer: Previewer,
    path: PathBuf,
    scroll: usize,
}

impl App {
    pub(super) fn toggle_quick_view(&mut self) {
        self.quick = match self.quick.take() {
            Some(_) => None,
            None => {
                let tx = self.events.clone();
                let previewer = Previewer::new(move || {
                    let _ = tx.send(AppEvent::Wake);
                });
                // It takes the place of the other panel, so that has to be there.
                self.visible = [true; 2];
                Some(QuickView { previewer, path: PathBuf::new(), scroll: 0 })
            }
        };
    }

    /// Follow the cursor.
    pub(super) fn update_quick_view(&mut self) {
        let panel = &self.panels[self.active.index()];
        // Fetching every file one passes would be slow and costly.
        let elsewhere = nfar_vfs::is_virtual(&panel.dir);
        let Some(quick) = self.quick.as_mut().filter(|_| !elsewhere) else { return };
        let path = match panel.current() {
            Some(entry) if !entry.is_parent() => panel.dir.join(&entry.name),
            _ => panel.dir.clone(),
        };
        quick.previewer.show(&path);
        if quick.path != path {
            quick.path = path;
            quick.scroll = 0;
        }
    }

    pub(super) fn preview(&self) -> Option<(Arc<Preview>, usize)> {
        let quick = self.quick.as_ref()?;
        Some((quick.previewer.current().unwrap_or_default(), quick.scroll))
    }

    pub(super) fn scroll_preview(&mut self, delta: isize) {
        let area = panel_areas(self.area())[self.active.other().index()];
        let Some(quick) = &mut self.quick else { return };
        if let Some(preview) = quick.previewer.current() {
            let last = nfar_ui::preview::max_scroll(area, &preview);
            quick.scroll = quick.scroll.saturating_add_signed(delta).min(last);
        }
    }
}
