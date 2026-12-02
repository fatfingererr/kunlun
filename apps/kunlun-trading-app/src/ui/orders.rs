//! Orders table: the day's orders from `Query Orders`, updated by reports; closed orders are
//! listed only when `已结束` (`Closed`) is ticked (off by default). The orders are listed by their
//! last change (the time column), newest first, ticked or not, filtered or not; an order changed
//! again moves up ([`crate::model::orders::OrderBook::rows_by_time`]). The tab has no refresh
//! button: reports keep the list current and the 60-s refresh asks for the day's orders again
//! ([`crate::app::TradingApp::refresh_orders_if_idle`]).
//!
//! Above the table, after `设置`, which picks the columns shown ([`super::columns`]; the instrument
//! always shows), and `导出`, which copies or saves the list as it is shown with the filters in use
//! ([`export_sheet`], [`super::export`]), three drop-downs and a keyword narrow the list
//! ([`crate::model::orders::OrderFilter`]): the side (`全部`, buy, sell), the symbol (`全部` and the
//! symbols of the orders listed, as `名称 (代码)`), the market (`全部`, A-shares, FX), and
//! `关键字：` with words to find in any column shown of a row, as the row shows it, whatever the
//! case; with several words separated by spaces, each must be found. A list the filters empty says
//! so.
//!
//! Columns: actions (the cancel and replace buttons of open numbered orders), status (the last
//! rejection on hover, a refusal of risk control with its figures), instrument (`商品`: `名称 (代码)`
//! with the instrument master's name, the code alone without one), side, price, quantity
//! as `filled/total`, filled amount with its
//! currency, average fill price ([`crate::model::money`]), market,
//! ClOrdID, time. A-share quantities are in lots without a unit, FX quantities in units of the
//! base currency. The headers are centred; price, quantity, amount and average fill price are
//! right-aligned, side and market centred, the other columns start at the left
//! ([`super::header_row`]).
//!
//! The action buttons are one character each (`删`, `改`) and never change their text, so the
//! table keeps its width; hovering names what they do. Cancel sends the cancel at once and stays
//! disabled while it waits for its answer (the order pending cancel, or a cancel sent from this
//! window answered by nothing yet, for at most [`CANCEL_GRACE_US`]). Replace fills the replace
//! and cancel panels with the order, opens the left panel's `交易`, and stays disabled while the
//! replace panel names it or a replace of it waits for its answer (an A-share replace runs as a
//! cancel and a new order, [`crate::model::amend`]). Hovering a disabled button says why.
//!
//! The status follows the order's life only: accepted, partially filled, filled, or cancelled
//! after a cancel request. A cancel or replace that is pending or rejected leaves the shown
//! status as it was; other states (pending new, rejected, expired) keep their own description.
//! An order waiting in the account service's off-hours queue shows `中台收单` (`Queued`);
//! hovering shows when it is sent, the full time with its offset and the trading day, once a
//! queued status named it (a snapshot names only that the order waits). It can be
//! cancelled like any open order. Clicking an instrument fills its code into the new order form; clicking a
//! ClOrdID fills both the replace and the cancel panel and opens `交易`, and an order sent from this
//! window shows its `client_ref` when hovering the ClOrdID.

use egui::{Color32, ComboBox, Grid, RichText, ScrollArea, TextEdit, Ui};
use kunlun_client::{Describe, Lang, Market, OrdStatus, Side};

use super::columns::{settings_button, Group};
use super::export::{hint_note, rgb, sheet, ExportTab, Pick};
use super::{centered, code_label, header_row, hint, price_in, right_aligned};
use crate::app::{Conn, Feedback, TradingApp, CANCEL_GRACE_US};
use crate::i18n::Texts;
use crate::model::columns::{pick, Table, ORDER_COLUMNS};
use crate::model::export::{Align, Section, Sheet, XCell};
use crate::model::input::{symbol_hint, SymbolHint};
use crate::model::instruments::InstrumentBook;
use crate::model::lots::{is_cna, qty_text};
use crate::model::money::{avg_fill_price, filled_amount};
use crate::model::orders::OrderRow;
use crate::model::timefmt::{date_time, now_us};
use crate::theme;

/// Width of the symbol drop-down, room for `名称 (代码)`.
const SYMBOL_FILTER_WIDTH: f32 = 160.0;
/// Width of the keyword field.
const KEYWORD_WIDTH: f32 = 160.0;

enum Action {
    Cancel(u64),
    Select(String),
    Symbol(String),
}

/// Draws the orders tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    let active = matches!(app.conn, Conn::Active(_));
    let (changed, picked) = filters(app, ui, t, lang);
    if changed {
        app.save_columns();
    }
    if let Some(pick) = picked {
        super::export::act(app, ui.ctx(), pick, ExportTab::Orders, export_sheet);
    }

    let shown = app.hidden_columns.mask(Table::Orders, &ORDER_COLUMNS);
    let (rows, any_listed) = filtered_rows(app, &shown);
    if rows.is_empty() {
        hint(ui, empty_hint(t, any_listed, app.orders_query.is_some()));
        return;
    }
    let now = now_us();
    // A replace sent, or an A-share replace running as a cancel and a new order.
    let replacing = match &app.replace_feedback {
        Some(Feedback::Sent { order_id, .. }) => *order_id,
        _ => None,
    }
    .or_else(|| app.amend.as_ref().filter(|a| a.is_active()).map(|a| a.order_id));
    let selected = app.replace_form.target_client_order_id().ok();
    let mut action = None;
    ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        Grid::new("orders").striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
            header_row(ui, &pick(&headers(t), &shown), &[]);
            for (row, cells) in &rows {
                let show = |i: usize| shown[i];
                if show(0) {
                    ui.horizontal(|ui| {
                        if let Some(order_id) = row.order_id.filter(|_| active && row.is_open()) {
                            let cancel =
                                ui.add_enabled(!cancel_waits(row, now), egui::Button::new(t.action_cancel).small());
                            if cancel.clicked() {
                                action = Some(Action::Cancel(order_id));
                            }
                            cancel
                                .on_hover_text(t.action_cancel_hint)
                                .on_disabled_hover_text(t.action_cancel_pending);
                            if !row.client_order_id.is_empty() {
                                let blocked = replace_blocked(t, row, replacing, selected);
                                let replace =
                                    ui.add_enabled(blocked.is_none(), egui::Button::new(t.action_replace).small());
                                if replace.clicked() {
                                    action = Some(Action::Select(row.client_order_id.clone()));
                                }
                                replace
                                    .on_hover_text(t.action_replace_hint)
                                    .on_disabled_hover_text(blocked.unwrap_or_default());
                            }
                        }
                    });
                }
                if show(1) {
                    let status = ui.label(RichText::new(&cells.status).color(cells.status_color));
                    if let Some(hover) = status_hover(t, lang, row) {
                        status.on_hover_text(hover);
                    }
                }
                if show(2) {
                    if active && !row.symbol.is_empty() {
                        let link = ui.link(RichText::new(&cells.instrument).monospace());
                        if link.clicked() {
                            action = Some(Action::Symbol(row.symbol.clone()));
                        }
                        link.on_hover_text(t.orders_symbol_hint);
                    } else {
                        ui.monospace(&cells.instrument);
                    }
                }
                if show(3) {
                    centered(ui, |ui| {
                        ui.label(RichText::new(&cells.side).color(theme::side(row.side)))
                    });
                }
                for (i, text) in [
                    (4, &cells.price),
                    (5, &cells.qty),
                    (6, &cells.amount),
                    (7, &cells.avg_price),
                ] {
                    if show(i) {
                        right_aligned(ui, |ui| ui.monospace(text));
                    }
                }
                if show(8) {
                    centered(ui, |ui| ui.label(&cells.market));
                }
                if show(9) {
                    let cl = if row.client_order_id.is_empty() || !active {
                        ui.monospace(&cells.client_order_id)
                    } else {
                        let link = ui.link(RichText::new(&cells.client_order_id).monospace());
                        if link.clicked() {
                            action = Some(Action::Select(row.client_order_id.clone()));
                        }
                        link.on_hover_text(t.orders_select_hint)
                    };
                    if let Some(r) = row.client_ref {
                        cl.on_hover_text(format!("{} {r}", t.client_ref));
                    }
                }
                if show(10) {
                    ui.monospace(&cells.time);
                }
                ui.end_row();
            }
        });
    });
    match action {
        Some(Action::Cancel(order_id)) => app.send_cancel(order_id),
        Some(Action::Select(cl)) => app.select_order(&cl),
        Some(Action::Symbol(symbol)) => app.pick_symbol(symbol),
        None => {}
    }
}

/// The orders the table lists, newest change first, with their texts: those the `已结束` box and the
/// filters let through, the keyword looked for in the columns `shown`; and whether any order is
/// listed before the filters.
fn filtered_rows<'a>(app: &'a TradingApp, shown: &[bool]) -> (Vec<(&'a OrderRow, Cells)>, bool) {
    let (t, lang, tz) = (app.t(), app.lang, app.cfg.tz.as_str());
    let listed = app.orders.rows_by_time(app.show_closed);
    let filter = &app.order_filter;
    let rows = listed
        .iter()
        .filter(|r| filter.admits(r))
        .map(|r| (*r, Cells::of(t, lang, r, &app.instruments, tz)))
        .filter(|(_, c)| filter.keyword_matches(&pick(&c.texts(), &shown[1..])))
        .collect();
    (rows, !listed.is_empty())
}

/// What the tab exports ([`super::export`]): the filters in use, then the orders the table lists
/// with the columns shown, without the actions, the status and the side in their colours; the
/// table's empty text without an order.
pub(crate) fn export_sheet(app: &TradingApp) -> Sheet {
    let (t, lang) = (app.t(), app.lang);
    let shown = app.hidden_columns.mask(Table::Orders, &ORDER_COLUMNS);
    let (rows, any_listed) = filtered_rows(app, &shown);
    let mut notes = Vec::new();
    let f = &app.order_filter;
    let mut used: Vec<String> = [
        f.side.map(|s| s.describe(lang).to_string()),
        f.symbol.as_deref().map(|s| app.instruments.label(s)),
        f.market.map(|m| m.describe(lang).to_string()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !f.keyword.trim().is_empty() {
        used.push(format!("{}{}{}", t.orders_keyword, t.colon, f.keyword.trim()));
    }
    if app.show_closed {
        used.push(t.export_with_closed.to_string());
    }
    if !used.is_empty() {
        notes.push(hint_note(t.export_filters.replace("{filters}", &used.join(" · "))));
    }
    if rows.is_empty() {
        notes.push(hint_note(empty_hint(t, any_listed, app.orders_query.is_some())));
        return sheet(app, t.tab_orders, notes, Vec::new());
    }
    let headers = headers(t)
        .iter()
        .zip(&shown)
        .skip(1)
        .filter(|(_, s)| **s)
        .map(|(h, _)| h.to_string())
        .collect();
    let lines = rows
        .iter()
        .map(|(row, c)| {
            let line = [
                XCell::text(&c.status).color(Some(rgb(c.status_color))),
                XCell::text(&c.instrument).mono(),
                XCell::text(&c.side)
                    .align(Align::Center)
                    .color(Some(rgb(theme::side(row.side)))),
                XCell::number(&c.price),
                XCell::number(&c.qty),
                XCell::number(&c.amount),
                XCell::number(&c.avg_price),
                XCell::text(&c.market).align(Align::Center),
                XCell::text(&c.client_order_id).mono(),
                XCell::text(&c.time).mono(),
            ];
            line.into_iter()
                .zip(&shown[1..])
                .filter(|(_, s)| **s)
                .map(|(c, _)| c)
                .collect()
        })
        .collect();
    sheet(app, t.tab_orders, notes, vec![Section::new(headers, lines)])
}

/// The column headers of the orders table, in order ([`crate::model::columns::ORDER_COLUMNS`]).
pub(crate) fn headers(t: &Texts) -> [&'static str; 11] {
    [
        t.col_actions,
        t.col_status,
        t.col_instrument,
        t.col_side,
        t.col_price,
        t.col_qty,
        t.col_amount,
        t.col_avg_cost,
        t.col_market,
        t.col_client_order_id,
        t.col_updated,
    ]
}

/// Draws the row above the table: the `设置` and `导出` buttons ([`super::columns`],
/// [`super::export`]), the side, symbol and market drop-downs, the keyword, and whether closed orders
/// are listed; returns whether a column was shown or hidden, and what was picked in the `导出` menu.
fn filters(app: &mut TradingApp, ui: &mut Ui, t: &'static Texts, lang: Lang) -> (bool, Option<Pick>) {
    let symbols = symbol_choices(
        app.orders.symbols(app.show_closed),
        app.order_filter.symbol.as_deref(),
        &app.instruments,
    );
    let f = &mut app.order_filter;
    let hidden = &mut app.hidden_columns;
    let exports = &app.exports;
    let headers = headers(t);
    ui.horizontal_wrapped(|ui| {
        let changed = settings_button(
            ui,
            t,
            hidden,
            &[Group {
                table: Table::Orders,
                title: None,
                headers: &headers,
            }],
        );
        let picked = super::export::button(ui, t, exports);
        ui.label(t.col_side);
        ComboBox::from_id_salt("orders_side")
            .selected_text(f.side.map_or(t.filter_all, |s| s.describe(lang)))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.side, None, t.filter_all);
                for s in [Side::Buy, Side::Sell] {
                    ui.selectable_value(&mut f.side, Some(s), s.describe(lang));
                }
            });
        ui.label(t.col_instrument);
        let chosen = f.symbol.as_deref().map_or(t.filter_all, |s| {
            symbols
                .iter()
                .find(|(code, _)| code == s)
                .map_or(s, |(_, label)| label.as_str())
        });
        ComboBox::from_id_salt("orders_symbol")
            .selected_text(chosen.to_string())
            .width(SYMBOL_FILTER_WIDTH)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.symbol, None, t.filter_all);
                for (code, label) in &symbols {
                    ui.selectable_value(&mut f.symbol, Some(code.clone()), label.as_str());
                }
            });
        ui.label(t.col_market);
        ComboBox::from_id_salt("orders_market")
            .selected_text(f.market.map_or(t.filter_all, |m| m.describe(lang)))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.market, None, t.filter_all);
                for m in [Market::CnA, Market::Fx] {
                    ui.selectable_value(&mut f.market, Some(m), m.describe(lang));
                }
            });
        ui.label(format!("{}{}", t.orders_keyword, t.colon));
        ui.add(TextEdit::singleline(&mut f.keyword).desired_width(KEYWORD_WIDTH));
        ui.checkbox(&mut app.show_closed, t.orders_show_closed);
        (changed, picked)
    })
    .inner
}

/// The symbol drop-down's choices after `全部`, each as `(code, 名称 (代码))`: the symbols of the
/// orders listed, in code order, with the one `chosen` even when no order of it is listed any
/// more, so that the drop-down still names it.
fn symbol_choices(listed: Vec<&str>, chosen: Option<&str>, instruments: &InstrumentBook) -> Vec<(String, String)> {
    let mut codes = listed;
    if let Some(c) = chosen.filter(|c| !codes.contains(c)) {
        codes.push(c);
        codes.sort_unstable();
    }
    codes
        .into_iter()
        .map(|c| (c.to_string(), instruments.label(c)))
        .collect()
}

/// What an empty table says: the orders are being asked for, none is listed, or the filters
/// leave none of the `listed` ones.
fn empty_hint(t: &Texts, listed: bool, querying: bool) -> &'static str {
    if listed {
        t.orders_no_match
    } else if querying {
        t.orders_loading
    } else {
        t.orders_empty
    }
}

/// The texts a row shows, column by column after its buttons: what is drawn and what the keyword
/// is matched against ([`crate::model::orders::OrderFilter::keyword_matches`]).
#[derive(Debug, Clone, PartialEq)]
struct Cells {
    status: String,
    status_color: Color32,
    instrument: String,
    side: String,
    price: String,
    qty: String,
    amount: String,
    avg_price: String,
    market: String,
    client_order_id: String,
    time: String,
}

impl Cells {
    fn of(t: &Texts, lang: Lang, row: &OrderRow, instruments: &InstrumentBook, tz: &str) -> Self {
        let (status, status_color) = status_label(t, lang, row);
        let cna = is_cna(row.market, &row.symbol);
        let none = || t.none.to_string();
        let amount = filled_amount(row.avg_px, row.cum_qty).map(|a| format!("{a} {}", currency_of(cna, &row.symbol)));
        // A-share fill prices with two decimals; FX keeps the precision of its prices.
        let avg_price = if cna {
            avg_fill_price(row.avg_px, row.cum_qty)
        } else {
            row.avg_px.filter(|_| row.cum_qty > 0).map(|p| p.to_string())
        };
        Self {
            status,
            status_color,
            instrument: instruments.label(&row.symbol),
            side: row.side.map_or(t.none, |s| s.describe(lang)).to_string(),
            price: price_in(row.price, cna),
            qty: format!("{}/{}", qty_text(cna, row.cum_qty), qty_text(cna, row.qty)),
            amount: amount.unwrap_or_else(none),
            avg_price: avg_price.unwrap_or_else(none),
            market: row.market.map_or(t.none, |m| m.describe(lang)).to_string(),
            client_order_id: if row.client_order_id.is_empty() {
                none()
            } else {
                row.client_order_id.clone()
            },
            time: date_time(row.updated_us, tz),
        }
    }

    /// The texts, in the order of the columns.
    fn texts(&self) -> [&str; 10] {
        [
            &self.status,
            &self.instrument,
            &self.side,
            &self.price,
            &self.qty,
            &self.amount,
            &self.avg_price,
            &self.market,
            &self.client_order_id,
            &self.time,
        ]
    }
}

/// Whether the cancel button of `row` waits at `now_us`: the order is pending cancel, or a cancel
/// sent from this window has had no answer yet for less than [`CANCEL_GRACE_US`].
fn cancel_waits(row: &OrderRow, now_us: u64) -> bool {
    row.status == OrdStatus::PendingCancel
        || row
            .cancel_sent_us
            .is_some_and(|sent| now_us < sent.saturating_add(CANCEL_GRACE_US))
}

/// Why the replace button of `row` is disabled, `None` when it can be pressed: a replace of it
/// waits for its answer (the order pending replace, or the replace sent from this window for
/// `replacing` not answered yet), or the replace panel already names it (`selected`).
fn replace_blocked(t: &Texts, row: &OrderRow, replacing: Option<u64>, selected: Option<&str>) -> Option<&'static str> {
    if row.status == OrdStatus::PendingReplace || (replacing.is_some() && replacing == row.order_id) {
        Some(t.action_replace_pending)
    } else if selected == Some(row.client_order_id.as_str()) {
        Some(t.action_replace_selected)
    } else {
        None
    }
}

/// Currency of an order's amounts: CNY for A-shares, the quote currency of an FX pair.
fn currency_of(cna: bool, symbol: &str) -> String {
    if cna {
        return "CNY".to_string();
    }
    match symbol_hint(symbol) {
        SymbolHint::Fx(pair) => pair
            .split_once('/')
            .map_or(pair.clone(), |(_, quote)| quote.to_string()),
        _ => String::new(),
    }
}

/// Status shown for `row`. A pending cancel or replace shows what the order was before it
/// (accepted, or partially filled once something filled); a queued order shows that it is queued.
fn status_label(t: &Texts, lang: Lang, row: &OrderRow) -> (String, Color32) {
    if row.is_queued() {
        return (t.ord_queued.to_string(), theme::status(OrdStatus::PendingNew));
    }
    let shown = match row.status {
        OrdStatus::PendingCancel | OrdStatus::PendingReplace if row.cum_qty > 0 => OrdStatus::PartiallyFilled,
        OrdStatus::PendingCancel | OrdStatus::PendingReplace => OrdStatus::New,
        s => s,
    };
    let text = match shown {
        OrdStatus::New => t.ord_accepted,
        OrdStatus::PartiallyFilled => t.ord_partially_filled,
        OrdStatus::Filled => t.ord_filled,
        OrdStatus::Canceled => t.ord_canceled,
        other => other.describe(lang),
    };
    (text.to_string(), theme::status(shown))
}

/// What hovering the status shows: when a queued order is sent, with its offset and trading
/// day, and the last rejection; `None` when there is neither.
fn status_hover(t: &Texts, lang: Lang, row: &OrderRow) -> Option<String> {
    let release = row.release.filter(|_| row.is_queued()).map(|q| {
        format!(
            "{}{}{}{}",
            t.orders_release_at,
            t.colon,
            q.full_time(),
            t.orders_trading_day.replace("{day}", &q.day.to_string())
        )
    });
    let reject = row.last_reject.as_ref().map(|r| {
        let code = r.code.map(|c| {
            format!(
                "{} ({})",
                super::notices::rejection_text(lang, c, &r.text),
                code_label(c)
            )
        });
        format!("{}: {}\n{}", t.orders_last_reject, code.unwrap_or_default(), r.text)
    });
    let lines: Vec<String> = [release, reject].into_iter().flatten().collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use kunlun_client::Price;

    fn row(status: OrdStatus, cum_qty: u64) -> OrderRow {
        let mut r = OrderRow::new(1);
        r.status = status;
        r.cum_qty = cum_qty;
        r
    }

    #[test]
    fn the_status_names_the_order_life_and_ignores_pending_requests() {
        let t = &ZH_CN;
        let text = |s, cum| status_label(t, Lang::ZhCn, &row(s, cum)).0;
        assert_eq!(text(OrdStatus::New, 0), "委托成功");
        assert_eq!(text(OrdStatus::PartiallyFilled, 100), "部分成交");
        assert_eq!(text(OrdStatus::Filled, 300), "全部成交");
        assert_eq!(text(OrdStatus::Canceled, 0), "删单成功");
        assert_eq!(
            text(OrdStatus::PendingCancel, 0),
            "委托成功",
            "a pending cancel does not change the status"
        );
        assert_eq!(
            text(OrdStatus::PendingReplace, 200),
            "部分成交",
            "a pending replace does not change the status"
        );
        assert_eq!(text(OrdStatus::Rejected, 0), OrdStatus::Rejected.describe(Lang::ZhCn));
        assert_eq!(status_label(&EN, Lang::En, &row(OrdStatus::New, 0)).0, "Accepted");
    }

    #[test]
    fn the_cancel_button_waits_for_the_answer_of_a_sent_cancel() {
        let mut r = row(OrdStatus::New, 0);
        assert!(!cancel_waits(&r, 1_000));
        r.cancel_sent_us = Some(1_000);
        assert!(cancel_waits(&r, 1_000));
        assert!(cancel_waits(&r, 1_000 + CANCEL_GRACE_US - 1));
        assert!(
            !cancel_waits(&r, 1_000 + CANCEL_GRACE_US),
            "no answer within the grace: it can be sent again"
        );
        r.cancel_sent_us = None;
        r.status = OrdStatus::PendingCancel;
        assert!(cancel_waits(&r, 1_000), "pending cancel, also when sent elsewhere");
        r.cancel_sent_us = Some(u64::MAX);
        assert!(cancel_waits(&r, u64::MAX));
    }

    #[test]
    fn the_replace_button_is_disabled_while_the_panel_names_the_order_or_a_replace_waits() {
        let t = &ZH_CN;
        let mut r = row(OrdStatus::New, 0);
        r.order_id = Some(7);
        r.client_order_id = "N12GMilDeKM7".into();
        assert_eq!(replace_blocked(t, &r, None, None), None);
        assert_eq!(replace_blocked(t, &r, None, Some("OTHER")), None);
        assert_eq!(
            replace_blocked(t, &r, Some(8), None),
            None,
            "a replace of another order"
        );
        assert_eq!(
            replace_blocked(t, &r, None, Some("N12GMilDeKM7")),
            Some(t.action_replace_selected)
        );
        assert_eq!(
            replace_blocked(t, &r, Some(7), Some("N12GMilDeKM7")),
            Some(t.action_replace_pending)
        );
        r.status = OrdStatus::PendingReplace;
        assert_eq!(replace_blocked(t, &r, None, None), Some(t.action_replace_pending));
        // A row without an order_id is not the target of a replace in flight.
        let unnumbered = row(OrdStatus::New, 0);
        assert_eq!(replace_blocked(t, &unnumbered, None, None), None);
    }

    #[test]
    fn a_row_shows_its_texts_column_by_column() {
        let mut r = row(OrdStatus::PartiallyFilled, 100);
        r.client_order_id = "N12GMilDeKM7".into();
        r.market = Some(Market::CnA);
        r.symbol = "600519".into();
        r.side = Some(Side::Sell);
        r.price = Some(Price::new(168_800, 2).unwrap());
        r.qty = 300;
        r.avg_px = Some(Price::new(168_850, 2).unwrap());
        r.updated_us = 1_793_275_200_000_000;
        let tz = "Asia/Shanghai";
        let c = Cells::of(&ZH_CN, Lang::ZhCn, &r, &InstrumentBook::default(), tz);
        let texts = c.texts();
        assert_eq!(texts[..5], ["部分成交", "600519", "卖出", "1688.00", "1/3"]);
        assert!(texts[5].ends_with(" CNY"), "{texts:?}");
        assert_eq!(
            texts[6..],
            ["1688.50", "A股", "N12GMilDeKM7", date_time(r.updated_us, tz).as_str()]
        );
        // What a row does not know yet shows as `—`, which no keyword is meant to find.
        let bare = Cells::of(&EN, Lang::En, &row(OrdStatus::New, 0), &InstrumentBook::default(), tz);
        assert_eq!(
            (
                bare.side.as_str(),
                bare.market.as_str(),
                bare.client_order_id.as_str(),
                bare.amount.as_str()
            ),
            ("—", "—", "—", "—")
        );
    }

    #[test]
    fn the_filters_have_their_texts_and_an_empty_list_says_why() {
        assert_eq!(
            (ZH_CN.orders_show_closed, ZH_CN.orders_keyword, ZH_CN.colon),
            ("已结束", "关键字", "：")
        );
        assert_eq!((EN.orders_show_closed, EN.orders_keyword), ("Closed", "Keyword"));
        assert_eq!(
            empty_hint(&ZH_CN, true, true),
            "没有符合筛选的委托",
            "listed, but the filters leave none"
        );
        assert_eq!(empty_hint(&ZH_CN, false, true), ZH_CN.orders_loading);
        assert_eq!(empty_hint(&ZH_CN, false, false), "暂无委托");
    }

    #[test]
    fn the_symbol_choice_keeps_the_chosen_symbol() {
        let book = InstrumentBook::default();
        let codes = |v: Vec<(String, String)>| {
            v.into_iter()
                .map(|(c, label)| {
                    assert_eq!(label, c, "no master: the code alone");
                    c
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            codes(symbol_choices(vec!["000001", "600519"], None, &book)),
            ["000001", "600519"]
        );
        assert_eq!(codes(symbol_choices(vec!["600519"], Some("600519"), &book)), ["600519"]);
        // Its orders are no longer listed (closed, the closed ones hidden): still a choice.
        assert_eq!(
            codes(symbol_choices(vec!["600519"], Some("000001"), &book)),
            ["000001", "600519"]
        );
    }

    #[test]
    fn the_action_buttons_are_one_character_and_keep_their_text() {
        assert_eq!((ZH_CN.action_cancel, ZH_CN.action_replace), ("删", "改"));
        assert_eq!((EN.action_cancel, EN.action_replace), ("Cancel", "Replace"));
    }

    #[test]
    fn a_refusal_of_risk_control_shows_its_figures_on_hover() {
        let mut r = row(OrdStatus::Rejected, 0);
        let text = "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000";
        r.last_reject = Some(crate::model::orders::RejectNote {
            code: Some(5016),
            text: text.into(),
        });
        assert_eq!(
            status_hover(&ZH_CN, Lang::ZhCn, &r).as_deref(),
            Some(format!("最近一次拒绝: 超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股 (5016 risk_above_upper)\n{text}").as_str())
        );
        // Any other rejection keeps the code's description.
        r.last_reject = Some(crate::model::orders::RejectNote {
            code: Some(6001),
            text: "rate limited".into(),
        });
        let hover = status_hover(&EN, Lang::En, &r).unwrap();
        assert!(
            hover.contains(kunlun_client::i18n::describe_reject_code(6001, Lang::En))
                && hover.ends_with("(6001 rate_limited)\nrate limited"),
            "{hover}"
        );
    }

    #[test]
    fn a_queued_order_shows_when_it_is_sent() {
        let mut r = row(OrdStatus::PendingNew, 0);
        assert_eq!(
            status_label(&ZH_CN, Lang::ZhCn, &r).0,
            OrdStatus::PendingNew.describe(Lang::ZhCn),
            "sent from here, not answered yet"
        );
        // A snapshot names the order: queued, the time unknown.
        r.held = true;
        assert_eq!(
            status_label(&ZH_CN, Lang::ZhCn, &r),
            ("中台收单".to_string(), theme::PENDING)
        );
        assert_eq!(status_hover(&ZH_CN, Lang::ZhCn, &r), None);
        r.release = kunlun_client::QueuedInfo::parse_text("queued release_at=2026-11-05T09:29:00+08:00 day=20261105");
        assert_eq!(
            status_label(&ZH_CN, Lang::ZhCn, &r).0,
            "中台收单",
            "the time is in the hover"
        );
        assert_eq!(status_label(&EN, Lang::En, &r).0, "Queued");
        assert_eq!(
            status_hover(&ZH_CN, Lang::ZhCn, &r).as_deref(),
            Some("送出时间：2026-11-05 09:29:00 +08:00（交易日 20261105）")
        );
        assert_eq!(
            status_hover(&EN, Lang::En, &r).as_deref(),
            Some("To be sent at: 2026-11-05 09:29:00 +08:00 (trading day 20261105)")
        );
        // Sent: the order's own status again.
        r.status = OrdStatus::New;
        assert_eq!(status_label(&ZH_CN, Lang::ZhCn, &r).0, "委托成功");
        assert_eq!(status_hover(&ZH_CN, Lang::ZhCn, &r), None);
    }
}
