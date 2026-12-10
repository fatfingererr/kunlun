//! Panels. Each module draws one part of the window from the application state; texts
//! come from [`crate::i18n`] and the SDK's `Describe`, numbers and times are never
//! formatted by locale.
//!
//! Tables share one look: every header cell is centred in its column ([`header_row`]), numbers
//! are right-aligned ([`right_aligned`]), and texts (symbols, sides, states, buttons) start at the
//! left of their column, except short ones a table centres ([`centered`]: the orders tab's side
//! and market). Each tab with a table has a `设置` button at its top to pick the columns it shows
//! ([`columns`]); the orders, positions, plan and funds tabs have `导出` right of it, which copies
//! or saves the table as a PNG or saves it as a PDF ([`export`]).

pub mod about;
pub mod amend_form;
pub mod announce_banner;
pub mod chart;
pub mod chart_objects;
pub mod columns;
pub mod export;
pub mod funds;
pub mod install;
pub mod instrument_finder;
pub mod log_view;
pub mod login;
pub mod logo;
pub mod notices;
pub mod order_form;
pub mod order_summary;
pub mod orders;
pub mod plan;
pub mod positions;
pub mod price_field;
pub mod reports;
pub mod screenshot;
pub mod side_tabs;
pub mod status_bar;
pub mod tabs;
pub mod target_dialog;
pub mod tasks;
pub mod trade_ticket;

use std::path::Path;

use egui::{Align, Color32, InnerResponse, Layout, RichText, TextStyle, TextWrapMode, Ui};
use kunlun_client::{ClientError, Describe, Lang, Price, RejectCode, Side};

use crate::app::Feedback;
use crate::i18n::Texts;
use crate::model::input::FieldError;
use crate::model::row_marks::RowMark;
use crate::theme;

/// Draws the mark a host asked for beside a symbol: its glyph, small, in its colour, with its text
/// on hover.
pub(crate) fn row_mark(ui: &mut Ui, mark: &RowMark) {
    let [r, g, b] = mark.rgb;
    ui.label(RichText::new(mark.glyph).color(Color32::from_rgb(r, g, b)).small())
        .on_hover_text(&mark.hover);
}

/// What a text field leaves above and below its text, together.
const FIELD_MARGIN: f32 = 4.0;

/// Draws `add` from the right to the left over the width left, in a row as high as a text field, so
/// that buttons beside a field stand at its middle.
pub(crate) fn field_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let height = ui.text_style_height(&TextStyle::Body) + FIELD_MARGIN;
    let size = egui::vec2(ui.available_width(), height.max(ui.spacing().interact_size.y));
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), add)
        .inner
}

/// Draws `add` right-aligned in the current cell of a grid, within the column's width (that of
/// its widest cell).
pub(crate) fn right_aligned<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    right_aligned_in(ui, add).inner
}

/// [`right_aligned`], with the area of the cell it took: the column's width.
pub(crate) fn right_aligned_in<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), add)
}

/// Draws `add` centred in the current cell of a grid, within the column's width (that of its
/// widest cell). Texts keep one line: one wider than the column widens it.
pub(crate) fn centered<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Center), |ui| {
        ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
        add(ui)
    })
    .inner
}

/// Draws `add` left to right, the row centred in `ui`'s width. egui places a group by its left
/// edge, so the row is centred by the width it took in the last frame, kept under `salt`: a row
/// drawn for the first time is invisible for that frame, and one whose width changed is centred
/// again in the next frame, which is asked for.
pub(crate) fn centered_row<R>(ui: &mut Ui, salt: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let id = ui.id().with(salt);
    let last: Option<f32> = ui.ctx().data(|d| d.get_temp(id));
    let room = ui.available_width();
    let (inner, width) = ui
        .horizontal(|ui| {
            match last {
                Some(width) => ui.add_space(((room - width) / 2.0).max(0.0)),
                None => ui.set_invisible(),
            }
            let left = ui.cursor().min.x;
            let inner = add(ui);
            (inner, ui.min_rect().right() - left)
        })
        .inner;
    if last.is_none_or(|w| (w - width).abs() > 0.5) {
        ui.ctx().data_mut(|d| d.insert_temp(id, width));
        ui.ctx().request_repaint();
    }
    inner
}

/// Draws the header row of a table: `columns` in bold, each centred in its column, with its tip of
/// `tips` on hover (none where it is empty or missing).
pub(crate) fn header_row(ui: &mut Ui, columns: &[&str], tips: &[String]) {
    for (col, header) in columns.iter().enumerate() {
        let shown = centered(ui, |ui| ui.label(RichText::new(*header).strong()));
        if let Some(tip) = tips.get(col).filter(|t| !t.is_empty()) {
            shown.on_hover_text(tip.as_str());
        }
    }
    ui.end_row();
}

/// Localised text of a field error.
pub(crate) fn field_error(t: &Texts, e: FieldError) -> &'static str {
    match e {
        FieldError::Required => t.err_required,
        FieldError::Account => t.err_account,
        FieldError::Price => t.err_price,
        FieldError::NotPositive => t.err_price_positive,
        FieldError::Qty => t.err_qty,
        FieldError::Lots => t.err_lots,
        FieldError::Symbol => t.err_symbol,
    }
}

/// Shows the error of a field the user has typed into (empty fields stay quiet).
pub(crate) fn field_check<T>(ui: &mut Ui, t: &Texts, input: &str, result: &Result<T, FieldError>) {
    if let Err(e) = result {
        if !input.trim().is_empty() {
            error(ui, field_error(t, *e));
        }
    }
}

/// Small grey text.
pub(crate) fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).small().color(theme::HINT));
}

/// Opens `dir` in the system file manager (Explorer on Windows) without waiting for it.
pub(crate) fn open_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(dir).spawn().map(drop)
}

/// Shows `file` in the system file manager without waiting for it: Explorer opens its folder with
/// the file selected, Finder reveals it, and other systems open its folder.
pub(crate) fn reveal_file(file: &Path) -> std::io::Result<()> {
    let mut command;
    #[cfg(windows)]
    {
        command = std::process::Command::new("explorer");
        command.arg("/select,").arg(file);
    }
    #[cfg(target_os = "macos")]
    {
        command = std::process::Command::new("open");
        command.arg("-R").arg(file);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        command = std::process::Command::new("xdg-open");
        command.arg(file.parent().unwrap_or(file));
    }
    command.spawn().map(drop)
}

/// Small red text.
pub(crate) fn error(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).small().color(theme::WARN));
}

/// A price, or `—`.
pub(crate) fn price(p: Option<Price>) -> String {
    p.map_or_else(|| "—".to_string(), |p| p.to_string())
}

/// A price of an A-share (`cna`) with two decimals, any other price as it is, or `—`.
pub(crate) fn price_in(p: Option<Price>, cna: bool) -> String {
    price(p.map(|p| if cna { crate::model::input::cna_price(p) } else { p }))
}

/// A value, or `—`.
pub(crate) fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "—".to_string(), |v| v.to_string())
}

/// Side in its colour.
pub(crate) fn side(lang: Lang, s: Option<Side>) -> RichText {
    let text = s.map_or("—", |s| s.describe(lang));
    RichText::new(text).color(theme::side(s))
}

/// `2200 login_failed` for a reject code.
pub(crate) fn code_label(code: u16) -> String {
    match RejectCode::from_u16(code) {
        Some(c) => format!("{code} {}", c.slug()),
        None => code.to_string(),
    }
}

/// Localised summary of an SDK error, with the reject code when there is one.
pub(crate) fn error_summary(lang: Lang, e: &ClientError) -> String {
    match e {
        ClientError::LoginRejected { code, .. } => format!("{} ({})", e.describe(lang), code_label(*code)),
        _ => e.describe(lang).to_string(),
    }
}

/// Outcome of the last send from a form: "sent" until the request is answered, or why it
/// was not sent.
pub(crate) fn feedback(ui: &mut Ui, t: &Texts, lang: Lang, fb: &Option<Feedback>) {
    match fb {
        None => {}
        Some(Feedback::Sent { label, .. }) => {
            ui.label(RichText::new(label(t)).color(theme::OK));
        }
        Some(Feedback::Failed(e)) => {
            ui.label(RichText::new(format!("{}: {}", t.send_failed, error_summary(lang, e))).color(theme::WARN));
            hint(ui, e.to_string());
        }
    }
}
