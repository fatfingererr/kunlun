//! FIX reports table with filters and paging, and the detail window showing the raw FIX
//! (SOH as `|`, monospace) and the server text. A-share quantities are shown in lots; the raw
//! FIX keeps the shares it carries. The instrument column (`商品`) shows `名称 (代码)` with the
//! instrument master's name, the code alone without one. The table's headers are centred; the
//! quantities, the price and the last fill are right-aligned, the other columns start at the left
//! ([`super::header_row`]).

use egui::{ComboBox, Grid, RichText, ScrollArea, TextEdit, Ui};
use kunlun_client::common::engine::CxlRejResponseTo;
use kunlun_client::{Describe, ExecSource, Market, Side};

use super::{header_row, hint, opt, price_in, right_aligned, side};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::lots::{format_lots, qty_text};
use crate::model::reports::{ReportKind, ReportRow};
use crate::model::timefmt::date_time;
use crate::theme;

fn kind_label(t: &Texts, k: Option<ReportKind>) -> &'static str {
    match k {
        None => t.filter_all,
        Some(ReportKind::Exec) => t.kind_exec,
        Some(ReportKind::CancelReject) => t.kind_cancel_reject,
    }
}

/// Flag badges of a row.
fn flags(ui: &mut Ui, t: &Texts, lang: kunlun_client::Lang, row: &ReportRow) {
    if row.duplicate {
        ui.label(RichText::new(t.flag_duplicate).color(theme::FLAG))
            .on_hover_text(t.flag_duplicate_tip);
    }
    if row.poss_resend {
        ui.label(RichText::new("43=Y").color(theme::FLAG))
            .on_hover_text(t.flag_resend_tip);
    }
    if row.backfill {
        ui.label(RichText::new(ExecSource::Backfill.describe(lang)).color(theme::FLAG))
            .on_hover_text(t.flag_backfill_tip);
    }
}

/// Draws the reports tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    let before = app.report_filter.clone();
    let filter = &mut app.report_filter;
    ui.horizontal_wrapped(|ui| {
        ui.label(t.reports_search);
        ui.add(
            TextEdit::singleline(&mut filter.text)
                .hint_text(t.reports_search_hint)
                .desired_width(200.0),
        );
        ui.label(t.reports_kind);
        ComboBox::from_id_salt("report_kind")
            .selected_text(kind_label(t, filter.kind))
            .show_ui(ui, |ui| {
                for k in [None, Some(ReportKind::Exec), Some(ReportKind::CancelReject)] {
                    ui.selectable_value(&mut filter.kind, k, kind_label(t, k));
                }
            });
        ui.label(t.col_side);
        ComboBox::from_id_salt("report_side")
            .selected_text(filter.side.map_or(t.filter_all, |s| s.describe(lang)))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut filter.side, None, t.filter_all);
                for s in [Side::Buy, Side::Sell] {
                    ui.selectable_value(&mut filter.side, Some(s), s.describe(lang));
                }
            });
        ui.checkbox(&mut filter.flagged_only, t.reports_flagged_only);
    });
    if app.report_filter != before {
        app.report_page = 0;
    }

    let page = app.reports.page(&app.report_filter, app.report_page);
    let mut new_page = page.page;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(page.page > 0, egui::Button::new(t.reports_prev))
            .clicked()
        {
            new_page = page.page - 1;
        }
        ui.label(format!("{} {}/{}", t.reports_page, page.page + 1, page.pages));
        if ui
            .add_enabled(page.page + 1 < page.pages, egui::Button::new(t.reports_next))
            .clicked()
        {
            new_page = page.page + 1;
        }
        ui.label(format!("{}: {}", t.reports_matching, page.matching));
    });
    if page.rows.is_empty() {
        hint(ui, t.reports_empty);
    }
    let tz = app.cfg.tz.as_str();
    let book = &app.instruments;
    let mut open = None;
    ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        Grid::new("reports").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            let headers = [
                t.col_received,
                t.col_transact,
                t.col_reply_seq,
                "35",
                t.col_exec_type,
                t.col_ord_status,
                t.col_order_id,
                t.col_client_order_id,
                t.col_instrument,
                t.col_side,
                "38 / 14 / 151",
                t.col_price,
                t.col_last_fill,
                t.col_flags,
                "",
            ];
            header_row(ui, &headers, &[]);
            for row in &page.rows {
                ui.monospace(date_time(row.recv_us, tz));
                ui.monospace(date_time(row.transact_us, tz));
                ui.monospace(row.reply_seq.to_string());
                ui.monospace(if row.kind == ReportKind::Exec { "8" } else { "9" });
                ui.label(row.exec_type.map_or(t.none, |e| e.describe(lang)));
                ui.label(RichText::new(row.ord_status.describe(lang)).color(theme::status(row.ord_status)));
                ui.monospace(row.order_id.to_string());
                ui.monospace(&row.client_order_id);
                ui.monospace(row.symbol.as_deref().map_or_else(|| "—".to_string(), |s| book.label(s)));
                ui.label(side(lang, row.side));
                // A-share quantities in lots, without a unit.
                let cna = row.market == Market::CnA;
                let q = |v: Option<u64>| if cna { opt(v.map(format_lots)) } else { opt(v) };
                right_aligned(ui, |ui| {
                    ui.monospace(format!(
                        "{} / {} / {}",
                        q(row.order_qty),
                        q(row.cum_qty),
                        q(row.leaves_qty)
                    ))
                });
                right_aligned(ui, |ui| ui.monospace(price_in(row.price, cna)));
                let fill = if row.last_qty > 0 {
                    format!("{} @ {}", qty_text(cna, row.last_qty), price_in(row.last_px, cna))
                } else {
                    "—".to_string()
                };
                right_aligned(ui, |ui| ui.monospace(fill));
                ui.horizontal(|ui| flags(ui, t, lang, row));
                if ui.small_button(t.details).clicked() {
                    open = Some(row.id);
                }
                ui.end_row();
            }
        });
    });
    app.report_page = new_page;
    if open.is_some() {
        app.report_detail = open;
    }
}

/// Draws the detail window of the selected report, if any.
pub fn detail_window(app: &mut TradingApp, ctx: &egui::Context) {
    let Some(id) = app.report_detail else {
        return;
    };
    let Some(row) = app.reports.get(id) else {
        app.report_detail = None;
        return;
    };
    let t = app.t();
    let lang = app.lang;
    let tz = app.cfg.tz.as_str();
    let mut open = true;
    let mut close = false;
    egui::Window::new(t.detail_title)
        .id(egui::Id::new("report_detail"))
        .open(&mut open)
        .default_width(720.0)
        .resizable(true)
        .show(ctx, |ui| {
            Grid::new("report_detail_grid")
                .num_columns(2)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    let mut kv = |k: &str, v: String| {
                        ui.label(RichText::new(k).strong());
                        ui.monospace(v);
                        ui.end_row();
                    };
                    kv(t.col_received, date_time(row.recv_us, tz));
                    kv(t.col_transact, date_time(row.transact_us, tz));
                    kv(t.col_reply_seq, row.reply_seq.to_string());
                    kv(t.detail_trading_day, row.trading_day.to_string());
                    kv(
                        t.detail_dedup_key,
                        format!("{}, {}, {}", row.dedup_fields.0, row.dedup_fields.1, row.dedup_fields.2),
                    );
                    kv(
                        t.detail_source,
                        (if row.backfill {
                            ExecSource::Backfill
                        } else {
                            ExecSource::Live
                        })
                        .describe(lang)
                        .to_string(),
                    );
                    kv(t.col_order_id, row.order_id.to_string());
                    kv(t.col_client_order_id, row.client_order_id.clone());
                    kv(
                        t.detail_orig_cl,
                        row.orig_client_order_id.clone().unwrap_or_else(|| "—".into()),
                    );
                    kv(t.col_market, row.market.describe(lang).to_string());
                    if let Some(r) = row.ord_rej_reason {
                        kv(t.detail_reject_reason, r.to_string());
                    }
                    if let Some(r) = row.cxl_reject_reason {
                        kv(t.detail_cxl_reason, r.to_string());
                    }
                    if let Some(r) = row.response_to {
                        let what = match r {
                            CxlRejResponseTo::Cancel => t.response_cancel,
                            CxlRejResponseTo::Replace => t.response_replace,
                        };
                        kv(t.detail_response_to, what.to_string());
                    }
                });
            ui.horizontal(|ui| flags(ui, t, lang, row));
            ui.separator();
            ui.label(RichText::new(t.detail_server_text).strong());
            ui.label(row.text.as_deref().unwrap_or("—"));
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new(t.detail_raw).strong());
                if ui.small_button(t.copy).clicked() {
                    ui.ctx().copy_text(row.fix.clone());
                }
            });
            let mut raw = row.fix.as_str();
            ui.add(
                TextEdit::multiline(&mut raw)
                    .code_editor()
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            if ui.button(t.close).clicked() {
                close = true;
            }
        });
    if !open || close {
        app.report_detail = None;
    }
}
