//! The cost lines on the chart: the average cost of the position in the chart's symbol as the
//! positions tab shows it (EC, established cost), and the average cost the position would have
//! once every open order of the symbol filled at its limit price (ECT, EC target).
//!
//! The line belongs to the A-share cash position of the chart's symbol among the rows the
//! positions tab lists ([`held_rows`]) with a quantity other than zero, and sits at its average cost
//! (`avg_cost`, fee and tax included: the figure of the tab's established cost column). A flat symbol, a
//! symbol without a position or without an average cost, and a margin or non-A-share row have
//! none. The rows come from the positions answer each time the line is drawn, so the line follows
//! every refresh of the positions (after fills, every minute) and goes once the position is
//! closed.
//!
//! Its label is `EC 28@1678.57`: `EC`, the quantity as the tab's quantity column shows it (signed
//! lots for A-shares, without a unit, so a short position reads `EC -3@42.51`) and the average cost
//! with the symbol's two decimals, rounded as the tab rounds it ([`PositionRow::qty_text`],
//! [`PositionRow::price_text`]). The label sits just below the line for a long position and just
//! above it for a short one ([`CostLine::label_side`]), kept inside the plot ([`label_top`]). A cost
//! above or below the plot's price range has no line; its label sits at the plot's top or bottom
//! edge ([`CostLine::edge`]), and the price range is not widened for it.
//!
//! **EC target** ([`target_cost`], [`cost_lines`]): the position once the open orders of the
//! symbol ([`crate::model::order_lines`]: open A-share limit orders, those in the off-hours queue
//! included, their open quantities) filled, buys adding and sells taking away, at the average cost
//! of what builds it, by the average-cost method: when that position lies on the side of the one
//! held, the held shares at their average cost and the orders of that side at their limit prices
//! (orders of the other side reduce it at its average and change no cost); when the orders take the
//! position across zero, the orders of the new side alone. Orders count at their limit prices
//! without fees, the held position at its cost with them. There is none without open orders, when
//! the orders would leave the position flat, or when the position held has no average cost. Its
//! label reads `ECT 30@1652.10`, its quantity and cost written as the EC label's, and sits like
//! it; it is worked out again each time the lines are drawn, so it follows every order, fill and
//! refresh of the positions.
//!
//! **1 day EC** ([`day_cost`], [`DayCosts`]): the average cost of what the day's fills added to the
//! position: the fills of the day on the side of the position held (buys for a long position,
//! sells for a short one) at their average price with their share of the day's charges, the
//! position's day fee shared between the buys and the sells by notional and its day tax (A-share
//! stamp duty, on sells) on the sells, or on the buys of a day without sells. Under FIFO these
//! fills are the newest of the position, so for a long A-share position, whose shares bought today
//! cannot be sold before tomorrow, they are all still held: 1dEC is EC as if the position had been
//! built today alone. Its quantity is that of those fills, at most the position's; its label reads
//! `1dEC 10@1705.00` and sits like the EC label. It comes from the day's fills matched by the
//! position service (`intraday`), so a server that does not send them, a flat row, a margin or
//! non-A-share row and a day without fills on the position's side have none.
//!
//! The position service starts the next day just after midnight Shanghai time and then sends the
//! new day's fills only, so the app keeps each symbol's last 1dEC with its trading day
//! ([`DayCosts::take`], from every positions answer) and shows it until 08:00 Shanghai time of the
//! calendar day after it ([`DayCosts::line`]); from then on only a 1dEC of the new day's fills
//! shows. An answer of the same day replaces the day's lines: a symbol of that day without a
//! 1dEC any more (closed, its fills gone) loses its line at once. The lines are kept in memory for
//! the session only.

use std::collections::HashMap;

use kunlun_client::{Amount, Price, Side};

use crate::model::money::cents_text;
use crate::model::order_lines::OrderLine;
use crate::model::positions::{held_rows, shanghai_day, PositionRow};
use crate::model::targets::signed_lots;

/// Pixels between the average-cost line and its label.
pub const LABEL_GAP: f32 = 3.0;

/// Decimal places the EC target and 1dEC are worked out with before they are rounded to cents for
/// their labels.
pub const TARGET_SCALE: u8 = 6;

/// How long after the midnight that ends its trading day a 1dEC still shows: until 08:00 Shanghai
/// time.
pub const DAY_COST_KEPT_US: u64 = 8 * 3_600_000_000;

/// A cost line: the average cost of a position (EC), of the position the open orders would leave
/// (ECT), or of what the day's fills added to the position (1dEC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostLine {
    /// Average cost: fee and tax included for EC and 1dEC, the orders at their limit prices for ECT
    pub price: Price,
    /// Signed quantity in shares
    pub qty: i64,
    /// `EC 28@1678.57`, `ECT 30@1652.10`, `1dEC 10@1705.00`
    pub label: String,
}

/// Which side of the line its label sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelSide {
    /// Below the line: a long position
    Below,
    /// Above the line: a short position
    Above,
}

/// The edge of the plot where the label of a price outside the plot's range sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// The price is above the range
    Top,
    /// The price is below the range
    Bottom,
}

impl CostLine {
    /// Below the line for a long position, above it for a short one.
    pub fn label_side(&self) -> LabelSide {
        if self.qty < 0 {
            LabelSide::Above
        } else {
            LabelSide::Below
        }
    }

    /// The edge the label sits at when the price lies outside the plot's range from `lo` (its
    /// bottom) to `hi` (its top); `None` when the line is on the plot.
    pub fn edge(&self, lo: f64, hi: f64) -> Option<Edge> {
        let v = value(self.price);
        if v > hi {
            Some(Edge::Top)
        } else if v < lo {
            Some(Edge::Bottom)
        } else {
            None
        }
    }
}

/// The A-share cash row of `symbol` held with a quantity among `rows`.
fn held_row<'a>(rows: &'a [PositionRow], symbol: &str) -> Option<&'a PositionRow> {
    held_rows(rows)
        .into_iter()
        .find(|r| r.qty() != 0 && r.actions_enabled() && r.symbol == symbol)
}

/// The average-cost line of `symbol`'s A-share cash position among `rows` (every row,
/// [`crate::model::positions::rows`]); `None` without such a position with a quantity and an
/// average cost.
pub fn cost_line(rows: &[PositionRow], symbol: &str) -> Option<CostLine> {
    let row = held_row(rows, symbol)?;
    let price = row.position.as_ref()?.avg_cost?;
    Some(CostLine {
        price,
        qty: row.qty(),
        label: format!("EC {}@{}", row.qty_text(), row.price_text(price)),
    })
}

/// The EC line of `symbol` among `rows` and its EC target with the open orders `orders` of the
/// symbol ([`crate::model::order_lines::order_lines`]); the target is `None` without orders, and
/// when a position is held without an average cost.
pub fn cost_lines(rows: &[PositionRow], orders: &[OrderLine], symbol: &str) -> (Option<CostLine>, Option<CostLine>) {
    let ec = cost_line(rows, symbol);
    let start = match (held_row(rows, symbol), &ec) {
        (None, _) => Some(None),
        (Some(_), Some(ec)) => Some(Some((ec.qty, ec.price))),
        (Some(_), None) => None,
    };
    let ect = start.and_then(|s| target_cost(s, orders));
    (ec, ect)
}

/// The 1dEC line (see the module documentation) of `row`, an A-share cash row with a quantity and
/// the day's fills matched; `None` for any other row, without fills on the side of the position, or
/// when a figure does not fit.
pub fn day_cost(row: &PositionRow) -> Option<CostLine> {
    let (p, f, qty) = (row.position.as_ref()?, row.intraday?, row.qty());
    if qty == 0 || !row.actions_enabled() {
        return None;
    }
    // The day's buys and sells: those of its round trips and the unmatched ones of either side.
    let bought = (
        f.round_qty.checked_add(f.open_qty.max(0))?,
        f.round_buy_amt.0.checked_add(f.open_cost.0.max(0))?,
    );
    let sold = (
        f.round_qty.checked_add(f.open_qty.min(0).checked_neg()?)?,
        f.round_sell_amt.0.checked_add(f.open_cost.0.min(0).checked_neg()?)?,
    );
    let long = qty > 0;
    let ((shares, notional), other) = if long { (bought, sold.1) } else { (sold, bought.1) };
    if shares <= 0 || notional <= 0 {
        return None;
    }
    let fee = p.figures.fee.0.checked_mul(notional)? / notional.checked_add(other)?;
    let sells_pay_tax = !long || other == 0;
    let tax = if sells_pay_tax { p.figures.tax.0 } else { 0 };
    let charges = fee.checked_add(tax)?;
    // Buys cost their charges on top; sells bring in their notional less them.
    let cost = if long {
        notional.checked_add(charges)?
    } else {
        notional.checked_sub(charges)?
    };
    let per_share =
        i128::from(shares).checked_mul(Amount::from_units(1).0 / 10i128.checked_pow(u32::from(TARGET_SCALE))?)?;
    if cost <= 0 {
        return None;
    }
    let avg = (cost + per_share / 2) / per_share;
    let price = Price::new(i64::try_from(avg).ok()?, TARGET_SCALE)?;
    let shown = shares.min(qty.checked_abs()?) * qty.signum();
    Some(CostLine {
        price,
        qty: shown,
        label: format!("1dEC {}@{}", signed_lots(shown), cents_text(avg, TARGET_SCALE)?),
    })
}

/// The 1dEC lines of the positions answers, each kept with its trading day so that it outlasts the
/// position service's new day (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DayCosts {
    /// Symbol → trading day (`YYYYMMDD`) and its 1dEC
    lines: HashMap<String, (u32, CostLine)>,
}

impl DayCosts {
    /// Takes the 1dEC lines of `rows`, every row of a positions answer: the lines of the answer's
    /// trading day (the latest of its A-share cash rows) are replaced by those of the answer; the
    /// lines of an earlier day stay. An answer without A-share cash rows changes nothing.
    pub fn take(&mut self, rows: &[PositionRow]) {
        let cash: Vec<(&PositionRow, u32)> = rows
            .iter()
            .filter(|r| r.actions_enabled())
            .filter_map(|r| r.position.as_ref().map(|p| (r, p.trading_day)))
            .collect();
        let Some(day) = cash.iter().map(|(_, d)| *d).max() else {
            return;
        };
        self.lines.retain(|_, (kept, _)| *kept < day);
        for (row, day) in cash {
            if let Some(line) = day_cost(row) {
                self.lines.insert(row.symbol.clone(), (day, line));
            }
        }
    }

    /// The 1dEC line of `symbol` at `now_us`: the one kept for it until 08:00 Shanghai time of the
    /// day after its trading day ([`DAY_COST_KEPT_US`] after that day's end).
    pub fn line(&self, symbol: &str, now_us: u64) -> Option<&CostLine> {
        let (day, line) = self.lines.get(symbol)?;
        let shown_day = shanghai_day(now_us.saturating_sub(DAY_COST_KEPT_US))?;
        (shown_day <= *day).then_some(line)
    }
}

/// `p` with [`TARGET_SCALE`] decimals, as a mantissa (rounded half away from zero when it has more).
fn at_target_scale(p: Price) -> Option<i128> {
    let m = i128::from(p.mantissa);
    if p.scale <= TARGET_SCALE {
        m.checked_mul(10i128.checked_pow(u32::from(TARGET_SCALE - p.scale))?)
    } else {
        let div = 10i128.checked_pow(u32::from(p.scale - TARGET_SCALE))?;
        Some((m + m.signum() * div / 2) / div)
    }
}

/// The EC target (see the module documentation) of the position `start` (signed shares and average
/// cost; `None` when flat) with the open orders `orders`; `None` without orders, when the orders
/// leave the position flat, or when a figure does not fit.
pub fn target_cost(start: Option<(i64, Price)>, orders: &[OrderLine]) -> Option<CostLine> {
    if orders.is_empty() {
        return None;
    }
    let signed = |o: &OrderLine| {
        let q = i64::try_from(o.qty).unwrap_or(i64::MAX);
        if o.side == Side::Buy {
            q
        } else {
            -q
        }
    };
    let held = start.map_or(0, |(q, _)| q);
    let net = orders.iter().map(signed).fold(held, i64::saturating_add);
    if net == 0 {
        return None;
    }
    let side = if net > 0 { Side::Buy } else { Side::Sell };
    let (mut shares, mut value) = (0i128, 0i128);
    if let Some((q, cost)) = start.filter(|(q, _)| *q != 0 && (*q > 0) == (net > 0)) {
        shares += i128::from(q.unsigned_abs());
        value = value.checked_add(i128::from(q.unsigned_abs()).checked_mul(at_target_scale(cost)?)?)?;
    }
    for o in orders.iter().filter(|o| o.side == side) {
        shares += i128::from(o.qty);
        value = value.checked_add(i128::from(o.qty).checked_mul(at_target_scale(o.price)?)?)?;
    }
    if shares == 0 {
        return None;
    }
    let avg = (value + shares / 2) / shares;
    let price = Price::new(i64::try_from(avg).ok()?, TARGET_SCALE)?;
    Some(CostLine {
        price,
        qty: net,
        label: format!("ECT {}@{}", signed_lots(net), cents_text(avg, TARGET_SCALE)?),
    })
}

/// Top of a label `height` pixels tall for a line at height `line_y` on a plot from `top` to
/// `bottom`: [`LABEL_GAP`] below the line or above it by `side`, kept inside the plot; at the
/// plot's top or bottom `edge` for a price outside its range.
pub fn label_top(line_y: f32, height: f32, side: LabelSide, edge: Option<Edge>, top: f32, bottom: f32) -> f32 {
    let lowest = (bottom - height).max(top);
    match edge {
        Some(Edge::Top) => top,
        Some(Edge::Bottom) => lowest,
        None => {
            let wanted = match side {
                LabelSide::Below => line_y + LABEL_GAP,
                LabelSide::Above => line_y - LABEL_GAP - height,
            };
            wanted.clamp(top, lowest)
        }
    }
}

/// Value of a price on the plot's scale.
fn value(p: Price) -> f64 {
    p.mantissa as f64 / 10f64.powi(i32::from(p.scale))
}

#[cfg(test)]
mod tests {
    use kunlun_client::{
        Amount, Ccy, IntradayFigures, MarkKind, Market, PnlAmounts, PositionSnapshot, Side, TargetSnapshot,
        TargetSource, TradeClass,
    };

    use super::*;
    use crate::model::positions::{rows, rows_with, LivePrices};

    /// 2026-11-09 10:35 Shanghai.
    const NOW: u64 = 1_794_191_700_000_000;
    const DAY: u32 = 20_261_109;

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// A cash position of `qty` shares of `symbol` with the average cost `avg`.
    fn held(symbol: &str, qty: i64, avg: Option<&str>) -> PositionSnapshot {
        PositionSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            trading_day: DAY,
            q_open: qty,
            qty,
            lots: 1,
            cost: Amount::ZERO,
            avg_cost: avg.map(px),
            avg_px: avg.map(px),
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            mark_stale: false,
            prev_close: None,
            fifo_rev: 0,
            figures: PnlAmounts::default(),
        }
    }

    /// A buy target of `symbol` without a position.
    fn target(symbol: &str) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            trading_day: DAY,
            side: Some(Side::Buy),
            amount: "200000".parse().unwrap(),
            rev: 1,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: DAY,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
        }
    }

    fn line_of(snapshots: &[PositionSnapshot], symbol: &str) -> Option<CostLine> {
        cost_line(&rows(snapshots, &[], &LivePrices::default(), NOW, 0), symbol)
    }

    fn label_of(symbol: &str, qty: i64, avg: &str) -> String {
        line_of(&[held(symbol, qty, Some(avg))], symbol).expect("a line").label
    }

    #[test]
    fn the_line_is_the_held_a_share_cash_position_of_the_symbol() {
        let mut margin = held("600519", 100, Some("1500.00"));
        margin.trade_class = TradeClass::MarginBuy;
        let mut margin_only = held("601318", 500, Some("50.00"));
        margin_only.trade_class = TradeClass::MarginBuy;
        let mut closed = held("600000", 0, Some("10.00"));
        closed.q_open = 500;
        let mut fx = held("EURUSD", 100_000, Some("1.08"));
        fx.market = Market::Fx;
        fx.ccy = Ccy::USD;
        let snapshots = [
            held("600519", 2_800, Some("1678.5714")),
            margin,
            margin_only,
            held("600036", -300, Some("42.505")),
            closed,
            held("000001", 100, None),
            fx,
        ];
        let all = rows(&snapshots, &[target("300750")], &LivePrices::default(), NOW, 0);
        // The cash row of the symbol, at its average cost with fees; the margin row next to it
        // changes nothing.
        assert_eq!(
            cost_line(&all, "600519"),
            Some(CostLine {
                price: px("1678.5714"),
                qty: 2_800,
                label: "EC 28@1678.57".into()
            })
        );
        assert_eq!(
            cost_line(&all, "600036").map(|l| (l.qty, l.label)),
            Some((-300, "EC -3@42.51".into()))
        );
        // Flat, a margin row alone, no average cost, a target alone, another market, no row: none.
        for symbol in ["600000", "601318", "000001", "300750", "EURUSD", "688981"] {
            assert_eq!(cost_line(&all, symbol), None, "{symbol}");
        }
        assert_eq!(cost_line(&[], "600519"), None, "no positions answer");
    }

    #[test]
    fn the_line_follows_the_positions_answer() {
        let at = |qty: i64, avg: &str| line_of(&[held("600519", qty, Some(avg))], "600519").map(|l| l.label);
        assert_eq!(at(600, "1438.74"), Some("EC 6@1438.74".into()));
        // A fill moved the average and the quantity.
        assert_eq!(at(900, "1440.1234"), Some("EC 9@1440.12".into()));
        // Closed: the line goes.
        assert_eq!(line_of(&[held("600519", 0, None)], "600519"), None);
    }

    #[test]
    fn labels_read_like_the_positions_tab() {
        // `EC`, the quantity in signed lots without a unit, `@` without spaces, the price with two
        // decimals rounded half away from zero.
        assert_eq!(label_of("600519", 600, "1438.74"), "EC 6@1438.74");
        assert_eq!(label_of("600036", -300, "42.51"), "EC -3@42.51");
        assert_eq!(label_of("600519", 150, "1455.335"), "EC 1.5@1455.34");
        assert_eq!(label_of("600519", 100, "1455.3349"), "EC 1@1455.33");
        assert_eq!(label_of("600036", -350, "9.995"), "EC -3.5@10.00");
        assert_eq!(label_of("600519", 2_800, "1700"), "EC 28@1700.00");
        assert_eq!(label_of("000001", 10_000, "8.5"), "EC 100@8.50");
        // The same texts as the tab's quantity and average cost columns.
        let all = rows(
            &[held("600519", 2_850, Some("1678.5714"))],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        );
        let row = &all[0];
        assert_eq!(
            cost_line(&all, "600519").unwrap().label,
            format!("EC {}@{}", row.qty_text(), row.price_text(px("1678.5714")))
        );
    }

    #[test]
    fn a_long_position_is_labelled_below_the_line_and_a_short_one_above() {
        let side = |qty: i64| {
            line_of(&[held("600519", qty, Some("1455.34"))], "600519")
                .unwrap()
                .label_side()
        };
        assert_eq!(
            (side(600), side(1), side(-300), side(-1)),
            (LabelSide::Below, LabelSide::Below, LabelSide::Above, LabelSide::Above)
        );
    }

    #[test]
    fn a_cost_outside_the_price_range_is_labelled_at_its_edge() {
        let line = line_of(&[held("600519", 600, Some("1455.34"))], "600519").unwrap();
        assert_eq!(line.edge(1450.0, 1460.0), None);
        assert_eq!(
            (line.edge(1455.34, 1460.0), line.edge(1450.0, 1455.34)),
            (None, None),
            "on the plot's bottom or top"
        );
        assert_eq!(line.edge(1440.0, 1455.0), Some(Edge::Top));
        assert_eq!(line.edge(1456.0, 1470.0), Some(Edge::Bottom));
        // A short position the same way.
        let short = line_of(&[held("600036", -300, Some("42.51"))], "600036").unwrap();
        assert_eq!(
            (short.edge(40.0, 42.0), short.edge(43.0, 44.0), short.edge(42.0, 43.0)),
            (Some(Edge::Top), Some(Edge::Bottom), None)
        );
    }

    #[test]
    fn the_label_sits_by_the_line_inside_the_plot() {
        // A plot from 100 to 400 px, a label 17 px tall.
        let top = |y: f32, side: LabelSide, edge: Option<Edge>| label_top(y, 17.0, side, edge, 100.0, 400.0);
        // Just below the line (its top 3 px under it), or just above it (its bottom 3 px over it).
        assert_eq!(
            (top(200.0, LabelSide::Below, None), top(200.0, LabelSide::Above, None)),
            (203.0, 180.0)
        );
        // Near the bottom or the top it stays inside the plot.
        assert_eq!(
            (top(395.0, LabelSide::Below, None), top(105.0, LabelSide::Above, None)),
            (383.0, 100.0)
        );
        assert_eq!(
            (top(395.0, LabelSide::Above, None), top(105.0, LabelSide::Below, None)),
            (375.0, 108.0)
        );
        // A price off the plot: at its top or bottom edge whatever the side.
        for side in [LabelSide::Below, LabelSide::Above] {
            assert_eq!(
                (top(40.0, side, Some(Edge::Top)), top(460.0, side, Some(Edge::Bottom))),
                (100.0, 383.0)
            );
        }
        // A plot lower than the label: at its top.
        assert_eq!(label_top(110.0, 17.0, LabelSide::Below, None, 100.0, 110.0), 100.0);
    }

    fn order(side: Side, lots: u64, price: &str) -> OrderLine {
        OrderLine {
            side,
            price: px(price),
            qty: lots * 100,
        }
    }

    fn ect(start: Option<(i64, &str)>, orders: &[OrderLine]) -> Option<(i64, String)> {
        target_cost(start.map(|(q, c)| (q, px(c))), orders).map(|l| (l.qty, l.label))
    }

    #[test]
    fn the_target_adds_the_orders_of_the_side_at_their_prices() {
        // 16 lots at 36.63 and 12 lots more bid at 35.00: 28 lots at (1600 × 36.63 + 1200 × 35.00) ÷ 2800.
        assert_eq!(
            ect(Some((1_600, "36.63")), &[order(Side::Buy, 12, "35.00")]),
            Some((2_800, "ECT 28@35.93".into()))
        );
        // Two prices of the side; the held cost with more decimals counts as it is:
        // (1600 × 36.6349 + 1000 × 35.00 + 400 × 34.50) ÷ 3000 = 35.80528.
        let t = target_cost(
            Some((1_600, px("36.6349"))),
            &[order(Side::Buy, 10, "35.00"), order(Side::Buy, 4, "34.50")],
        )
        .unwrap();
        assert_eq!(
            (t.qty, t.label.as_str(), t.price),
            (3_000, "ECT 30@35.81", Price::new(35_805_280, TARGET_SCALE).unwrap())
        );
        // Sells of a long position reduce it at its average: the cost stays.
        assert_eq!(
            ect(Some((1_600, "36.63")), &[order(Side::Sell, 6, "38.00")]),
            Some((1_000, "ECT 10@36.63".into()))
        );
        // Both sides: the buys build the cost, the sells reduce it.
        assert_eq!(
            ect(
                Some((1_600, "36.63")),
                &[order(Side::Buy, 12, "35.00"), order(Side::Sell, 8, "38.00")]
            ),
            Some((2_000, "ECT 20@35.93".into()))
        );
        // A short position adds sells and covers with buys the same way.
        assert_eq!(
            ect(Some((-300, "42.51")), &[order(Side::Sell, 1, "43.00")]),
            Some((-400, "ECT -4@42.63".into()))
        );
        assert_eq!(
            ect(Some((-300, "42.51")), &[order(Side::Buy, 2, "41.00")]),
            Some((-100, "ECT -1@42.51".into()))
        );
    }

    #[test]
    fn the_target_across_zero_or_without_a_position_takes_the_orders_alone() {
        // 16 lots long, 20 lots offered: 4 lots short at the sells' price.
        assert_eq!(
            ect(Some((1_600, "36.63")), &[order(Side::Sell, 20, "38.00")]),
            Some((-400, "ECT -4@38.00".into()))
        );
        // Without a position, the bids at their average price.
        assert_eq!(
            ect(None, &[order(Side::Buy, 2, "10.00"), order(Side::Buy, 1, "10.30")]),
            Some((300, "ECT 3@10.10".into()))
        );
        // An odd lot shows in lots with decimals.
        assert_eq!(
            ect(Some((150, "10.00")), &[order(Side::Buy, 1, "11.00")]),
            Some((250, "ECT 2.5@10.40".into()))
        );
    }

    #[test]
    fn no_target_without_orders_when_flat_after_them_or_without_a_cost() {
        assert_eq!(ect(Some((1_600, "36.63")), &[]), None, "no orders");
        assert_eq!(ect(None, &[]), None);
        assert_eq!(
            ect(Some((1_600, "36.63")), &[order(Side::Sell, 16, "38.00")]),
            None,
            "the orders close it"
        );
        assert_eq!(
            ect(None, &[order(Side::Buy, 2, "10.00"), order(Side::Sell, 2, "10.50")]),
            None
        );
        // The lines of a symbol: EC from the positions, ECT with the orders.
        let all = rows(
            &[held("600519", 1_600, Some("36.63")), held("000001", 500, None)],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        );
        let buy = [order(Side::Buy, 12, "35.00")];
        let (ec, ect) = cost_lines(&all, &buy, "600519");
        assert_eq!(
            (ec.unwrap().label, ect.unwrap().label),
            ("EC 16@36.63".to_string(), "ECT 28@35.93".to_string())
        );
        assert_eq!(cost_lines(&all, &[], "600519").1, None, "no orders, no ECT");
        // Held without an average cost: no EC and no target; not held at all: the orders alone.
        assert_eq!(cost_lines(&all, &buy, "000001"), (None, None));
        let (ec, ect) = cost_lines(&all, &buy, "300750");
        assert_eq!((ec, ect.map(|l| l.label)), (None, Some("ECT 12@35.00".to_string())));
        // A target is placed like EC: below the line when long, above when short.
        assert_eq!(
            target_cost(Some((1_600, px("36.63"))), &[order(Side::Sell, 20, "38.00")])
                .unwrap()
                .label_side(),
            LabelSide::Above
        );
    }

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    /// The day's fills of a position matched: `round` shares bought for `buys` and sold for `sells`
    /// in round trips, `open` shares left unmatched for `cost` (signed).
    fn fills(round: i64, (buys, sells): (&str, &str), open: i64, cost: &str) -> IntradayFigures {
        IntradayFigures {
            round_qty: round,
            round_buy_amt: amt(buys),
            round_sell_amt: amt(sells),
            open_qty: open,
            open_cost: amt(cost),
        }
    }

    /// `snapshot` on `day` with the day's `fee` and `tax` and its fills matched.
    fn on_day(
        mut snapshot: PositionSnapshot,
        day: u32,
        (fee, tax): (&str, &str),
        f: Option<IntradayFigures>,
    ) -> (PositionSnapshot, Option<IntradayFigures>) {
        snapshot.trading_day = day;
        snapshot.figures = PnlAmounts {
            fee: amt(fee),
            tax: amt(tax),
            ..PnlAmounts::default()
        };
        (snapshot, f)
    }

    /// The rows of `positions` with their fills.
    fn rows_of(positions: &[(PositionSnapshot, Option<IntradayFigures>)]) -> Vec<PositionRow> {
        let (snapshots, intraday): (Vec<_>, Vec<_>) = positions.iter().cloned().unzip();
        rows_with(&snapshots, &intraday, &[], &LivePrices::default(), NOW, 0)
    }

    /// The 1dEC label of the first of `positions`.
    fn day_label(position: (PositionSnapshot, Option<IntradayFigures>)) -> Option<String> {
        day_cost(&rows_of(&[position])[0]).map(|l| l.label)
    }

    #[test]
    fn the_day_cost_is_the_days_fills_of_the_positions_side_with_their_charges() {
        // 2,000 shares at the open, 1,000 bought at 1,705.00 and 200 sold at 1,712.00: the buys at
        // their price with their share of the fee by notional, (1,705,000.00 + 51.15 × 1,705,000.00
        // ÷ 2,047,400.00) ÷ 1,000 = 1,705.042596; the stamp duty is the sells'.
        let example = on_day(
            held("600519", 2_800, Some("1678.5714")),
            DAY,
            ("51.15", "342.40"),
            Some(fills(200, ("341000", "342400"), 800, "1364000")),
        );
        let line = day_cost(&rows_of(&[example])[0]).unwrap();
        assert_eq!(
            (line.qty, line.label.as_str(), line.price),
            (
                1_000,
                "1dEC 10@1705.04",
                Price::new(1_705_042_596, TARGET_SCALE).unwrap()
            )
        );
        assert_eq!(line.label_side(), LabelSide::Below);
        // Buys alone carry the whole fee, and the tax of a day without sells: (6,000.00 + 5.00 +
        // 1.00) ÷ 600.
        let bought = |fee: &str, tax: &str| {
            day_label(on_day(
                held("000001", 1_600, Some("9.80")),
                DAY,
                (fee, tax),
                Some(fills(0, ("0", "0"), 600, "6000")),
            ))
        };
        assert_eq!(
            (bought("5", "0"), bought("5", "1"), bought("0", "0")),
            (
                Some("1dEC 6@10.01".into()),
                Some("1dEC 6@10.01".into()),
                Some("1dEC 6@10.00".into())
            )
        );
        // A short position: the day's sells bring in their notional less their charges,
        // (12,750.00 − 5.00 − 6.38) ÷ 300.
        let short = on_day(
            held("600036", -300, Some("42.51")),
            DAY,
            ("5", "6.38"),
            Some(fills(0, ("0", "0"), -300, "-12750")),
        );
        assert_eq!(
            day_cost(&rows_of(&[short])[0]).map(|l| (l.qty, l.label_side(), l.label)),
            Some((-300, LabelSide::Above, "1dEC -3@42.46".into()))
        );
        // More bought than held: the quantity is the position's, the cost that of the day's buys.
        let more = on_day(
            held("600519", 500, Some("10.00")),
            DAY,
            ("0", "0"),
            Some(fills(300, ("3000", "3300"), 500, "5500")),
        );
        assert_eq!(day_label(more), Some("1dEC 5@10.63".into()));
    }

    #[test]
    fn no_day_cost_without_fills_on_the_positions_side() {
        let none =
            |snapshot: PositionSnapshot, f: Option<IntradayFigures>| day_label(on_day(snapshot, DAY, ("5", "0"), f));
        let bought = Some(fills(0, ("0", "0"), 600, "6000"));
        // Only sold today, nothing filled, the fills not known.
        assert_eq!(
            none(
                held("600519", 1_000, Some("10.00")),
                Some(fills(0, ("0", "0"), -200, "-2100"))
            ),
            None,
            "sold only"
        );
        assert_eq!(
            none(held("600519", 1_000, Some("10.00")), Some(IntradayFigures::default())),
            None,
            "no fills"
        );
        assert_eq!(none(held("600519", 1_000, Some("10.00")), None), None, "not known");
        // Flat, a margin row, another market.
        let mut closed = held("600519", 0, None);
        closed.q_open = 600;
        assert_eq!(none(closed, bought), None, "flat");
        let mut margin = held("600519", 600, Some("10.00"));
        margin.trade_class = TradeClass::MarginBuy;
        assert_eq!(none(margin, bought), None, "margin");
        let mut fx = held("EURUSD", 100_000, Some("1.08"));
        (fx.market, fx.ccy) = (Market::Fx, Ccy::USD);
        assert_eq!(none(fx, Some(fills(0, ("0", "0"), 100_000, "108000"))), None, "FX");
    }

    /// `hours` and `minutes` past midnight Shanghai time of the day `days` after [`DAY`].
    fn at(days: u64, hours: u64, minutes: u64) -> u64 {
        const MINUTE: u64 = 60_000_000;
        NOW - (10 * 60 + 35) * MINUTE + days * 24 * 60 * MINUTE + (hours * 60 + minutes) * MINUTE
    }

    #[test]
    fn the_day_cost_stays_until_eight_the_next_morning() {
        assert_eq!(
            (shanghai_day(at(0, 10, 35)), shanghai_day(at(1, 0, 0)), at(0, 10, 35)),
            (Some(DAY), Some(DAY + 1), NOW)
        );
        let mut kept = DayCosts::default();
        let label = |kept: &DayCosts, symbol: &str, now: u64| kept.line(symbol, now).map(|l| l.label.clone());
        let bought = |symbol: &str, day: u32, cost: &str| {
            on_day(
                held(symbol, 1_600, Some("9.80")),
                day,
                ("0", "0"),
                Some(fills(0, ("0", "0"), 600, cost)),
            )
        };
        // The day's fills of two symbols.
        kept.take(&rows_of(&[
            bought("000001", DAY, "6000"),
            bought("600036", DAY, "25500"),
        ]));
        assert_eq!(
            (label(&kept, "000001", NOW), label(&kept, "600036", NOW)),
            (Some("1dEC 6@10.00".into()), Some("1dEC 6@42.50".into()))
        );
        assert_eq!(label(&kept, "600519", NOW), None, "no fills of its own");
        // After the close, through midnight and the position service's next day: kept until 08:00.
        let next_day = rows_of(&[(bought("000001", DAY + 1, "0").0, Some(IntradayFigures::default()))]);
        kept.take(&next_day);
        for now in [at(0, 15, 0), at(0, 23, 59), at(1, 0, 6), at(1, 7, 59)] {
            assert_eq!(
                (label(&kept, "000001", now), label(&kept, "600036", now)),
                (Some("1dEC 6@10.00".into()), Some("1dEC 6@42.50".into())),
                "{now}"
            );
        }
        for now in [at(1, 8, 0), at(1, 9, 30), at(2, 7, 0)] {
            assert_eq!(
                (label(&kept, "000001", now), label(&kept, "600036", now)),
                (None, None),
                "{now}"
            );
        }
        // The new day's fills make the new day's line, kept the same way.
        kept.take(&rows_of(&[bought("000001", DAY + 1, "6600")]));
        assert_eq!(
            (
                label(&kept, "000001", at(1, 9, 31)),
                label(&kept, "000001", at(2, 7, 59)),
                label(&kept, "000001", at(2, 8, 0))
            ),
            (Some("1dEC 6@11.00".into()), Some("1dEC 6@11.00".into()), None)
        );
        // An answer of the same day without the line (its fills gone): the line goes at once; one
        // without A-share cash rows changes nothing.
        let mut same_day = DayCosts::default();
        same_day.take(&rows_of(&[
            bought("000001", DAY, "6000"),
            bought("600036", DAY, "25500"),
        ]));
        same_day.take(&rows_of(&[(bought("000001", DAY, "6000").0, None)]));
        assert_eq!(
            (label(&same_day, "000001", NOW), label(&same_day, "600036", NOW)),
            (None, None)
        );
        same_day.take(&rows_of(&[bought("600036", DAY, "25500")]));
        same_day.take(&[]);
        assert_eq!(label(&same_day, "600036", NOW), Some("1dEC 6@42.50".into()));
    }
}
