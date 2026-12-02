//! The PnL of a position split into what it held to yesterday, what the position of the open made
//! today and what today's trades made, from the server's figures, the mark and the day's fills of
//! the position matched against each other, and its sums for the summary of the positions and plan
//! tabs.
//!
//! # Inputs
//!
//! Quantities are signed (+ long, − short); prices enter as per-unit [`Amount`]s
//! ([`Amount::per_unit`]).
//!
//! | Symbol | Meaning | From |
//! |---|---|---|
//! | `Q0` | position at the start of the day, in-day transfers included | `q_open` |
//! | `Q1` | position now | `qty` |
//! | `P` | previous close | `prev_close` |
//! | `C` | the mark (`标价`): the latest 5-minute close, else the server's mark | [`super::positions::LiveFigures::price`] |
//! | `M` | the server's mark | [`server_mark`] |
//! | `U`, `R`, `DN`, `carry`, `trading` | the server's unrealized PnL, realized PnL of the day, net PnL of the day, PnL of the position carried in and of the day's fills, at `M` | the snapshot's figures |
//! | `CR` | the server's realized PnL since the position was first booked, the day's included, fees and taxes included | `cum_realized` |
//! | `F` | the day's fee and tax | `fee + tax` |
//! | `m`, `Am_b`, `Am_s` | the day's round trips: shares, and the notionals of their buys and sells | [`IntradayFigures`] |
//! | `n`, `K` | the rest of the day's fills, all of one side: signed shares (+ bought, − sold) and signed notional | [`IntradayFigures`] |
//!
//! The server matches the day's fills of the position against each other, first in, first out, in
//! ExecID order, whatever the position held at the open (query kind 5 with argument 1 or 2): a sell
//! takes the day's oldest unmatched buys, a buy the oldest unmatched sells, and what is left of a
//! fill waits for the next opposite one. So the day of a day trader is measured by its own trades:
//! a one-sided day (only buys, or only sells, also when they reduce the position of the open) has
//! no round trip.
//!
//! # Figures
//!
//! | Figure | Value |
//! |---|---|
//! | to yesterday (`至昨未实现`) | `U + R − DN` = `Q0 × (P − cost per share of the lots held at the open)`; the live shift `Q1 × (C − M)` moves `U` and `DN` alike, so it stays the same all day |
//! | realized to yesterday (`至昨已实现`) | `CR − R`: what the position realized before today, fees and taxes included; no price moves it |
//! | baseline (`基准损益`) | `Q0 × (C − P)` = `carry + Q0 × (C − M)`: what the position of the open would have made without a trade |
//! | today unrealized (`今日未实现`) | `n × C − K` = `n × (C − K ÷ n)`: the unmatched fills against the mark |
//! | today realized (`今日已实现`) | `Am_s − Am_b` = `m × (Am_s ÷ m − Am_b ÷ m)`: the round trips, gross of fee and tax; no price moves it |
//! | fees and taxes (`费税`) | `−F`, shown as a negative amount |
//! | trading (`交易损益`) | today unrealized + today realized + fees and taxes = `trading + (Q1 − Q0) × (C − M) − F` |
//! | today (`今日盈亏`) | baseline + trading = `DN` at `C` |
//! | to date (`至今盈亏`) | realized to yesterday + to yesterday + today = `CR + U + Q1 × (C − M)` |
//!
//! The round trips and the unmatched fills add up to the day's trading figure at any mark,
//! `As − Ab + (b − s) × C` with `b`, `Ab`, `s`, `As` the shares and notionals bought and sold. Once a
//! position is flat its baseline moves with the mark and its trading PnL the other way (today
//! unrealized carries the shares of the open sold today against the mark), so its PnL of the day
//! and to date stay. The figure to date is the point the max drawdown and the recovery factor are
//! read at ([`super::drawdown`]).
//!
//! # Fills of the day
//!
//! The matched fills come with the position ([`super::positions::PositionsState::intraday`]). They
//! are used when they make the trading figure (`Am_s − Am_b + n × C − K = trading + (Q1 − Q0) × (C
//! − M)`, always so for a server's answer); otherwise (a server that predates them, or one that no
//! longer keeps every fill of the day) a row that clearly traded nothing (`Q1 = Q0`, `F = 0`,
//! `trading = 0`) has today unrealized and realized zero, any other row has neither
//! ([`DayGap::Fills`]). The trading figure, the baseline, the PnL of the day and the figures to
//! yesterday and to date do not need them. A position held at the open without a previous close
//! has no baseline and no PnL of the day.
//!
//! # Summary
//!
//! [`day_totals`] adds up the figures of the rows it is given, positions closed today included. A
//! figure that is not known is left out of its sum, and the sum says so
//! ([`DayTotals::split_partial`], [`DayTotals::today_partial`]).

use kunlun_client::{Amount, IntradayFigures};

use super::positions::{server_mark, PositionRow};

/// What the figures of a position's day are computed from (see the module documentation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DayInputs {
    /// `Q0`: position at the start of the day
    pub q_open: i64,
    /// `Q1`: position now
    pub qty: i64,
    /// `P` per unit; `None` when not known
    pub prev_close: Option<Amount>,
    /// `C` per unit
    pub mark: Amount,
    /// The server's trading figure at `C`: `trading + (Q1 − Q0) × (C − M)`
    pub trading: Amount,
    /// `F`: fee and tax of the day
    pub charges: Amount,
}

impl DayInputs {
    /// Whether the position clearly traded nothing today: it is the position of the open, with
    /// neither charges nor a trading figure.
    pub fn untraded(&self) -> bool {
        self.qty == self.q_open && self.charges.is_zero() && self.trading.is_zero()
    }

    /// `Q0 × (C − P)`; zero without a position at the open, `None` with one but no previous close.
    pub fn today(&self) -> Option<Amount> {
        if self.q_open == 0 {
            return Some(Amount::ZERO);
        }
        self.prev_close.map(|p| (self.mark - p).saturating_mul_qty(self.q_open))
    }
}

/// Why today unrealized and realized of a position are not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayGap {
    /// The day's matched fills are not known and the position traded
    Fills,
}

/// One term of a figure: `qty × (minuend − subtrahend)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Term {
    /// Shares
    pub qty: i64,
    /// Per unit
    pub minuend: Amount,
    /// Per unit
    pub subtrahend: Amount,
    /// Value of the term, exact; the prices are averages
    pub value: Amount,
}

/// Today unrealized and realized of a position: its day's fills matched against each other and
/// the mark (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaySplit {
    /// The day's fills matched against each other
    pub fills: IntradayFigures,
    /// `C` per unit
    pub mark: Amount,
}

impl DaySplit {
    /// Today unrealized (`今日未实现`): the unmatched fills against the mark, `n × C − K`.
    pub fn unrealized(&self) -> Amount {
        self.fills.unrealized_at(self.mark)
    }

    /// Today realized (`今日已实现`): the round trips, gross of fee and tax.
    pub fn realized(&self) -> Amount {
        self.fills.realized()
    }

    /// `n × (C − K ÷ n)`, worth today unrealized; zero shares without unmatched fills.
    pub fn unrealized_term(&self) -> Term {
        let n = self.fills.open_qty;
        Term {
            qty: n,
            minuend: self.mark,
            subtrahend: per_share(self.fills.open_cost, n),
            value: self.unrealized(),
        }
    }

    /// `m × (Am_s ÷ m − Am_b ÷ m)`, worth today realized.
    pub fn round_term(&self) -> Term {
        let (m, f) = (self.fills.round_qty, &self.fills);
        Term {
            qty: m,
            minuend: per_share(f.round_sell_amt, m),
            subtrahend: per_share(f.round_buy_amt, m),
            value: f.realized(),
        }
    }
}

/// `a × num ÷ den` rounded half away from zero; `None` for a zero `den` or out of range.
fn mul_div(a: Amount, num: i64, den: i64) -> Option<Amount> {
    if den == 0 {
        return None;
    }
    let n = a.0.checked_mul(i128::from(num))?;
    let d = i128::from(den);
    let (q, r) = (n / d, n % d);
    let away = r.checked_abs()?.checked_mul(2)? >= d.checked_abs()?;
    let step = if (n < 0) == (d < 0) { 1 } else { -1 };
    Some(Amount(if away { q.checked_add(step)? } else { q }))
}

/// `amount ÷ qty` (an average price); zero for no shares.
fn per_share(amount: Amount, qty: i64) -> Amount {
    mul_div(amount, 1, qty).unwrap_or(Amount::ZERO)
}

/// Today unrealized and realized of `day` with its day's fills matched `fills`: [`DayGap::Fills`]
/// when they are not known, or do not make the trading figure, and the position traded.
pub fn day_split(day: &DayInputs, fills: Option<IntradayFigures>) -> Result<DaySplit, DayGap> {
    let split = |fills| DaySplit { fills, mark: day.mark };
    match fills {
        Some(f) if f.realized() + f.unrealized_at(day.mark) == day.trading => Ok(split(f)),
        _ if day.untraded() => Ok(split(IntradayFigures::default())),
        _ => Err(DayGap::Fills),
    }
}

/// The figures of one position's day (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayPnl {
    /// What the figures are computed from
    pub inputs: DayInputs,
    /// `至昨未实现`
    pub to_yesterday: Amount,
    /// `至昨已实现`
    pub prior_realized: Amount,
    /// `基准损益`; `None` for a position held at the open without a previous close
    pub today: Option<Amount>,
    /// `今日未实现` and `今日已实现`
    pub split: Result<DaySplit, DayGap>,
    /// `费税`: `−F`
    pub charges: Amount,
    /// `交易损益`
    pub trading: Amount,
    /// `今日盈亏`: baseline + trading; `None` without a baseline
    pub day_total: Option<Amount>,
    /// `至今盈亏`
    pub to_date: Amount,
}

impl DayPnl {
    /// The figures of `row` at its mark; `None` for a row without a position.
    pub fn of(row: &PositionRow) -> Option<DayPnl> {
        let snap = row.position.as_ref()?;
        let f = &row.live;
        let inputs = DayInputs {
            q_open: snap.q_open,
            qty: snap.qty,
            prev_close: snap.prev_close.map(|p| Amount::per_unit(&p)),
            mark: f.price.map_or_else(|| server_mark(snap), |p| Amount::per_unit(&p)),
            trading: f.trading,
            charges: snap.figures.fee + snap.figures.tax,
        };
        let today = inputs.today();
        let trading = f.trading - inputs.charges;
        let prior_realized = snap.figures.cum_realized - snap.figures.realized;
        Some(DayPnl {
            inputs,
            to_yesterday: f.unrealized + f.realized - f.day_net,
            prior_realized,
            today,
            split: day_split(&inputs, row.intraday),
            charges: -inputs.charges,
            trading,
            day_total: today.map(|t| t + trading),
            to_date: prior_realized + f.unrealized + f.realized,
        })
    }

    /// `Q0 × (P − cost per share of the lots held at the open)`, the cost being
    /// `(Q0 × P − to_yesterday) ÷ Q0`; `None` without a position at the open or a previous close.
    pub fn yesterday_term(&self) -> Option<Term> {
        let (p, q0) = (self.inputs.prev_close?, self.inputs.q_open);
        let cost = mul_div(p.saturating_mul_qty(q0) - self.to_yesterday, 1, q0)?;
        Some(Term {
            qty: q0,
            minuend: p,
            subtrahend: cost,
            value: self.to_yesterday,
        })
    }

    /// `Q0 × (C − P)`; `None` without a previous close.
    pub fn today_term(&self) -> Option<Term> {
        let p = self.inputs.prev_close?;
        Some(Term {
            qty: self.inputs.q_open,
            minuend: self.inputs.mark,
            subtrahend: p,
            value: self.today?,
        })
    }
}

/// The figures of rows added up (see the module documentation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DayTotals {
    /// `至昨未实现`
    pub to_yesterday: Amount,
    /// `至昨已实现`
    pub prior_realized: Amount,
    /// `基准损益` of the rows with one
    pub today: Amount,
    /// `今日未实现` of the rows with one
    pub unrealized: Amount,
    /// `今日已实现` of the rows with one
    pub realized: Amount,
    /// `费税`
    pub charges: Amount,
    /// `交易损益`
    pub trading: Amount,
    /// `今日盈亏` of the rows with one
    pub day_total: Amount,
    /// `至今盈亏`
    pub to_date: Amount,
    /// A row without a baseline (and so without a PnL of the day) was left out of them
    pub today_partial: bool,
    /// A row without today unrealized and realized was left out of them
    pub split_partial: bool,
}

/// The figures of `rows` added up; rows without a position count for nothing.
pub fn day_totals<'a>(rows: impl IntoIterator<Item = &'a PositionRow>) -> DayTotals {
    let mut sums = DayTotals::default();
    for d in rows.into_iter().filter_map(DayPnl::of) {
        sums.to_yesterday += d.to_yesterday;
        sums.prior_realized += d.prior_realized;
        sums.charges += d.charges;
        sums.trading += d.trading;
        sums.to_date += d.to_date;
        match (d.today, d.day_total) {
            (Some(a), Some(t)) => {
                sums.today += a;
                sums.day_total += t;
            }
            _ => sums.today_partial = true,
        }
        match d.split {
            Ok(s) => {
                sums.unrealized += s.unrealized();
                sums.realized += s.realized();
            }
            Err(_) => sums.split_partial = true,
        }
    }
    sums
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::VecDeque;

    use kunlun_client::{Ccy, MarkKind, Market, MarketData, PnlAmounts, PositionSnapshot, Price, TradeClass};

    use super::*;
    use crate::model::positions::{rows_with, totals, LivePrices};

    /// The trading day: 2026-11-09.
    pub(crate) const DAY: u32 = 20_261_109;
    /// 10:35 Shanghai on that day.
    const NOW: u64 = 1_794_191_700_000_000;
    const S: u64 = 1_000_000;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// A position's day as the position service books it; the day's fills are its buys, then its
    /// sells, in the order listed.
    #[derive(Clone, Copy)]
    pub(crate) struct Day<'a> {
        pub symbol: &'a str,
        /// `Q0`
        pub q_open: i64,
        /// `P`
        pub prev: &'a str,
        /// Cost of the lots held at the open, fees included (negative for a short position)
        pub open_cost: &'a str,
        pub buys: &'a [(i64, &'a str)],
        pub sells: &'a [(i64, &'a str)],
        pub fee: &'a str,
        pub tax: &'a str,
        /// The server's realized PnL of the day (FIFO, fees included)
        pub realized: &'a str,
        /// The server's realized PnL before the day
        pub prior: &'a str,
        /// `M`
        pub mark: &'a str,
    }

    pub(crate) const BASE: Day<'static> = Day {
        symbol: "600519",
        q_open: 0,
        prev: "10",
        open_cost: "0",
        buys: &[],
        sells: &[],
        fee: "0",
        tax: "0",
        realized: "0",
        prior: "0",
        mark: "10",
    };

    impl Day<'_> {
        /// The day's fills, signed (+ bought, − sold): the buys, then the sells.
        fn fills(&self) -> Vec<(i64, Amount)> {
            let notional = |q: i64, p: &str| Amount::of(&px(p), q).unwrap();
            self.buys
                .iter()
                .map(|&(q, p)| (q, notional(q, p)))
                .chain(self.sells.iter().map(|&(q, p)| (-q, notional(q, p))))
                .collect()
        }

        fn qty(&self) -> i64 {
            self.q_open + self.fills().iter().map(|f| f.0).sum::<i64>()
        }

        /// The day's fills matched against each other first in, first out, as the server does.
        pub(crate) fn intraday(&self) -> IntradayFigures {
            let mut f = IntradayFigures::default();
            // Unmatched fills of one side: signed shares and notional left.
            let mut open: VecDeque<(i64, Amount)> = VecDeque::new();
            for (q, a) in self.fills() {
                let (mut left, mut amount) = (q, a);
                while left != 0 && open.front().is_some_and(|o| o.0.signum() != left.signum()) {
                    let o = open.front_mut().unwrap();
                    let n = left.abs().min(o.0.abs());
                    let take = |shares: i64, amount: Amount, n: i64| {
                        if n == shares.abs() {
                            amount
                        } else {
                            mul_div(amount, n, shares.abs()).unwrap()
                        }
                    };
                    let (theirs, ours) = (take(o.0, o.1, n), take(left, amount, n));
                    let (buy, sell) = if left < 0 { (theirs, ours) } else { (ours, theirs) };
                    f.round_qty += n;
                    f.round_buy_amt += buy;
                    f.round_sell_amt += sell;
                    o.0 -= n * o.0.signum();
                    o.1 -= theirs;
                    left -= n * left.signum();
                    amount -= ours;
                    if o.0 == 0 {
                        open.pop_front();
                    }
                }
                if left != 0 {
                    open.push_back((left, amount));
                }
            }
            for (q, a) in open {
                f.open_qty += q;
                f.open_cost += if q < 0 { -a } else { a };
            }
            f
        }

        /// The snapshot the server answers: its figures at the mark by the position service's
        /// formulas, the unrealized PnL from `day_net = realized + unrealized − U_start` with
        /// `U_start = Q0 × P − cost at the open`.
        pub(crate) fn snapshot(&self) -> PositionSnapshot {
            let fills = self.fills();
            let (m, prev) = (Amount::per_unit(&px(self.mark)), Amount::per_unit(&px(self.prev)));
            let qty = self.qty();
            let market_value = m.saturating_mul_qty(qty);
            let m_open = m.saturating_mul_qty(self.q_open);
            let carry = m_open - prev.saturating_mul_qty(self.q_open);
            let cash: Amount = fills.iter().map(|&(q, a)| if q < 0 { a } else { -a }).sum();
            let trading = market_value - m_open + cash;
            let day_pnl = carry + trading;
            let (fee, tax, realized, cum_realized) = (
                amt(self.fee),
                amt(self.tax),
                amt(self.realized),
                amt(self.prior) + amt(self.realized),
            );
            let day_net = day_pnl - fee - tax;
            let u_start = prev.saturating_mul_qty(self.q_open) - amt(self.open_cost);
            let unrealized = day_net - realized + u_start;
            PositionSnapshot {
                market: Market::CnA,
                symbol: self.symbol.into(),
                trade_class: TradeClass::Cash,
                ccy: Ccy::CNY,
                trading_day: DAY,
                q_open: self.q_open,
                qty,
                lots: 1,
                cost: market_value - unrealized,
                avg_cost: None,
                avg_px: None,
                mark: Some(px(self.mark)),
                mark_kind: MarkKind::Quote,
                mark_ts_us: (NOW - 60 * S) as i64,
                mark_stale: false,
                prev_close: Some(px(self.prev)),
                fifo_rev: 0,
                figures: PnlAmounts {
                    carry,
                    trading,
                    day_pnl,
                    fee,
                    tax,
                    day_net,
                    realized,
                    unrealized,
                    market_value,
                    cum_realized,
                    cum_fee: fee,
                    cum_tax: tax,
                },
            }
        }
    }

    /// A bar of `symbol` closing at `close` on the trading day.
    fn bar(symbol: &str, close: &str) -> MarketData {
        MarketData {
            market: Market::CnA,
            symbol: symbol.into(),
            trading_day: DAY,
            period_s: 300,
            bar_end_us: NOW as i64,
            open: px(close),
            high: px(close),
            low: px(close),
            close: px(close),
            volume: 100,
            is_final: false,
            prev_close: None,
            fresh_until_us: (NOW + 600 * S) as i64,
            state: 1,
        }
    }

    /// The row of `day` at the mark `c` (a bar of the day; `None`: the server's mark), with its
    /// day's fills matched when `matched`.
    pub(crate) fn row_at(day: &Day, c: Option<&str>, matched: bool) -> PositionRow {
        let mut live = LivePrices::default();
        if let Some(c) = c {
            live.on_data(&bar(day.symbol, c), NOW);
        }
        rows_with(
            &[day.snapshot()],
            &[matched.then(|| day.intraday())],
            &[],
            &live,
            NOW,
            0,
        )
        .remove(0)
    }

    /// The figures of `row`, after checking them against the server's: the trading figure is the
    /// server's at the mark less the charges; to yesterday, the baseline and trading add up to the
    /// server's unrealized PnL at the mark plus its realized PnL; the baseline is the carry at the
    /// mark and the PnL of the day the net PnL of the day at the mark; a known split is the trading
    /// figure.
    fn figures(row: &PositionRow) -> DayPnl {
        let d = DayPnl::of(row).unwrap();
        let snap = row.position.as_ref().unwrap();
        let f = &snap.figures;
        let shift = row
            .live
            .price
            .map_or_else(|| server_mark(snap), |p| Amount::per_unit(&p))
            - server_mark(snap);
        let charges = f.fee + f.tax;
        assert_eq!(
            d.trading,
            f.trading + shift.saturating_mul_qty(snap.qty - snap.q_open) - charges,
            "trading = the live trading figure − F"
        );
        assert_eq!(
            d.to_date,
            f.unrealized + shift.saturating_mul_qty(snap.qty) + f.cum_realized,
            "to date = U at the mark + CR"
        );
        assert_eq!((d.charges, d.prior_realized), (-charges, f.cum_realized - f.realized));
        if let Some(today) = d.today {
            assert_eq!(
                today,
                f.carry + shift.saturating_mul_qty(snap.q_open),
                "baseline = the carry at the mark"
            );
            assert_eq!(
                d.day_total,
                Some(f.day_net + shift.saturating_mul_qty(snap.qty)),
                "today = the net PnL of the day at the mark"
            );
            assert_eq!(
                d.prior_realized + d.to_yesterday + d.day_total.unwrap(),
                d.to_date,
                "realized and unrealized to yesterday + today = to date"
            );
        }
        if let Ok(s) = d.split {
            assert_eq!(
                s.unrealized() + s.realized() + d.charges,
                d.trading,
                "today unrealized + today realized + fees and taxes = trading"
            );
        }
        d
    }

    /// The figures of `row` with its split, checked as [`figures`] does.
    fn split(row: &PositionRow) -> (DayPnl, DaySplit) {
        let d = figures(row);
        let s = d.split.unwrap_or_else(|gap| panic!("no split: {gap:?}"));
        (d, s)
    }

    /// The seven figures in column order: to yesterday, baseline, today unrealized, today realized,
    /// trading, today, to date.
    fn seven(d: &DayPnl, s: &DaySplit) -> [Amount; 7] {
        [
            d.to_yesterday,
            d.today.unwrap(),
            s.unrealized(),
            s.realized(),
            d.trading,
            d.day_total.unwrap(),
            d.to_date,
        ]
    }

    fn amounts(a: [&str; 7]) -> [Amount; 7] {
        a.map(amt)
    }

    /// 100 held at the open at a cost of 10.00 (previous close 12.00); 100 bought at 13.00 and 50
    /// sold at 14.00 today, no charges; the server marks at 15.00 and realized 50 × (14 − 10).
    pub(crate) const WORKED: Day<'static> = Day {
        q_open: 100,
        prev: "12",
        open_cost: "1000",
        buys: &[(100, "13")],
        sells: &[(50, "14")],
        realized: "200",
        mark: "15",
        ..BASE
    };

    /// A0010000004 on 2026-11-11: 600 of 300433 held at the open at a cost of 16,144.14 (previous
    /// close 29.17), all sold at 28.62 with a fee of 4.30 and a tax of 8.60; the server marks at
    /// 28.91.
    pub(crate) const SOLD_OUT: Day<'static> = Day {
        symbol: "300433",
        q_open: 600,
        prev: "29.17",
        open_cost: "16144.14",
        sells: &[(600, "28.62")],
        fee: "4.3",
        tax: "8.6",
        realized: "1014.96",
        mark: "28.91",
        ..BASE
    };

    #[test]
    fn the_worked_example() {
        let snap = WORKED.snapshot();
        let f = &snap.figures;
        assert_eq!(
            (snap.qty, f.unrealized, f.realized, f.day_net),
            (150, amt("450"), amt("200"), amt("450")),
            "the server's figures at 15.00"
        );
        let (d, s) = split(&row_at(&WORKED, None, true));
        // 100 × (12 − 10); 100 × (15 − 12); the 50 bought and not sold, 50 × (15 − 13); the round
        // trip, 50 × (14 − 13); 100 + 50; 300 + 150; 200 + 450.
        assert_eq!(seven(&d, &s), amounts(["200", "300", "100", "50", "150", "450", "650"]));
        let (u, r) = (s.unrealized_term(), s.round_term());
        assert_eq!(
            (u.qty, u.minuend, u.subtrahend, u.value),
            (50, amt("15"), amt("13"), amt("100"))
        );
        assert_eq!(
            (r.qty, r.minuend, r.subtrahend, r.value),
            (50, amt("14"), amt("13"), amt("50"))
        );
        let held = d.yesterday_term().unwrap();
        assert_eq!(
            (held.qty, held.minuend, held.subtrahend, held.value),
            (100, amt("12"), amt("10"), amt("200")),
            "the cost of the lots held at the open"
        );
        let today = d.today_term().unwrap();
        assert_eq!(
            (today.qty, today.minuend, today.subtrahend, today.value),
            (100, amt("15"), amt("12"), amt("300"))
        );
        // A bar at 16.00: the baseline moves with the 100 of the open, today unrealized with the 50
        // unmatched, each by 1.00; the round trip stays.
        let (d, s) = split(&row_at(&WORKED, Some("16"), true));
        assert_eq!(seven(&d, &s), amounts(["200", "400", "150", "50", "200", "600", "800"]));
    }

    #[test]
    fn a_position_sold_out_keeps_its_pnl_of_the_day_while_the_mark_moves() {
        let snap = SOLD_OUT.snapshot();
        assert_eq!(
            (snap.qty, snap.figures.day_net, snap.figures.unrealized),
            (0, amt("-342.9"), Amount::ZERO)
        );
        // At 28.74: 600 × (28.74 − 29.17); the 600 sold, unmatched today, 600 × (28.62 − 28.74);
        // no round trip; the charges on their own.
        let (d, s) = split(&row_at(&SOLD_OUT, Some("28.74"), true));
        assert_eq!(
            seven(&d, &s),
            amounts(["1357.86", "-258", "-72", "0", "-84.9", "-342.9", "1014.96"])
        );
        assert_eq!((d.charges, d.prior_realized), (amt("-12.9"), Amount::ZERO));
        let u = s.unrealized_term();
        assert_eq!((u.qty, u.minuend, u.subtrahend), (-600, amt("28.74"), amt("28.62")));
        // The baseline and today unrealized move the other way; today realized and the PnL of the
        // day and to date stay.
        for (c, today, unrealized) in [
            ("28.8", "-222", "-108"),
            ("28.5", "-402", "72"),
            ("28.91", "-156", "-174"),
        ] {
            let (d, s) = split(&row_at(&SOLD_OUT, Some(c), true));
            assert_eq!(
                (d.today, s.unrealized(), s.realized(), d.day_total, d.to_date),
                (
                    Some(amt(today)),
                    amt(unrealized),
                    Amount::ZERO,
                    Some(amt("-342.9")),
                    amt("1014.96")
                ),
                "at {c}"
            );
        }
    }

    /// 600519: 600 held at the open at a cost of 863,242.38 (1,438.737 a share), previous close
    /// 1,444.99, no fills; the server marks at 1,438.49.
    const KEPT: Day<'static> = Day {
        q_open: 600,
        prev: "1444.99",
        open_cost: "863242.38",
        mark: "1438.49",
        ..BASE
    };

    #[test]
    fn without_trades_the_trading_pnl_and_the_split_are_zero() {
        let f = KEPT.snapshot().figures;
        assert_eq!(
            (f.unrealized, f.realized, f.day_net),
            (amt("-148.38"), Amount::ZERO, amt("-3900"))
        );
        // With the matched fills (none) and without them (nothing traded, no charges).
        for matched in [true, false] {
            let (d, s) = split(&row_at(&KEPT, None, matched));
            assert_eq!(
                seven(&d, &s),
                amounts(["3751.62", "-3900", "0", "0", "0", "-3900", "-148.38"]),
                "{matched}"
            );
            assert_eq!(
                (s.fills, s.unrealized_term().qty, s.round_term().qty),
                (IntradayFigures::default(), 0, 0)
            );
        }
    }

    #[test]
    fn one_sided_days_have_no_round_trip() {
        // 100 more bought at 13.00 with a fee of 5.00 and a tax of 1.00, marked at 14.00:
        // 100 × (14 − 13), and the charges on their own.
        let day = Day {
            buys: &[(100, "13")],
            sells: &[],
            fee: "5",
            tax: "1",
            realized: "0",
            mark: "14",
            ..WORKED
        };
        let (d, s) = split(&row_at(&day, None, true));
        assert_eq!(seven(&d, &s), amounts(["200", "200", "100", "0", "94", "294", "494"]));
        assert_eq!(d.charges, amt("-6"));
        // Charges without a fill: the trading PnL is their cost.
        let (d, s) = split(&row_at(
            &Day {
                fee: "5",
                realized: "-5",
                ..BASE
            },
            None,
            true,
        ));
        assert_eq!(seven(&d, &s), amounts(["0", "0", "0", "0", "-5", "-5", "-5"]));
        assert_eq!(d.charges, amt("-5"));
    }

    #[test]
    fn day_trades_are_matched_against_each_other() {
        // 100 bought at 10.00 and sold at 11.00, a bar at 12.00: nothing left, the round trip
        // realized.
        let round = Day {
            buys: &[(100, "10")],
            sells: &[(100, "11")],
            realized: "100",
            prev: "30",
            ..BASE
        };
        let (d, s) = split(&row_at(&round, Some("12"), true));
        assert_eq!(seven(&d, &s), amounts(["0", "0", "0", "100", "100", "100", "100"]));
        let r = s.round_term();
        assert_eq!((r.qty, r.minuend, r.subtrahend), (100, amt("11"), amt("10")));
        // 300 bought at 10.00, 100 sold at 11.00, fee 5.00 and tax 1.10, marked at 12.00.
        let long = Day {
            buys: &[(300, "10")],
            sells: &[(100, "11")],
            fee: "5",
            tax: "1.1",
            realized: "93.9",
            mark: "12",
            ..BASE
        };
        let (d, s) = split(&row_at(&long, None, true));
        assert_eq!(
            seven(&d, &s),
            amounts(["0", "0", "400", "100", "493.9", "493.9", "493.9"]),
            "200 × (12 − 10); 100 × (11 − 10); − 6.10"
        );
        // 50 bought at 9.00, 200 sold at 10.00; a bar at 9.50: 50 matched, 150 sold unmatched.
        let short = Day {
            sells: &[(200, "10")],
            buys: &[(50, "9")],
            realized: "50",
            mark: "9.6",
            ..BASE
        };
        let (d, s) = split(&row_at(&short, Some("9.5"), true));
        assert_eq!(
            seven(&d, &s),
            amounts(["0", "0", "75", "50", "125", "125", "125"]),
            "-150 × (9.5 − 10); 50 × (10 − 9)"
        );
        assert_eq!(
            (s.unrealized_term().qty, s.unrealized_term().subtrahend),
            (-150, amt("10"))
        );
    }

    #[test]
    fn the_day_is_measured_by_its_own_trades_whatever_the_position_of_the_open() {
        // 200 short at the open, sold at 21.00 (previous close 20.00); 150 bought at 19.00, then 100
        // sold at 21.00; marked 19.00 by the server, a bar at 18.00. The sells take the buys of the
        // day, not the short of the open: 100 × (21 − 19) realized, 50 bought unmatched.
        let short = Day {
            q_open: -200,
            prev: "20",
            open_cost: "-4200",
            buys: &[(150, "19")],
            sells: &[(100, "21")],
            realized: "300",
            mark: "19",
            ..BASE
        };
        let (d, s) = split(&row_at(&short, Some("18"), true));
        assert_eq!(
            seven(&d, &s),
            amounts(["200", "400", "-50", "200", "150", "550", "750"])
        );
        let held = d.yesterday_term().unwrap();
        assert_eq!((held.qty, held.minuend, held.subtrahend), (-200, amt("20"), amt("21")));
        // 100 held at the open (previous close 10.00, cost 9.50), 100 bought at 10.20, 300 sold at
        // 11.00; marked at 10.50: 100 matched, 200 sold unmatched.
        let turned = Day {
            q_open: 100,
            prev: "10",
            open_cost: "950",
            buys: &[(100, "10.2")],
            sells: &[(300, "11")],
            realized: "230",
            mark: "10.5",
            ..BASE
        };
        let (d, s) = split(&row_at(&turned, None, true));
        assert_eq!(seven(&d, &s), amounts(["50", "50", "100", "80", "180", "230", "280"]));
    }

    #[test]
    fn the_parts_add_up_exactly() {
        let day = Day {
            q_open: 2_000,
            prev: "1700",
            open_cost: "3300000",
            buys: &[(1_000, "1705")],
            sells: &[(200, "1712")],
            mark: "1708",
            ..BASE
        };
        let (d, s) = split(&row_at(&day, Some("1710"), true));
        assert_eq!(
            seven(&d, &s),
            amounts(["100000", "20000", "4000", "1400", "5400", "25400", "125400"]),
            "800 × (1710 − 1705); 200 × (1712 − 1705)"
        );
        // Odd quantities and prices, reversals included: every figure adds up to the last unit (the
        // checks of `figures`).
        let mut checked = 0;
        for q_open in [-700_i64, -3, 0, 1, 999] {
            for (buys, sells) in [
                (&[(7_i64, "3.33")][..], &[(5_i64, "3.37")][..]),
                (&[(1, "9.99"), (2, "10.01")][..], &[(1_001, "10.07")][..]),
                (&[(1_703, "1.11")][..], &[(3, "1.13")][..]),
                (&[][..], &[(13, "7.77")][..]),
                (&[(3, "3.333"), (701, "3.331")][..], &[(4, "3.337"), (2, "3.339")][..]),
            ] {
                for c in [None, Some("3.36"), Some("10.03")] {
                    let day = Day {
                        q_open,
                        prev: "3.35",
                        open_cost: "0",
                        buys,
                        sells,
                        fee: "0.07",
                        tax: "0.01",
                        mark: "3.34",
                        ..BASE
                    };
                    split(&row_at(&day, c, true));
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 5 * 5 * 3);
    }

    #[test]
    fn without_the_matched_fills_a_traded_row_has_no_split() {
        // Not answered (a server that predates them), and fills that do not make the trading
        // figure.
        let mut wrong = row_at(&WORKED, None, true);
        wrong.intraday.as_mut().unwrap().round_sell_amt += Amount(1);
        for row in [row_at(&WORKED, None, false), wrong] {
            let d = figures(&row);
            assert_eq!(d.split, Err(DayGap::Fills), "{:?}", row.intraday);
            // Trading, the baseline and the figures of the day, to yesterday and to date stay.
            assert_eq!(
                (d.to_yesterday, d.today, d.trading, d.day_total, d.to_date),
                (amt("200"), Some(amt("300")), amt("150"), Some(amt("450")), amt("650"))
            );
        }
        // Charges alone tell a trade.
        let charged = Day {
            fee: "5",
            realized: "-5",
            ..KEPT
        };
        let d = figures(&row_at(&charged, None, false));
        assert_eq!((d.split, d.trading), (Err(DayGap::Fills), amt("-5")));
    }

    #[test]
    fn without_a_previous_close_a_position_of_the_open_has_no_baseline() {
        let mut snap = WORKED.snapshot();
        snap.prev_close = None;
        let row = rows_with(&[snap], &[Some(WORKED.intraday())], &[], &LivePrices::default(), NOW, 0).remove(0);
        let d = figures(&row);
        assert_eq!(
            (d.today, d.day_total, d.today_term(), d.yesterday_term()),
            (None, None, None, None)
        );
        // Today's trades do not need it.
        assert_eq!(
            d.split.map(|s| (s.unrealized(), s.realized())),
            Ok((amt("100"), amt("50")))
        );
        // Nothing held at the open: the previous close is not needed.
        let flat = Day {
            buys: &[(100, "10")],
            ..BASE
        };
        let mut snap = flat.snapshot();
        snap.prev_close = None;
        let row = rows_with(&[snap], &[Some(flat.intraday())], &[], &LivePrices::default(), NOW, 0).remove(0);
        let d = figures(&row);
        assert_eq!(
            (d.today, d.day_total, d.yesterday_term()),
            (Some(Amount::ZERO), Some(Amount::ZERO), None)
        );
        // A row without a position has no figures.
        let mut none = row.clone();
        none.position = None;
        assert_eq!(DayPnl::of(&none), None);
    }

    #[test]
    fn what_was_realized_before_today_adds_to_the_figure_to_date() {
        // The worked example after 1,000.00 realized on earlier days: realized to yesterday, and the
        // figure to date, are 1,000.00 more; nothing else moves.
        let day = Day {
            prior: "1000",
            ..WORKED
        };
        let (d, s) = split(&row_at(&day, Some("16"), true));
        assert_eq!(
            seven(&d, &s),
            amounts(["200", "400", "150", "50", "200", "600", "1800"])
        );
        assert_eq!(d.prior_realized, amt("1000"));
        // A position sold out on an earlier day: nothing at the open, nothing traded today.
        let gone = Day { prior: "-35.5", ..BASE };
        let (d, s) = split(&row_at(&gone, None, false));
        assert_eq!(seven(&d, &s), amounts(["0", "0", "0", "0", "0", "0", "-35.5"]));
        let t = day_totals(&rows_with(
            &[day.snapshot(), gone.snapshot()],
            &[Some(day.intraday()), None],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        ));
        assert_eq!((t.prior_realized, t.to_date), (amt("964.5"), amt("964.5") + amt("650")));
    }

    #[test]
    fn divisions_round_half_away_from_zero() {
        assert_eq!(mul_div(Amount(5), 1, 2), Some(Amount(3)));
        assert_eq!(mul_div(Amount(-5), 1, 2), Some(Amount(-3)));
        assert_eq!(mul_div(Amount(5), -1, 2), Some(Amount(-3)));
        assert_eq!(mul_div(Amount(4), 1, 3), Some(Amount(1)));
        assert_eq!(mul_div(Amount(7), 3, 7), Some(Amount(3)));
        assert_eq!(mul_div(Amount(1), 1, 0), None, "no division by zero");
        assert_eq!(mul_div(Amount::MAX, 2, 1), None, "out of range");
        assert_eq!(
            (per_share(Amount(7), 0), per_share(Amount(-1050), -100)),
            (Amount::ZERO, Amount(11)),
            "no shares, no price"
        );
    }

    #[test]
    fn the_summary_adds_up_every_row_and_says_what_it_left_out() {
        // The worked example; A0010000004's 300433 sold out at a bar of 28.74 (the server's mark
        // here); 000001, 100 bought today at 10.00 with a fee of 5.00, its fills not matched.
        let sold = Day {
            mark: "28.74",
            ..SOLD_OUT
        };
        let unknown = Day {
            symbol: "000001",
            q_open: 1_000,
            prev: "10",
            open_cost: "9000",
            buys: &[(100, "10")],
            fee: "5",
            mark: "10.5",
            ..BASE
        };
        let d = figures(&row_at(&unknown, None, false));
        assert_eq!(
            (d.to_yesterday, d.today, d.split, d.trading, d.day_total, d.to_date),
            (
                amt("1000"),
                Some(amt("500")),
                Err(DayGap::Fills),
                amt("45"),
                Some(amt("545")),
                amt("1545")
            )
        );
        let snaps = [WORKED.snapshot(), sold.snapshot(), unknown.snapshot()];
        let all = rows_with(
            &snaps,
            &[Some(WORKED.intraday()), Some(sold.intraday()), None],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        );
        let t = totals(None, &all).day;
        let sums = [
            t.to_yesterday,
            t.today,
            t.unrealized,
            t.realized,
            t.trading,
            t.day_total,
            t.to_date,
        ];
        assert_eq!(
            sums,
            amounts(["2557.86", "542", "28", "50", "110.1", "652.1", "3209.96"]),
            "every row, the sold out one included: 200 + 1357.86 + 1000; 300 − 258 + 500; 100 − 72; 50 + 0; 150 − 84.90 + 45"
        );
        assert_eq!(
            (t.charges, t.prior_realized),
            (amt("-17.9"), Amount::ZERO),
            "−12.90 − 5.00, every row"
        );
        assert_eq!(
            (t.split_partial, t.today_partial),
            (true, false),
            "000001 left out of the split"
        );
        assert_eq!(t.prior_realized + t.to_yesterday + t.day_total, t.to_date);
        assert_eq!(t.today + t.trading, t.day_total);
        // With 000001's fills matched nothing is left out, and the split is trading.
        let all = rows_with(
            &snaps,
            &[Some(WORKED.intraday()), Some(sold.intraday()), Some(unknown.intraday())],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        );
        let t = totals(None, &all).day;
        assert!(!t.split_partial && !t.today_partial);
        assert_eq!(
            (t.unrealized, t.realized, t.trading),
            (amt("78"), amt("50"), amt("110.1")),
            "000001: 100 × (10.5 − 10)"
        );
        assert_eq!(t.unrealized + t.realized + t.charges, t.trading);
        // A position of the open without a previous close leaves its baseline and its PnL of the
        // day out.
        let mut unpriced = Day {
            symbol: "600000",
            ..KEPT
        }
        .snapshot();
        unpriced.prev_close = None;
        let t = day_totals(&rows_with(
            &[unpriced, WORKED.snapshot()],
            &[None, Some(WORKED.intraday())],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        ));
        assert_eq!(
            (t.today, t.day_total, t.today_partial, t.split_partial),
            (amt("300"), amt("450"), true, false)
        );
        assert_eq!(day_totals(std::iter::empty()), DayTotals::default());
    }
}
