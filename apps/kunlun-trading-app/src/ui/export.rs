//! The `导出` button right of `设置` on the orders, positions, plan and funds tabs ([`button`]) and
//! the exports it makes of the tab's table ([`crate::model::export`]).
//!
//! The button opens a menu of two rows, `PNG` with `复制` and `保存`, and `PDF` with `保存`, and
//! under them `打开保存目录`, which opens `exports/` in the file manager (created first when
//! missing). Its buttons look like the screenshot menu's ([`super::screenshot`]). The button is
//! greyed out while an export is made, the folder's button without the executable's directory, and
//! hovering the button says what it does (`将此页的表格按所见导出为 PNG 或 PDF`).
//!
//! A pick makes the tab's sheet at once, from what the tab shows: the columns ticked in `设置`
//! without the buttons' column, the orders' filters, the positions' summary over their table, the
//! plan's group titles and tinted risk columns, the funds' pools ([`super::orders::export_sheet`],
//! [`super::positions::export_sheet`], [`super::plan::export_sheet`],
//! [`super::funds::export_sheet`]), in the window's colours at that moment, dark or light
//! ([`palette_of`]): its background, text, bold text and striped rows, the cells in the colours the
//! tab gives them. It is drawn, encoded and saved on a thread of its own
//! ([`crate::model::table_image`], [`crate::model::pdf`]): `复制` puts the PNG on the clipboard,
//! `保存` writes `exports/<tab>_<account>_<YYYYMMDD>_<HHMMSS>.png` or `.pdf` next to the
//! executable. For a few seconds a note right of the button says what became of it: `已复制到剪贴板`,
//! `已保存 positions_A0010000001_20261127_101530.pdf` (hovering it shows the whole path) or why it
//! failed (`导出失败：…`, in the warning colour and for longer), as does a folder that could not be
//! opened. After `已保存 …` comes `打开目录`, a link like the tables' symbols (the link colour,
//! without frame or fill, its folder on hover), which opens `exports/`; it goes with the note, after
//! [`SAVED_NOTE_S`] seconds, but not while the pointer is on it.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{Button, Color32, ColorImage, Context, Grid, Id, Label, RichText, Ui, Visuals};

use super::positions::Cell;
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::export::{file_stem, Align, ExportAction, Note, Palette, Rgb, Section, Sheet, XCell, DIR};
use crate::model::pdf::pdf;
use crate::model::screenshot::{save_new, save_png};
use crate::model::table_image::{render_pages, render_png, RenderError};
use crate::model::timefmt::{date_time, now_us};
use crate::theme;

/// Seconds the note on an export copied stays.
const NOTE_S: f64 = 4.0;

/// Seconds the note on an export saved stays, with its `打开目录` link: time to reach the link.
pub(crate) const SAVED_NOTE_S: f64 = 10.0;

/// Seconds the note on a failed export stays.
const FAILED_NOTE_S: f64 = 10.0;

/// The tab an export is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportTab {
    Orders,
    Positions,
    Plan,
    Funds,
}

impl ExportTab {
    /// The first part of the file's name.
    pub(crate) fn slug(self) -> &'static str {
        match self {
            ExportTab::Orders => "orders",
            ExportTab::Positions => "positions",
            ExportTab::Plan => "plan",
            ExportTab::Funds => "funds",
        }
    }
}

/// What was picked in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pick {
    Export(ExportAction),
    /// Opening the folder exports are saved in
    OpenDir,
}

/// Directory the exports of the App started from `exe_dir` are saved in.
pub fn dir_in(exe_dir: &Path) -> PathBuf {
    exe_dir.join(DIR)
}

/// Why an export failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The directory of the executable is not known, so there is nowhere to save
    NoDir,
    /// The sheet is too large for one image
    TooLarge,
    /// Drawing or saving failed: the system's message
    Other(String),
}

/// What became of the last export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Copied,
    Saved(PathBuf),
    Failed(Failure),
    /// The save folder could not be opened: the system's message
    OpenFailed(String),
}

/// What an export's thread made.
enum Made {
    /// The image to put on the clipboard
    Image(ColorImage),
    Saved(PathBuf),
}

/// An export under way.
struct Job {
    tab: ExportTab,
    action: ExportAction,
    stem: String,
    done: Receiver<Result<Made, Failure>>,
}

/// What opens a folder in the file manager.
pub(crate) type Opener = Box<dyn Fn(&Path) -> io::Result<()>>;

/// The exports: the one under way and what became of the last.
pub(crate) struct Exports {
    /// Directory exports are saved in; `None` when the executable's directory is not known
    dir: Option<PathBuf>,
    job: Option<Job>,
    /// The last export's outcome and when it came (egui's clock, seconds)
    note: Option<(Outcome, f64)>,
    /// Opens the folder ([`super::open_folder`]; the tests watch it instead)
    pub(crate) opener: Opener,
}

impl Exports {
    /// Exports saved in `dir`, or copied only without it.
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            job: None,
            note: None,
            opener: Box::new(super::open_folder),
        }
    }

    /// Whether an export is under way.
    pub(crate) fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// What became of the last export.
    #[cfg(test)]
    pub(crate) fn outcome(&self) -> Option<&Outcome> {
        self.note.as_ref().map(|(o, _)| o)
    }

    /// Ends an export of `tab` to `action` named `stem` with `outcome` at `now` (egui's clock).
    fn finish(&mut self, (tab, action, stem): (ExportTab, ExportAction, &str), outcome: Outcome, now: f64) {
        let (tab, action) = (tab.slug(), action.tag());
        match &outcome {
            Outcome::Copied => tracing::info!("gui.app: export.copied tab={tab} name={stem}"),
            Outcome::Saved(path) => tracing::info!(
                "gui.app: export.saved tab={tab} action={action} path=\"{}\"",
                path.display()
            ),
            Outcome::Failed(why) => {
                tracing::warn!("gui.app: export.failed tab={tab} action={action} name={stem} reason=\"{why:?}\"")
            }
            Outcome::OpenFailed(_) => {}
        }
        self.job = None;
        self.note = Some((outcome, now));
    }
}

/// An opaque colour of the window as red, green and blue.
pub(crate) fn rgb(c: Color32) -> Rgb {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    [r, g, b]
}

/// `color`, premultiplied as egui keeps it, laid over `under`: how the window shows a translucent
/// colour (the striped rows' `faint_bg_color`, which only adds light) on its background.
fn over(color: Color32, under: Rgb) -> Rgb {
    let [r, g, b, a] = color.to_array();
    let keep = 255 - u16::from(a);
    let mix = |c: u8, u: u8| (u16::from(c) + u16::from(u) * keep / 255).min(255) as u8;
    [mix(r, under[0]), mix(g, under[1]), mix(b, under[2])]
}

/// The colours of the window drawn with `v`, for a sheet ([`Palette`]): its panels' background, its
/// text, its bold text for the title, headers and group titles, [`theme::HINT`] for the line under
/// the title and the notes, the striped grid's rows, the plan's risk tint ([`theme::RISK_BG`]), and
/// for the headers' band the background a little towards the bold text.
pub(crate) fn palette_of(v: &Visuals) -> Palette {
    let background = rgb(v.panel_fill);
    let strong = rgb(v.strong_text_color());
    let band = |b: u8, s: u8| (f32::from(b) + (f32::from(s) - f32::from(b)) * 0.08).round() as u8;
    let [tr, tg, tb, ta] = theme::RISK_BG.to_srgba_unmultiplied();
    Palette {
        background,
        text: rgb(v.text_color()),
        strong,
        hint: rgb(theme::HINT),
        header_bg: [0, 1, 2].map(|i| band(background[i], strong[i])),
        stripe: over(v.faint_bg_color, background),
        tint: [tr, tg, tb],
        tint_alpha: ta,
    }
}

/// A cell of a tab's table as it is exported: its text, alignment, font and colour as the tab draws
/// it.
pub(crate) fn of_cell(c: &Cell) -> XCell {
    let align = if c.centered {
        Align::Center
    } else if c.number {
        Align::Right
    } else {
        Align::Left
    };
    XCell {
        text: c.text.clone(),
        color: c.color.map(rgb),
        align,
        mono: c.number,
    }
}

/// A note in the warning colour.
pub(crate) fn warn_note(text: impl Into<String>) -> Note {
    Note {
        text: text.into(),
        color: Some(rgb(theme::WARN)),
    }
}

/// A note in the hint colour.
pub(crate) fn hint_note(text: impl Into<String>) -> Note {
    Note {
        text: text.into(),
        color: None,
    }
}

/// The sheet of a tab titled `title` with `notes` and `sections`, its line under the title naming
/// the account logged in and the time (`账号 A0010000001 · 2026-11-27 10:15:30`).
pub(crate) fn sheet(app: &TradingApp, title: &str, notes: Vec<Note>, sections: Vec<Section>) -> Sheet {
    let t = app.t();
    let stamp = date_time(now_us(), &app.cfg.tz);
    let time = stamp.get(..19).unwrap_or(&stamp).to_string();
    let subtitle = match app.columns_account.as_deref() {
        Some(account) => t.export_subtitle.replace("{account}", account).replace("{time}", &time),
        None => time,
    };
    Sheet {
        title: title.to_string(),
        subtitle,
        notes,
        sections,
        palette: Palette::default(),
    }
}

/// Does what was picked on `tab`: an export makes its sheet with `make_sheet`, in the colours of
/// the window `ctx` draws ([`palette_of`]), and starts ([`start`]).
pub(crate) fn act(
    app: &mut TradingApp,
    ctx: &Context,
    pick: Pick,
    tab: ExportTab,
    make_sheet: impl FnOnce(&TradingApp) -> Sheet,
) {
    match pick {
        Pick::Export(action) => {
            if app.exports.busy() {
                return;
            }
            let mut made = make_sheet(app);
            made.palette = palette_of(&ctx.style().visuals);
            let account = app.columns_account.clone();
            start(&mut app.exports, ctx, (tab, action), account.as_deref(), made);
        }
        Pick::OpenDir => open_dir(&mut app.exports, ctx),
    }
}

/// Starts exporting `sheet` of `tab` to `action` while `account` is logged in: drawn, encoded and
/// copied or saved on a thread of its own, whose end [`begin_frame`] takes. Ignored while another
/// is under way.
pub(crate) fn start(
    exports: &mut Exports,
    ctx: &Context,
    (tab, action): (ExportTab, ExportAction),
    account: Option<&str>,
    sheet: Sheet,
) {
    if exports.busy() {
        return;
    }
    let stem = file_stem(tab.slug(), account, now_us());
    tracing::info!(
        "gui.app: export.picked tab={} action={} name={stem} rows={}",
        tab.slug(),
        action.tag(),
        sheet.row_count()
    );
    let now = ctx.input(|i| i.time);
    let dir = exports.dir.clone();
    if action != ExportAction::CopyPng && dir.is_none() {
        exports.finish((tab, action, &stem), Outcome::Failed(Failure::NoDir), now);
        return;
    }
    let (tx, done) = mpsc::channel();
    let (name, waker) = (stem.clone(), ctx.clone());
    let spawned = std::thread::Builder::new().name("export".into()).spawn(move || {
        let _ = tx.send(make(action, &sheet, dir.as_deref(), &name));
        waker.request_repaint();
    });
    match spawned {
        Ok(_) => {
            exports.note = None;
            exports.job = Some(Job {
                tab,
                action,
                stem,
                done,
            });
        }
        Err(e) => exports.finish(
            (tab, action, &stem),
            Outcome::Failed(Failure::Other(e.to_string())),
            now,
        ),
    }
}

/// Draws `sheet` and copies or saves it in `dir` under `stem`.
fn make(action: ExportAction, sheet: &Sheet, dir: Option<&Path>, stem: &str) -> Result<Made, Failure> {
    let drawn = |e: RenderError| match e {
        RenderError::TooLarge { .. } => Failure::TooLarge,
        other => Failure::Other(other.to_string()),
    };
    let io = |e: io::Error| Failure::Other(e.to_string());
    match (action, dir) {
        (ExportAction::CopyPng, _) => {
            let image = render_png(sheet).map_err(drawn)?;
            Ok(Made::Image(ColorImage::from_rgba_unmultiplied(image.size, &image.rgba)))
        }
        (ExportAction::SavePng, Some(dir)) => {
            let image = render_png(sheet).map_err(drawn)?;
            save_png(dir, stem, image.size, &image.rgba)
                .map(Made::Saved)
                .map_err(io)
        }
        (ExportAction::SavePdf, Some(dir)) => {
            let pages = render_pages(sheet).map_err(drawn)?;
            let bytes = pdf(&sheet.title, &pages, &sheet.palette).map_err(io)?;
            save_new(dir, stem, action.ext(), &bytes).map(Made::Saved).map_err(io)
        }
        (_, None) => Err(Failure::NoDir),
    }
}

/// At the start of a frame: takes the end of the export under way, putting its image on the
/// clipboard or noting the file saved.
pub(crate) fn begin_frame(app: &mut TradingApp, ctx: &Context) {
    let exports = &mut app.exports;
    let Some(job) = &exports.job else {
        return;
    };
    let now = ctx.input(|i| i.time);
    let what = (job.tab, job.action, job.stem.clone());
    let outcome = match job.done.try_recv() {
        Ok(Ok(Made::Image(image))) => {
            ctx.copy_image(image);
            Outcome::Copied
        }
        Ok(Ok(Made::Saved(path))) => Outcome::Saved(path),
        Ok(Err(why)) => Outcome::Failed(why),
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Outcome::Failed(Failure::Other("the export's thread ended".into())),
    };
    exports.finish((what.0, what.1, &what.2), outcome, now);
}

/// Opens the folder exports are saved in with the [`Exports::opener`], created first when missing;
/// a failure becomes the note. Nothing without the folder (the menu's button is greyed out then).
pub(crate) fn open_dir(exports: &mut Exports, ctx: &Context) {
    let Some(dir) = exports.dir.clone() else {
        return;
    };
    match std::fs::create_dir_all(&dir).and_then(|()| (exports.opener)(&dir)) {
        Ok(()) => tracing::info!("gui.app: export.folder.opened dir=\"{}\"", dir.display()),
        Err(e) => {
            tracing::warn!(
                "gui.app: export.folder.open_failed dir=\"{}\" err=\"{e}\"",
                dir.display()
            );
            exports.note = Some((Outcome::OpenFailed(e.to_string()), ctx.input(|i| i.time)));
        }
    }
}

/// The `导出` button with its menu, and right of it the note on the last export. Returns what was
/// picked.
pub(crate) fn button(ui: &mut Ui, t: &Texts, exports: &Exports) -> Option<Pick> {
    let mut pick = None;
    ui.add_enabled_ui(!exports.busy(), |ui| {
        let menu = ui.menu_button(t.export, |ui| {
            // The App's own button look: a menu leaves inactive buttons without fill or frame.
            let style = ui.ctx().style();
            ui.style_mut().visuals.widgets = style.visuals.widgets.clone();
            ui.style_mut().spacing.button_padding = style.spacing.button_padding;
            // A grid's cells keep a button around its text; `保存` of both rows in one column.
            Grid::new("export_menu")
                .num_columns(3)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    let mut add = |ui: &mut Ui, action: ExportAction, text: &str| {
                        // Saving needs the folder; copying does not.
                        let enabled = action == ExportAction::CopyPng || exports.dir.is_some();
                        let b = ui.add_enabled(enabled, Button::new(text));
                        if b.clicked() {
                            pick = Some(Pick::Export(action));
                            ui.close();
                        }
                        b.on_disabled_hover_text(t.shot_no_dir);
                    };
                    ui.add(Label::new("PNG"));
                    add(ui, ExportAction::CopyPng, t.copy);
                    add(ui, ExportAction::SavePng, t.shot_save);
                    ui.end_row();
                    ui.add(Label::new("PDF"));
                    ui.label("");
                    add(ui, ExportAction::SavePdf, t.shot_save);
                    ui.end_row();
                });
            let open = ui
                .horizontal(|ui| ui.add_enabled(exports.dir.is_some(), Button::new(t.shot_open_dir)))
                .inner;
            if open.on_disabled_hover_text(t.shot_no_dir).clicked() {
                pick = Some(Pick::OpenDir);
                ui.close();
            }
        });
        menu.response.on_hover_text(t.export_hint);
    });
    if let Some((outcome, at)) = &exports.note {
        let stays = match outcome {
            Outcome::Copied => NOTE_S,
            Outcome::Saved(_) => SAVED_NOTE_S,
            Outcome::Failed(_) | Outcome::OpenFailed(_) => FAILED_NOTE_S,
        };
        let left = at + stays - ui.input(|i| i.time);
        // The link keeps the note while the pointer is on it.
        let link_id = Id::new("export_note_link");
        let held = ui.ctx().data(|d| d.get_temp::<bool>(link_id)).unwrap_or(false);
        if left > 0.0 || held {
            let (text, color) = note_text(t, outcome);
            let shown = ui.label(RichText::new(text).small().color(color));
            let mut hovered = false;
            if let Outcome::Saved(path) = outcome {
                shown.on_hover_text(path.display().to_string());
                let folder = path.parent().map(|d| d.display().to_string()).unwrap_or_default();
                let link = ui.link(RichText::new(t.export_open_dir).small());
                hovered = link.hovered();
                if link.clicked() {
                    pick = Some(Pick::OpenDir);
                }
                link.on_hover_text(folder);
            }
            ui.ctx().data_mut(|d| d.insert_temp(link_id, hovered));
            if left > 0.0 {
                ui.ctx().request_repaint_after_secs(left as f32);
            } else if !hovered {
                // Held until this frame: the pointer left, the note goes in the next one.
                ui.ctx().request_repaint();
            }
        }
    }
    pick
}

/// The note on `outcome` and its colour.
pub(crate) fn note_text(t: &Texts, outcome: &Outcome) -> (String, Color32) {
    match outcome {
        Outcome::Copied => (t.shot_copied.to_string(), theme::HINT),
        Outcome::Saved(path) => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (t.shot_saved.replace("{file}", &name), theme::HINT)
        }
        Outcome::Failed(why) => {
            let reason = match why {
                Failure::NoDir => t.shot_no_dir.to_string(),
                Failure::TooLarge => t.export_too_large.to_string(),
                Failure::Other(e) => e.clone(),
            };
            (t.export_failed.replace("{reason}", &reason), theme::WARN)
        }
        Outcome::OpenFailed(e) => (t.shot_open_failed.replace("{reason}", e), theme::WARN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_note_says_what_became_of_the_export() {
        let saved = Outcome::Saved(Path::new("C:/kunlun/exports").join("plan_A001_20261127_101530.pdf"));
        assert_eq!(
            note_text(&ZH_CN, &saved),
            ("已保存 plan_A001_20261127_101530.pdf".to_string(), theme::HINT)
        );
        assert_eq!(note_text(&ZH_CN, &Outcome::Copied).0, "已复制到剪贴板");
        assert_eq!(
            note_text(&ZH_CN, &Outcome::Failed(Failure::TooLarge)),
            (
                "导出失败：表格过大，无法存为一张图片，请改存 PDF".to_string(),
                theme::WARN
            )
        );
        assert_eq!(
            note_text(&EN, &Outcome::Failed(Failure::NoDir)).0,
            "Export failed: the program's directory is unknown"
        );
        assert_eq!(
            note_text(
                &ZH_CN,
                &Outcome::Failed(Failure::Other("拒绝访问。 (os error 5)".into()))
            )
            .0,
            "导出失败：拒绝访问。 (os error 5)"
        );
        assert_eq!(
            note_text(&ZH_CN, &Outcome::OpenFailed("x".into())).0,
            "无法打开保存目录：x"
        );
    }

    #[test]
    fn exports_are_saved_next_to_the_executable_and_named_after_their_tab() {
        assert_eq!(dir_in(Path::new("C:/kunlun")), Path::new("C:/kunlun").join("exports"));
        let tabs = [
            ExportTab::Orders,
            ExportTab::Positions,
            ExportTab::Plan,
            ExportTab::Funds,
        ]
        .map(ExportTab::slug);
        assert_eq!(tabs, ["orders", "positions", "plan", "funds"]);
    }

    #[test]
    fn a_tab_s_cell_keeps_its_alignment_font_and_colour() {
        let n = of_cell(&Cell::number("1,200.00".into()).color(Some(theme::PRICE_UP)));
        assert_eq!((n.align, n.mono, n.color), (Align::Right, true, Some([230, 80, 70])));
        let c = of_cell(&Cell::label("无".into()).centered());
        assert_eq!((c.align, c.mono, c.color), (Align::Center, false, None));
        let l = of_cell(&Cell::label("人民币".into()).color(Some(theme::HINT)));
        assert_eq!((l.align, l.color), (Align::Left, Some([150, 150, 150])));
        assert_eq!(
            rgb(Color32::LIGHT_GRAY),
            [220, 220, 220],
            "the open order's status as the window shows it"
        );
        assert_eq!(warn_note("x").color, Some([220, 70, 60]));
        assert_eq!(hint_note("x").color, None);
    }

    #[test]
    fn a_sheet_takes_the_colours_of_the_window() {
        // egui's dark window, the App's now: background grey 27, text grey 140, bold text white,
        // every second row 5 lighter.
        let dark = palette_of(&Visuals::dark());
        assert_eq!(dark, crate::model::table_image::tests::DARK);
        let light = palette_of(&Visuals::light());
        assert_eq!(
            (light.background, light.text, light.strong, light.stripe),
            ([248, 248, 248], [80, 80, 80], [0, 0, 0], [253, 253, 253])
        );
        assert_eq!(light.header_bg, [228, 228, 228]);
        assert_eq!((light.tint, light.tint_alpha), (dark.tint, dark.tint_alpha));
        // A colour without alpha covers; an additive one only adds light.
        assert_eq!(over(Color32::from_rgb(1, 2, 3), [200, 200, 200]), [1, 2, 3]);
        assert_eq!(over(Color32::from_additive_luminance(5), [27, 27, 27]), [32, 32, 32]);
    }
}
