//! Replace and cancel panels. Each names its target order by ClOrdID (filled in by clicking
//! the ClOrdID in the orders table, which fills both panels, or typed). The ClOrdID is looked
//! up in the order list and the request is sent for the order's `order_id`, so only a
//! numbered open order in the list can be replaced or cancelled.
//!
//! Under the target, a line summarises the order as `side instrument quantity unit @ price
//! currency` ([`super::order_summary`]; the instrument as `名称 (代码)` with the instrument master's
//! name), and a closed order adds its status.
//!
//! The replace panel changes either the price (the default) or the total quantity; the value
//! field is labelled "new price" or "new quantity" (a whole number of lots for an A-share order),
//! and the change is previewed as `old → new` with its currency or unit. A new quantity typed
//! for an order of one unit is cleared when an order of the other unit is targeted. A new price has the
//! arrows of the new order form ([`super::price_field`]), which start from the order's own price; a new
//! quantity of an A-share order has its shortcuts, `100%` to `10%` of the target quantity of the
//! symbol's plan for today, as the new total quantity. A double
//! right click on the chart puts its price into the panel as a new price, whatever order it names.
//!
//! An FX order is replaced with a replace request. An A-share order, which its market cannot
//! replace, is cancelled and, once the cancel is confirmed, sent again with the new price or the new
//! total quantity less what filled ([`crate::model::amend`]); once sent, the panel follows the
//! steps on one line: `改单中：删单已发送，等待确认…`,
//! `改单中：已删单，新单已发送（买入 4 手 @ 1450.00）`, `改单完成：新委托编号 …`, or why no new order was
//! sent (`删单被拒，未送新单`, `原委托已全部成交，未送新单`, `删单 15 秒内未确认，未送新单` …). Once
//! done, the new order's ClOrdID is in the panel, ready for the next change. The send button is off
//! while such a replace runs (`改单进行中`); the line stays while the panel names the old or the new
//! order.

use egui::{Align, Button, Color32, Grid, Layout, RichText, TextEdit, Ui};
use kunlun_client::{Describe, Lang, ReplaceChange};

use super::order_form::qty_shortcuts;
use super::order_summary::{amount, terms, units, with_unit};
use super::price_field::{price_field, Start};
use super::{error, feedback, field_check, hint, price_in, side};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::amend::{amend_terms, AmendStage, AmendStop, ClientAmend};
use crate::model::input::{cna_price, ChangeKind};
use crate::model::instruments::InstrumentBook;
use crate::model::lots::{format_lots, is_cna};
use crate::model::orders::{OrderBook, OrderRow};
use crate::model::timefmt::now_us;
use crate::theme;

/// Draws the summary line of `row`, aligned to the right edge of the panel; the side in its
/// colour, the symbol with its name in `book`.
fn summary(ui: &mut Ui, lang: Lang, row: &OrderRow, book: &InstrumentBook) {
    let mut brief = row.brief();
    brief.name = book.name(&brief.symbol).map(str::to_string);
    // One row high: a right-to-left layout on its own would take all the height left in the panel.
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Right to left: the last item is drawn first.
            if !row.is_open() {
                ui.label(
                    RichText::new(row.status.describe(lang))
                        .small()
                        .color(theme::status(row.status)),
                );
            }
            ui.label(RichText::new(terms(&brief)).small());
            ui.label(side(lang, brief.side).small());
        });
    });
}

/// The order a target ClOrdID names, with its summary line; an unknown ClOrdID shows an
/// error instead.
fn target_row<'a>(
    ui: &mut Ui,
    t: &Texts,
    lang: Lang,
    orders: &'a OrderBook,
    book: &InstrumentBook,
    target: Option<&str>,
) -> Option<&'a OrderRow> {
    let row = orders.find_by_client_order_id(target?);
    match row {
        Some(row) => summary(ui, lang, row, book),
        None => error(ui, t.amend_not_in_list),
    }
    row
}

/// The `order_id` a request can be sent for: the order is numbered and still open.
fn sendable(row: Option<&OrderRow>) -> Option<u64> {
    row.filter(|r| r.is_open()).and_then(|r| r.order_id)
}

/// The line of the A-share replace `a` in its colour: the step it is at, or how it ended.
pub(crate) fn amend_text(t: &Texts, lang: Lang, a: &ClientAmend) -> (String, Color32) {
    match &a.stage {
        AmendStage::Cancelling { .. } => (t.amend_cancel_sent.to_string(), theme::PENDING),
        AmendStage::Sending { qty, .. } => {
            let order = format!(
                "{} {} {} @ {}",
                a.terms.side.describe(lang),
                format_lots(*qty),
                t.pos_lots,
                cna_price(a.terms.price)
            );
            (t.amend_new_sent.replace("{order}", &order), theme::PENDING)
        }
        AmendStage::Done { client_order_id, .. } => (t.amend_done.replace("{id}", client_order_id), theme::OK),
        AmendStage::Stopped(why) => {
            let text = match why {
                AmendStop::Filled => t.amend_stop_filled.to_string(),
                AmendStop::Ended(status) => t.amend_stop_ended.replace("{status}", status.describe(lang)),
                AmendStop::CancelRejected => t.amend_stop_rejected.to_string(),
                AmendStop::Timeout => t.amend_stop_timeout.to_string(),
                AmendStop::NothingLeft => t.amend_stop_nothing_left.to_string(),
                AmendStop::NotSent(_) => t.amend_stop_not_sent.to_string(),
                AmendStop::NewRejected => t.amend_stop_new_rejected.to_string(),
            };
            (text, theme::WARN)
        }
    }
}

/// Whether the panel shows the line of `a` while it names `target`: while the replace runs, and
/// afterwards while the panel names its old or its new order.
fn amend_shown(a: &ClientAmend, target: &str) -> bool {
    a.is_active() || target == a.client_order_id || a.new_client_order_id() == Some(target)
}

/// Draws the replace panel.
pub fn show_replace(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    ui.heading(t.replace_heading);
    // Of the target: whether it is an A-share order, its symbol and its price.
    let target = app
        .replace_form
        .target_client_order_id()
        .ok()
        .and_then(|cl| app.orders.find_by_client_order_id(cl))
        .map(|r| (is_cna(r.market, &r.symbol), r.symbol.clone(), r.price));
    let target_cna = target.as_ref().map(|(cna, ..)| *cna);
    let symbol = target.as_ref().map_or("", |(_, s, _)| s.as_str());
    let start = target.as_ref().and_then(|(.., price)| price.map(Start::From));
    let qty_base = (target_cna == Some(true)).then(|| app.qty_base(symbol, now_us()));
    let f = &mut app.replace_form;
    f.follow_unit(target_cna);
    Grid::new("replace").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        ui.label(t.amend_target);
        ui.add(
            TextEdit::singleline(&mut f.target)
                .hint_text(t.amend_target_hint)
                .desired_width(f32::INFINITY),
        );
        ui.end_row();

        ui.label("");
        ui.horizontal(|ui| {
            ui.radio_value(&mut f.change, ChangeKind::Price, t.amend_new_price);
            ui.radio_value(&mut f.change, ChangeKind::Qty, t.amend_new_qty);
        });
        ui.end_row();

        ui.label(match f.change {
            ChangeKind::Price => t.replace_value_price,
            ChangeKind::Qty => t.replace_value_qty,
        });
        ui.vertical(|ui| match f.change {
            ChangeKind::Price => {
                let steps = (&mut app.price_steps, &mut app.replace_step);
                if price_field(ui, t, (&mut f.value, ""), steps, (symbol, start)).lost_focus() {
                    f.tidy_price(target_cna == Some(true));
                }
            }
            ChangeKind::Qty => {
                ui.add(TextEdit::singleline(&mut f.value).desired_width(f32::INFINITY));
                if let Some(lots) = qty_base.and_then(|base| qty_shortcuts(ui, t, base)) {
                    f.value = lots.to_string();
                }
            }
        });
        ui.end_row();
    });

    let row = target_row(
        ui,
        t,
        lang,
        &app.orders,
        &app.instruments,
        app.replace_form.target_client_order_id().ok(),
    );
    let cna = row.is_some_and(|r| is_cna(r.market, &r.symbol));
    let change = app.replace_form.change_value(cna);
    match (&change, row) {
        (Ok(change), Some(row)) => {
            let brief = row.brief();
            let (unit, currency) = units(&brief);
            let preview = match change {
                ReplaceChange::Price(p) => with_unit(
                    format!("{} → {}", price_in(row.price, cna), price_in(Some(*p), cna)),
                    &currency,
                ),
                ReplaceChange::Qty(q) => {
                    with_unit(format!("{} → {}", amount(&brief, row.qty), amount(&brief, *q)), &unit)
                }
            };
            ui.label(RichText::new(preview).small());
        }
        (Ok(_), None) => {}
        (Err(_), _) => field_check(ui, t, &app.replace_form.value, &change),
    }

    let target = sendable(row);
    // An A-share order is sent again: it needs a side and, for a new quantity, its limit price.
    let resendable = !cna || change.ok().is_some_and(|c| amend_terms(row, c).is_some());
    let amending = app.amend.as_ref().is_some_and(ClientAmend::is_active);
    ui.add_space(4.0);
    let button = ui.add_enabled(
        target.is_some() && change.is_ok() && resendable && !amending,
        Button::new(t.amend_send_replace),
    );
    let send = button.clicked();
    if amending {
        button.on_disabled_hover_text(t.amend_busy);
    } else if target.is_some() && !resendable {
        button.on_disabled_hover_text(t.amend_no_price);
    }
    if let (true, Some(order_id), Ok(change)) = (send, target, change) {
        if cna {
            app.start_amend(order_id, change);
        } else {
            app.send_replace(order_id, change);
        }
    }
    let named = app.replace_form.target.trim().to_string();
    match app.amend.as_ref().filter(|a| amend_shown(a, &named)) {
        Some(a) => {
            let (text, color) = amend_text(t, lang, a);
            ui.label(RichText::new(text).color(color));
            if let AmendStage::Stopped(AmendStop::NotSent(e)) = &a.stage {
                hint(ui, e.as_str());
            }
        }
        None => feedback(ui, t, lang, &app.replace_feedback),
    }
}

/// Draws the cancel panel.
pub fn show_cancel(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    ui.heading(t.cancel_heading);
    let f = &mut app.cancel_form;
    Grid::new("cancel").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        ui.label(t.amend_target);
        ui.add(
            TextEdit::singleline(&mut f.target)
                .hint_text(t.amend_target_hint)
                .desired_width(f32::INFINITY),
        );
        ui.end_row();
    });

    let target = sendable(target_row(
        ui,
        t,
        lang,
        &app.orders,
        &app.instruments,
        app.cancel_form.target_client_order_id().ok(),
    ));

    ui.add_space(4.0);
    let send = ui
        .add_enabled(target.is_some(), egui::Button::new(t.amend_send_cancel))
        .clicked();
    if let (true, Some(order_id)) = (send, target) {
        app.send_cancel(order_id);
    }
    feedback(ui, t, lang, &app.cancel_feedback);
}

#[cfg(test)]
mod tests {
    use kunlun_client::{OrdStatus, Price, Side, TimeInForce};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::amend::AmendTerms;

    fn amend(stage: AmendStage) -> ClientAmend {
        let terms = AmendTerms {
            symbol: "600519".into(),
            side: Side::Sell,
            tif: TimeInForce::Day,
            price: Price::new(169_000, 2).unwrap(),
            total: 200,
        };
        ClientAmend {
            order_id: 5,
            client_order_id: "Nrcrr9idbTa1".into(),
            terms,
            stage,
        }
    }

    #[test]
    fn every_step_of_an_a_share_replace_is_worded() {
        let z = |stage| amend_text(&ZH_CN, Lang::ZhCn, &amend(stage)).0;
        assert_eq!(
            z(AmendStage::Cancelling {
                cancel_ref: 2,
                sent_us: 0
            }),
            "改单中：删单已发送，等待确认…"
        );
        assert_eq!(
            z(AmendStage::Sending {
                client_ref: Some(3),
                qty: 200
            }),
            "改单中：已删单，新单已发送（卖出 2 手 @ 1690.00）"
        );
        assert_eq!(
            z(AmendStage::Done {
                client_order_id: "Nrcrr9idbTdz".into(),
                qty: 200
            }),
            "改单完成：新委托编号 Nrcrr9idbTdz"
        );
        let stops = [
            (AmendStop::Filled, "原委托已全部成交，未送新单"),
            (AmendStop::CancelRejected, "删单被拒，未送新单"),
            (AmendStop::Timeout, "删单 15 秒内未确认，未送新单"),
            (AmendStop::NothingLeft, "扣除已成交后没有剩余数量，未送新单"),
            (AmendStop::NotSent("closed".into()), "已删单，但新单未能发送"),
            (AmendStop::NewRejected, "已删单，但新单被拒"),
        ];
        for (why, text) in stops {
            assert_eq!(z(AmendStage::Stopped(why)), text);
        }
        let ended = z(AmendStage::Stopped(AmendStop::Ended(OrdStatus::Expired)));
        assert_eq!(
            ended,
            format!("原委托已结束（{}），未送新单", OrdStatus::Expired.describe(Lang::ZhCn))
        );
        assert_eq!(
            amend_text(
                &EN,
                Lang::En,
                &amend(AmendStage::Done {
                    client_order_id: "N1".into(),
                    qty: 200
                })
            ),
            ("Replaced: new order ID N1".to_string(), theme::OK)
        );
        assert_eq!(
            amend_text(&ZH_CN, Lang::ZhCn, &amend(AmendStage::Stopped(AmendStop::Timeout))).1,
            theme::WARN
        );
        // Shown while it runs, then while the panel names the old or the new order.
        let done = amend(AmendStage::Done {
            client_order_id: "N1".into(),
            qty: 200,
        });
        assert!(amend_shown(&done, "Nrcrr9idbTa1") && amend_shown(&done, "N1") && !amend_shown(&done, "N2"));
        assert!(amend_shown(
            &amend(AmendStage::Cancelling {
                cancel_ref: 2,
                sent_us: 0
            }),
            ""
        ));
        assert_eq!(ZH_CN.amend_busy, "改单进行中");
    }
}
