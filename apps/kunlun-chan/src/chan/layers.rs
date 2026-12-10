//! What the program asks the trading App's chart and tables to show of her: her planned buys (open
//! limit buys) of each symbol as lines on the chart, and a mark of the positions she opened. No stop or target is drawn: she sets none.
//!
//! Both are plain lists worked out from the orders and her lots; the window hands them to the
//! trading App when they differ from what it was last given.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_client::{OrdType, Price, Side};
use kunlun_trading_app::model::extra_layer::ExtraLine;
use kunlun_trading_app::model::row_marks::RowMark;

use super::messages::price_text;
use super::trades::Trades;
use super::view::{AccountView, OrderView, Origin};
use crate::i18n::ZH;

/// The colour of her planned buy: jade white.
pub const PLAN_RGB: [u8; 3] = [0xCF, 0xE6, 0xDA];
/// The colour of the mark of her positions: vermilion.
pub const HER_RGB: [u8; 3] = [0xD9, 0x44, 0x3A];

/// A dashed line of `price` with the label `word price`.
fn line(symbol: &str, price: Price, word: &str, rgb: [u8; 3]) -> ExtraLine {
    ExtraLine {
        symbol: symbol.to_string(),
        price,
        label: format!("{word} {}", price_text(price)),
        rgb,
        dashed: true,
    }
}

/// The lines of her open limit buys (the planned entries), by symbol and from the highest price
/// down; one line for the orders of the same price.
pub fn extra_lines(plan_orders: &[OrderView]) -> Vec<ExtraLine> {
    let mut out = Vec::new();
    let symbols: BTreeSet<&str> = plan_orders
        .iter()
        .filter(|o| is_plan(o))
        .map(|o| o.symbol.as_str())
        .collect();
    for symbol in symbols {
        let mut planned: Vec<Price> = Vec::new();
        for o in plan_orders.iter().filter(|o| o.symbol == symbol && is_plan(o)) {
            if let Some(p) = o.price {
                if !planned.iter().any(|q| q.cmp_value(&p).is_eq()) {
                    planned.push(p);
                }
            }
        }
        planned.sort_by(|a, b| b.cmp_value(a));
        for p in planned {
            out.push(line(symbol, p, ZH.line_plan, PLAN_RGB));
        }
    }
    out
}

/// Whether `o` is one of her buys that has not ended and has a limit price.
fn is_plan(o: &OrderView) -> bool {
    o.origin == Origin::Chan
        && o.side == Side::Buy
        && o.is_open()
        && o.ord_type == Some(OrdType::Limit)
        && o.price.is_some()
}

/// The marks of the positions she opened, by their symbol.
pub fn row_marks(view: &AccountView, trades: &Trades) -> BTreeMap<String, RowMark> {
    let mut symbols = BTreeMap::new();
    for h in view.holdings.iter().filter(|h| h.qty > 0) {
        let left = trades.lots_remaining(&h.symbol);
        if left > 0 {
            symbols.insert(
                h.symbol.clone(),
                RowMark {
                    glyph: ZH.tag_chan,
                    rgb: HER_RGB,
                    hover: format!("{}{left}", crate::i18n::named(ZH.mark_her_position)),
                },
            );
        }
    }
    symbols
}

#[cfg(test)]
mod tests {
    use kunlun_client::OrdStatus;

    use super::*;
    use crate::chan::view::Holding;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn order(id: u64, symbol: &str, side: Side, origin: Origin, price: &str, status: OrdStatus) -> OrderView {
        OrderView {
            order_id: Some(id),
            client_ref: None,
            symbol: symbol.into(),
            side,
            ord_type: Some(OrdType::Limit),
            price: Some(px(price)),
            qty: 100,
            cum_qty: 0,
            leaves_qty: 100,
            avg_px: None,
            status,
            queued: false,
            release_at_us: None,
            origin,
            updated_us: 1,
            reject: None,
            cancel_sent: false,
        }
    }

    fn held(symbol: &str, qty: i64) -> Holding {
        Holding {
            symbol: symbol.into(),
            name: None,
            qty,
            q_open: qty,
            sellable_today: qty,
            avg_cost: None,
            last: None,
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    #[test]
    fn layers_extra_lines_list_her_planned_buys_and_nothing_else() {
        let orders = vec![
            order(1, "600519", Side::Buy, Origin::Chan, "1510.00", OrdStatus::New),
            order(2, "600519", Side::Buy, Origin::Chan, "1510.00", OrdStatus::New),
            order(3, "600519", Side::Buy, Origin::Chan, "1500.00", OrdStatus::PendingNew),
            order(4, "600519", Side::Buy, Origin::Player, "1400.00", OrdStatus::New),
            order(5, "600519", Side::Sell, Origin::Chan, "1600.00", OrdStatus::New),
            order(6, "600519", Side::Buy, Origin::Chan, "1490.00", OrdStatus::Filled),
            order(7, "002594", Side::Buy, Origin::Chan, "250.00", OrdStatus::New),
        ];
        let lines = extra_lines(&orders);
        let shown: Vec<(&str, &str, [u8; 3], bool)> = lines
            .iter()
            .map(|l| (l.symbol.as_str(), l.label.as_str(), l.rgb, l.dashed))
            .collect();
        assert_eq!(
            shown,
            [
                ("002594", "计划 250.00", PLAN_RGB, true),
                ("600519", "计划 1,510.00", PLAN_RGB, true),
                ("600519", "计划 1,500.00", PLAN_RGB, true),
            ]
        );
        // Nothing to draw without her buys.
        assert!(extra_lines(&[]).is_empty());
    }

    #[test]
    fn layers_row_marks_follow_her_remaining_lots() {
        let mut trades = Trades::default();
        trades.on_buy_fill("600519", 300, px("1500.00"), None, 1, 20_261_209);
        trades.on_buy_fill("000001", 100, px("10.00"), None, 1, 20_261_209);
        let view = AccountView {
            holdings: vec![held("600519", 500), held("000001", 0), held("300750", 100)],
            ..AccountView::default()
        };
        let by_symbol = row_marks(&view, &trades);
        // Her position of 600519 is marked with what is left of it; 000001 is not held any more and
        // 300750 was never hers.
        assert_eq!(by_symbol.keys().collect::<Vec<_>>(), ["600519"]);
        assert_eq!(by_symbol["600519"].hover, "昆仑酱建的仓：剩 300");
    }
}
