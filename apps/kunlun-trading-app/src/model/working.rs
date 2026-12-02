//! Working (in-flight) orders of a symbol and side, from the window's order list.
//!
//! An order counts as working for `symbol` and `side` when it is an A-share order of that
//! symbol and side, it is not finished ([`OrderRow::is_open`]) and something of it is left to
//! fill (`qty − cum_qty > 0`, as for the chart's order lines). That includes orders waiting in the
//! account service's off-hours queue (also those sent on the next trading day), accepted and
//! partly filled orders, orders with a cancel on its way (until the cancel is confirmed, since it
//! may fail because the order filled) and orders with a replace on its way (at the last confirmed
//! quantity and price).
//!
//! A new order sent from this window that the server has not numbered yet (a row with a
//! `client_ref` and no `order_id`) counts only until [`PENDING_TTL_US`] after it was sent and
//! only while the connection has not dropped since: a snapshot after a reconnect lists the same
//! order as a row of its own, which a pending row never merges with, so counting both would count
//! the order twice.
//!
//! | Row | Working? |
//! |---|---|
//! | pending row sent at most 10 s ago, no disconnect since | yes |
//! | pending row sent more than 10 s ago, or a disconnect since | no |
//! | queued (`PendingNew`, held) | yes |
//! | new, partly filled (what is left), pending cancel, pending replace | yes |
//! | filled, cancelled, rejected, expired, done for the day | no |
//! | other symbol, other side, not an A-share | no |
//!
//! The amount is what is left times the limit price; an order without a limit price (a market
//! order sent elsewhere) is valued at the latest price and the sum is marked as estimated, or left
//! out when there is no latest price. Orders of the other side never enter the gap of a target;
//! they are only shown ([`same_and_opposite`]).
//!
//! [`unreported_buys`] adds up the buy orders the position service cannot know yet, because no
//! report has reached it: the pending rows (under the same rule) and the queued orders. The cash
//! check of the buy window takes them off the recallable cash.

use kunlun_client::{Amount, Price, Side};

use super::lots::is_cna;
use super::orders::OrderRow;

/// How long a new order sent from this window counts as working before the server numbers it
/// (microseconds).
pub const PENDING_TTL_US: u64 = 10_000_000;

/// Working orders of one symbol and side added up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Working {
    /// Shares left to fill
    pub shares: u64,
    /// Shares left times the limit price
    pub amount: Amount,
    /// Some order had no limit price and was valued at the latest price
    pub estimated: bool,
}

impl Working {
    /// Whether any share is working.
    pub fn any(&self) -> bool {
        self.shares > 0
    }

    fn add(&mut self, shares: u64, px: Price, estimated: bool) {
        self.shares = self.shares.saturating_add(shares);
        self.amount += Amount::per_unit(&px).saturating_mul_qty(i64::try_from(shares).unwrap_or(i64::MAX));
        self.estimated |= estimated;
    }
}

/// Whether `row` is a new order sent from this window that the server has not numbered yet.
pub fn is_unanswered(row: &OrderRow) -> bool {
    row.order_id.is_none() && row.client_ref.is_some()
}

/// Whether a pending row still counts at `now_us`: sent at most [`PENDING_TTL_US`] ago and no
/// disconnect since it was sent. Any other row counts.
fn pending_counts(row: &OrderRow, now_us: u64, last_disconnect_us: u64) -> bool {
    !is_unanswered(row)
        || (now_us.saturating_sub(row.updated_us) <= PENDING_TTL_US && last_disconnect_us <= row.updated_us)
}

/// Side and shares left of `row` when it is a working A-share order of `symbol` at `now_us`.
fn working_left(row: &OrderRow, symbol: &str, now_us: u64, last_disconnect_us: u64) -> Option<(Side, u64)> {
    let side = row.side?;
    let left = row.qty.saturating_sub(row.cum_qty);
    let counts = row.symbol == symbol
        && is_cna(row.market, &row.symbol)
        && row.is_open()
        && left > 0
        && pending_counts(row, now_us, last_disconnect_us);
    counts.then_some((side, left))
}

/// The other side.
pub fn opposite(side: Side) -> Side {
    match side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    }
}

/// Working orders of `symbol` and `side` among `rows` at `now_us`; `last_disconnect_us` is when
/// the connection last dropped (0: never) and `last_price` values orders without a limit price.
pub fn working<'a>(
    rows: impl IntoIterator<Item = &'a OrderRow>,
    symbol: &str,
    side: Side,
    now_us: u64,
    last_disconnect_us: u64,
    last_price: Option<Price>,
) -> Working {
    let (buy, sell) = both_sides(rows, symbol, now_us, last_disconnect_us, last_price);
    if side == Side::Buy {
        buy
    } else {
        sell
    }
}

/// Working buy and sell orders of `symbol`, in that order (see [`working`]).
pub fn both_sides<'a>(
    rows: impl IntoIterator<Item = &'a OrderRow>,
    symbol: &str,
    now_us: u64,
    last_disconnect_us: u64,
    last_price: Option<Price>,
) -> (Working, Working) {
    let (mut buy, mut sell) = (Working::default(), Working::default());
    for row in rows {
        let Some((side, left)) = working_left(row, symbol, now_us, last_disconnect_us) else {
            continue;
        };
        let Some((px, estimated)) = row.price.map(|p| (p, false)).or(last_price.map(|p| (p, true))) else {
            continue;
        };
        let w = if side == Side::Buy { &mut buy } else { &mut sell };
        w.add(left, px, estimated);
    }
    (buy, sell)
}

/// Microseconds until the first pending row that still counts stops counting; `None` when no
/// pending row counts.
pub fn pending_expiry_in<'a>(
    rows: impl IntoIterator<Item = &'a OrderRow>,
    now_us: u64,
    last_disconnect_us: u64,
) -> Option<u64> {
    rows.into_iter()
        .filter(|r| is_unanswered(r) && r.is_open() && pending_counts(r, now_us, last_disconnect_us))
        .map(|r| (r.updated_us + PENDING_TTL_US + 1).saturating_sub(now_us))
        .min()
}

/// The working orders of `side` and of the other side, from [`both_sides`]'s buy and sell pair.
pub fn same_and_opposite((buy, sell): (Working, Working), side: Side) -> (Working, Working) {
    if side == Side::Buy {
        (buy, sell)
    } else {
        (sell, buy)
    }
}

/// Amount of the working A-share buy orders of every symbol that no report has told the position
/// service about yet: pending rows that still count and orders waiting in the off-hours queue.
/// Orders without a limit price are left out.
pub fn unreported_buys<'a>(
    rows: impl IntoIterator<Item = &'a OrderRow>,
    now_us: u64,
    last_disconnect_us: u64,
) -> Amount {
    let mut total = Working::default();
    for row in rows {
        let Some((Side::Buy, left)) = working_left(row, &row.symbol, now_us, last_disconnect_us) else {
            continue;
        };
        if let (true, Some(px)) = (is_unanswered(row) || row.is_queued(), row.price) {
            total.add(left, px, false);
        }
    }
    total.amount
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Market, OrdStatus};

    use super::*;

    /// 2026-11-09 10:00:00 Shanghai.
    const AT_10: u64 = 1_794_189_600_000_000;
    const S: u64 = 1_000_000;

    fn px(cents: i64) -> Price {
        Price::new(cents, 2).unwrap()
    }

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn order(id: Option<u64>, side: Side, price: Option<i64>, qty: u64, status: OrdStatus) -> OrderRow {
        let mut r = OrderRow::new(1);
        r.order_id = id;
        r.market = Some(Market::CnA);
        r.symbol = "600519".into();
        r.side = Some(side);
        r.price = price.map(px);
        r.qty = qty;
        r.status = status;
        r.updated_us = AT_10 - 3_600 * S;
        r
    }

    fn pending(side: Side, cents: i64, qty: u64, sent_us: u64) -> OrderRow {
        let mut r = order(None, side, Some(cents), qty, OrdStatus::PendingNew);
        r.client_ref = Some(7);
        r.updated_us = sent_us;
        r
    }

    /// Orders of every kind: 600519, latest price 1,710.00, now 10:00:12.
    fn book() -> Vec<OrderRow> {
        let mut queued = order(Some(3), Side::Buy, Some(170_000), 100, OrdStatus::PendingNew);
        queued.held = true;
        let mut partly = order(Some(4), Side::Buy, Some(170_500), 500, OrdStatus::PartiallyFilled);
        partly.cum_qty = 300;
        let mut cancelling = order(Some(5), Side::Buy, Some(169_000), 100, OrdStatus::PendingCancel);
        cancelling.cancel_sent_us = Some(AT_10);
        let mut filled = order(Some(6), Side::Buy, Some(171_000), 300, OrdStatus::Filled);
        filled.cum_qty = 300;
        let mut other = order(Some(10), Side::Buy, Some(1_000), 100, OrdStatus::New);
        other.symbol = "000001".into();
        vec![
            pending(Side::Buy, 171_000, 200, AT_10 + 9 * S),
            pending(Side::Buy, 170_000, 100, AT_10),
            queued,
            partly,
            cancelling,
            filled,
            order(Some(7), Side::Buy, Some(171_000), 100, OrdStatus::Canceled),
            order(Some(8), Side::Buy, Some(171_000), 100, OrdStatus::Rejected),
            order(Some(9), Side::Sell, Some(171_200), 300, OrdStatus::New),
            order(Some(11), Side::Buy, None, 100, OrdStatus::New),
            other,
        ]
    }

    #[test]
    fn working_orders_add_up_per_side() {
        let rows = book();
        let now = AT_10 + 12 * S;
        let (buy, sell) = both_sides(&rows, "600519", now, 0, Some(px(171_000)));
        assert_eq!(
            buy,
            Working {
                shares: 700,
                amount: amt("1193000"),
                estimated: true
            }
        );
        assert_eq!(
            sell,
            Working {
                shares: 300,
                amount: amt("513600"),
                estimated: false
            }
        );
        assert_eq!(working(&rows, "600519", Side::Buy, now, 0, Some(px(171_000))), buy);
        assert_eq!(working(&rows, "600519", Side::Sell, now, 0, Some(px(171_000))), sell);
        // Without a latest price the market order is left out.
        let buy = working(&rows, "600519", Side::Buy, now, 0, None);
        assert_eq!((buy.shares, buy.amount, buy.estimated), (600, amt("1022000"), false));
        // Another symbol has its own orders only.
        assert_eq!(
            working(&rows, "000001", Side::Buy, now, 0, None),
            Working {
                shares: 100,
                amount: amt("1000"),
                estimated: false
            }
        );
    }

    #[test]
    fn a_disconnect_drops_the_pending_rows_sent_before_it() {
        let rows = book();
        let now = AT_10 + 12 * S;
        let buy = working(&rows, "600519", Side::Buy, now, AT_10 + 10 * S, Some(px(171_000)));
        assert_eq!((buy.shares, buy.amount), (500, amt("851000")));
        // A disconnect before the row was sent changes nothing.
        let buy = working(&rows, "600519", Side::Buy, now, AT_10 + 5 * S, Some(px(171_000)));
        assert_eq!((buy.shares, buy.amount), (700, amt("1193000")));
    }

    #[test]
    fn a_pending_row_counts_for_ten_seconds() {
        // Buy 2 lots at 1,710.00 sent at 10:00:00 and never answered.
        let rows = [pending(Side::Buy, 171_000, 200, AT_10)];
        let at = |s: u64| working(&rows, "600519", Side::Buy, AT_10 + s, 0, None).shares;
        assert_eq!(at(0), 200);
        assert_eq!(at(9 * S), 200);
        assert_eq!(at(10 * S), 200);
        assert_eq!(at(10 * S + 1), 0);
        assert_eq!(at(12 * S), 0);
        // A disconnect at 10:00:05 drops it at once.
        assert_eq!(
            working(&rows, "600519", Side::Buy, AT_10 + 6 * S, AT_10 + 5 * S, None).shares,
            0
        );
        // Once numbered it is an ordinary order.
        let mut numbered = rows[0].clone();
        numbered.order_id = Some(42);
        numbered.status = OrdStatus::New;
        assert_eq!(
            working(
                &[numbered.clone()],
                "600519",
                Side::Buy,
                AT_10 + 60 * S,
                AT_10 + 30 * S,
                None
            )
            .shares,
            200
        );
        // The window looks again when the pending row stops counting.
        assert_eq!(pending_expiry_in(&rows, AT_10 + 4 * S, 0), Some(6 * S + 1));
        assert_eq!(pending_expiry_in(&rows, AT_10 + 10 * S, 0), Some(1));
        assert_eq!(pending_expiry_in(&rows, AT_10 + 10 * S + 1, 0), None);
        assert_eq!(pending_expiry_in(&rows, AT_10 + 6 * S, AT_10 + 5 * S), None);
        assert_eq!(pending_expiry_in(&[numbered], AT_10, 0), None);
    }

    #[test]
    fn opposite_orders_stay_on_their_side() {
        // A buy target with a sell order working: the sell side does not reach the buy side.
        let rows = [order(Some(1), Side::Sell, Some(171_200), 300, OrdStatus::New)];
        let both = both_sides(&rows, "600519", AT_10, 0, None);
        let (same, opposite) = same_and_opposite(both, Side::Buy);
        assert!(!same.any());
        assert_eq!((opposite.shares, opposite.amount), (300, amt("513600")));
        let (same, opposite) = same_and_opposite(both, Side::Sell);
        assert_eq!(same.shares, 300);
        assert!(!opposite.any());
        assert_eq!(
            (super::opposite(Side::Buy), super::opposite(Side::Sell)),
            (Side::Sell, Side::Buy)
        );
    }

    #[test]
    fn finished_orders_and_other_markets_do_not_work() {
        let mut fx = order(Some(1), Side::Buy, Some(171_000), 100, OrdStatus::New);
        fx.market = Some(Market::Fx);
        let expired = order(Some(2), Side::Buy, Some(171_000), 100, OrdStatus::Expired);
        let done = order(Some(3), Side::Buy, Some(171_000), 100, OrdStatus::DoneForDay);
        let mut all_filled_open = order(Some(4), Side::Buy, Some(171_000), 100, OrdStatus::PartiallyFilled);
        all_filled_open.cum_qty = 100;
        let mut no_side = order(Some(5), Side::Buy, Some(171_000), 100, OrdStatus::New);
        no_side.side = None;
        let replacing = order(Some(6), Side::Buy, Some(170_000), 200, OrdStatus::PendingReplace);
        let rows = [fx, expired, done, all_filled_open, no_side, replacing];
        let buy = working(&rows, "600519", Side::Buy, AT_10, 0, None);
        assert_eq!(
            (buy.shares, buy.amount),
            (200, amt("340000")),
            "only the order with a replace on its way"
        );
    }

    #[test]
    fn unreported_buys_are_pending_rows_and_queued_orders() {
        let rows = book();
        let now = AT_10 + 12 * S;
        // Pending 200 at 1,710.00 and queued 100 at 1,700.00; the rest is known to the server.
        assert_eq!(unreported_buys(&rows, now, 0), amt("512000"));
        assert_eq!(unreported_buys(&rows, now, AT_10 + 10 * S), amt("170000"));
        // Queued orders of every symbol count; a released one does not.
        let mut queued = order(Some(20), Side::Buy, Some(1_000), 300, OrdStatus::PendingNew);
        queued.symbol = "000001".into();
        queued.held = true;
        let mut released = queued.clone();
        released.order_id = Some(21);
        released.status = OrdStatus::New;
        let mut sell = queued.clone();
        sell.order_id = Some(22);
        sell.side = Some(Side::Sell);
        assert_eq!(unreported_buys(&[queued, released, sell], now, 0), amt("3000"));
    }
}
