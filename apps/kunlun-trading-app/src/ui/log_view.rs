//! System tab: the on-screen copy of the log file (English), newest at the bottom. Lines use
//! the format of the kunlun service logs (`<date>T<time>  <LEVEL> <module>: <event> ...`)
//! and are coloured by level as `scripts/utils/tail-color.sh` colours a service log.
//!
//! The header names the log file and has a button that opens its folder in the system file
//! manager. While "stick to bottom" is ticked (the default) the view stays on the newest line
//! and follows every new one.

use std::path::Path;

use egui::{RichText, ScrollArea, Ui};

use super::{hint, open_folder};
use crate::app::TradingApp;
use crate::model::log::LogLine;
use crate::theme;

/// Opens the log file's folder `dir` in the system file manager.
fn open_log_folder(dir: &Path) {
    match open_folder(dir) {
        Ok(()) => tracing::info!("gui.log: folder.opened dir=\"{}\"", dir.display()),
        Err(e) => tracing::warn!("gui.log: folder.open.failed dir=\"{}\" err=\"{e}\"", dir.display()),
    }
}

/// Draws the system tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    ui.horizontal(|ui| {
        match app.log_file.as_deref() {
            Some(path) => {
                let name = path
                    .file_name()
                    .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                ui.label(format!("{}: {name}", t.log_file))
                    .on_hover_text(path.display().to_string());
                if let Some(dir) = path.parent() {
                    if ui.button(t.log_open_folder).clicked() {
                        open_log_folder(dir);
                    }
                }
            }
            None => {
                ui.label(format!("{}: {}", t.log_file, t.log_file_none));
            }
        }
        ui.checkbox(&mut app.log_follow, t.log_follow);
    });
    // The lock is never held while drawing: the logging layer takes it for every event,
    // including events emitted by egui itself on this thread.
    let (len, dropped) = match app.log.lock() {
        Ok(b) => (b.len(), b.dropped()),
        Err(_) => {
            return;
        }
    };
    if dropped > 0 {
        hint(ui, format!("({dropped} earlier lines dropped)"));
    }
    let tz = app.cfg.tz.as_str();
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    let mut area = ScrollArea::both()
        .auto_shrink([false, false])
        .stick_to_bottom(app.log_follow);
    if app.log_follow {
        // The exact bottom: `show_rows` draws only the rows inside the viewport, so an offset
        // past the end would leave the view empty for a frame.
        let content = len as f32 * (row_height + ui.spacing().item_spacing.y);
        area = area.vertical_scroll_offset((content - ui.available_height()).max(0.0));
    }
    area.show_rows(ui, row_height, len, |ui, range| {
        let lines: Vec<LogLine> = match app.log.lock() {
            Ok(b) => range.filter_map(|i| b.get(i).cloned()).collect(),
            Err(_) => Vec::new(),
        };
        let dark_mode = ui.visuals().dark_mode;
        for line in lines {
            let color = theme::log_level(line.level, dark_mode);
            ui.label(RichText::new(line.display(tz)).monospace().color(color));
        }
    });
}
