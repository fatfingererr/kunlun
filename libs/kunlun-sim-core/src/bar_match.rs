//! Bar-driven matching (`fill_mode = "quote_bar"`) as pure functions: which complete bar may fill
//! an order, whether its price range reached the limit, how much of the bar's volume an order
//! gets, and at what price.
//!
//! # Rules
//!
//! | Question | Rule |
//! |---|---|
//! | Eligible bar ([`eligible`]) | Complete (`final`), and under `touch` it **starts at or after** the order's acceptance (the bar the order arrived in does not count: its range may predate the order); under `conservative` it ends after the acceptance |
//! | Touched ([`touched`]) | `touch`: buy `limit >= low`, sell `limit <= high`; `conservative`: buy `limit >= high`, sell `limit <= low` |
//! | Fill price | A limit order never fills worse than its limit: at the bar's `open` when the bar started at or after the acceptance and opened better than the limit (buy `open < limit`, sell `open > limit`: the order was marketable when the bar opened), otherwise at the limit ([`limit_fill_price`]); a day market order at the bar's least favourable price (buy `high`, sell `low`, [`market_bar_price`]) |
//! | Volume pool ([`bar_pool`]) | Each complete bar has one pool per side: `floor(volume x max_participation_pct / 100)`, shared by every order of the simulator (any account) |
//! | Allocation ([`match_bar`]) | Within a side: market orders first, then the better limit (buy: higher; sell: lower), then the earlier acceptance, then the lower order id ([`priority`]) |
//! | Quantity ([`fill_qty_for_bar`]) | `min(leaves, available)` rounded down to the side's lot (buy 100 shares, sell 1); 0 means no fill on this bar |
//! | Zero volume | No fill, even when touched |
//! | Immediate orders ([`immediate`]) | IOC/FOK decide at once on the latest complete bar no older than `ioc_max_bar_age_ms`: a limit buy needs `limit >= close`, a limit sell `limit <= close`, and fills at `close` (at the limit when they are equal); a market order takes `close`. IOC fills what the pool still holds; FOK fills only when the pool covers the whole quantity |
//! | Without the volume rule | `volume_limit = false`: every touched order fills its whole remaining quantity |
//!
//! Every fill caused by a bar carries the bar's end as its transaction time, so a replayed
//! journal knows which bars each order has used ([`Resting::last_bar_checked_us`]) and how much
//! of each pool is gone ([`PoolUse`]); feeding the same bars again then produces no second fill.
//!
//! # Worked example (golden tests below)
//!
//! Bars of 600519, accepted at 09:41:30 unless noted:
//!
//! | Bar (end) | Open | High | Low | Close | Volume |
//! |---|---|---|---|---|---|
//! | B1 09:45 | 1700.00 | 1705.00 | 1698.50 | 1699.00 | 900 |
//! | B2 09:50 | 1699.00 | 1701.50 | 1696.00 | 1697.20 | 300 |
//! | B3 09:55 | 1697.20 | 1699.80 | 1694.00 | 1699.50 | 500 |
//! | B4 10:00 | 1699.50 | 1713.00 | 1699.00 | 1712.50 | 200 |
//! | B5 10:05 | 1712.50 | 1716.00 | 1712.00 | 1715.00 | 1,000 |
//! | B6 10:10 | 1715.00 | 1715.00 | 1715.00 | 1715.00 | 0 |
//!
//! A buy of 1,000 at 1700.00 fills 300 on B2 at 1699.00, 500 on B3 at 1697.20 and 200 on B4 at
//! 1699.50, each bar's open, which was already below the limit; B1 is the bar it arrived in and
//! does not count. A buy at 1695.00 fills on B3 at 1695.00: B3 opened above the limit and traded
//! down to it.

use std::cmp::Ordering;

use kunlun_common::engine::Side;
use kunlun_common::market::Price;
use kunlun_common::quote::cna::{period_us, CnaBar};
use serde::{Deserialize, Serialize};

/// Touch rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// The bar's range reached the limit: buy `limit >= low`, sell `limit <= high`.
    #[default]
    Touch,
    /// The whole range is inside the limit: buy `limit >= high`, sell `limit <= low`.
    Conservative,
}

/// One bar as the matcher sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarView {
    /// End of the bar (UTC unix microseconds).
    pub end_us: i64,
    /// Bar period in microseconds.
    pub period_us: i64,
    /// Opening price.
    pub open: Price,
    /// Highest price.
    pub high: Price,
    /// Lowest price.
    pub low: Price,
    /// Closing price.
    pub close: Price,
    /// Traded quantity in shares.
    pub volume: u64,
    /// Whether the bar is complete.
    pub is_final: bool,
}

impl BarView {
    /// Start of the bar.
    pub fn start_us(&self) -> i64 {
        self.end_us - self.period_us
    }

    /// The view of a pushed A-share bar of a `period_s`-second period; `Err` when its prices
    /// are not valid.
    pub fn from_cna(bar: &CnaBar, period_s: u32) -> Result<Self, String> {
        let p = bar.prices()?;
        p.check()?;
        Ok(Self {
            end_us: bar.bar_end_us,
            period_us: period_us(period_s),
            open: p.open,
            high: p.high,
            low: p.low,
            close: p.close,
            volume: bar.volume,
            is_final: bar.is_final,
        })
    }
}

/// Price instruction of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderPx {
    /// Limit order at this price.
    Limit(Price),
    /// Market order.
    Market,
}

/// Whether `bar` may fill an order accepted at `accepted_us`: complete, and (touch) starting at
/// or after the acceptance or (conservative) ending after it.
pub fn eligible(accepted_us: i64, bar: &BarView, rule: Rule) -> bool {
    bar.is_final
        && (match rule {
            Rule::Touch => bar.start_us() >= accepted_us,
            Rule::Conservative => bar.end_us > accepted_us,
        })
}

/// Whether the bar's prices reached a limit of `side` under `rule`.
pub fn touched(side: Side, limit: Price, bar: &BarView, rule: Rule) -> bool {
    let at_least = |a: &Price, b: &Price| a.cmp_value(b) != Ordering::Less;
    match (rule, side) {
        (Rule::Touch, Side::Buy) => at_least(&limit, &bar.low),
        (Rule::Touch, Side::Sell) => at_least(&bar.high, &limit),
        (Rule::Conservative, Side::Buy) => at_least(&limit, &bar.high),
        (Rule::Conservative, Side::Sell) => at_least(&bar.low, &limit),
    }
}

/// Whether a limit of `side` can fill now against the latest complete bar: buy `limit >= close`,
/// sell `limit <= close`.
pub fn marketable_now(side: Side, limit: Price, last_final: &BarView) -> bool {
    match side {
        Side::Buy => limit.cmp_value(&last_final.close) != Ordering::Less,
        Side::Sell => limit.cmp_value(&last_final.close) != Ordering::Greater,
    }
}

/// `price` when it is better than `limit` for `side` (buy: lower; sell: higher), otherwise
/// `limit`: never worse than the limit.
pub fn better_or_limit(side: Side, limit: Price, price: Price) -> Price {
    let better = match side {
        Side::Buy => price.cmp_value(&limit) == Ordering::Less,
        Side::Sell => price.cmp_value(&limit) == Ordering::Greater,
    };
    if better {
        price
    } else {
        limit
    }
}

/// Price of a limit order of `side` accepted at `accepted_us` and filled on `bar`: the bar's open
/// when the bar started at or after the acceptance and opened better than the limit (the order was
/// marketable when the bar opened), otherwise the limit (the price came to the limit during the
/// bar, or the bar opened before the order existed).
pub fn limit_fill_price(side: Side, limit: Price, accepted_us: i64, bar: &BarView) -> Price {
    if bar.start_us() >= accepted_us {
        better_or_limit(side, limit, bar.open)
    } else {
        limit
    }
}

/// Price of a day market order filled on `bar`: the least favourable price of the bar (buy
/// `high`, sell `low`).
pub fn market_bar_price(side: Side, bar: &BarView) -> Price {
    match side {
        Side::Buy => bar.high,
        Side::Sell => bar.low,
    }
}

/// Volume of one side's pool of a bar: `floor(volume x participation_pct / 100)`.
pub fn bar_pool(volume: u64, participation_pct: u8) -> u64 {
    let v = (u128::from(volume) * u128::from(participation_pct.min(100))) / 100;
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// Quantity an order fills on one bar: `min(leaves, available)` rounded down to `lot` (at least
/// 1); 0 means no fill.
pub fn fill_qty_for_bar(leaves: u64, available: u64, lot: u64) -> u64 {
    let lot = lot.max(1);
    let q = leaves.min(available);
    q - (q % lot)
}

/// Volume rule of the simulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeRule {
    /// Whether fills are bounded by the bar's volume.
    pub limit: bool,
    /// Share of a bar's volume the simulator may take, in whole percent (1-100).
    pub participation_pct: u8,
}

impl VolumeRule {
    /// Fills bounded by the whole volume of the bar.
    pub const FULL_VOLUME: VolumeRule = VolumeRule {
        limit: true,
        participation_pct: 100,
    };
    /// Every touched order fills its whole quantity.
    pub const UNLIMITED: VolumeRule = VolumeRule {
        limit: false,
        participation_pct: 100,
    };

    /// Size of one side's pool of `bar` (unbounded without the volume rule).
    pub fn pool(&self, bar: &BarView) -> u64 {
        if self.limit {
            bar_pool(bar.volume, self.participation_pct)
        } else {
            u64::MAX
        }
    }
}

/// Volume of one bar already taken, per side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolUse {
    /// Taken by buy orders.
    pub buy: u64,
    /// Taken by sell orders.
    pub sell: u64,
}

impl PoolUse {
    /// Taken by `side`.
    pub fn of(&self, side: Side) -> u64 {
        match side {
            Side::Buy => self.buy,
            Side::Sell => self.sell,
        }
    }

    /// Add `qty` taken by `side`.
    pub fn take(&mut self, side: Side, qty: u64) {
        match side {
            Side::Buy => {
                self.buy = self.buy.saturating_add(qty);
            }
            Side::Sell => {
                self.sell = self.sell.saturating_add(qty);
            }
        }
    }
}

/// A day order resting for bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resting {
    /// Order id.
    pub order_id: u64,
    /// Side.
    pub side: Side,
    /// Limit price or market.
    pub px: OrderPx,
    /// Acceptance time (UTC unix microseconds).
    pub accepted_us: i64,
    /// Remaining quantity.
    pub leaves: u64,
    /// Trading lot of the side.
    pub lot: u64,
    /// End of the last bar that filled the order (0 when none); only later bars are considered.
    pub last_bar_checked_us: i64,
}

/// Allocation order within one side: market orders first, then the better limit (buy: higher;
/// sell: lower), then the earlier acceptance, then the lower order id.
pub fn priority(a: &Resting, b: &Resting) -> Ordering {
    let price = match (a.px, b.px) {
        (OrderPx::Market, OrderPx::Market) => Ordering::Equal,
        (OrderPx::Market, OrderPx::Limit(_)) => Ordering::Less,
        (OrderPx::Limit(_), OrderPx::Market) => Ordering::Greater,
        (OrderPx::Limit(pa), OrderPx::Limit(pb)) => match a.side {
            Side::Buy => pb.cmp_value(&pa),
            Side::Sell => pa.cmp_value(&pb),
        },
    };
    price
        .then(a.accepted_us.cmp(&b.accepted_us))
        .then(a.order_id.cmp(&b.order_id))
}

/// One fill caused by a bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarFill {
    /// Order id.
    pub order_id: u64,
    /// Side.
    pub side: Side,
    /// Filled quantity.
    pub qty: u64,
    /// Fill price: the limit price or the bar's open when that is better ([`limit_fill_price`]),
    /// or the bar's least favourable price for a market order.
    pub px: Price,
    /// Transaction time: the end of the bar.
    pub transact_time_us: i64,
}

/// Match one bar against the resting orders of its symbol. `used` is the bar's volume already
/// taken (by fills before a restart, as rebuilt from the journal); the result holds the fills (buy
/// side first, each side in [`priority`] order) and the volume taken afterwards. A bar that is
/// not complete fills nothing.
pub fn match_bar(
    bar: &BarView,
    rule: Rule,
    volume: VolumeRule,
    used: PoolUse,
    orders: &[Resting],
) -> (Vec<BarFill>, PoolUse) {
    let mut fills = Vec::new();
    let mut taken = used;
    for side in [Side::Buy, Side::Sell] {
        let mut candidates: Vec<&Resting> = orders
            .iter()
            .filter(|o| {
                o.side == side
                    && o.leaves > 0
                    && bar.end_us > o.last_bar_checked_us
                    && eligible(o.accepted_us, bar, rule)
            })
            .filter(|o| match o.px {
                OrderPx::Limit(limit) => touched(side, limit, bar, rule),
                OrderPx::Market => true,
            })
            .collect();
        candidates.sort_by(|a, b| priority(a, b));
        let pool = volume.pool(bar);
        for o in candidates {
            let available = pool.saturating_sub(taken.of(side));
            let qty = fill_qty_for_bar(o.leaves, available, o.lot);
            if qty == 0 {
                continue;
            }
            let px = match o.px {
                OrderPx::Limit(limit) => limit_fill_price(side, limit, o.accepted_us, bar),
                OrderPx::Market => market_bar_price(side, bar),
            };
            taken.take(side, qty);
            fills.push(BarFill {
                order_id: o.order_id,
                side,
                qty,
                px,
                transact_time_us: bar.end_us,
            });
        }
    }
    (fills, taken)
}

/// Why an immediate (IOC/FOK) order fills nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoFill {
    /// No complete bar of the symbol, or the latest is older than the allowed age.
    NoRecentData,
    /// The limit does not reach the latest close.
    NotMarketable,
    /// The bar's pool has nothing left for the order (after lot rounding).
    NoVolume,
    /// FOK: the pool does not cover the whole quantity.
    FokShort,
}

impl NoFill {
    /// Text of the expiry report.
    pub const fn text(self) -> &'static str {
        match self {
            NoFill::NoRecentData => "no recent market data",
            NoFill::NotMarketable => "limit price not reached by the latest bar",
            NoFill::NoVolume => "no volume left on the latest bar",
            NoFill::FokShort => "FOK order cannot be fully filled",
        }
    }
}

/// Decision on an immediate order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Immediate {
    /// Fill `qty` at `px` on the latest complete bar (IOC: the rest is canceled at once).
    Fill {
        /// Quantity.
        qty: u64,
        /// Price.
        px: Price,
        /// End of the bar whose volume is used.
        bar_end_us: i64,
    },
    /// Fill nothing; the whole order expires.
    Cancel(NoFill),
}

/// An immediate (IOC or FOK) order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImmediateOrder {
    /// Side.
    pub side: Side,
    /// Limit price or market.
    pub px: OrderPx,
    /// Fill or kill (otherwise immediate or cancel).
    pub fok: bool,
    /// Order quantity.
    pub qty: u64,
    /// Trading lot of the side.
    pub lot: u64,
}

/// Decide an immediate order at once against `latest_final`, the newest complete bar of the
/// symbol, which must be at most `max_age_us` old at `now_us`. `used` is the volume of that bar's
/// pool on the order's side already taken (by resting orders and earlier immediate orders).
pub fn immediate(
    order: &ImmediateOrder,
    latest_final: Option<&BarView>,
    now_us: i64,
    max_age_us: i64,
    volume: VolumeRule,
    used: u64,
) -> Immediate {
    let Some(bar) = latest_final.filter(|b| b.is_final && now_us.saturating_sub(b.end_us) <= max_age_us) else {
        return Immediate::Cancel(NoFill::NoRecentData);
    };
    let price = match order.px {
        OrderPx::Limit(limit) => {
            if !marketable_now(order.side, limit, bar) {
                return Immediate::Cancel(NoFill::NotMarketable);
            }
            better_or_limit(order.side, limit, bar.close)
        }
        OrderPx::Market => bar.close,
    };
    let available = volume.pool(bar).saturating_sub(used);
    let fill = fill_qty_for_bar(order.qty, available, order.lot);
    if order.fok && fill < order.qty {
        return Immediate::Cancel(NoFill::FokShort);
    }
    if fill == 0 {
        return Immediate::Cancel(NoFill::NoVolume);
    }
    Immediate::Fill {
        qty: fill,
        px: price,
        bar_end_us: bar.end_us,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::fix_protocol::decimal::average_price;

    /// 2026-11-02 00:00 Shanghai (2026-11-01 16:00 UTC), in microseconds.
    const DAY: i64 = 1_793_548_800_000_000;
    const P: i64 = 300_000_000;

    /// Shanghai wall time of 2026-11-02 as UTC microseconds.
    fn at(h: i64, m: i64, s: i64) -> i64 {
        DAY + ((h * 60 + m) * 60 + s) * 1_000_000
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn ohlc(end: i64, open: &str, high: &str, low: &str, close: &str, volume: u64) -> BarView {
        BarView {
            end_us: end,
            period_us: P,
            open: px(open),
            high: px(high),
            low: px(low),
            close: px(close),
            volume,
            is_final: true,
        }
    }

    /// A bar that opens at its close.
    fn bar(end: i64, high: &str, low: &str, close: &str, volume: u64) -> BarView {
        ohlc(end, close, high, low, close, volume)
    }

    /// B1-B6 of the worked example; each bar opens at the previous close.
    fn bars() -> Vec<BarView> {
        vec![
            ohlc(at(9, 45, 0), "1700.00", "1705.00", "1698.50", "1699.00", 900),
            ohlc(at(9, 50, 0), "1699.00", "1701.50", "1696.00", "1697.20", 300),
            ohlc(at(9, 55, 0), "1697.20", "1699.80", "1694.00", "1699.50", 500),
            ohlc(at(10, 0, 0), "1699.50", "1713.00", "1699.00", "1712.50", 200),
            ohlc(at(10, 5, 0), "1712.50", "1716.00", "1712.00", "1715.00", 1_000),
            ohlc(at(10, 10, 0), "1715.00", "1715.00", "1715.00", "1715.00", 0),
        ]
    }

    fn order(id: u64, side: Side, limit: Option<&str>, accepted: i64, qty: u64) -> Resting {
        Resting {
            order_id: id,
            side,
            px: limit.map_or(OrderPx::Market, |l| OrderPx::Limit(px(l))),
            accepted_us: accepted,
            leaves: qty,
            lot: if side == Side::Buy { 100 } else { 1 },
            last_bar_checked_us: 0,
        }
    }

    /// Feed `bars` in order to `orders` with a shared pool per bar; return every fill.
    fn run(orders: &mut [Resting], bars: &[BarView], rule: Rule, volume: VolumeRule) -> Vec<BarFill> {
        let mut all = Vec::new();
        for b in bars {
            let (fills, _) = match_bar(b, rule, volume, PoolUse::default(), orders);
            for f in &fills {
                let o = orders.iter_mut().find(|o| o.order_id == f.order_id).unwrap();
                o.leaves -= f.qty;
                o.last_bar_checked_us = f.transact_time_us;
            }
            all.extend(fills);
        }
        all
    }

    fn summary(fills: &[BarFill]) -> Vec<(u64, u64, String, i64)> {
        fills
            .iter()
            .map(|f| (f.order_id, f.qty, f.px.to_string(), f.transact_time_us))
            .collect()
    }

    #[test]
    fn day_anchor_is_shanghai_midnight() {
        // 09:50 Shanghai on 2026-11-02 is 01:50 UTC.
        assert_eq!(at(9, 50, 0), 1_793_584_200_000_000);
    }

    /// T1-T8: touch fills on the first eligible touching bar, at the limit or the bar's open when
    /// that is better.
    #[test]
    fn touch_examples_t1_to_t8() {
        let b = bars();
        let accepted = at(9, 41, 30);
        let first = |side, limit: &str, acc, rule| {
            let mut o = [order(1, side, Some(limit), acc, 100)];
            summary(&run(&mut o, &b, rule, VolumeRule::UNLIMITED))
                .into_iter()
                .next()
        };
        // T1: B1 is the bar it arrived in; B2 low 1696.00 <= 1700.00, and B2 opened below the
        // limit at 1699.00.
        assert_eq!(
            first(Side::Buy, "1700.00", accepted, Rule::Touch),
            Some((1, 100, "1699.00".into(), at(9, 50, 0)))
        );
        // T2: B2, B3 highs below 1712.00; B4 high 1713.00, opened at 1699.50 below the limit.
        assert_eq!(
            first(Side::Sell, "1712.00", accepted, Rule::Touch),
            Some((1, 100, "1712.00".into(), at(10, 0, 0)))
        );
        // T3: B2 low 1696.00 > 1695.00; B3 low 1694.00, opened at 1697.20 above the limit.
        assert_eq!(
            first(Side::Buy, "1695.00", accepted, Rule::Touch),
            Some((1, 100, "1695.00".into(), at(9, 55, 0)))
        );
        // T4: a marketable limit fills at the bar's open, not at its own price.
        assert_eq!(
            first(Side::Buy, "1720.00", accepted, Rule::Touch),
            Some((1, 100, "1699.00".into(), at(9, 50, 0)))
        );
        // T5: accepted exactly on the boundary: B2 starts at the acceptance and counts.
        assert_eq!(
            first(Side::Buy, "1698.00", at(9, 45, 0), Rule::Touch),
            Some((1, 100, "1698.00".into(), at(9, 50, 0)))
        );
        // T7: accepted inside B4: B4 does not count, B5 high 1716.00 >= 1712.00 and B5 opened above
        // the limit at 1712.50.
        assert_eq!(
            first(Side::Sell, "1712.00", at(9, 57, 0), Rule::Touch),
            Some((1, 100, "1712.50".into(), at(10, 5, 0)))
        );
        // T8: conservative needs the whole range inside the limit and counts the arrival bar; B3
        // opened at 1697.20.
        assert_eq!(
            first(Side::Buy, "1700.00", accepted, Rule::Conservative),
            Some((1, 100, "1697.20".into(), at(9, 55, 0)))
        );
        // T6: canceled at 09:52, before B3 completes: processing order decides, so B3 never sees it.
        let mut o = [order(1, Side::Buy, Some("1695.00"), accepted, 100)];
        assert!(run(&mut o, &b[..2], Rule::Touch, VolumeRule::UNLIMITED).is_empty());
        assert!(
            run(&mut [], &b[2..3], Rule::Touch, VolumeRule::UNLIMITED).is_empty(),
            "the canceled order is gone"
        );
        assert_eq!(
            run(&mut o, &b[2..3], Rule::Touch, VolumeRule::UNLIMITED).len(),
            1,
            "without the cancel B3 would fill it"
        );
    }

    /// E1-E8: the first eligible bar of the day for an acceptance time.
    #[test]
    fn eligibility_boundaries_e1_to_e8() {
        let ends: Vec<i64> = (0..24)
            .map(|i| at(9, 35, 0) + i * P)
            .chain((0..24).map(|i| at(13, 5, 0) + i * P))
            .collect();
        assert_eq!(
            (ends[23], ends[24], ends[47]),
            (at(11, 30, 0), at(13, 5, 0), at(15, 0, 0))
        );
        let first_bar = |accepted: i64| {
            ends.iter().copied().find(|e| {
                eligible(
                    accepted,
                    &BarView {
                        end_us: *e,
                        ..bar(*e, "1", "1", "1", 1)
                    },
                    Rule::Touch,
                )
            })
        };
        assert_eq!(first_bar(at(9, 41, 30)), Some(at(9, 50, 0)), "E1: inside a bar");
        assert_eq!(first_bar(at(9, 45, 0)), Some(at(9, 50, 0)), "E2: on the boundary");
        assert_eq!(first_bar(at(9, 20, 0)), Some(at(9, 35, 0)), "E3: opening auction");
        assert_eq!(
            first_bar(at(11, 27, 0)),
            Some(at(13, 5, 0)),
            "E4: inside the last morning bar"
        );
        assert_eq!(first_bar(at(12, 10, 0)), Some(at(13, 5, 0)), "E5: lunch break");
        assert_eq!(first_bar(at(14, 54, 59)), Some(at(15, 0, 0)), "E6: before 14:55");
        assert_eq!(first_bar(at(14, 55, 0)), Some(at(15, 0, 0)), "E6: at 14:55:00.000");
        assert_eq!(
            first_bar(at(14, 55, 0) + 1),
            None,
            "E7: after 14:55 no bar of the day starts later"
        );
        // E8: an order clock 50 s fast moves an acceptance near a boundary to the next bar.
        assert_eq!(first_bar(at(9, 44, 30)), Some(at(9, 50, 0)));
        assert_eq!(first_bar(at(9, 44, 30) + 50_000_000), Some(at(9, 55, 0)));
        // A forming bar is never eligible.
        let forming = BarView {
            is_final: false,
            ..bar(at(9, 50, 0), "1", "1", "1", 1)
        };
        assert!(!eligible(at(9, 41, 30), &forming, Rule::Touch));
        assert!(!eligible(at(9, 41, 30), &forming, Rule::Conservative));
    }

    #[test]
    fn touch_and_marketability_edges() {
        let b = bar(at(9, 50, 0), "1701.50", "1696.00", "1697.20", 300);
        assert!(
            touched(Side::Buy, px("1696"), &b, Rule::Touch),
            "equal to the low touches, scales differ"
        );
        assert!(
            touched(Side::Buy, px("99999"), &b, Rule::Touch),
            "a buy above the whole bar is touched"
        );
        assert!(
            !touched(Side::Sell, px("99999"), &b, Rule::Touch),
            "a sell above the whole bar is not"
        );
        assert!(
            touched(Side::Sell, px("1"), &b, Rule::Touch),
            "a sell below the whole bar is touched"
        );
        assert!(
            !touched(Side::Buy, px("1"), &b, Rule::Touch),
            "a buy below the whole bar is not"
        );
        assert!(!touched(Side::Buy, px("1695.99"), &b, Rule::Touch));
        assert!(touched(Side::Sell, px("1701.50"), &b, Rule::Touch));
        assert!(!touched(Side::Sell, px("1701.51"), &b, Rule::Touch));
        assert!(touched(Side::Buy, px("1701.50"), &b, Rule::Conservative));
        assert!(!touched(Side::Buy, px("1701.49"), &b, Rule::Conservative));
        assert!(touched(Side::Sell, px("1696.00"), &b, Rule::Conservative));
        assert!(!touched(Side::Sell, px("1696.01"), &b, Rule::Conservative));
        assert!(marketable_now(Side::Buy, px("1697.20"), &b) && !marketable_now(Side::Buy, px("1697.19"), &b));
        assert!(marketable_now(Side::Sell, px("1697.20"), &b) && !marketable_now(Side::Sell, px("1697.21"), &b));
        assert_eq!(
            (market_bar_price(Side::Buy, &b), market_bar_price(Side::Sell, &b)),
            (px("1701.50"), px("1696.00"))
        );
        assert_eq!(
            serde_json::from_str::<Rule>("\"conservative\"").unwrap(),
            Rule::Conservative
        );
        assert!(
            serde_json::from_str::<Rule>("\"reach\"").is_err(),
            "the reach rule is gone"
        );
    }

    /// A limit order never fills worse than its limit: at the bar's open when the bar started after
    /// the acceptance and opened better than the limit, otherwise at the limit.
    #[test]
    fn limit_fill_price_is_the_open_or_the_limit() {
        // B2: open 1699.00, high 1701.50, low 1696.00, started at 09:45.
        let b = bars()[1];
        let before = at(9, 41, 30);
        assert_eq!(
            limit_fill_price(Side::Buy, px("1700.00"), before, &b),
            px("1699.00"),
            "opened below a buy limit"
        );
        assert_eq!(
            limit_fill_price(Side::Buy, px("1720.00"), before, &b),
            px("1699.00"),
            "a buy above the whole bar"
        );
        assert_eq!(
            limit_fill_price(Side::Buy, px("1699.00"), before, &b),
            px("1699.00"),
            "equal to the open"
        );
        assert_eq!(
            limit_fill_price(Side::Buy, px("1697.00"), before, &b),
            px("1697.00"),
            "traded down to the limit"
        );
        assert_eq!(
            limit_fill_price(Side::Sell, px("1696.00"), before, &b),
            px("1699.00"),
            "opened above a sell limit"
        );
        assert_eq!(
            limit_fill_price(Side::Sell, px("1700.00"), before, &b),
            px("1700.00"),
            "traded up to the limit"
        );
        // A bar that opened before the order existed (conservative counts the arrival bar) fills at the limit.
        assert_eq!(
            limit_fill_price(Side::Buy, px("1720.00"), at(9, 46, 0), &b),
            px("1720.00")
        );
        assert_eq!(
            limit_fill_price(Side::Sell, px("1690.00"), at(9, 46, 0), &b),
            px("1690.00")
        );
        assert_eq!(better_or_limit(Side::Buy, px("10.00"), px("9.99")), px("9.99"));
        assert_eq!(better_or_limit(Side::Buy, px("10.00"), px("10.01")), px("10.00"));
        assert_eq!(better_or_limit(Side::Sell, px("10.00"), px("10.01")), px("10.01"));
        assert_eq!(better_or_limit(Side::Sell, px("10.00"), px("9.99")), px("10.00"));
    }

    /// 600036 on 2026-11-05, both orders released at 09:29: the first bar (09:30-09:35) opened at
    /// 42.45 and traded 42.24-42.55. A buy at 42.85 above the whole bar fills at the open; a sell at
    /// 43.14 above the whole bar does not fill.
    #[test]
    fn buy_above_the_market_fills_at_the_open_and_sell_above_it_rests() {
        let accepted = at(9, 29, 0);
        let b = BarView {
            end_us: at(9, 35, 0),
            period_us: P,
            open: px("42.45"),
            high: px("42.55"),
            low: px("42.24"),
            close: px("42.35"),
            volume: 5_081_900,
            is_final: true,
        };
        let o = [
            order(114, Side::Buy, Some("42.85"), accepted, 300),
            order(115, Side::Sell, Some("43.14"), accepted, 300),
        ];
        let (fills, _) = match_bar(&b, Rule::Touch, VolumeRule::FULL_VOLUME, PoolUse::default(), &o);
        assert_eq!(summary(&fills), vec![(114, 300, "42.45".into(), at(9, 35, 0))]);
    }

    #[test]
    fn pools_and_lots() {
        assert_eq!(bar_pool(300, 100), 300);
        assert_eq!(bar_pool(301, 50), 150);
        assert_eq!(bar_pool(u64::MAX, 100), u64::MAX);
        assert_eq!(bar_pool(500, 0), 0);
        assert_eq!(fill_qty_for_bar(500, 250, 100), 200);
        assert_eq!(fill_qty_for_bar(300, 50, 100), 0);
        assert_eq!(fill_qty_for_bar(1_000, 130, 1), 130);
        assert_eq!(fill_qty_for_bar(100, u64::MAX, 100), 100);
        assert_eq!(fill_qty_for_bar(7, 9, 0), 7, "a zero lot counts as one");
    }

    /// P1: a day order fills across bars until complete.
    #[test]
    fn p1_day_order_fills_across_bars() {
        let mut o = [order(1, Side::Buy, Some("1700.00"), at(9, 41, 30), 1_000)];
        let fills = run(&mut o, &bars(), Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(
            summary(&fills),
            vec![
                (1, 300, "1699.00".into(), at(9, 50, 0)),
                (1, 500, "1697.20".into(), at(9, 55, 0)),
                (1, 200, "1699.50".into(), at(10, 0, 0))
            ]
        );
        assert_eq!(o[0].leaves, 0);
        let pairs: Vec<(Price, u64)> = fills.iter().map(|f| (f.px, f.qty)).collect();
        let avg = average_price(&pairs).unwrap();
        assert!(avg.eq_value(&px("1698.20")), "{avg}");
    }

    /// P2: a partial fill, then nothing touches again; the rest expires at the close (the engine's).
    #[test]
    fn p2_partial_fill_then_rest() {
        let mut o = [order(1, Side::Buy, Some("1695.00"), at(9, 41, 30), 1_000)];
        let fills = run(&mut o, &bars(), Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(summary(&fills), vec![(1, 500, "1695.00".into(), at(9, 55, 0))]);
        assert_eq!(o[0].leaves, 500);
    }

    /// P3-P5: immediate orders on the latest complete bar (B4, decided at 10:01:00).
    #[test]
    fn p3_to_p5_immediate_orders() {
        let b4 = bars()[3];
        let now = at(10, 1, 0);
        let age = 600_000_000;
        let limit = OrderPx::Limit(px("1720.00"));
        // A marketable limit fills at the latest close (1712.50), not at its own price.
        let fill = |qty| Immediate::Fill {
            qty,
            px: px("1712.50"),
            bar_end_us: at(10, 0, 0),
        };
        let buy = |px, fok, qty| ImmediateOrder {
            side: Side::Buy,
            px,
            fok,
            qty,
            lot: 100,
        };
        let decide = |fok, qty, used| {
            immediate(
                &buy(limit, fok, qty),
                Some(&b4),
                now,
                age,
                VolumeRule::FULL_VOLUME,
                used,
            )
        };
        // P3: IOC takes the 200 the bar holds; the caller cancels the other 600.
        assert_eq!(decide(false, 800, 0), fill(200));
        // P4: FOK with enough volume.
        assert_eq!(decide(true, 200, 0), fill(200));
        // P5: FOK without enough volume expires whole.
        assert_eq!(decide(true, 300, 0), Immediate::Cancel(NoFill::FokShort));
        assert_eq!(NoFill::FokShort.text(), "FOK order cannot be fully filled");
        // The pool is shared: volume resting orders took is gone for immediate orders too.
        assert_eq!(
            decide(false, 800, 150),
            Immediate::Cancel(NoFill::NoVolume),
            "50 left rounds down to no lot"
        );
        assert_eq!(decide(false, 800, 100), fill(100));
        assert_eq!(decide(true, 200, 100), Immediate::Cancel(NoFill::FokShort));
        // Limit not reached by the latest close; no recent bar; a forming bar is not used.
        let low = OrderPx::Limit(px("1712.49"));
        let ioc100 = buy(limit, false, 100);
        assert_eq!(
            immediate(&buy(low, false, 100), Some(&b4), now, age, VolumeRule::FULL_VOLUME, 0),
            Immediate::Cancel(NoFill::NotMarketable)
        );
        assert_eq!(
            immediate(&ioc100, None, now, age, VolumeRule::FULL_VOLUME, 0),
            Immediate::Cancel(NoFill::NoRecentData)
        );
        let late = at(10, 0, 0) + age + 1;
        assert_eq!(
            immediate(&ioc100, Some(&b4), late, age, VolumeRule::FULL_VOLUME, 0),
            Immediate::Cancel(NoFill::NoRecentData)
        );
        let forming = BarView { is_final: false, ..b4 };
        assert_eq!(
            immediate(&ioc100, Some(&forming), now, age, VolumeRule::FULL_VOLUME, 0),
            Immediate::Cancel(NoFill::NoRecentData)
        );
        // Market IOC/FOK take the latest close; a sell needs limit <= close.
        let sell = |px, fok, qty| ImmediateOrder {
            side: Side::Sell,
            px,
            fok,
            qty,
            lot: 1,
        };
        let market = immediate(
            &sell(OrderPx::Market, false, 130),
            Some(&b4),
            now,
            age,
            VolumeRule::FULL_VOLUME,
            0,
        );
        assert_eq!(
            market,
            Immediate::Fill {
                qty: 130,
                px: px("1712.50"),
                bar_end_us: at(10, 0, 0)
            }
        );
        let fok_sell = immediate(
            &sell(OrderPx::Limit(px("1712.50")), true, 200),
            Some(&b4),
            now,
            age,
            VolumeRule::FULL_VOLUME,
            0,
        );
        assert_eq!(
            fok_sell,
            Immediate::Fill {
                qty: 200,
                px: px("1712.50"),
                bar_end_us: at(10, 0, 0)
            }
        );
        // Without the volume rule the whole quantity fills.
        assert_eq!(
            immediate(&buy(limit, true, 5_000), Some(&b4), now, age, VolumeRule::UNLIMITED, 0),
            fill(5_000)
        );
    }

    /// P6: one pool per bar and side, shared by price then time priority.
    #[test]
    fn p6_shared_pool_by_price_then_time() {
        let accepted = at(9, 41, 30);
        let mut o = [
            order(1, Side::Buy, Some("1701.00"), accepted, 400),
            order(2, Side::Buy, Some("1700.00"), accepted, 400),
        ];
        let fills = run(&mut o, &bars(), Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(
            summary(&fills),
            vec![
                (1, 300, "1699.00".into(), at(9, 50, 0)),
                (1, 100, "1697.20".into(), at(9, 55, 0)),
                (2, 400, "1697.20".into(), at(9, 55, 0))
            ]
        );
        assert_eq!((o[0].leaves, o[1].leaves), (0, 0));
        // Same price: the earlier acceptance first, then the lower order id; market orders before all.
        let b2 = bars()[1];
        let early = order(5, Side::Buy, Some("1700.00"), accepted - 1, 300);
        let late = order(3, Side::Buy, Some("1700.00"), accepted, 300);
        let (fills, used) = match_bar(
            &b2,
            Rule::Touch,
            VolumeRule::FULL_VOLUME,
            PoolUse::default(),
            &[late, early],
        );
        assert_eq!(summary(&fills), vec![(5, 300, "1699.00".into(), at(9, 50, 0))]);
        assert_eq!(used, PoolUse { buy: 300, sell: 0 });
        let tie = [
            order(9, Side::Buy, Some("1700.00"), accepted, 200),
            order(8, Side::Buy, Some("1700.00"), accepted, 200),
        ];
        let (fills, _) = match_bar(&b2, Rule::Touch, VolumeRule::FULL_VOLUME, PoolUse::default(), &tie);
        assert_eq!(
            fills.iter().map(|f| (f.order_id, f.qty)).collect::<Vec<_>>(),
            vec![(8, 200), (9, 100)]
        );
        let with_market = [
            order(1, Side::Buy, Some("1720.00"), accepted, 300),
            order(2, Side::Buy, None, accepted + 1, 300),
        ];
        let (fills, _) = match_bar(
            &b2,
            Rule::Touch,
            VolumeRule::FULL_VOLUME,
            PoolUse::default(),
            &with_market,
        );
        assert_eq!(summary(&fills), vec![(2, 300, "1701.50".into(), at(9, 50, 0))]);
        // Sells: the lower limit first.
        let sells = [
            order(1, Side::Sell, Some("1697.00"), accepted, 300),
            order(2, Side::Sell, Some("1696.00"), accepted, 300),
        ];
        let (fills, _) = match_bar(&b2, Rule::Touch, VolumeRule::FULL_VOLUME, PoolUse::default(), &sells);
        assert_eq!(
            fills.iter().map(|f| (f.order_id, f.qty)).collect::<Vec<_>>(),
            vec![(2, 300)]
        );
    }

    /// P7: quantities round down to the lot; a share-lot sell takes the odd volume.
    #[test]
    fn p7_lot_rounding() {
        let accepted = at(9, 41, 30);
        let thin = [
            bar(at(9, 50, 0), "1701.50", "1696.00", "1697.20", 250),
            bar(at(9, 55, 0), "1699.80", "1694.00", "1699.50", 50),
        ];
        let mut o = [order(1, Side::Buy, Some("1700.00"), accepted, 500)];
        let fills = run(&mut o, &thin, Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(
            summary(&fills),
            vec![(1, 200, "1697.20".into(), at(9, 50, 0))],
            "250 rounds to 200; 50 rounds to nothing"
        );
        assert_eq!(o[0].leaves, 300);
        let odd = [bar(at(9, 50, 0), "1701.50", "1696.00", "1697.20", 130)];
        let mut s = [order(2, Side::Sell, Some("1700.00"), accepted, 1_000)];
        assert_eq!(
            summary(&run(&mut s, &odd, Rule::Touch, VolumeRule::FULL_VOLUME)),
            vec![(2, 130, "1700.00".into(), at(9, 50, 0))]
        );
    }

    /// P8: a day market order fills each bar at that bar's least favourable price.
    #[test]
    fn p8_market_order_average_price() {
        let mut o = [order(1, Side::Buy, None, at(9, 41, 30), 600)];
        let fills = run(&mut o, &bars(), Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(
            summary(&fills),
            vec![
                (1, 300, "1701.50".into(), at(9, 50, 0)),
                (1, 300, "1699.80".into(), at(9, 55, 0))
            ]
        );
        let pairs: Vec<(Price, u64)> = fills.iter().map(|f| (f.px, f.qty)).collect();
        let avg = average_price(&pairs).unwrap();
        assert!(avg.eq_value(&px("1700.65")), "{avg}");
    }

    /// P9: a touching bar without volume fills nothing.
    #[test]
    fn p9_zero_volume() {
        let mut o = [order(1, Side::Buy, Some("1720.00"), at(10, 5, 0), 100)];
        let b6 = bars()[5];
        assert!(touched(Side::Buy, px("1720.00"), &b6, Rule::Touch) && eligible(at(10, 5, 0), &b6, Rule::Touch));
        assert!(run(&mut o, &bars(), Rule::Touch, VolumeRule::FULL_VOLUME).is_empty());
        assert_eq!(
            run(&mut o, &bars(), Rule::Touch, VolumeRule::UNLIMITED).len(),
            1,
            "only the volume rule holds it back"
        );
    }

    /// P10: buys and sells draw on separate pools of the same bar.
    #[test]
    fn p10_one_pool_per_side() {
        let accepted = at(9, 41, 30);
        let o = [
            order(1, Side::Buy, Some("1701.00"), accepted, 300),
            order(2, Side::Sell, Some("1696.00"), accepted, 300),
        ];
        let (fills, used) = match_bar(&bars()[1], Rule::Touch, VolumeRule::FULL_VOLUME, PoolUse::default(), &o);
        assert_eq!(
            summary(&fills),
            vec![
                (1, 300, "1699.00".into(), at(9, 50, 0)),
                (2, 300, "1699.00".into(), at(9, 50, 0))
            ]
        );
        assert_eq!(used, PoolUse { buy: 300, sell: 300 });
    }

    #[test]
    fn participation_limits_the_pool() {
        let half = VolumeRule {
            limit: true,
            participation_pct: 50,
        };
        let mut o = [order(1, Side::Buy, Some("1700.00"), at(9, 41, 30), 1_000)];
        let fills = run(&mut o, &bars(), Rule::Touch, half);
        // B2 300 -> 150 -> 100; B3 500 -> 250 -> 200; B4 200 -> 100 -> 100.
        assert_eq!(fills.iter().map(|f| f.qty).collect::<Vec<_>>(), vec![100, 200, 100]);
        // The conservative rule takes volume the same way.
        let mut c = [order(1, Side::Buy, Some("1700.00"), at(9, 41, 30), 1_000)];
        assert_eq!(
            summary(&run(&mut c, &bars(), Rule::Conservative, VolumeRule::FULL_VOLUME)),
            vec![(1, 500, "1697.20".into(), at(9, 55, 0))]
        );
    }

    /// Replaying bars after a restart fills nothing twice: the orders carry the end of the last
    /// bar that filled them and the pool usage is rebuilt from the fills.
    #[test]
    fn replayed_bars_fill_nothing_twice() {
        let accepted = at(9, 41, 30);
        let b = bars();
        let mut o = [
            order(1, Side::Buy, Some("1701.00"), accepted, 400),
            order(2, Side::Buy, Some("1700.00"), accepted, 400),
        ];
        let before = run(&mut o, &b[..2], Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(summary(&before), vec![(1, 300, "1699.00".into(), at(9, 50, 0))]);
        // Restart: order 1 has leaves 100 and last bar 09:50; B2's buy pool is used up (300).
        let used_b2 = PoolUse {
            buy: before
                .iter()
                .filter(|f| f.transact_time_us == at(9, 50, 0))
                .map(|f| f.qty)
                .sum(),
            sell: 0,
        };
        let (again, _) = match_bar(&b[1], Rule::Touch, VolumeRule::FULL_VOLUME, used_b2, &o);
        assert!(again.is_empty(), "B2 sent again by the catch-up fills nothing");
        // Order 2 never filled on B2; the pool alone keeps it from filling there.
        let (fresh, _) = match_bar(&b[1], Rule::Touch, VolumeRule::FULL_VOLUME, PoolUse::default(), &o[1..]);
        assert_eq!(
            fresh.len(),
            1,
            "without the rebuilt pool order 2 would take B2's volume"
        );
        // B3 continues exactly as without the restart.
        let after = run(&mut o, &b[2..3], Rule::Touch, VolumeRule::FULL_VOLUME);
        assert_eq!(
            summary(&after),
            vec![
                (1, 100, "1697.20".into(), at(9, 55, 0)),
                (2, 400, "1697.20".into(), at(9, 55, 0))
            ]
        );
    }

    #[test]
    fn view_of_a_pushed_bar() {
        let b = CnaBar {
            bar_end_us: at(9, 50, 0),
            open: "1699.00".into(),
            high: "1701.50".into(),
            low: "1696.00".into(),
            close: "1697.20".into(),
            volume: 300,
            is_final: true,
            rev: 1,
        };
        let v = BarView::from_cna(&b, 300).unwrap();
        assert_eq!(
            (v.start_us(), v.low, v.volume, v.is_final),
            (at(9, 45, 0), px("1696.00"), 300, true)
        );
        assert!(BarView::from_cna(
            &CnaBar {
                low: "1698.00".into(),
                ..b.clone()
            },
            300
        )
        .is_err());
        assert!(BarView::from_cna(&CnaBar { high: "x".into(), ..b }, 300).is_err());
    }
}
