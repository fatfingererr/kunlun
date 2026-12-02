//! The price the plan turns a target amount into lots with: the previous close (`昨收`). A plan is
//! made before its day opens, so its price is a reference that stays put while the day trades. The
//! plan tab shows it in its `昨收价` column, and the target quantity (`目标数量`) of the plan tab, of
//! the new order form's quantity shortcuts, of the target dialog and of the order windows is worked
//! out at it ([`super::targets::target_lots`]).
//!
//! A row's previous close is the close of the trading day before the row's day: the target day of
//! its active target, else today in Shanghai ([`plan_day`]). [`plan_price`] takes the first of
//!
//! | # | Price | When |
//! |---|---|---|
//! | 1 | the previous close the market data gives with the symbol's latest bar ([`PlanSource::Market`]) | the bar is of the row's day |
//! | 2 | the previous close the position service values the position with ([`PlanSource::Server`]) | its snapshot is of the row's day |
//! | 3 | the base price of the instrument master, the previous close or the reference price on an ex-date ([`PlanSource::Master`]) | the master is of the row's day |
//! | 4 | the close of the symbol's latest bar ([`PlanSource::LastBar`]) | the bar is of a trading day before the row's day: before the day's first bar, the close of the session before it; for a target of the next trading day while today trades, today's latest price |
//! | 5 | the row's mark ([`PlanSource::Mark`]) | none of the above, so that the plan keeps a reference |
//!
//! A price of zero or below counts as none. Without any price there is no target quantity.

use kunlun_client::{Market, PositionSnapshot, Price};

use super::instruments::{base_price, InstrumentBook};
use super::positions::{LivePrice, LivePrices, PositionRow};

/// Where a plan price comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanSource {
    /// The previous close the market data gives with a bar of the day
    Market,
    /// The previous close the position service values the position with on the day
    Server,
    /// The base price of the day in the instrument master
    Master,
    /// The close of the latest bar, of a trading day before the day; the bar ended at `bar_end_us`
    LastBar { bar_end_us: i64 },
    /// The row's mark: no previous close is known
    Mark,
}

/// The price a plan of a day is worked out at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanPrice {
    pub price: Price,
    /// The trading day whose previous close it is (`YYYYMMDD`): the row's day
    pub day: u32,
    pub source: PlanSource,
}

/// The plan price of `day` (see the module documentation): `live` is the symbol's latest bar,
/// `snap` its position, `master` the instrument master's trading day with the base price it gives
/// the symbol, `mark` the row's mark.
pub fn plan_price(
    day: u32,
    live: Option<&LivePrice>,
    snap: Option<&PositionSnapshot>,
    master: Option<(u32, Price)>,
    mark: Option<Price>,
) -> Option<PlanPrice> {
    let positive = |p: &Price| p.is_positive();
    let of = |price: Price, source: PlanSource| PlanPrice { price, day, source };
    if let Some(p) = live
        .filter(|b| b.trading_day == day)
        .and_then(|b| b.prev_close)
        .filter(positive)
    {
        return Some(of(p, PlanSource::Market));
    }
    if let Some(p) = snap
        .filter(|s| s.trading_day == day)
        .and_then(|s| s.prev_close)
        .filter(positive)
    {
        return Some(of(p, PlanSource::Server));
    }
    if let Some((_, p)) = master.filter(|(d, p)| *d == day && p.is_positive()) {
        return Some(of(p, PlanSource::Master));
    }
    if let Some(b) = live.filter(|b| b.trading_day != 0 && b.trading_day < day && b.close.is_positive()) {
        return Some(of(
            b.close,
            PlanSource::LastBar {
                bar_end_us: b.bar_end_us,
            },
        ));
    }
    mark.filter(positive).map(|p| of(p, PlanSource::Mark))
}

/// The day a row's plan is for: the target day of its active target, else `today`.
pub fn plan_day(row: &PositionRow, today: u32) -> u32 {
    row.target
        .as_ref()
        .filter(|t| t.has_target())
        .map_or(today, |t| t.trading_day)
}

/// The plan price of `row` on `today` with the latest bars `live` and the instrument master `book`
/// (A-shares only).
pub fn row_plan_price(row: &PositionRow, live: &LivePrices, book: &InstrumentBook, today: u32) -> Option<PlanPrice> {
    let master = (row.market == Market::CnA)
        .then(|| base_price(book, &row.symbol))
        .flatten();
    plan_price(
        plan_day(row, today),
        live.get(row.market, &row.symbol),
        row.position.as_ref(),
        master,
        row.live.price,
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const DAY: u32 = 20_261_126;

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// A previous close of `price` from the market data, for the windows' tests.
    pub(crate) fn prev_close(price: &str) -> Option<PlanPrice> {
        Some(PlanPrice {
            price: px(price),
            day: DAY,
            source: PlanSource::Market,
        })
    }

    /// A bar of `day` closing at `close`, with the previous close `prev`.
    fn bar(day: u32, close: &str, prev: Option<&str>) -> LivePrice {
        LivePrice {
            close: px(close),
            prev_close: prev.map(px),
            bar_end_us: 1_794_293_400_000_000,
            trading_day: day,
            is_final: true,
            fresh_until_us: 0,
            state: 0,
            received_us: 0,
            carried: false,
        }
    }

    fn snapshot(day: u32, prev: Option<&str>) -> PositionSnapshot {
        PositionSnapshot {
            trading_day: day,
            prev_close: prev.map(px),
            ..crate::ui::positions::tests::snapshot()
        }
    }

    #[test]
    fn the_previous_close_of_the_day_comes_first() {
        let live = bar(DAY, "1712.00", Some("1700.00"));
        let snap = snapshot(DAY, Some("1699.00"));
        let mark = Some(px("1712.00"));
        // The market data's, then the position service's, then the master's.
        let p = plan_price(DAY, Some(&live), Some(&snap), Some((DAY, px("1698.00"))), mark).unwrap();
        assert_eq!((p.price, p.day, p.source), (px("1700.00"), DAY, PlanSource::Market));
        let p = plan_price(
            DAY,
            Some(&bar(DAY, "1712.00", None)),
            Some(&snap),
            Some((DAY, px("1698.00"))),
            mark,
        )
        .unwrap();
        assert_eq!((p.price, p.source), (px("1699.00"), PlanSource::Server));
        let p = plan_price(
            DAY,
            None,
            Some(&snapshot(DAY - 1, Some("1699.00"))),
            Some((DAY, px("1698.00"))),
            mark,
        )
        .unwrap();
        assert_eq!((p.price, p.source), (px("1698.00"), PlanSource::Master));
    }

    #[test]
    fn before_the_days_first_bar_the_latest_close_stands_in() {
        // Before the open: the latest bar is the previous session's; its own previous close is a day
        // older and is not taken.
        let yesterday = bar(DAY - 1, "1705.00", Some("1690.00"));
        let p = plan_price(
            DAY,
            Some(&yesterday),
            Some(&snapshot(DAY - 1, Some("1690.00"))),
            Some((DAY - 1, px("1690.00"))),
            Some(px("1705.00")),
        )
        .unwrap();
        assert_eq!(
            (p.price, p.source),
            (
                px("1705.00"),
                PlanSource::LastBar {
                    bar_end_us: yesterday.bar_end_us
                }
            )
        );
        // A target of the next trading day while today trades: today's latest price.
        let today = bar(DAY, "1712.00", Some("1700.00"));
        let p = plan_price(
            20_261_127,
            Some(&today),
            None,
            Some((DAY, px("1700.00"))),
            Some(px("1712.00")),
        )
        .unwrap();
        assert_eq!((p.price, p.day), (px("1712.00"), 20_261_127));
        // An exact previous close of the day still wins over the latest bar of an earlier day.
        let p = plan_price(DAY, Some(&yesterday), Some(&snapshot(DAY, Some("1704.00"))), None, None).unwrap();
        assert_eq!((p.price, p.source), (px("1704.00"), PlanSource::Server));
    }

    #[test]
    fn without_a_previous_close_the_mark_keeps_a_reference() {
        let p = plan_price(DAY, None, None, None, Some(px("1712.00"))).unwrap();
        assert_eq!((p.price, p.source), (px("1712.00"), PlanSource::Mark));
        // A bar of today without a previous close is not an earlier day's close either.
        let p = plan_price(DAY, Some(&bar(DAY, "1712.00", None)), None, None, Some(px("1712.00"))).unwrap();
        assert_eq!(p.source, PlanSource::Mark);
        assert_eq!(plan_price(DAY, None, None, None, None), None);
        // Zero counts as none.
        let p = plan_price(
            DAY,
            Some(&bar(DAY, "1712.00", Some("0"))),
            Some(&snapshot(DAY, Some("0"))),
            Some((DAY, px("0"))),
            Some(px("1712.00")),
        )
        .unwrap();
        assert_eq!(p.source, PlanSource::Mark);
        assert_eq!(plan_price(DAY, None, None, None, Some(px("0"))), None);
    }
}
