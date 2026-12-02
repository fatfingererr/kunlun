//! Price lines of the open orders on the chart: one per side and limit price among the open
//! A-share limit orders of the chart's symbol, their open quantities added up.
//!
//! An order counts while it is open, an order waiting in the account service's off-hours queue
//! included, and has a limit price (a market order has none). Its open quantity is what is not
//! filled of its order quantity; an order with nothing open counts for nothing. The lines come
//! from the order list each time they are drawn, so they follow every report, show only the
//! orders of the symbol the chart shows, and are back when the chart shows that symbol again.
//!
//! Lines are ordered by price, highest first, sells before buys at the same price. The label of
//! a line is `3@1455.00`: the open quantity in lots (1 lot = 100 shares, without a unit) and the
//! price with two decimals, without spaces.

use std::cmp::Ordering;

use kunlun_client::{Price, Side};

use crate::model::input::cna_price;
use crate::model::lots::{format_lots, is_cna};
use crate::model::orders::OrderRow;

/// Open orders of one side at one limit price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderLine {
    /// Side
    pub side: Side,
    /// Limit price
    pub price: Price,
    /// Open quantity of the orders in shares
    pub qty: u64,
}

impl OrderLine {
    /// `3@1455.00`: the open quantity in lots and the price with two decimals.
    pub fn label(&self) -> String {
        format!("{}@{}", format_lots(self.qty), cna_price(self.price))
    }
}

/// The price lines of the open A-share limit orders of `symbol` among `rows`.
pub fn order_lines<'a>(rows: impl IntoIterator<Item = &'a OrderRow>, symbol: &str) -> Vec<OrderLine> {
    let mut lines: Vec<OrderLine> = Vec::new();
    for row in rows {
        let (Some(side), Some(price)) = (row.side, row.price) else {
            continue;
        };
        let open = row.qty.saturating_sub(row.cum_qty);
        if !row.is_open() || open == 0 || row.symbol != symbol || !is_cna(row.market, &row.symbol) {
            continue;
        }
        match lines
            .iter_mut()
            .find(|l| l.side == side && l.price.cmp_value(&price).is_eq())
        {
            Some(line) => line.qty = line.qty.saturating_add(open),
            None => lines.push(OrderLine { side, price, qty: open }),
        }
    }
    lines.sort_by(|a, b| b.price.cmp_value(&a.price).then_with(|| sells_first(a.side, b.side)));
    lines
}

/// Sells before buys.
fn sells_first(a: Side, b: Side) -> Ordering {
    let rank = |s: Side| if s == Side::Sell { 0 } else { 1 };
    rank(a).cmp(&rank(b))
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Market, OrdStatus};

    use super::*;

    fn order(side: Side, price: Option<Price>, qty: u64) -> OrderRow {
        let mut r = OrderRow::new(1);
        r.market = Some(Market::CnA);
        r.symbol = "600519".into();
        r.side = Some(side);
        r.price = price;
        r.qty = qty;
        r.status = OrdStatus::New;
        r
    }

    fn px(cents: i64) -> Option<Price> {
        Price::new(cents, 2)
    }

    #[test]
    fn a_line_per_side_and_price_with_the_open_quantity_added_up() {
        let mut partly = order(Side::Buy, px(145_500), 500);
        partly.cum_qty = 200;
        let rows = [
            order(Side::Buy, px(145_500), 300),
            partly,
            // The same price written with another number of decimals.
            order(Side::Buy, Price::new(14_550, 1), 100),
            order(Side::Sell, px(145_500), 200),
            order(Side::Sell, px(146_000), 100),
            order(Side::Buy, px(140_010), 150),
        ];
        let lines = order_lines(&rows, "600519");
        let got: Vec<(Side, String)> = lines.iter().map(|l| (l.side, l.label())).collect();
        assert_eq!(
            got,
            [
                (Side::Sell, "1@1460.00".to_string()),
                (Side::Sell, "2@1455.00".to_string()),
                (Side::Buy, "7@1455.00".to_string()),
                (Side::Buy, "1.5@1400.10".to_string()),
            ]
        );
    }

    #[test]
    fn only_open_limit_orders_of_the_symbol_count() {
        let mut filled = order(Side::Buy, px(145_500), 300);
        filled.cum_qty = 300;
        let mut canceled = order(Side::Buy, px(145_500), 300);
        canceled.status = OrdStatus::Canceled;
        let mut other = order(Side::Buy, px(145_500), 300);
        other.symbol = "601318".into();
        let mut fx = order(Side::Buy, Price::new(108_345, 5), 1_000);
        fx.market = Some(Market::Fx);
        fx.symbol = "600519".into();
        let mut unknown_side = order(Side::Buy, px(145_500), 300);
        unknown_side.side = None;
        let rows = [filled, canceled, other, order(Side::Sell, None, 300), fx, unknown_side];
        assert_eq!(order_lines(&rows, "600519"), []);
        // Another symbol shows its own orders only.
        assert_eq!(
            order_lines(&rows, "601318"),
            [OrderLine {
                side: Side::Buy,
                price: px(145_500).unwrap(),
                qty: 300
            }]
        );
    }

    #[test]
    fn queued_and_just_sent_orders_have_lines() {
        let mut queued = order(Side::Buy, px(145_700), 300);
        queued.status = OrdStatus::PendingNew;
        queued.held = true;
        let mut sent = order(Side::Sell, px(150_000), 100);
        sent.status = OrdStatus::PendingNew;
        let labels: Vec<String> = order_lines(&[queued, sent], "600519")
            .iter()
            .map(OrderLine::label)
            .collect();
        assert_eq!(labels, ["1@1500.00", "3@1457.00"]);
    }
}
