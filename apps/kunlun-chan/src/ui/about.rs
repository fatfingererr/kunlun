//! The About window of kunlun-chan: what this program is and was built from, the licence of the
//! character and her art, and the disclaimer. It has no update section: the update channel is the
//! trading App's.

use std::path::{Path, PathBuf};

use egui::{Grid, Label, RichText, ScrollArea, Ui};
use kunlun_client::Lang;
use kunlun_trading_app::i18n::texts;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::build_info;
use crate::i18n::ZH;
use crate::ui::character_panel::character_dirs;

/// The files of the character folder that state the licence of the art, in the order they are shown.
pub const CREDIT_FILES: [&str; 2] = ["LICENSE", "CREDITS.md"];
/// The width of the window's contents.
const WIDTH: f32 = 420.0;
/// The height of the box of the licence text.
const CREDITS_HEIGHT: f32 = 110.0;

/// A date written `YYYYMMDD` as `YYYY-MM-DD`; anything else as it is.
fn iso_date(date: &str) -> String {
    if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..])
    } else {
        date.to_string()
    }
}

/// The rows of the table about this program: name, version, commit, build date and target.
pub fn identity_rows() -> Vec<(&'static str, String)> {
    vec![
        (ZH.about_version, format!("v{}", build_info::VERSION)),
        (ZH.about_commit, build_info::COMMIT.to_string()),
        (ZH.about_built, iso_date(build_info::BUILD_DATE)),
        (ZH.about_target, build_info::TARGET.to_string()),
    ]
}

/// The text of the files of `dirs`' first folder that holds any of [`CREDIT_FILES`], one after the
/// other; `None` when no folder does.
pub fn credits_text(dirs: &[PathBuf]) -> Option<String> {
    dirs.iter().find_map(|dir| {
        let parts: Vec<String> = CREDIT_FILES
            .iter()
            .filter_map(|name| std::fs::read_to_string(Path::new(dir).join(name)).ok())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    })
}

/// The disclaimer: the points the trading App states in simplified Chinese.
pub fn disclaimer_points() -> [&'static str; 5] {
    let t = texts(Lang::ZhCn);
    [
        t.disclaimer_simulation,
        t.disclaimer_advice,
        t.disclaimer_as_is,
        t.disclaimer_regulated,
        t.disclaimer_affiliation,
    ]
}

fn table(ui: &mut Ui, rows: &[(&'static str, String)]) {
    Grid::new("kc_about_identity")
        .num_columns(2)
        .striped(true)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.label(RichText::new(*label).small().color(theme::HINT));
                ui.add(Label::new(RichText::new(value).small()).selectable(true).wrap());
                ui.end_row();
            }
        });
}

/// Draws the window while it is open.
pub fn show(app: &mut ChanApp, ctx: &egui::Context) {
    if !app.about_open {
        return;
    }
    let credits = credits_text(&character_dirs(app.chan.exe_dir()));
    let mut open = true;
    egui::Window::new(crate::i18n::named(ZH.about_title).into_owned())
        .id(egui::Id::new("kc_about"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            ui.vertical_centered(|ui| {
                ui.heading(crate::i18n::name());
                ui.add_space(4.0);
                table(ui, &identity_rows());
            });
            ui.separator();
            ui.label(RichText::new(ZH.about_credits).strong());
            ScrollArea::vertical()
                .id_salt("kc_about_credits")
                .max_height(CREDITS_HEIGHT)
                .show(ui, |ui| match &credits {
                    Some(text) => {
                        ui.add(Label::new(RichText::new(text).small()).selectable(true).wrap());
                    }
                    None => {
                        ui.label(RichText::new(ZH.about_credits_none).small().color(theme::HINT));
                    }
                });
            ui.separator();
            ui.label(RichText::new(ZH.about_disclaimer).strong());
            for point in disclaimer_points() {
                ui.add(Label::new(RichText::new(point).small()).wrap());
            }
        });
    if !open {
        app.about_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_rows_name_the_version_the_commit_the_date_and_the_target() {
        let rows = identity_rows();
        let labels: Vec<&str> = rows.iter().map(|(l, _)| *l).collect();
        assert_eq!(labels, ["版本", "提交", "建置", "目标平台"]);
        assert_eq!(rows[0].1, format!("v{}", build_info::VERSION));
        assert_eq!(iso_date("20261209"), "2026-12-09");
        assert_eq!(iso_date("unknown"), "unknown");
    }

    #[test]
    fn the_credits_come_from_the_first_folder_that_has_a_licence_file() {
        let empty = tempfile::tempdir().unwrap();
        let full = tempfile::tempdir().unwrap();
        std::fs::write(full.path().join("LICENSE"), "licence text\n").unwrap();
        std::fs::write(full.path().join("CREDITS.md"), "credits text\n").unwrap();
        let dirs = vec![empty.path().to_path_buf(), full.path().to_path_buf()];
        assert_eq!(credits_text(&dirs).as_deref(), Some("licence text\n\ncredits text"));
        assert_eq!(credits_text(&dirs[..1]), None);
        assert_eq!(credits_text(&[]), None);
    }

    #[test]
    fn the_disclaimer_is_the_five_points_of_the_trading_app_and_there_is_no_update_section() {
        let points = disclaimer_points();
        assert!(points.iter().all(|p| !p.is_empty()));
        assert!(points[0].starts_with("1. "));
        assert!(points[4].starts_with("5. "));
        let source = include_str!("about.rs");
        let code = source.split("#[cfg(test)]").next().unwrap_or(source);
        assert!(!code.contains("check_for_update") && !code.contains("download_update"));
    }
}
