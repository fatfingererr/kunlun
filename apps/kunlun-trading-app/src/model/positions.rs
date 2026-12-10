//! Positions of the account with live PnL from the latest 5-minute bar, the rows of the positions
//! and plan tabs, the account's equity, and when the window asks the position service again.
//!
//! # Latest price
//!
//! [`LivePrices`] keeps the latest `MarketData` of every A-share symbol, whichever subscription
//! brought it (the order form's symbol or a position's), until it is cleared on a new Shanghai
//! day. A position's price ([`live_figures`]) is
//!
//! 1. the close `C` of the latest bar when the bar belongs to the snapshot's trading day
//!    ([`PriceSource::Live`]);
//! 2. otherwise the price the server computed the figures with ([`PriceSource::Server`]);
//! 3. neither: no price ([`PriceSource::None`]), and the server's figures as they are.
//!
//! A latest bar is stale past its freshness deadline or when the connection dropped after it
//! arrived; a server price is stale when the server says so.
//! Before the first bar of a day the latest bar is the previous day's, so rule 2 applies, and the
//! server's price is then the previous close: the same value.
//!
//! # Live figures
//!
//! The server's figures are linear in its mark `M = mark ?? prev_close ?? 0` (its read uses the
//! mark, else the previous close, else zero), so the figures at `C` are the server's plus a
//! difference, with `Δ = per_unit(C) − per_unit(M)`, `Q` the quantity and `Q_open` the quantity at
//! the start of the day:
//!
//! | Figure | At `C` |
//! |---|---|
//! | market value | `per_unit(C) × Q` |
//! | unrealized | `unrealized + Δ × Q` |
//! | carry | `carry + Δ × Q_open` |
//! | trading | `trading + Δ × (Q − Q_open)` |
//! | day PnL, day net | `day_pnl + Δ × Q`, `day_net + Δ × Q` |
//! | realized, fee, tax, cumulative figures | unchanged |
//!
//! Every product is an exact [`Amount`]; only the display rounds to cents. The next snapshot
//! starts again from its own `M`, so nothing accumulates.
//!
//! The tabs show the PnL of a position split into what it held to yesterday,
//! `unrealized + realized − day_net`, which the price leaves as it is, what the position of the open
//! made today and what today's trades made ([`super::day_pnl`]); the three add up to the
//! unrealized PnL at `C` plus the realized PnL of the day.
//!
//! # Rows
//!
//! [`rows`] makes one row per position track (market, symbol, trade class), flat ones included,
//! and puts the symbol's row of the targets answer (its active target, if any, and the day's buy
//! and sell totals) on its cash row; a symbol with an active target and no cash row gets a row
//! without a position. Positions sort by absolute market value, largest first, then by symbol;
//! rows without a position come last, by symbol ([`row_order`]). The positions tab lists the rows
//! with a quantity, the flat positions whose today unrealized, today realized or fees and taxes
//! are not zero, or not known while they traded today, and the flat positions whose round ended
//! today ([`held_rows`], [`ended_today`]): a position closed today stays listed with its PnL of the
//! day and the liquidation cost of its last round until the position service rolls the day
//! (A-shares: just after midnight Shanghai time, read again at 00:06) and its figures of the day
//! start from zero. Its title counts those rows ([`held_count`]). The plan tab adds a
//! row without a position for every symbol the risk plan names that has no cash row
//! ([`with_risk_rows`]) and lists the rows with a quantity, an active target or, on a cash row, a
//! row of the risk plan ([`plan_rows`]): every position held, every symbol with a target and every
//! symbol of the risk plan, held or not, in the same order. Its title counts the symbols with an
//! active target or a setting of the manager in the risk plan ([`plan_count`]). Only A-share cash
//! rows offer the target and order buttons. The target and order windows read the row of their
//! symbol whether it is listed or not ([`symbol_row`]).
//!
//! A position's row carries its round ([`RoundCosts`], [`PositionRow::round`]): the position since
//! it last left zero, with the liquidation cost of the round's closes and the start day of the
//! round, and the liquidation cost of the last round that ended on the trading day. A flat row
//! carries only the round that ended. The established cost is the position's `avg_cost`, the FIFO
//! cost of the lots left. It also carries its drawdown ([`PositionRow::drawdown`]): the window of
//! its running round as the server counted it (the closes, each day's low or high, and today's so
//! far) and the round that ended on the trading day, read at the row's P&L to date by
//! [`super::drawdown`].
//!
//! The weight of a listed row ([`weights`]) is its absolute market value divided by the sum of the
//! absolute market values of the listed rows of its currency, in whole percent rounded half away
//! from zero and signed like its market value ([`weight_pct`]); a flat row has 0%, and otherwise a
//! sum of zero gives none. With long
//! positions only, the weights of a currency add up to about 100%.
//!
//! [`totals`] adds up the CNY positions, flat ones included, so a position closed today keeps its
//! PnL of the day in the total ([`super::day_pnl::day_totals`]). With the account's window from the
//! account PnL answer the totals also carry the account's max drawdown and recovery factor, read at
//! the P&L to date of its A-share CNY positions ([`totals_with`], [`PositionsState::totals`]); the
//! positions tab shows these totals. [`equity`] is the CNY cash plus the live market
//! value of the CNY positions; working orders do not change it.
//!
//! # Refresh
//!
//! [`RefreshSchedule`] decides when positions, targets, cash, the account's PnL, the risk plan and
//! the tasks are asked for again, together, each one not again while it is in flight (it goes out
//! once its answer is in):
//!
//! | When | What |
//! |---|---|
//! | logged in, also after a reconnect | at once |
//! | a fill or a fill correction | 1.5 s and 5 s after it, all but the tasks; another fill pushes the first back |
//! | every 60 s | the six, and `Query Orders` |
//! | the Shanghai date changed | at 00:06, after the position service rolled the day |
//! | the risk plan changed (notification kind 6), an order refused by risk control (5015–5019) | the risk plan, at once ([`RefreshSchedule::on_risk_signal`]) |
//! | the tasks changed (notification kind 7) | the tasks, at once ([`RefreshSchedule::on_task_signal`]) |
//! | the risk plan answered is not of today's risk day with its baseline | the risk plan, from 08:01 Shanghai time every 30 s until it is ([`RefreshSchedule::on_plan`]) |
//!
//! A query unanswered after [`QUERY_TIMEOUT_US`] is dropped ([`RefreshSchedule::timed_out`]) and
//! asked again at the next occasion, as is a query answered with a failure. A `Query Orders` re-query (every 60 s, and when a target or
//! order window opens) goes out only when none is in flight or the one in flight is
//! [`QUERY_TIMEOUT_US`] old ([`orders_requery_due`]).
//!
//! # Answers
//!
//! [`PositionsState`] keeps what the positions, targets, cash, account PnL and risk plan queries
//! brought; the risk plan's answers are those of [`RiskState`], which names its own failures, and
//! the tasks' those of [`super::tasks::TaskState`], kept beside it. The positions query is query
//! kind 5 with argument 3: each position with its fills of the day matched, its round and its
//! drawdown. A server that predates the drawdowns takes the argument as 0 and answers the positions
//! alone; whatever an answer leaves out (the drawdowns, the rounds, the matched fills) is `None` on
//! every row, and the rest reads as usual. The account PnL query is query kind 6 with argument 1:
//! the account's PnL in each market and currency with its drawdown window; a server that predates
//! the windows answers the rows alone, and the account's drawdown is then not known
//! ([`PositionsState::account_window`]). A successful answer replaces its kind's data as a whole; a
//! failed one keeps the last data and is named on the tab ([`QueryFailure`]), as is a query that
//! timed out, until the next successful answer of that kind. A targets answer `4004` means the
//! server serves no targets: the targets are dropped and the tab says so, as it does after a
//! target change was refused as a message the server does not know. Once a targets answer is in,
//! its rows also tell the shares of each symbol sold
//! today, which the T+1 sellable quantity needs ([`PositionsState::sold_today`]). The answer to a
//! target change carries the symbol's row as it is now; it replaces the row the targets answer
//! brought unless that one is newer ([`PositionsState::on_target_row`]). The cash check of the buy
//! window reads the cash only while the last cash query brought data
//! ([`PositionsState::current_cash`]). The live figures of a task read the positions only once a
//! positions answer is in ([`PositionsState::positions_known`]).

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use chrono::{Datelike, NaiveDate, Timelike};
use kunlun_client::{
    utc_to_market_local, Amount, CashSnapshot, Ccy, DrawdownTrack, DrawdownWindow, IntradayFigures, Market, MarketData,
    PnlSnapshot, PositionSnapshot, Price, QueryKind, QueryResult, RejectCode, RiskPlan, RoundCosts, TargetSnapshot,
    TradeClass,
};

use crate::model::day_pnl::{day_totals, DayPnl, DayTotals};
use crate::model::drawdown::{account_to_date, AccountWindow, DrawdownView};
use crate::model::money::{cents_text, round_cents};
use crate::model::risk::{has_setting, RiskState};
use crate::model::targets::{ratio_bp, signed_lots};

/// `YYYYMMDD` of a date.
pub fn yyyymmdd(d: NaiveDate) -> Option<u32> {
    let year = u32::try_from(d.year()).ok()?;
    Some(year * 10_000 + d.month() * 100 + d.day())
}

/// The Shanghai calendar day of `now_us` as `YYYYMMDD`.
pub fn shanghai_day(now_us: u64) -> Option<u32> {
    let local = utc_to_market_local(Market::CnA, i64::try_from(now_us).ok()?)?;
    yyyymmdd(local.date())
}

/// Shanghai midnight starting the day of `now_us` (unix microseconds). Shanghai keeps one offset
/// all year, so the day is the time since midnight before `now_us`.
pub fn shanghai_midnight_us(now_us: u64) -> Option<u64> {
    let local = utc_to_market_local(Market::CnA, i64::try_from(now_us).ok()?)?;
    let since = u64::from(local.num_seconds_from_midnight()) * 1_000_000
        + u64::from(local.nanosecond().min(999_999_999) / 1_000);
    now_us.checked_sub(since)
}

// ========== Latest prices ==========

/// The latest bar of one A-share symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LivePrice {
    /// Close (the latest price while the bar forms)
    pub close: Price,
    /// Close of the trading day before the bar's, as the market data gives it; `None` when unknown
    pub prev_close: Option<Price>,
    /// End of the bar (unix microseconds)
    pub bar_end_us: i64,
    /// Trading day of the bar (`YYYYMMDD`)
    pub trading_day: u32,
    /// The bar is complete
    pub is_final: bool,
    /// Time until which the value is fresh (unix microseconds; 0: no deadline)
    pub fresh_until_us: i64,
    /// `MarketState` code; 0 when unknown
    pub state: u8,
    /// When the window received it (unix microseconds)
    pub received_us: u64,
    /// Received in an earlier session: kept over a logout, never live again
    pub carried: bool,
}

impl LivePrice {
    /// The bar of `d`, received at `now_us`.
    pub fn of(d: &MarketData, now_us: u64) -> LivePrice {
        LivePrice {
            close: d.close,
            prev_close: d.prev_close,
            bar_end_us: d.bar_end_us,
            trading_day: d.trading_day,
            is_final: d.is_final,
            fresh_until_us: d.fresh_until_us,
            state: d.state,
            received_us: now_us,
            carried: false,
        }
    }

    /// Whether `now_us` is past the value's freshness deadline.
    pub fn expired(&self, now_us: u64) -> bool {
        self.fresh_until_us > 0 && i64::try_from(now_us).unwrap_or(i64::MAX) > self.fresh_until_us
    }

    /// Whether the value is cut off from the market: the connection dropped (at
    /// `last_disconnect_us`; 0: never) after it arrived, or it is carried over from an earlier
    /// session.
    pub fn interrupted(&self, last_disconnect_us: u64) -> bool {
        self.carried || last_disconnect_us > self.received_us
    }
}

/// The latest bar of every A-share symbol the window received one for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LivePrices {
    prices: HashMap<String, LivePrice>,
}

impl LivePrices {
    /// Takes a value received at `now_us`; `false` when it is not an A-share's.
    pub fn on_data(&mut self, d: &MarketData, now_us: u64) -> bool {
        if d.market != Market::CnA {
            return false;
        }
        self.prices.insert(d.symbol.clone(), LivePrice::of(d, now_us));
        true
    }

    /// The latest bar of `symbol` of `market`.
    pub fn get(&self, market: Market, symbol: &str) -> Option<&LivePrice> {
        if market != Market::CnA {
            return None;
        }
        self.prices.get(symbol)
    }

    /// Forgets every value (a new Shanghai day, another server).
    pub fn clear(&mut self) {
        self.prices.clear();
    }

    /// The end of a session: every value stays for the next login as a carried one, shown like a
    /// value from before a disconnect until that symbol's next value arrives.
    pub fn end_session(&mut self) {
        self.prices.values_mut().for_each(|p| p.carried = true);
    }

    /// Microseconds until the first value that is fresh now turns stale; `None` when none will.
    pub fn stale_in(&self, now_us: u64, last_disconnect_us: u64) -> Option<u64> {
        self.prices
            .values()
            .filter(|p| !p.interrupted(last_disconnect_us) && !p.expired(now_us))
            .filter_map(|p| u64::try_from(p.fresh_until_us).ok().filter(|&t| t > 0))
            .map(|t| t - now_us + 1)
            .min()
    }
}

// ========== Live figures ==========

/// Where the price of a row comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PriceSource {
    /// The latest 5-minute bar
    Live,
    /// The price the server computed the figures with
    Server,
    /// No price is known
    #[default]
    None,
}

/// The price of a row and the figures at that price.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveFigures {
    /// Price
    pub price: Option<Price>,
    /// Where the price comes from
    pub source: PriceSource,
    /// The price is stale
    pub stale: bool,
    /// The latest bar is still forming
    pub forming: bool,
    /// End of the latest bar, or the time of the server's mark (unix microseconds; 0: none)
    pub time_us: i64,
    /// Signed market value
    pub market_value: Amount,
    /// Unrealized PnL
    pub unrealized: Amount,
    /// PnL of the position carried in from the previous trading day
    pub carry: Amount,
    /// PnL of the day's fills
    pub trading: Amount,
    /// Gross PnL of the day
    pub day_pnl: Amount,
    /// PnL of the day after fee and tax
    pub day_net: Amount,
    /// Realized PnL of the day, fee and tax included (the server's; no price moves it)
    pub realized: Amount,
}

/// The price the server computed `snap`'s figures with, when it had one: the mark, else the
/// previous close.
pub fn server_price(snap: &PositionSnapshot) -> Option<Price> {
    snap.mark.or(snap.prev_close)
}

/// Value of one unit at the server's mark `M = mark ?? prev_close ?? 0`.
pub fn server_mark(snap: &PositionSnapshot) -> Amount {
    server_price(snap).map_or(Amount::ZERO, |p| Amount::per_unit(&p))
}

/// The figures of `snap` at its price at `now_us` (see the module documentation); `live` is the
/// symbol's latest bar and `interrupted` whether the connection dropped since it arrived.
pub fn live_figures(snap: &PositionSnapshot, live: Option<&LivePrice>, now_us: u64, interrupted: bool) -> LiveFigures {
    let f = &snap.figures;
    if let Some(p) = live.filter(|p| p.trading_day == snap.trading_day) {
        let c = Amount::per_unit(&p.close);
        let delta = c - server_mark(snap);
        let moved = delta.saturating_mul_qty(snap.qty);
        return LiveFigures {
            price: Some(p.close),
            source: PriceSource::Live,
            stale: interrupted || p.expired(now_us),
            forming: !p.is_final,
            time_us: p.bar_end_us,
            market_value: c.saturating_mul_qty(snap.qty),
            unrealized: f.unrealized + moved,
            carry: f.carry + delta.saturating_mul_qty(snap.q_open),
            trading: f.trading + delta.saturating_mul_qty(snap.qty.saturating_sub(snap.q_open)),
            day_pnl: f.day_pnl + moved,
            day_net: f.day_net + moved,
            realized: f.realized,
        };
    }
    let price = server_price(snap);
    LiveFigures {
        price,
        source: if price.is_some() {
            PriceSource::Server
        } else {
            PriceSource::None
        },
        stale: price.is_some() && snap.mark_stale,
        forming: false,
        time_us: if snap.mark.is_some() { snap.mark_ts_us } else { 0 },
        market_value: f.market_value,
        unrealized: f.unrealized,
        carry: f.carry,
        trading: f.trading,
        day_pnl: f.day_pnl,
        day_net: f.day_net,
        realized: f.realized,
    }
}

/// The price of a row without a position: the latest bar of any day, figures zero.
fn target_only_figures(live: Option<&LivePrice>, now_us: u64, interrupted: bool) -> LiveFigures {
    match live {
        Some(p) => LiveFigures {
            price: Some(p.close),
            source: PriceSource::Live,
            stale: interrupted || p.expired(now_us),
            forming: !p.is_final,
            time_us: p.bar_end_us,
            ..LiveFigures::default()
        },
        None => LiveFigures::default(),
    }
}

// ========== Rows ==========

/// One row of the positions or plan tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionRow {
    /// Market
    pub market: Market,
    /// Symbol
    pub symbol: String,
    /// Trade class
    pub trade_class: TradeClass,
    /// Currency of the figures
    pub ccy: Ccy,
    /// The position; `None` for a row that only carries a target
    pub position: Option<PositionSnapshot>,
    /// The symbol's row of the targets answer (on the cash row only)
    pub target: Option<TargetSnapshot>,
    /// The position's fills of the day matched against each other ([`super::day_pnl`]); `None`
    /// when not known
    pub intraday: Option<IntradayFigures>,
    /// The position's round: the running round of a position with a quantity, and the round that
    /// ended on the trading day, if any; `None` without either, without a position, or from a
    /// server that sends no rounds
    pub round: Option<RoundCosts>,
    /// The position's drawdown: the window of its running round as the server counted it and the
    /// round that ended on the trading day ([`super::drawdown`]); `None` without a position or from
    /// a server that sends no drawdowns
    pub drawdown: Option<DrawdownTrack>,
    /// Price and figures at that price
    pub live: LiveFigures,
}

impl PositionRow {
    /// Signed quantity now (0 without a position).
    pub fn qty(&self) -> i64 {
        self.position.as_ref().map_or(0, |p| p.qty)
    }

    /// The round of a position with a quantity: its start day (0 for a position held before
    /// tracking started) and the liquidation cost of its closes; `None` for a flat row or without
    /// rounds.
    pub fn running_round(&self) -> Option<&RoundCosts> {
        self.round
            .as_ref()
            .filter(|_| self.position.is_some() && self.qty() != 0)
    }

    /// The liquidation cost and the closed quantity of the last round of the position that ended
    /// on the trading day; `None` when none did or without rounds.
    pub fn ended_round(&self) -> Option<(Price, i64)> {
        let c = self.round.as_ref().filter(|_| self.position.is_some())?;
        c.ended_lc.map(|lc| (lc, c.ended_qty))
    }

    /// Signed quantity at the start of the trading day (0 without a position).
    pub fn q_open(&self) -> i64 {
        self.position.as_ref().map_or(0, |p| p.q_open)
    }

    /// Whether the symbol has an active target shown on this row.
    pub fn has_target(&self) -> bool {
        self.target.as_ref().is_some_and(TargetSnapshot::has_target)
    }

    /// Whether the row carries a target without a position.
    pub fn is_target_only(&self) -> bool {
        self.position.is_none()
    }

    /// Whether the target and order buttons apply, and the sellable quantity: an A-share cash row.
    pub fn actions_enabled(&self) -> bool {
        self.market == Market::CnA && self.trade_class == TradeClass::Cash
    }

    /// The quantity as the positions tab shows it: signed lots for A-shares (`28`, `-1`, `1.5`),
    /// units otherwise.
    pub fn qty_text(&self) -> String {
        if self.market == Market::CnA {
            signed_lots(self.qty())
        } else {
            self.qty().to_string()
        }
    }

    /// A price of the row's symbol as the positions tab shows it: rounded half away from zero to
    /// two decimals for A-shares (`1678.57`), as it is otherwise.
    pub fn price_text(&self, p: Price) -> String {
        if self.market == Market::CnA {
            cents_text(i128::from(p.mantissa), p.scale).unwrap_or_else(|| p.to_string())
        } else {
            p.to_string()
        }
    }

    /// The mark less the established cost (`avg_cost`, the average cost with charges), each as the
    /// positions tab shows it (to cents for A-shares), per share or unit; `None` without a
    /// position, an established cost or a price.
    pub fn spread(&self) -> Option<Amount> {
        let (mark, avg) = (self.live.price?, self.position.as_ref()?.avg_cost?);
        let shown = |p: Price| {
            if self.market == Market::CnA {
                round_cents(Amount::per_unit(&p))
            } else {
                Amount::per_unit(&p)
            }
        };
        Some(shown(mark) - shown(avg))
    }

    /// [`PositionRow::spread`] over the average cost as shown, in basis points rounded half away
    /// from zero; `None` without a spread or an average cost above zero.
    pub fn spread_bp(&self) -> Option<i64> {
        let avg = self.position.as_ref()?.avg_cost?;
        let shown = if self.market == Market::CnA {
            round_cents(Amount::per_unit(&avg))
        } else {
            Amount::per_unit(&avg)
        };
        ratio_bp(self.spread()?, shown)
    }

    /// An amount per share or unit (an average cost) as the positions tab shows a price: rounded
    /// half away from zero to two decimals for A-shares (`1701.67`), exact otherwise.
    pub fn amount_text(&self, a: Amount) -> String {
        if self.market == Market::CnA {
            cents_text(a.0, AMOUNT_PLACES).unwrap_or_else(|| a.to_string())
        } else {
            a.to_string()
        }
    }
}

/// Decimal places of an [`Amount`].
const AMOUNT_PLACES: u8 = 10;

/// Every row from the positions and targets answers and the latest prices at `now_us` (see the
/// module documentation); `last_disconnect_us` is when the connection last dropped (0: never). The
/// positions carry no fills of the day matched ([`rows_with`]).
pub fn rows(
    snapshots: &[PositionSnapshot],
    targets: &[TargetSnapshot],
    live: &LivePrices,
    now_us: u64,
    last_disconnect_us: u64,
) -> Vec<PositionRow> {
    rows_with(snapshots, &[], targets, live, now_us, last_disconnect_us)
}

/// [`rows`] with each position's fills of the day matched, `intraday[i]` for `snapshots[i]` (none
/// beyond its end); the positions carry no round ([`rows_with_rounds`]).
pub fn rows_with(
    snapshots: &[PositionSnapshot],
    intraday: &[Option<IntradayFigures>],
    targets: &[TargetSnapshot],
    live: &LivePrices,
    now_us: u64,
    last_disconnect_us: u64,
) -> Vec<PositionRow> {
    rows_with_rounds(snapshots, intraday, &[], targets, live, now_us, last_disconnect_us)
}

/// [`rows_with`] with each position's round, `rounds[i]` for `snapshots[i]` (none beyond its end);
/// the positions carry no drawdown ([`rows_with_parts`]).
pub fn rows_with_rounds(
    snapshots: &[PositionSnapshot],
    intraday: &[Option<IntradayFigures>],
    rounds: &[Option<RoundCosts>],
    targets: &[TargetSnapshot],
    live: &LivePrices,
    now_us: u64,
    last_disconnect_us: u64,
) -> Vec<PositionRow> {
    rows_with_parts(
        snapshots,
        PositionParts {
            intraday,
            rounds,
            drawdowns: &[],
        },
        targets,
        live,
        now_us,
        last_disconnect_us,
    )
}

/// What a positions answer brings beside each position, `[i]` for the `i`-th position (none
/// beyond the end of a list); a list the server did not send is empty.
#[derive(Debug, Clone, Copy, Default)]
pub struct PositionParts<'a> {
    /// The fills of the day matched against each other ([`super::day_pnl`])
    pub intraday: &'a [Option<IntradayFigures>],
    /// The rounds
    pub rounds: &'a [Option<RoundCosts>],
    /// The drawdowns ([`super::drawdown`])
    pub drawdowns: &'a [DrawdownTrack],
}

/// [`rows`] with each position's matched fills, round and drawdown from `parts`.
pub fn rows_with_parts(
    snapshots: &[PositionSnapshot],
    parts: PositionParts,
    targets: &[TargetSnapshot],
    live: &LivePrices,
    now_us: u64,
    last_disconnect_us: u64,
) -> Vec<PositionRow> {
    let mut by_symbol: HashMap<(Market, &str), &TargetSnapshot> = HashMap::new();
    for t in targets {
        by_symbol.entry((t.market, t.symbol.as_str())).or_insert(t);
    }
    let price = |market: Market, symbol: &str| {
        let p = live.get(market, symbol);
        (p, p.is_some_and(|p| p.interrupted(last_disconnect_us)))
    };
    let mut out: Vec<PositionRow> = Vec::with_capacity(snapshots.len());
    for (i, s) in snapshots.iter().enumerate() {
        let cash = s.trade_class == TradeClass::Cash;
        let (p, interrupted) = price(s.market, &s.symbol);
        out.push(PositionRow {
            market: s.market,
            symbol: s.symbol.clone(),
            trade_class: s.trade_class,
            ccy: s.ccy,
            position: Some(s.clone()),
            target: by_symbol
                .get(&(s.market, s.symbol.as_str()))
                .copied()
                .filter(|_| cash)
                .cloned(),
            intraday: parts.intraday.get(i).copied().flatten(),
            round: parts.rounds.get(i).copied().flatten(),
            drawdown: parts.drawdowns.get(i).copied(),
            live: live_figures(s, p, now_us, interrupted),
        });
    }
    for t in targets.iter().filter(|t| t.has_target()) {
        let held = out
            .iter()
            .any(|r| r.trade_class == TradeClass::Cash && r.market == t.market && r.symbol == t.symbol);
        if held {
            continue;
        }
        let (p, interrupted) = price(t.market, &t.symbol);
        out.push(PositionRow {
            market: t.market,
            symbol: t.symbol.clone(),
            trade_class: TradeClass::Cash,
            ccy: t.ccy,
            position: None,
            target: Some(t.clone()),
            intraday: None,
            round: None,
            drawdown: None,
            live: target_only_figures(p, now_us, interrupted),
        });
    }
    out.sort_by(row_order);
    out
}

/// The order of the rows of both tabs: positions by absolute market value, largest first, then by
/// symbol, market and trade class; rows without a position last, by symbol.
pub fn row_order(a: &PositionRow, b: &PositionRow) -> Ordering {
    a.is_target_only()
        .cmp(&b.is_target_only())
        .then_with(|| b.live.market_value.abs().cmp(&a.live.market_value.abs()))
        .then_with(|| a.symbol.cmp(&b.symbol))
        .then_with(|| a.market.cmp(&b.market))
        .then_with(|| a.trade_class.cmp(&b.trade_class))
}

/// `rows` ([`rows`]) with a row without a position for every symbol of the risk plan `plan` that has
/// no cash row among them, in the order of [`row_order`]. Such a row carries the symbol's row of the
/// targets answer, if any, and is priced at its latest bar of any day.
pub fn with_risk_rows(
    mut rows: Vec<PositionRow>,
    plan: Option<&RiskPlan>,
    targets: &[TargetSnapshot],
    live: &LivePrices,
    now_us: u64,
    last_disconnect_us: u64,
) -> Vec<PositionRow> {
    let Some(plan) = plan else {
        return rows;
    };
    let mut added = false;
    for s in &plan.symbols {
        let listed = rows
            .iter()
            .any(|r| r.trade_class == TradeClass::Cash && r.market == s.market && r.symbol == s.symbol);
        if listed {
            continue;
        }
        let p = live.get(s.market, &s.symbol);
        rows.push(PositionRow {
            market: s.market,
            symbol: s.symbol.clone(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::for_symbol(s.market, &s.symbol).unwrap_or(Ccy::CNY),
            position: None,
            target: targets
                .iter()
                .find(|t| t.market == s.market && t.symbol == s.symbol)
                .cloned(),
            intraday: None,
            round: None,
            drawdown: None,
            live: target_only_figures(p, now_us, p.is_some_and(|p| p.interrupted(last_disconnect_us))),
        });
        added = true;
    }
    if added {
        rows.sort_by(row_order);
    }
    rows
}

/// The rows of the positions tab: those with a quantity, and the flat positions that still show
/// today's trades ([`shows_today`]) or a round that ended today ([`ended_today`]).
pub fn held_rows(rows: &[PositionRow]) -> Vec<&PositionRow> {
    rows.iter()
        .filter(|r| r.qty() != 0 || shows_today(r) || ended_today(r))
        .collect()
}

/// Whether a round of the position of `row` ended on its trading day, so that its liquidation
/// cost shows until the position service rolls the day; `false` without a position or without
/// rounds.
pub fn ended_today(row: &PositionRow) -> bool {
    row.ended_round().is_some()
}

/// Whether the position of `row` has today unrealized, today realized or fees and taxes other than
/// zero, or, when the first two are not known, traded today
/// ([`super::day_pnl::DayInputs::untraded`]); `false` without a position.
pub fn shows_today(row: &PositionRow) -> bool {
    DayPnl::of(row).is_some_and(|d| {
        !d.charges.is_zero()
            || (match d.split {
                Ok(s) => !s.unrealized().is_zero() || !s.realized().is_zero(),
                Err(_) => !d.inputs.untraded(),
            })
    })
}

/// The rows of the plan tab: those with a quantity, an active target, or a cash row the risk plan
/// `plan` names.
pub fn plan_rows<'a>(rows: &'a [PositionRow], plan: Option<&RiskPlan>) -> Vec<&'a PositionRow> {
    let in_plan = |r: &PositionRow| {
        r.trade_class == TradeClass::Cash && plan.is_some_and(|p| p.symbol(r.market, &r.symbol).is_some())
    };
    rows.iter()
        .filter(|r| r.qty() != 0 || r.has_target() || in_plan(r))
        .collect()
}

/// The positions tab's count: the rows it lists ([`held_rows`]) among `rows` (every row,
/// [`rows`]).
pub fn held_count(rows: &[PositionRow]) -> usize {
    held_rows(rows).len()
}

/// The plan tab's count: the symbols with an active target or with a setting of the manager in the
/// risk plan `plan`, each symbol once.
pub fn plan_count(targets: &[TargetSnapshot], plan: Option<&RiskPlan>) -> usize {
    let mut planned: BTreeSet<(Market, &str)> = targets
        .iter()
        .filter(|t| t.has_target())
        .map(|t| (t.market, t.symbol.as_str()))
        .collect();
    if let Some(p) = plan {
        planned.extend(
            p.symbols
                .iter()
                .filter(|s| has_setting(p, s.market, &s.symbol))
                .map(|s| (s.market, s.symbol.as_str())),
        );
    }
    planned.len()
}

/// `|value| ÷ total` in whole percent, rounded half away from zero and signed like `value`; `None`
/// when `total` is not positive or the result does not fit.
pub fn weight_pct(value: Amount, total: Amount) -> Option<i64> {
    if !total.is_positive() {
        return None;
    }
    let n = value.0.checked_abs()?.checked_mul(100)?;
    let (q, r) = (n / total.0, n % total.0);
    let pct = i64::try_from(if r.checked_mul(2)? >= total.0 { q + 1 } else { q }).ok()?;
    Some(if value.0 < 0 { -pct } else { pct })
}

/// The weight of each of `rows` ([`weight_pct`]): its market value against the sum of the absolute
/// market values of the rows of its currency, in the order of `rows`.
pub fn weights(rows: &[&PositionRow]) -> Vec<Option<i64>> {
    let mut sums: HashMap<Ccy, Amount> = HashMap::new();
    for r in rows {
        *sums.entry(r.ccy).or_default() += r.live.market_value.abs();
    }
    rows.iter()
        .map(|r| {
            if r.qty() == 0 {
                Some(0)
            } else {
                weight_pct(r.live.market_value, sums.get(&r.ccy).copied().unwrap_or_default())
            }
        })
        .collect()
}

/// The CNY row of a cash answer.
pub fn cny_cash(cash: &[CashSnapshot]) -> Option<&CashSnapshot> {
    cash.iter().find(|c| c.ccy == Ccy::CNY)
}

/// The account's CNY figures of the summary of the positions tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// Cash; `None` without a cash answer
    pub cash: Option<Amount>,
    /// The funds put in: the net of the allocations and recalls (`transfers`); `None` without a
    /// cash answer
    pub deposits: Option<Amount>,
    /// Live market value of the CNY positions
    pub market_value: Amount,
    /// Cash plus market value; `None` without a cash answer
    pub equity: Option<Amount>,
    /// The PnL figures of the CNY positions ([`super::day_pnl`])
    pub day: DayTotals,
    /// The account's max drawdown and recovery factor in A-shares and CNY, over the deposits
    /// ([`super::drawdown`])
    pub drawdown: DrawdownView,
}

/// The CNY totals of `rows` (every row, flat positions included) with the CNY row of the cash
/// answer, when there is one; the account's drawdown is not known ([`totals_with`]).
pub fn totals(cash: Option<&CashSnapshot>, rows: &[PositionRow]) -> Totals {
    totals_with(cash, AccountWindow::Unknown, rows)
}

/// [`totals`] with the account's drawdown `window`, read at the P&L to date of the A-share CNY
/// positions among `rows` ([`account_to_date`]) and taken over the deposits.
pub fn totals_with(cash: Option<&CashSnapshot>, window: AccountWindow, rows: &[PositionRow]) -> Totals {
    let cny = || rows.iter().filter(|r| r.ccy == Ccy::CNY && r.position.is_some());
    let market_value: Amount = cny().map(|r| r.live.market_value).sum();
    let cny_cash = cash.filter(|c| c.ccy == Ccy::CNY);
    let cash = cny_cash.map(|c| c.cash);
    let deposits = cny_cash.map(|c| c.transfers);
    Totals {
        cash,
        deposits,
        market_value,
        equity: cash.map(|c| c + market_value),
        day: day_totals(cny()),
        drawdown: DrawdownView::of_account(window, account_to_date(rows), deposits),
    }
}

/// The account's equity: CNY cash plus the live market value of the CNY positions; `None` without
/// the CNY row of a cash answer.
pub fn equity(cash: Option<&CashSnapshot>, rows: &[PositionRow]) -> Option<Amount> {
    totals(cash, rows).equity
}

/// The A-share cash row of `symbol` among `rows` (every row, [`rows`]), or, for a symbol
/// neither held nor with an active target, a row without a position that carries the symbol's
/// row of the targets answer and is priced at its latest bar of any day.
pub fn symbol_row(
    rows: &[PositionRow],
    targets: &[TargetSnapshot],
    live: &LivePrices,
    symbol: &str,
    now_us: u64,
    last_disconnect_us: u64,
) -> PositionRow {
    let listed = rows
        .iter()
        .find(|r| r.market == Market::CnA && r.trade_class == TradeClass::Cash && r.symbol == symbol);
    if let Some(r) = listed {
        return r.clone();
    }
    let p = live.get(Market::CnA, symbol);
    PositionRow {
        market: Market::CnA,
        symbol: symbol.to_string(),
        trade_class: TradeClass::Cash,
        ccy: Ccy::CNY,
        position: None,
        target: targets
            .iter()
            .find(|t| t.market == Market::CnA && t.symbol == symbol)
            .cloned(),
        intraday: None,
        round: None,
        drawdown: None,
        live: target_only_figures(p, now_us, p.is_some_and(|p| p.interrupted(last_disconnect_us))),
    }
}

// ========== Refresh schedule ==========

/// First refresh after a fill (microseconds).
pub const TRADE_FIRST_US: u64 = 1_500_000;
/// Second refresh after a fill (microseconds).
pub const TRADE_SECOND_US: u64 = 5_000_000;
/// Period of the regular refresh (microseconds).
pub const REFRESH_PERIOD_US: u64 = 60_000_000;
/// How long a query may stay unanswered (microseconds).
pub const QUERY_TIMEOUT_US: u64 = 15_000_000;
/// Refresh after Shanghai midnight, once the position service rolled the day (microseconds).
pub const NEW_DAY_DELAY_US: u64 = 6 * 60 * 1_000_000;
/// From when on, after Shanghai midnight, a risk plan of another day is asked for again: 08:01,
/// after the day's baseline was taken at 08:00 (microseconds).
pub const PLAN_SYNC_FROM_US: u64 = (8 * 60 + 1) * 60 * 1_000_000;
/// How often a risk plan of another day is asked for again from then on (microseconds).
pub const PLAN_SYNC_RETRY_US: u64 = 30_000_000;

/// Number of the tabs' queries.
const KINDS: usize = 6;

/// Number of the tabs' queries whose failures [`PositionsState`] names: positions, targets, cash
/// and the account's PnL.
const NAMED: usize = 4;

/// A query of the positions and plan tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RefreshKind {
    /// Positions with their matched fills of the day, their rounds and their drawdowns (query
    /// kind 5 with argument 3)
    Positions,
    /// Targets (query kind 8)
    Targets,
    /// Cash (query kind 9)
    Cash,
    /// The account's PnL with its drawdown windows (query kind 6 with argument 1)
    Pnl,
    /// The risk plan (query kind 10)
    Plan,
    /// The tasks (query kind 11)
    Tasks,
}

impl RefreshKind {
    /// The six, in the order they are sent.
    pub const ALL: [RefreshKind; KINDS] = [
        RefreshKind::Positions,
        RefreshKind::Targets,
        RefreshKind::Cash,
        RefreshKind::Pnl,
        RefreshKind::Plan,
        RefreshKind::Tasks,
    ];

    /// The query.
    pub fn query_kind(self) -> QueryKind {
        match self {
            RefreshKind::Positions => QueryKind::PositionsDrawdown,
            RefreshKind::Targets => QueryKind::Targets,
            RefreshKind::Cash => QueryKind::AccountCash,
            RefreshKind::Pnl => QueryKind::AccountPnlDrawdown,
            RefreshKind::Plan => QueryKind::RiskPlan,
            RefreshKind::Tasks => QueryKind::Tasks,
        }
    }

    /// The tabs' query of `kind`.
    #[cfg(test)]
    pub fn of(kind: QueryKind) -> Option<RefreshKind> {
        match kind {
            QueryKind::Positions
            | QueryKind::PositionsIntraday
            | QueryKind::PositionsCosts
            | QueryKind::PositionsDrawdown => Some(RefreshKind::Positions),
            QueryKind::Targets => Some(RefreshKind::Targets),
            QueryKind::AccountCash => Some(RefreshKind::Cash),
            QueryKind::AccountPnl | QueryKind::AccountPnlDrawdown => Some(RefreshKind::Pnl),
            QueryKind::RiskPlan => Some(RefreshKind::Plan),
            QueryKind::Tasks => Some(RefreshKind::Tasks),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// What [`RefreshSchedule::due`] asks the window to send now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Due {
    /// Queries to send, each with [`RefreshSchedule::on_sent`] afterwards
    pub send: Vec<RefreshKind>,
    /// `Query Orders` is due too, unless one is in flight ([`orders_requery_due`])
    pub orders: bool,
    /// The Shanghai date changed since the last look
    pub new_day: bool,
}

impl Due {
    /// Whether positions, targets, cash or the risk plan are to be sent.
    #[cfg(test)]
    pub fn positions_targets_cash(&self) -> bool {
        !self.send.is_empty()
    }
}

/// When the positions and plan tabs ask for positions, targets, cash, the account's PnL, the risk
/// plan and the tasks (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshSchedule {
    /// Logged in since the last reset
    active: bool,
    /// Kinds due, waiting for their query in flight to end
    pending: [bool; KINDS],
    /// First refresh after fills
    trade_at: Option<u64>,
    /// Second refresh after fills
    second_at: Option<u64>,
    /// Next regular refresh
    periodic_at: Option<u64>,
    /// Refresh of a new day
    day_at: Option<u64>,
    /// Next query of a risk plan that is not of today's risk day
    plan_at: Option<u64>,
    /// Shanghai day of the last look
    day: Option<u32>,
    /// Request ID and send time of the query in flight of each kind
    in_flight: [Option<(u32, u64)>; KINDS],
}

impl RefreshSchedule {
    /// Back to logged out: nothing is due until the next login.
    pub fn reset(&mut self) {
        *self = RefreshSchedule::default();
    }

    /// Logged in at `now_us` (also after a reconnect): the six are due at once and the regular
    /// refresh starts; queries sent over an earlier connection are no longer waited for.
    pub fn on_logged_in(&mut self, now_us: u64) {
        self.active = true;
        self.pending = [true; KINDS];
        self.in_flight = [None; KINDS];
        self.periodic_at = Some(now_us + REFRESH_PERIOD_US);
        self.plan_at = None;
        self.day = shanghai_day(now_us);
        // Logged in on a new day before the position service rolled it.
        self.day_at = shanghai_midnight_us(now_us)
            .map(|m| m + NEW_DAY_DELAY_US)
            .filter(|&at| at > now_us);
    }

    /// The connection dropped: no answer comes for the queries in flight.
    pub fn on_disconnected(&mut self) {
        self.in_flight = [None; KINDS];
    }

    /// The risk plan changed (notification kind 6) or risk control refused an order (5015–5019):
    /// the risk plan is due at once, or once the query in flight is answered.
    pub fn on_risk_signal(&mut self) {
        if self.active {
            self.pending[RefreshKind::Plan.index()] = true;
        }
    }

    /// The account's tasks changed (notification kind 7): the tasks are due at once, or once the
    /// query in flight is answered.
    pub fn on_task_signal(&mut self) {
        if self.active {
            self.pending[RefreshKind::Tasks.index()] = true;
        }
    }

    /// The risk plan answered at `now_us` is of today's risk day with its baseline in place
    /// (`current`), or not: one that is not is asked for again at 08:01 Shanghai time, or 30 s
    /// later once it is past 08:01, until it is.
    pub fn on_plan(&mut self, current: bool, now_us: u64) {
        if !self.active {
            return;
        }
        self.plan_at = if current {
            None
        } else {
            let from = shanghai_midnight_us(now_us)
                .map(|m| m + PLAN_SYNC_FROM_US)
                .filter(|&at| at > now_us);
            Some(from.unwrap_or(now_us + PLAN_SYNC_RETRY_US))
        };
    }

    /// A fill or a fill correction (not a duplicate) arrived at `now_us`.
    pub fn on_trade(&mut self, now_us: u64) {
        if !self.active {
            return;
        }
        self.trade_at = Some(self.trade_at.unwrap_or(0).max(now_us + TRADE_FIRST_US));
        self.second_at = Some(now_us + TRADE_SECOND_US);
    }

    /// The query of `kind` went out as `request_id` at `now_us`.
    pub fn on_sent(&mut self, kind: RefreshKind, request_id: u32, now_us: u64) {
        self.in_flight[kind.index()] = Some((request_id, now_us));
    }

    /// The query of `kind` in flight with `request_id`, if any.
    pub fn kind_of(&self, request_id: u32) -> Option<RefreshKind> {
        RefreshKind::ALL
            .into_iter()
            .find(|k| self.in_flight[k.index()].is_some_and(|(id, _)| id == request_id))
    }

    /// The query of `kind` was answered.
    pub fn on_answer(&mut self, kind: RefreshKind) {
        self.in_flight[kind.index()] = None;
    }

    /// Whether a query of `kind` is in flight.
    pub fn in_flight(&self, kind: RefreshKind) -> bool {
        self.in_flight[kind.index()].is_some()
    }

    /// Whether any query is in flight.
    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.in_flight.iter().any(Option::is_some)
    }

    /// Drops the queries in flight for [`QUERY_TIMEOUT_US`] or longer at `now_us` and returns
    /// their kinds.
    pub fn timed_out(&mut self, now_us: u64) -> Vec<RefreshKind> {
        let mut out = Vec::new();
        for k in RefreshKind::ALL {
            if self.in_flight[k.index()].is_some_and(|(_, sent)| now_us.saturating_sub(sent) >= QUERY_TIMEOUT_US) {
                self.in_flight[k.index()] = None;
                out.push(k);
            }
        }
        out
    }

    /// What is due at `now_us`. Every occasion that has come makes the six due, a fill all but the
    /// tasks (a fill changes no task), the time of a risk plan of another day the risk plan; a kind
    /// in flight stays due until its answer is in. The regular refresh also makes `Query Orders`
    /// due.
    pub fn due(&mut self, now_us: u64) -> Due {
        if !self.active {
            return Due::default();
        }
        let mut due = Due::default();
        let today = shanghai_day(now_us);
        if today.is_some() && self.day.is_some() && today != self.day {
            due.new_day = true;
            self.day_at = shanghai_midnight_us(now_us).map(|m| m + NEW_DAY_DELAY_US);
        }
        if today.is_some() {
            self.day = today;
        }
        let (mut fired, mut traded) = (false, false);
        for at in [&mut self.trade_at, &mut self.second_at] {
            if at.is_some_and(|t| t <= now_us) {
                *at = None;
                traded = true;
            }
        }
        if self.day_at.is_some_and(|t| t <= now_us) {
            self.day_at = None;
            fired = true;
        }
        if self.periodic_at.is_some_and(|t| t <= now_us) {
            self.periodic_at = Some(now_us + REFRESH_PERIOD_US);
            due.orders = true;
            fired = true;
        }
        if fired {
            self.pending = [true; KINDS];
        } else if traded {
            for k in RefreshKind::ALL.into_iter().filter(|k| *k != RefreshKind::Tasks) {
                self.pending[k.index()] = true;
            }
        }
        if self.plan_at.is_some_and(|t| t <= now_us) {
            self.plan_at = None;
            self.pending[RefreshKind::Plan.index()] = true;
        }
        for k in RefreshKind::ALL {
            if self.pending[k.index()] && !self.in_flight(k) {
                self.pending[k.index()] = false;
                due.send.push(k);
            }
        }
        due
    }

    /// Microseconds from `now_us` until something is due or a query in flight times out; `None`
    /// while logged out.
    pub fn next_wake(&self, now_us: u64) -> Option<u64> {
        if !self.active {
            return None;
        }
        if RefreshKind::ALL
            .into_iter()
            .any(|k| self.pending[k.index()] && !self.in_flight(k))
        {
            return Some(0);
        }
        let timeouts = self
            .in_flight
            .iter()
            .flatten()
            .map(|&(_, sent)| sent + QUERY_TIMEOUT_US);
        [
            self.trade_at,
            self.second_at,
            self.periodic_at,
            self.day_at,
            self.plan_at,
        ]
        .into_iter()
        .flatten()
        .chain(timeouts)
        .map(|t| t.saturating_sub(now_us))
        .min()
    }
}

/// Whether a `Query Orders` re-query is due at `now_us`, with the one in flight sent at
/// `in_flight_since`: none in flight, or it has been [`QUERY_TIMEOUT_US`] or longer.
pub fn orders_requery_due(in_flight_since: Option<u64>, now_us: u64) -> bool {
    in_flight_since.is_none_or(|sent| now_us.saturating_sub(sent) >= QUERY_TIMEOUT_US)
}

// ========== Answers ==========

/// Why the last query of a kind brought no data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryFailure {
    /// Answered with this status
    Status(u16),
    /// Not answered within [`QUERY_TIMEOUT_US`]
    TimedOut,
}

/// What the positions and plan tabs show from the server (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionsState {
    /// Positions (query kind 5 with argument 3)
    pub snapshots: Vec<PositionSnapshot>,
    /// The fills of the day of each position matched against each other, in the order of
    /// `snapshots`; empty when the server answered plain positions
    pub intraday: Vec<Option<IntradayFigures>>,
    /// The round of each position, in the order of `snapshots`; empty when the server answered
    /// without rounds
    pub rounds: Vec<Option<RoundCosts>>,
    /// The drawdown of each position, in the order of `snapshots`; empty when the server answered
    /// without drawdowns
    pub drawdowns: Vec<DrawdownTrack>,
    /// The account's PnL per market and currency (query kind 6 with argument 1)
    pub pnl: Vec<PnlSnapshot>,
    /// The account's drawdown window of each row of `pnl`, in its order (`None` before the
    /// account's first close there); empty when the server answered without windows
    pub pnl_drawdowns: Vec<Option<DrawdownWindow>>,
    /// Target rows (query kind 8)
    pub targets: Vec<TargetSnapshot>,
    /// Cash per currency (query kind 9)
    pub cash: Vec<CashSnapshot>,
    /// The risk plan (query kind 10) and why its last query brought none
    pub risk: RiskState,
    /// Why the last query of positions, targets, cash and the account's PnL brought no data
    failures: [Option<QueryFailure>; NAMED],
    /// A targets answer with its rows is in
    targets_loaded: bool,
    /// A positions answer with its rows is in
    positions_loaded: bool,
    /// The targets query was answered `4004`
    targets_off: bool,
    /// A target change was refused as a message the server does not know
    targets_unsupported: bool,
}

impl PositionsState {
    /// The symbols the account holds or has a target for.
    pub fn symbols(&self) -> std::collections::BTreeSet<String> {
        let held = self.snapshots.iter().map(|p| p.symbol.clone());
        let planned = self.targets.iter().filter(|t| t.has_target());
        held.chain(planned.map(|t| t.symbol.clone())).collect()
    }

    /// Every row ([`rows_with_parts`]) at `now_us` with the latest prices `live`;
    /// `last_disconnect_us` is when the connection last dropped (0: never).
    pub fn rows(&self, live: &LivePrices, now_us: u64, last_disconnect_us: u64) -> Vec<PositionRow> {
        let parts = PositionParts {
            intraday: &self.intraday,
            rounds: &self.rounds,
            drawdowns: &self.drawdowns,
        };
        rows_with_parts(&self.snapshots, parts, &self.targets, live, now_us, last_disconnect_us)
    }

    /// The summary of `rows` (every row, [`PositionsState::rows`]): their CNY totals with the CNY
    /// row of the cash answer and the account's drawdown ([`totals_with`]).
    pub fn totals(&self, rows: &[PositionRow]) -> Totals {
        totals_with(cny_cash(&self.cash), self.account_window(), rows)
    }

    /// The account's CNY deposits (`初始资金`, the cash answer's `transfers`), the capital of the
    /// max drawdown of the CNY rows; `None` without a CNY row in the cash answer.
    pub fn deposits(&self) -> Option<Amount> {
        cny_cash(&self.cash).map(|c| c.transfers)
    }

    /// The account's A-share CNY drawdown window from the account PnL answer: not known without
    /// an answer that carries windows (none yet, a server that predates them, or no row at all),
    /// `None` without that row or before the account's first close.
    pub fn account_window(&self) -> AccountWindow {
        if self.pnl_drawdowns.is_empty() {
            return AccountWindow::Unknown;
        }
        let row = self
            .pnl
            .iter()
            .position(|p| p.market == Market::CnA && p.ccy == Ccy::CNY);
        AccountWindow::Known(row.and_then(|i| self.pnl_drawdowns.get(i).copied().flatten()))
    }

    /// Takes the answer `r` to the query of `kind`; `true` when it changed that kind's data. The
    /// tasks are not kept here, so their answer changes nothing.
    pub fn on_answer(&mut self, kind: RefreshKind, r: QueryResult) -> bool {
        match kind {
            RefreshKind::Plan => return self.risk.on_answer(r),
            RefreshKind::Tasks => return false,
            _ => {}
        }
        if kind == RefreshKind::Targets && r.status == RejectCode::UnsupportedMessage.as_u16() {
            self.failures[kind.index()] = None;
            self.targets_off = true;
            self.targets_loaded = false;
            let had = !self.targets.is_empty();
            self.targets.clear();
            return had;
        }
        if !r.is_ok() {
            self.failures[kind.index()] = Some(QueryFailure::Status(r.status));
            return false;
        }
        self.failures[kind.index()] = None;
        match kind {
            RefreshKind::Positions => {
                self.positions_loaded = true;
                self.snapshots = r.positions;
                self.intraday = r.intraday;
                self.rounds = r.rounds;
                self.drawdowns = r.drawdowns;
            }
            RefreshKind::Targets => {
                self.targets_off = false;
                self.targets_loaded = true;
                self.targets = r.targets;
            }
            RefreshKind::Cash => self.cash = r.cash,
            RefreshKind::Pnl => {
                self.pnl = r.pnl;
                self.pnl_drawdowns = r.pnl_drawdowns;
            }
            RefreshKind::Plan | RefreshKind::Tasks => {}
        }
        true
    }

    /// The query of `kind` was not answered in time.
    pub fn on_timeout(&mut self, kind: RefreshKind) {
        match kind {
            RefreshKind::Plan => self.risk.on_timeout(),
            RefreshKind::Tasks => {}
            _ => self.failures[kind.index()] = Some(QueryFailure::TimedOut),
        }
    }

    /// A target change was refused as a message the server does not know.
    pub fn on_targets_unsupported(&mut self) {
        self.targets_unsupported = true;
    }

    /// The failure the tab names: of the positions, else of the targets, else of the cash, else of
    /// the account's PnL.
    pub fn failure(&self) -> Option<QueryFailure> {
        self.failures.iter().flatten().next().copied()
    }

    /// Whether the server serves targets: the targets query was not answered `4004` and no
    /// target change was refused as unknown.
    pub fn targets_served(&self) -> bool {
        !self.targets_off && !self.targets_unsupported
    }

    /// Whether the positions are known: a positions answer with its rows is in, so a symbol
    /// without a row is not held.
    pub fn positions_known(&self) -> bool {
        self.positions_loaded
    }

    /// Whether the targets rows are known: a targets answer with its rows is in, so a symbol
    /// without a row traded nothing today. The shares sold today, which the T+1 sellable quantity
    /// needs, come from them.
    pub fn targets_known(&self) -> bool {
        self.targets_loaded
    }

    /// Shares of `symbol` sold today by the targets rows; `None` while they are not known.
    pub fn sold_today(&self, market: Market, symbol: &str) -> Option<i64> {
        self.targets_known()
            .then(|| self.target_of(market, symbol).map_or(0, |t| t.day_sell_qty))
    }

    /// The targets row of `symbol`, if any.
    pub fn target_of(&self, market: Market, symbol: &str) -> Option<&TargetSnapshot> {
        self.targets.iter().find(|t| t.market == market && t.symbol == symbol)
    }

    /// Number of active targets of symbols other than `symbol`.
    pub fn active_targets_except(&self, market: Market, symbol: &str) -> usize {
        self.targets
            .iter()
            .filter(|t| t.has_target() && !(t.market == market && t.symbol == symbol))
            .count()
    }

    /// Takes the row a target change was answered with (the target after the change, or the
    /// current one when the change met another): it replaces the symbol's row unless that row has
    /// a higher version. `true` when the rows changed.
    pub fn on_target_row(&mut self, row: TargetSnapshot) -> bool {
        match self
            .targets
            .iter_mut()
            .find(|t| t.market == row.market && t.symbol == row.symbol)
        {
            Some(t) if t.rev > row.rev => false,
            Some(t) => {
                let changed = *t != row;
                *t = row;
                changed
            }
            None => {
                self.targets.push(row);
                true
            }
        }
    }

    /// The CNY row of the cash answer while the last cash query brought data; `None` once that
    /// query failed or timed out, since the row kept from before may no longer hold.
    pub fn current_cash(&self) -> Option<&CashSnapshot> {
        if self.failures[RefreshKind::Cash.index()].is_some() {
            return None;
        }
        cny_cash(&self.cash)
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::{MarkKind, PnlAmounts, Side, TargetSource};

    use super::*;

    /// 2026-11-09 00:00 Shanghai (a Monday).
    const MON: u64 = 1_794_153_600_000_000;
    const S: u64 = 1_000_000;
    const H: u64 = 3_600 * S;
    /// 10:35 Shanghai on that day.
    const NOW: u64 = MON + 10 * H + 35 * 60 * S;
    const DAY: u32 = 20_261_109;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// The server's figures at mark `m` and previous close `m_prev`: the position service's
    /// formulas, written again.
    #[allow(clippy::too_many_arguments)]
    fn server_figures(
        q_open: i64,
        buys: &[(i64, &str)],
        sells: &[(i64, &str)],
        m: Price,
        m_prev: Price,
        cost: Amount,
        fee: Amount,
        tax: Amount,
    ) -> PnlAmounts {
        let qty = q_open + buys.iter().map(|b| b.0).sum::<i64>() - sells.iter().map(|s| s.0).sum::<i64>();
        let notional =
            |fills: &[(i64, &str)]| -> Amount { fills.iter().map(|(q, p)| Amount::of(&px(p), *q).unwrap()).sum() };
        let cash = notional(sells) - notional(buys);
        let (m, m_prev) = (Amount::per_unit(&m), Amount::per_unit(&m_prev));
        let market_value = m.saturating_mul_qty(qty);
        let m_open = m.saturating_mul_qty(q_open);
        let carry = m_open - m_prev.saturating_mul_qty(q_open);
        let trading = market_value - m_open + cash;
        let day_pnl = carry + trading;
        PnlAmounts {
            carry,
            trading,
            day_pnl,
            fee,
            tax,
            day_net: day_pnl - fee - tax,
            realized: amt("12.5"),
            unrealized: market_value - cost,
            market_value,
            cum_realized: amt("100"),
            cum_fee: fee,
            cum_tax: tax,
        }
    }

    struct Track<'a> {
        q_open: i64,
        buys: &'a [(i64, &'a str)],
        sells: &'a [(i64, &'a str)],
        mark: Option<Price>,
        prev_close: Option<Price>,
    }

    impl Track<'_> {
        fn qty(&self) -> i64 {
            self.q_open + self.buys.iter().map(|b| b.0).sum::<i64>() - self.sells.iter().map(|s| s.0).sum::<i64>()
        }

        fn figures_at(&self, m: Price) -> PnlAmounts {
            let m_prev = self.prev_close.unwrap_or(Price::ZERO);
            server_figures(
                self.q_open,
                self.buys,
                self.sells,
                m,
                m_prev,
                amt("4700000"),
                amt("51.15"),
                amt("342.4"),
            )
        }

        /// The snapshot the server answers: figures at `mark ?? prev_close ?? 0`.
        fn snapshot(&self, symbol: &str) -> PositionSnapshot {
            let m = self.mark.or(self.prev_close).unwrap_or(Price::ZERO);
            PositionSnapshot {
                market: Market::CnA,
                symbol: symbol.into(),
                trade_class: TradeClass::Cash,
                ccy: Ccy::CNY,
                trading_day: DAY,
                q_open: self.q_open,
                qty: self.qty(),
                lots: 1,
                cost: amt("4700000"),
                avg_cost: None,
                avg_px: None,
                mark: self.mark,
                mark_kind: if self.mark.is_some() {
                    MarkKind::Quote
                } else {
                    MarkKind::None
                },
                mark_ts_us: if self.mark.is_some() { (NOW - 60 * S) as i64 } else { 0 },
                mark_stale: false,
                prev_close: self.prev_close,
                fifo_rev: 0,
                figures: self.figures_at(m),
            }
        }
    }

    /// 2,000 carried in at a previous close of 1,700.00, 1,000 bought for
    /// 1,705,000.00 and 200 sold for 342,400.00 today, server mark 1,708.00.
    fn carried_and_traded() -> Track<'static> {
        Track {
            q_open: 2_000,
            buys: &[(1_000, "1705")],
            sells: &[(200, "1712")],
            mark: Some(px("1708.00")),
            prev_close: Some(px("1700.00")),
        }
    }

    fn bar(symbol: &str, close: &str, day: u32) -> MarketData {
        MarketData {
            market: Market::CnA,
            symbol: symbol.into(),
            trading_day: day,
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

    fn live_at(close: &str, day: u32) -> LivePrice {
        LivePrice::of(&bar("600519", close, day), NOW)
    }

    #[test]
    fn carried_and_traded_at_the_latest_price() {
        let snap = carried_and_traded().snapshot("600519");
        assert_eq!(
            (snap.qty, snap.figures.carry, snap.figures.trading, snap.figures.day_pnl),
            (2_800, amt("16000"), amt("3800"), amt("19800"))
        );
        let f = live_figures(&snap, Some(&live_at("1710.00", DAY)), NOW, false);
        assert_eq!(
            (f.price, f.source, f.stale, f.forming, f.time_us),
            (Some(px("1710.00")), PriceSource::Live, false, true, NOW as i64)
        );
        assert_eq!(
            (f.carry, f.trading, f.day_pnl, f.market_value),
            (amt("20000"), amt("5400"), amt("25400"), amt("4788000"))
        );
        assert_eq!(f.day_net, snap.figures.day_net + amt("5600"));
        assert_eq!(f.unrealized, amt("88000"), "4,788,000.00 − 4,700,000.00");
        // The realized PnL stays the server's, so the unrealized PnL to yesterday does not move.
        assert_eq!(f.realized, amt("12.5"));
        assert_eq!(
            f.unrealized + f.realized - f.day_net,
            snap.figures.unrealized + snap.figures.realized - snap.figures.day_net
        );
        assert_eq!(server_mark(&snap), amt("1708"));
    }

    #[test]
    fn the_day_pnl_moves_by_the_price_difference_times_the_quantity() {
        let cases = [
            (
                Track {
                    q_open: 2_000,
                    buys: &[(1_000, "1705")],
                    sells: &[(200, "1712")],
                    mark: Some(px("1708.00")),
                    prev_close: Some(px("1700.00")),
                },
                "1710.00",
                "19800",
                "25400",
            ),
            (
                Track {
                    q_open: 0,
                    buys: &[(500, "1700")],
                    sells: &[],
                    mark: None,
                    prev_close: None,
                },
                "1710.00",
                "-850000",
                "5000",
            ),
            (
                Track {
                    q_open: -100,
                    buys: &[],
                    sells: &[],
                    mark: Some(px("10.00")),
                    prev_close: Some(px("10.20")),
                },
                "9.50",
                "20",
                "70",
            ),
        ];
        for (track, c, at_m, at_c) in cases {
            let snap = track.snapshot("600519");
            assert_eq!(snap.figures.day_pnl, amt(at_m));
            assert_eq!(
                live_figures(&snap, Some(&live_at(c, DAY)), NOW, false).day_pnl,
                amt(at_c)
            );
        }
    }

    #[test]
    fn the_correction_equals_the_server_formula_at_the_latest_price() {
        let q_opens = [-300_i64, -100, 0, 100, 2_000];
        let buys: [&[(i64, &str)]; 3] = [&[], &[(100, "1705.00")], &[(1_000, "1705.00"), (300, "1699.99")]];
        let sells: [&[(i64, &str)]; 3] = [&[], &[(200, "1712.00")], &[(150, "10.005"), (1, "1713.37")]];
        let marks = [None, Some(px("0")), Some(px("1708.00")), Some(px("10.005"))];
        let prevs = [None, Some(px("1700.00")), Some(px("9.87"))];
        let lasts = ["1710.00", "9.50", "3.912", "0.01", "1708.00"];
        let mut checked = 0;
        for q_open in q_opens {
            for b in buys {
                for s in sells {
                    for mark in marks {
                        for prev_close in prevs {
                            let track = Track {
                                q_open,
                                buys: b,
                                sells: s,
                                mark,
                                prev_close,
                            };
                            let snap = track.snapshot("600519");
                            for c in lasts {
                                let got = live_figures(&snap, Some(&live_at(c, DAY)), NOW, false);
                                let want = track.figures_at(px(c));
                                let pairs = [
                                    (got.market_value, want.market_value),
                                    (got.unrealized, want.unrealized),
                                    (got.carry, want.carry),
                                    (got.trading, want.trading),
                                    (got.day_pnl, want.day_pnl),
                                    (got.day_net, want.day_net),
                                    (got.realized, want.realized),
                                    (
                                        got.unrealized + got.realized - got.day_net,
                                        want.unrealized + want.realized - want.day_net,
                                    ),
                                ];
                                for (g, w) in pairs {
                                    assert_eq!(g, w, "q_open {q_open} buys {b:?} sells {s:?} mark {mark:?} prev {prev_close:?} at {c}");
                                }
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 5 * 3 * 3 * 4 * 3 * 5);
    }

    #[test]
    fn the_price_comes_from_the_bar_of_the_day_else_the_server() {
        let snap = carried_and_traded().snapshot("600519");
        // A bar of another trading day: the server's price and figures.
        let f = live_figures(&snap, Some(&live_at("1710.00", DAY - 1)), NOW, false);
        assert_eq!(
            (f.price, f.source, f.day_pnl, f.market_value),
            (
                Some(px("1708.00")),
                PriceSource::Server,
                amt("19800"),
                snap.figures.market_value
            )
        );
        assert_eq!(f.time_us, (NOW - 60 * S) as i64);
        // No bar at all.
        let f = live_figures(&snap, None, NOW, false);
        assert_eq!((f.source, f.stale), (PriceSource::Server, false));
        let mut stale = snap.clone();
        stale.mark_stale = true;
        assert!(live_figures(&stale, None, NOW, false).stale);
        // Only a previous close: that is the server's price.
        let only_prev = Track {
            mark: None,
            ..carried_and_traded()
        }
        .snapshot("600519");
        let f = live_figures(&only_prev, None, NOW, false);
        assert_eq!(
            (f.price, f.source, f.time_us),
            (Some(px("1700.00")), PriceSource::Server, 0)
        );
        // No price anywhere: the server's figures as they are.
        let none = Track {
            mark: None,
            prev_close: None,
            ..carried_and_traded()
        }
        .snapshot("600519");
        let f = live_figures(&none, None, NOW, false);
        assert_eq!(
            (f.price, f.source, f.day_pnl, f.market_value),
            (None, PriceSource::None, none.figures.day_pnl, Amount::ZERO)
        );
    }

    #[test]
    fn a_latest_bar_goes_stale_by_time_or_by_a_disconnect() {
        let snap = carried_and_traded().snapshot("600519");
        let p = live_at("1710.00", DAY);
        assert!(!live_figures(&snap, Some(&p), NOW + 600 * S, false).stale);
        assert!(live_figures(&snap, Some(&p), NOW + 600 * S + 1, false).stale);
        assert!(live_figures(&snap, Some(&p), NOW, true).stale);
        assert!(!p.interrupted(0));
        assert!(!p.interrupted(NOW));
        assert!(p.interrupted(NOW + 1));

        let mut live = LivePrices::default();
        assert!(live.on_data(&bar("600519", "1710.00", DAY), NOW));
        let mut fx = bar("EURUSD", "1.08", DAY);
        fx.market = Market::Fx;
        assert!(!live.on_data(&fx, NOW));
        assert_eq!(live.get(Market::CnA, "600519").map(|p| p.close), Some(px("1710.00")));
        assert_eq!(live.get(Market::Fx, "600519"), None);
        assert_eq!(live.stale_in(NOW, 0), Some(600 * S + 1));
        assert_eq!(live.stale_in(NOW + 600 * S + 1, 0), None);
        assert_eq!(
            live.stale_in(NOW, NOW + 1),
            None,
            "a dropped connection already greys it"
        );
        // The rows read it through the time of the last disconnect.
        let r = rows(std::slice::from_ref(&snap), &[], &live, NOW, NOW + 1);
        assert!(r[0].live.stale);
        let r = rows(std::slice::from_ref(&snap), &[], &live, NOW, 0);
        assert!(!r[0].live.stale);
        live.clear();
        assert_eq!(live.get(Market::CnA, "600519"), None);
    }

    fn target(symbol: &str, side: Option<Side>, amount: &str) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            trading_day: DAY,
            side,
            amount: amt(amount),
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

    fn held(symbol: &str, qty: i64, mark: &str) -> PositionSnapshot {
        Track {
            q_open: qty,
            buys: &[],
            sells: &[],
            mark: Some(px(mark)),
            prev_close: Some(px(mark)),
        }
        .snapshot(symbol)
    }

    fn flat(symbol: &str) -> PositionSnapshot {
        let mut s = held(symbol, 0, "10.00");
        s.figures = PnlAmounts::default();
        s
    }

    /// Positions held, flat (one closed today, one with fees only, one with a sell target), an FX
    /// and a margin position, and targets on held, flat and never held symbols, one of them
    /// cleared; 600519 at 1,710.00 today, 688981 at 50.00 the day before.
    fn mixed_account() -> (Vec<PositionSnapshot>, Vec<TargetSnapshot>, LivePrices) {
        let mut closed_today = flat("600036");
        closed_today.q_open = 500;
        closed_today.figures.realized = amt("1200");
        let mut fees_only = flat("601318");
        fees_only.figures.fee = amt("5");
        let mut fx = held("EURUSD", 100_000, "1.08");
        fx.market = Market::Fx;
        fx.ccy = Ccy::USD;
        let mut margin = held("600519", 100, "1708.00");
        margin.trade_class = TradeClass::MarginBuy;
        let snapshots = vec![
            held("000001", 10_000, "10.00"),
            held("600519", 2_800, "1708.00"),
            flat("600000"),
            closed_today,
            fees_only,
            fx,
            margin,
            flat("000002"),
        ];
        let targets = vec![
            target("600519", Some(Side::Buy), "3000000"),
            target("000001", None, "0"),
            target("688981", Some(Side::Buy), "500000"),
            target("000002", Some(Side::Sell), "100000"),
            target("300750", Some(Side::Buy), "200000"),
        ];
        let mut live = LivePrices::default();
        live.on_data(&bar("600519", "1710.00", DAY), NOW);
        live.on_data(&bar("688981", "50.00", DAY - 1), NOW);
        (snapshots, targets, live)
    }

    fn symbols<'a>(rows: impl IntoIterator<Item = &'a PositionRow>) -> Vec<(&'a str, TradeClass)> {
        rows.into_iter().map(|r| (r.symbol.as_str(), r.trade_class)).collect()
    }

    #[test]
    fn rows_cover_every_track_and_sort_by_value() {
        let (snapshots, targets, live) = mixed_account();
        let r = rows(&snapshots, &targets, &live, NOW, 0);
        assert_eq!(
            symbols(&r),
            [
                ("600519", TradeClass::Cash),
                ("600519", TradeClass::MarginBuy),
                ("EURUSD", TradeClass::Cash),
                ("000001", TradeClass::Cash),
                ("000002", TradeClass::Cash),
                ("600000", TradeClass::Cash),
                ("600036", TradeClass::Cash),
                ("601318", TradeClass::Cash),
                ("300750", TradeClass::Cash),
                ("688981", TradeClass::Cash),
            ]
        );
        // The target sits on the cash row only; the targets row without a target still comes along.
        assert!(r[0].has_target() && r[0].target.is_some());
        assert!(!r[1].has_target() && r[1].target.is_none());
        assert!(r[3].target.is_some() && !r[3].has_target());
        // Live market value of 600519 at 1,710.00.
        assert_eq!(r[0].live.market_value, amt("4788000"));
        // Rows without a position: zero figures, the latest bar of any day as their price.
        assert!(r[8].is_target_only() && r[9].is_target_only());
        assert_eq!((r[8].live.price, r[8].live.source), (None, PriceSource::None));
        assert_eq!(
            (r[9].live.price, r[9].live.source, r[9].live.market_value),
            (Some(px("50.00")), PriceSource::Live, Amount::ZERO)
        );
        assert_eq!((r[9].qty(), r[9].q_open()), (0, 0));
        // Buttons only on A-share cash rows.
        let enabled: Vec<bool> = r.iter().map(PositionRow::actions_enabled).collect();
        assert_eq!(enabled, [true, false, false, true, true, true, true, true, true, true]);
        // Six rows on the positions tab (four held, two flat that traded today); four symbols with
        // an active target: 600519, 000002, 300750, 688981.
        assert_eq!((held_count(&r), plan_count(&targets, None)), (6, 4));
    }

    #[test]
    fn the_positions_tab_lists_quantities_and_the_plan_tab_quantities_and_targets() {
        let (snapshots, targets, live) = mixed_account();
        let r = rows(&snapshots, &targets, &live, NOW, 0);
        // Positions: the quantities, then the flat positions that traded today (600036 closed
        // today, 601318 with fees only; their fills of the day not known); a flat one with a target
        // and a target without a position are not listed.
        let listed = held_rows(&r);
        assert_eq!(
            symbols(listed.iter().copied()),
            [
                ("600519", TradeClass::Cash),
                ("600519", TradeClass::MarginBuy),
                ("EURUSD", TradeClass::Cash),
                ("000001", TradeClass::Cash),
                ("600036", TradeClass::Cash),
                ("601318", TradeClass::Cash),
            ]
        );
        assert_eq!(listed.len(), held_count(&r));
        // Plan: every position held, with a target or not (000001's was cleared), then every active
        // target of a flat or never held symbol, in the same order; flat symbols without a target
        // are not listed.
        let plan = plan_rows(&r, None);
        assert_eq!(
            symbols(plan.iter().copied()),
            [
                ("600519", TradeClass::Cash),
                ("600519", TradeClass::MarginBuy),
                ("EURUSD", TradeClass::Cash),
                ("000001", TradeClass::Cash),
                ("000002", TradeClass::Cash),
                ("300750", TradeClass::Cash),
                ("688981", TradeClass::Cash),
            ]
        );
        assert_eq!(
            plan.iter().map(|r| r.qty()).collect::<Vec<_>>(),
            [2_800, 100, 100_000, 10_000, 0, 0, 0]
        );
        assert_eq!(
            plan.iter().map(|r| r.has_target()).collect::<Vec<_>>(),
            [true, false, false, false, true, true, true]
        );
        // Held without any target: listed on both tabs.
        let only_held = rows(&[held("000001", 100, "10.00")], &[], &live, NOW, 0);
        assert_eq!(
            (
                held_rows(&only_held).len(),
                plan_rows(&only_held, None).len(),
                plan_count(&[], None)
            ),
            (1, 1, 0)
        );
        // Nothing held and no target: both tabs are empty.
        let none = rows(&[flat("600000")], &[target("600000", None, "0")], &live, NOW, 0);
        assert_eq!(
            (none.len(), held_rows(&none).len(), plan_rows(&none, None).len()),
            (1, 0, 0)
        );
        assert_eq!(plan_count(&[target("600000", None, "0")], None), 0);
    }

    #[test]
    fn weights_are_whole_percentages_of_the_listed_value_per_currency() {
        let (snapshots, targets, live) = mixed_account();
        let r = rows(&snapshots, &targets, &live, NOW, 0);
        // CNY: 4,788,000.00 + 171,000.00 + 100,000.00 = 5,059,000.00; USD alone: 100%.
        assert_eq!(
            weights(&held_rows(&r)),
            [Some(95), Some(3), Some(100), Some(2), Some(0), Some(0)],
            "0% for a flat row"
        );
        // A long and a short position: the short one is negative.
        let mut short = held("600000", -100, "10.00");
        short.trade_class = TradeClass::ShortSell;
        let r = rows(
            &[held("000001", 300, "10.00"), short],
            &[],
            &LivePrices::default(),
            NOW,
            0,
        );
        assert_eq!(weights(&held_rows(&r)), [Some(75), Some(-25)]);
        // Rows worth nothing (no price): no weight.
        let unpriced = PositionSnapshot {
            mark: None,
            prev_close: None,
            figures: PnlAmounts::default(),
            ..held("000001", 100, "10.00")
        };
        let r = rows(&[unpriced], &[], &LivePrices::default(), NOW, 0);
        assert_eq!(weights(&held_rows(&r)), [None]);
        assert!(weights(&[]).is_empty());
    }

    #[test]
    fn weights_round_half_away_from_zero() {
        let pct = |v: &str, t: &str| weight_pct(amt(v), amt(t));
        assert_eq!(
            (pct("42", "100"), pct("-3", "100"), pct("0", "100")),
            (Some(42), Some(-3), Some(0))
        );
        assert_eq!(
            (pct("1", "3"), pct("2", "3"), pct("-2", "3")),
            (Some(33), Some(67), Some(-67))
        );
        assert_eq!(
            (pct("0.5", "100"), pct("-0.5", "100")),
            (Some(1), Some(-1)),
            "half a percent rounds away from zero"
        );
        assert_eq!((pct("0.49", "100"), pct("-0.49", "100")), (Some(0), Some(0)));
        assert_eq!((pct("42.5", "100"), pct("100", "100")), (Some(43), Some(100)));
        assert_eq!((pct("1", "0"), pct("1", "-1")), (None, None), "no total, no weight");
        assert_eq!(weight_pct(Amount::MAX, amt("1")), None, "does not fit");
    }

    #[test]
    fn equity_is_cny_cash_plus_cny_market_value() {
        // Cash 1,200,000.00 and 600519 worth 4,788,000.00 at 1,710.00.
        let mut live = LivePrices::default();
        live.on_data(&bar("600519", "1710.00", DAY), NOW);
        let mut fx = held("EURUSD", 100_000, "1.08");
        fx.market = Market::Fx;
        fx.ccy = Ccy::USD;
        let snapshots = [carried_and_traded().snapshot("600519"), fx];
        let r = rows(&snapshots, &[], &live, NOW, 0);
        let cny = CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1200000"),
            flows: Amount::ZERO,
            cash: amt("1200000"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: amt("1200000"),
        };
        let usd = CashSnapshot {
            ccy: Ccy::USD,
            ..cny.clone()
        };
        let answer = [usd.clone(), cny.clone()];
        assert_eq!(cny_cash(&answer), Some(&cny));
        assert_eq!(equity(cny_cash(&answer), &r), Some(amt("5988000")));
        assert_eq!(equity(None, &r), None);
        assert_eq!(equity(Some(&usd), &r), None);
        let t = totals(Some(&cny), &r);
        assert_eq!(
            (t.cash, t.market_value, t.equity),
            (Some(amt("1200000")), amt("4788000"), Some(amt("5988000")))
        );
        // The funds put in are the transfers, not the cash they became.
        let traded = CashSnapshot {
            transfers: amt("3000000"),
            cash: amt("3001014.96"),
            ..cny.clone()
        };
        assert_eq!(
            (
                totals(Some(&traded), &r).deposits,
                totals(Some(&usd), &r).deposits,
                totals(None, &r).deposits
            ),
            (Some(amt("3000000")), None, None)
        );
        // To date: everything realized since the position was opened, and the unrealized PnL.
        assert_eq!(
            (t.day.to_date, r[0].live.unrealized),
            (r[0].live.unrealized + snapshots[0].figures.cum_realized, amt("88000"))
        );
        // A position closed today keeps its PnL in the totals, not its value: 500 sold for
        // 5,200.00 at the previous close of 10.00 with a fee of 5.00, 1,200.00 realized.
        let mut closed = held("600036", 0, "10.00");
        closed.q_open = 500;
        closed.figures = PnlAmounts {
            trading: amt("200"),
            day_pnl: amt("200"),
            fee: amt("5"),
            day_net: amt("195"),
            realized: amt("1200"),
            cum_realized: amt("1200"),
            ..PnlAmounts::default()
        };
        let with_closed = rows(&[snapshots[0].clone(), closed], &[], &live, NOW, 0);
        let t = totals(Some(&cny), &with_closed);
        let alone = totals(Some(&cny), &r).day;
        assert_eq!(
            (t.market_value, t.day.to_date),
            (amt("4788000"), alone.to_date + amt("1200"))
        );
        // Its trading PnL 200.00 − 5.00, its unrealized PnL to yesterday 0 + 1,200.00 − 195.00.
        assert_eq!(
            (t.day.trading, t.day.to_yesterday),
            (alone.trading + amt("195"), alone.to_yesterday + amt("1005"))
        );
        assert_eq!(held_rows(&with_closed).len(), 2, "the position closed today is listed");
        assert_eq!(totals(None, &with_closed).cash, None);
        // A target worth 3,078,000.00 is 51.40% of it.
        assert_eq!(
            crate::model::targets::ratio_bp(amt("3078000"), amt("5988000")),
            Some(5_140)
        );
    }

    #[test]
    fn shanghai_days_and_midnights() {
        assert_eq!(shanghai_day(MON), Some(DAY));
        assert_eq!(shanghai_day(MON - 1), Some(20_261_108));
        assert_eq!(shanghai_midnight_us(NOW), Some(MON));
        assert_eq!(shanghai_midnight_us(MON), Some(MON));
        assert_eq!(yyyymmdd(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()), Some(20_260_105));
    }

    fn logged_in(at: u64) -> RefreshSchedule {
        let mut r = RefreshSchedule::default();
        r.on_logged_in(at);
        r
    }

    /// Sends what is due at `now` with request IDs from `next_id`.
    fn send(r: &mut RefreshSchedule, now: u64, next_id: &mut u32) -> Due {
        let due = r.due(now);
        for &k in &due.send {
            *next_id += 1;
            r.on_sent(k, *next_id, now);
        }
        due
    }

    fn answer_all(r: &mut RefreshSchedule) {
        for k in RefreshKind::ALL {
            r.on_answer(k);
        }
    }

    #[test]
    fn nothing_is_due_before_login() {
        let mut r = RefreshSchedule::default();
        r.on_trade(NOW);
        assert_eq!(r.due(NOW + TRADE_SECOND_US), Due::default());
        assert_eq!(r.next_wake(NOW), None);
        let mut r = logged_in(NOW);
        r.reset();
        assert_eq!(r, RefreshSchedule::default());
    }

    #[test]
    fn login_sends_the_three_at_once_and_every_60_s_with_the_orders() {
        let mut id = 0;
        let mut r = logged_in(NOW);
        assert_eq!(r.next_wake(NOW), Some(0));
        let due = send(&mut r, NOW, &mut id);
        assert_eq!(due.send, RefreshKind::ALL);
        assert!(due.positions_targets_cash() && !due.orders && !due.new_day);
        assert!(r.loading());
        assert_eq!(
            [
                r.kind_of(1),
                r.kind_of(2),
                r.kind_of(3),
                r.kind_of(4),
                r.kind_of(5),
                r.kind_of(6),
                r.kind_of(7)
            ],
            [
                Some(RefreshKind::Positions),
                Some(RefreshKind::Targets),
                Some(RefreshKind::Cash),
                Some(RefreshKind::Pnl),
                Some(RefreshKind::Plan),
                Some(RefreshKind::Tasks),
                None,
            ]
        );
        answer_all(&mut r);
        assert!(!r.loading());
        assert_eq!(r.next_wake(NOW), Some(60 * S));
        assert!(!r.due(NOW + 59 * S).positions_targets_cash());
        let due = send(&mut r, NOW + 60 * S, &mut id);
        assert_eq!((due.send.len(), due.orders), (6, true));
        assert_eq!(
            r.next_wake(NOW + 60 * S),
            Some(QUERY_TIMEOUT_US),
            "the timeout of the queries in flight"
        );
        answer_all(&mut r);
        assert_eq!(r.next_wake(NOW + 61 * S), Some(59 * S));
        // The orders come with the regular refresh only.
        assert!(!r.due(NOW + 61 * S).orders);
        assert!(r.due(NOW + 120 * S).orders);
    }

    #[test]
    fn fills_refresh_after_one_and_a_half_and_five_seconds() {
        let mut id = 0;
        let mut r = logged_in(NOW);
        send(&mut r, NOW, &mut id);
        answer_all(&mut r);
        let t = NOW + 10 * S;
        r.on_trade(t);
        assert_eq!(r.next_wake(t), Some(TRADE_FIRST_US));
        assert!(!r.due(t + TRADE_FIRST_US - 1).positions_targets_cash());
        let due = send(&mut r, t + TRADE_FIRST_US, &mut id);
        assert_eq!((due.send.len(), due.orders), (5, false));
        assert!(!due.send.contains(&RefreshKind::Tasks), "a fill changes no task");
        assert!(
            due.send.contains(&RefreshKind::Positions) && due.send.contains(&RefreshKind::Pnl),
            "the drawdowns follow the fill"
        );
        answer_all(&mut r);
        assert_eq!(r.next_wake(t + 2 * S), Some(3 * S));
        assert!(send(&mut r, t + TRADE_SECOND_US, &mut id).positions_targets_cash());
        answer_all(&mut r);
        assert!(!r.due(t + 6 * S).positions_targets_cash());

        // Fills in a row merge: the first refresh moves back, the second follows the last fill.
        let t = NOW + 20 * S;
        r.on_trade(t);
        r.on_trade(t + S);
        assert!(!r.due(t + 2 * S).positions_targets_cash());
        assert!(send(&mut r, t + 2_500_000, &mut id).positions_targets_cash());
        answer_all(&mut r);
        assert!(!r.due(t + 5 * S).positions_targets_cash());
        assert!(send(&mut r, t + 6 * S, &mut id).positions_targets_cash());
        answer_all(&mut r);
        assert!(!r.due(t + 30 * S).positions_targets_cash());
    }

    #[test]
    fn a_query_in_flight_is_not_sent_again_until_answered_or_timed_out() {
        let mut id = 0;
        let mut r = logged_in(NOW);
        send(&mut r, NOW, &mut id);
        // The targets answer arrives; positions and cash are still in flight when a fill makes the
        // three due.
        r.on_answer(RefreshKind::Targets);
        r.on_trade(NOW);
        let t = NOW + TRADE_FIRST_US;
        let due = send(&mut r, t, &mut id);
        assert_eq!(due.send, [RefreshKind::Targets]);
        // Positions and cash stay due and go out once answered; meanwhile the window wakes for the
        // second refresh after the fill.
        assert_eq!(r.next_wake(t), Some(TRADE_SECOND_US - TRADE_FIRST_US));
        r.on_answer(RefreshKind::Positions);
        assert_eq!(r.next_wake(NOW + 2 * S), Some(0));
        assert_eq!(send(&mut r, NOW + 2 * S, &mut id).send, [RefreshKind::Positions]);
        // Cash, the account's PnL, the risk plan and the tasks never answer: dropped after 15 s,
        // sent again at the next occasion, which for the tasks is not the fill.
        assert!(r.timed_out(NOW + 15 * S - 1).is_empty());
        assert_eq!(
            r.timed_out(NOW + 15 * S),
            [
                RefreshKind::Cash,
                RefreshKind::Pnl,
                RefreshKind::Plan,
                RefreshKind::Tasks
            ]
        );
        assert!(!r.in_flight(RefreshKind::Cash) && !r.in_flight(RefreshKind::Pnl) && !r.in_flight(RefreshKind::Plan));
        assert_eq!(r.kind_of(3), None, "a late answer is not the tab's any more");
        assert_eq!(
            send(&mut r, NOW + 15 * S, &mut id).send,
            [RefreshKind::Cash, RefreshKind::Pnl, RefreshKind::Plan]
        );
        // A reconnect forgets the queries of the old connection and asks again.
        r.on_disconnected();
        assert!(!r.loading());
        r.on_logged_in(NOW + 20 * S);
        assert_eq!(send(&mut r, NOW + 20 * S, &mut id).send, RefreshKind::ALL);
    }

    #[test]
    fn a_new_shanghai_day_refreshes_at_00_06() {
        let mut id = 0;
        let evening = MON + 23 * H + 59 * 60 * S;
        let mut r = logged_in(evening);
        send(&mut r, evening, &mut id);
        answer_all(&mut r);
        // The regular refresh after midnight notices the new day.
        let tick = MON + 24 * H + 30 * S;
        let due = send(&mut r, tick, &mut id);
        assert!(due.new_day && due.orders);
        answer_all(&mut r);
        let six = MON + 24 * H + NEW_DAY_DELAY_US;
        // The regular refreshes in between keep coming; the one at 00:06 comes on its own.
        let mut t = tick;
        while t + 60 * S < six {
            t += 60 * S;
            send(&mut r, t, &mut id);
            answer_all(&mut r);
        }
        assert_eq!(r.next_wake(t), Some(six - t));
        let due = send(&mut r, six, &mut id);
        assert!(due.positions_targets_cash() && !due.orders && !due.new_day);
        assert_eq!(due.send, RefreshKind::ALL, "the drawdowns after the rollover too");
        answer_all(&mut r);
        // Once a day only.
        assert!(!r.due(six + S).positions_targets_cash());

        // Logged in between midnight and 00:06: the 00:06 refresh still comes.
        let early = MON + 24 * H + 2 * 60 * S;
        let mut r = logged_in(early);
        assert_eq!(r.day_at, Some(six));
        send(&mut r, early, &mut id);
        answer_all(&mut r);
        assert!(send(&mut r, six, &mut id).positions_targets_cash());
        assert_eq!(r.day_at, None);
        // Logged in later in the day: no 00:06 refresh is pending.
        assert_eq!(logged_in(NOW).day_at, None);
    }

    #[test]
    fn the_risk_plan_is_asked_for_on_its_signals_and_until_its_day_has_come() {
        let mut id = 0;
        // Nothing before the login.
        let mut r = RefreshSchedule::default();
        r.on_risk_signal();
        r.on_plan(false, NOW);
        assert_eq!((r.next_wake(NOW), r.due(NOW)), (None, Due::default()));
        // A change of the plan or a refusal: the plan alone, at once, without the orders.
        let mut r = logged_in(NOW);
        send(&mut r, NOW, &mut id);
        answer_all(&mut r);
        r.on_risk_signal();
        assert_eq!(r.next_wake(NOW + S), Some(0));
        let due = send(&mut r, NOW + S, &mut id);
        assert_eq!((due.send, due.orders), (vec![RefreshKind::Plan], false));
        assert_eq!(r.kind_of(id), Some(RefreshKind::Plan));
        // Another signal while it is in flight: sent once it is answered.
        r.on_risk_signal();
        assert!(send(&mut r, NOW + 2 * S, &mut id).send.is_empty());
        r.on_answer(RefreshKind::Plan);
        assert_eq!(send(&mut r, NOW + 2 * S, &mut id).send, [RefreshKind::Plan]);
        r.on_answer(RefreshKind::Plan);

        // A plan of the day before answered at 07:00: asked for again at 08:01, then every 30 s
        // while it is not today's; today's ends it.
        let (seven, eight_one) = (MON + 7 * H + 45 * S, MON + 8 * H + 60 * S);
        let mut r = logged_in(seven);
        send(&mut r, seven, &mut id);
        answer_all(&mut r);
        r.on_plan(false, seven);
        assert_eq!(r.next_wake(seven), Some(60 * S), "the regular refresh comes first");
        let mut t = seven;
        while t + REFRESH_PERIOD_US < eight_one {
            t += REFRESH_PERIOD_US;
            send(&mut r, t, &mut id);
            answer_all(&mut r);
        }
        assert_eq!(r.next_wake(t), Some(eight_one - t));
        assert!(send(&mut r, eight_one - 1, &mut id).send.is_empty());
        assert_eq!(send(&mut r, eight_one, &mut id).send, [RefreshKind::Plan]);
        r.on_answer(RefreshKind::Plan);
        r.on_plan(false, eight_one + S);
        assert_eq!(r.next_wake(eight_one + S), Some(PLAN_SYNC_RETRY_US));
        assert_eq!(
            send(&mut r, eight_one + S + PLAN_SYNC_RETRY_US, &mut id).send,
            [RefreshKind::Plan]
        );
        r.on_answer(RefreshKind::Plan);
        r.on_plan(true, eight_one + 32 * S);
        assert_eq!(
            r.next_wake(eight_one + 32 * S),
            Some(t + REFRESH_PERIOD_US - eight_one - 32 * S),
            "back to the regular refresh"
        );
        // A stale plan after 08:01 is asked for 30 s later; a new login forgets it.
        let mut r = logged_in(NOW);
        send(&mut r, NOW, &mut id);
        answer_all(&mut r);
        r.on_plan(false, NOW);
        assert_eq!(r.next_wake(NOW), Some(PLAN_SYNC_RETRY_US));
        r.on_logged_in(NOW);
        send(&mut r, NOW, &mut id);
        answer_all(&mut r);
        assert_eq!(r.next_wake(NOW), Some(REFRESH_PERIOD_US));
    }

    #[test]
    fn the_tasks_are_asked_for_on_their_signal_and_with_the_regular_refresh() {
        let mut id = 0;
        // Nothing before the login.
        let mut r = RefreshSchedule::default();
        r.on_task_signal();
        assert_eq!((r.next_wake(NOW), r.due(NOW)), (None, Due::default()));
        // The tasks changed: the tasks alone, at once; another signal while in flight waits for
        // the answer.
        let mut r = logged_in(NOW);
        send(&mut r, NOW, &mut id);
        answer_all(&mut r);
        r.on_task_signal();
        assert_eq!(r.next_wake(NOW + S), Some(0));
        let due = send(&mut r, NOW + S, &mut id);
        assert_eq!((due.send, due.orders), (vec![RefreshKind::Tasks], false));
        assert_eq!(r.kind_of(id), Some(RefreshKind::Tasks));
        r.on_task_signal();
        assert!(send(&mut r, NOW + 2 * S, &mut id).send.is_empty());
        r.on_answer(RefreshKind::Tasks);
        assert_eq!(send(&mut r, NOW + 2 * S, &mut id).send, [RefreshKind::Tasks]);
        r.on_answer(RefreshKind::Tasks);
        // The regular refresh takes them along.
        assert!(send(&mut r, NOW + REFRESH_PERIOD_US, &mut id)
            .send
            .contains(&RefreshKind::Tasks));
    }

    #[test]
    fn the_plan_tab_adds_the_risk_plans_symbols_and_counts_settings() {
        use crate::model::risk::tests::{plan as risk_plan, symbol};
        use kunlun_client::RiskMode;

        let (snapshots, targets, live) = mixed_account();
        // 600519, 000002, EURUSD of the plan, and 601988 the plan names with nothing else.
        let mut p = risk_plan(DAY, true);
        p.symbols
            .push(symbol(Market::CnA, RiskMode::Enforce, "601988", 0, (0, 0), 0));
        let all = with_risk_rows(
            rows(&snapshots, &targets, &live, NOW, 0),
            Some(&p),
            &targets,
            &live,
            NOW,
            0,
        );
        assert_eq!(all.len(), 11, "one more row: 601988");
        let added = all.iter().find(|r| r.symbol == "601988").unwrap();
        assert_eq!(
            (
                added.position.is_none(),
                added.target.is_none(),
                added.ccy,
                added.actions_enabled()
            ),
            (true, true, Ccy::CNY, true)
        );
        // Plan: the held rows, the targeted ones, and the flat cash row of 000002 (also targeted)
        // and 601988 the plan names; rows without a position by symbol.
        let plan = plan_rows(&all, Some(&p));
        assert_eq!(
            symbols(plan.iter().copied()),
            [
                ("600519", TradeClass::Cash),
                ("600519", TradeClass::MarginBuy),
                ("EURUSD", TradeClass::Cash),
                ("000001", TradeClass::Cash),
                ("000002", TradeClass::Cash),
                ("300750", TradeClass::Cash),
                ("601988", TradeClass::Cash),
                ("688981", TradeClass::Cash),
            ]
        );
        // A flat position the plan names is listed; without the plan it is not.
        let flat_named = rows(&[flat("600000")], &[], &live, NOW, 0);
        let mut named = risk_plan(DAY, true);
        named
            .symbols
            .push(symbol(Market::CnA, RiskMode::Enforce, "600000", 0, (0, 0), 0));
        assert_eq!(
            (
                plan_rows(&flat_named, Some(&named)).len(),
                plan_rows(&flat_named, None).len()
            ),
            (1, 0)
        );
        // The count: four active targets and 000002 set by the manager, a target already.
        assert_eq!(plan_count(&targets, Some(&p)), 4);
        assert_eq!(plan_count(&[], Some(&p)), 1, "000002 alone");
        // An FX symbol of the plan without a position gets its quote currency.
        let mut fx_plan = risk_plan(DAY, true);
        fx_plan.symbols.retain(|s| s.market == Market::Fx);
        fx_plan.symbols[0].symbol = "USDJPY".into();
        let fx = with_risk_rows(Vec::new(), Some(&fx_plan), &[], &live, NOW, 0);
        assert_eq!(
            (fx.len(), fx[0].ccy, fx[0].market, fx[0].live.price),
            (1, Ccy::JPY, Market::Fx, None)
        );
        // Without a plan nothing is added.
        assert_eq!(
            with_risk_rows(rows(&snapshots, &targets, &live, NOW, 0), None, &targets, &live, NOW, 0).len(),
            10
        );
    }

    #[test]
    fn the_orders_requery_skips_while_one_is_in_flight() {
        assert!(orders_requery_due(None, NOW));
        assert!(!orders_requery_due(Some(NOW), NOW));
        assert!(!orders_requery_due(Some(NOW), NOW + QUERY_TIMEOUT_US - 1));
        assert!(orders_requery_due(Some(NOW), NOW + QUERY_TIMEOUT_US));
    }

    #[test]
    fn query_kinds_map_both_ways() {
        for k in RefreshKind::ALL {
            assert_eq!(RefreshKind::of(k.query_kind()), Some(k));
        }
        assert_eq!(RefreshKind::of(QueryKind::Orders), None);
        // The positions are asked for with their matched fills, rounds and drawdowns (kind 5,
        // argument 3), the account's PnL with its windows (kind 6, argument 1); the fake gateway
        // of the window's tests decodes them from the wire.
        assert_eq!(RefreshKind::Positions.query_kind(), QueryKind::PositionsDrawdown);
        assert_eq!(QueryKind::PositionsDrawdown.code(), 5);
        assert_eq!(RefreshKind::Pnl.query_kind(), QueryKind::AccountPnlDrawdown);
        assert_eq!(QueryKind::AccountPnlDrawdown.code(), 6);
        for older in [
            QueryKind::Positions,
            QueryKind::PositionsIntraday,
            QueryKind::PositionsCosts,
        ] {
            assert_eq!(RefreshKind::of(older), Some(RefreshKind::Positions));
        }
        assert_eq!(RefreshKind::of(QueryKind::AccountPnl), Some(RefreshKind::Pnl));
    }

    /// A round started on `since` (0: held before tracking started) whose closes took `lc_qty`
    /// shares for `lc_amt` at the liquidation cost `lc`, and a round of `ended_qty` shares that
    /// ended today at `ended`.
    fn round(
        since: u32,
        lc: Option<&str>,
        lc_qty: i64,
        lc_amt: &str,
        ended: Option<&str>,
        ended_qty: i64,
    ) -> RoundCosts {
        RoundCosts {
            since_day: since,
            lc: lc.map(px),
            lc_qty,
            lc_amt: amt(lc_amt),
            lc_fee: Amount::ZERO,
            lc_tax: Amount::ZERO,
            ended_lc: ended.map(px),
            ended_qty,
        }
    }

    #[test]
    fn the_positions_answer_brings_each_positions_round() {
        let snaps = vec![
            held("600519", 2_800, "1708.00"),
            flat("600036"),
            held("000001", 100, "10.00"),
        ];
        // 600519: a round since 2026-10-30 that sold 200 at 1,712.00; 600036: sold out today at
        // 10.40; 000001: none beyond the end of the rounds.
        let running = round(20_261_030, Some("1712.000000"), 200, "342400", None, 0);
        let ended = round(0, None, 0, "0", Some("10.400000"), 500);
        let mut s = PositionsState::default();
        let mut a = answer(RefreshKind::Positions, 0, snaps.clone(), vec![], vec![]);
        a.intraday = vec![None, None, None];
        a.rounds = vec![Some(running), Some(ended)];
        assert!(s.on_answer(RefreshKind::Positions, a));
        let r = s.rows(&LivePrices::default(), NOW, 0);
        let of = |rows: &[PositionRow], symbol: &str| rows.iter().find(|r| r.symbol == symbol).cloned().unwrap();
        let held_row = of(&r, "600519");
        assert_eq!(
            (held_row.round, held_row.running_round(), held_row.ended_round()),
            (Some(running), Some(&running), None)
        );
        let flat_row = of(&r, "600036");
        assert_eq!(
            (flat_row.running_round(), flat_row.ended_round()),
            (None, Some((px("10.400000"), 500))),
            "a flat row has no running round"
        );
        assert_eq!(of(&r, "000001").round, None);

        // A server that predates the rounds answers with the matched fills alone (body 9) or the
        // positions alone (body 3): no row has a round, everything else reads as before.
        let matched = IntradayFigures {
            round_qty: 200,
            ..IntradayFigures::default()
        };
        let mut older = answer(RefreshKind::Positions, 0, snaps.clone(), vec![], vec![]);
        older.intraday = vec![Some(matched), None, None];
        assert!(s.on_answer(RefreshKind::Positions, older));
        let r = s.rows(&LivePrices::default(), NOW, 0);
        assert!(s.rounds.is_empty() && r.iter().all(|r| r.round.is_none()), "{r:?}");
        assert_eq!(of(&r, "600519").intraday, Some(matched));
        assert_eq!(held_rows(&r).len(), 2, "the flat row goes with its ended round");
        assert!(s.on_answer(
            RefreshKind::Positions,
            answer(RefreshKind::Positions, 0, snaps, vec![], vec![])
        ));
        let r = s.rows(&LivePrices::default(), NOW, 0);
        assert!(r.iter().all(|r| r.round.is_none() && r.intraday.is_none()));
        assert_eq!(s.snapshots.len(), 3);
    }

    #[test]
    fn a_flat_position_whose_round_ended_today_stays_listed_until_the_day_rolls() {
        let live = LivePrices::default();
        // 600036 sold out today at its mark: nothing of the day is left to show but its round.
        let snaps = [held("000001", 100, "10.00"), flat("600036")];
        let ended = round(0, None, 0, "0", Some("10.400000"), 500);
        let r = rows_with_rounds(&snaps, &[], &[None, Some(ended)], &[], &live, NOW, 0);
        assert!(!shows_today(&r[1]) && ended_today(&r[1]));
        assert_eq!(
            symbols(held_rows(&r)),
            [("000001", TradeClass::Cash), ("600036", TradeClass::Cash)]
        );
        assert_eq!((held_count(&r), weights(&held_rows(&r))), (2, vec![Some(100), Some(0)]));
        // The plan tab lists it only for a target or the risk plan, as any flat row.
        assert_eq!(plan_rows(&r, None).len(), 1);
        // The next day's answer has no ended round: the row goes.
        let next = rows_with_rounds(&snaps, &[], &[None, None], &[], &live, NOW, 0);
        assert_eq!(held_count(&next), 1);
        // A held row with a round that ended today (a position that crossed zero) is listed anyway.
        let crossed = round(DAY, None, 0, "0", Some("13.800000"), 2_500);
        let r = rows_with_rounds(
            &[held("000001", -500, "14.00")],
            &[],
            &[Some(crossed)],
            &[],
            &live,
            NOW,
            0,
        );
        assert!(ended_today(&r[0]) && r[0].running_round().is_some());
        // Without rounds a flat row is listed only for its figures of the day.
        assert_eq!(held_count(&rows(&snaps, &[], &live, NOW, 0)), 1);
        // A row without a position never has one.
        let target_only = PositionRow {
            position: None,
            ..r[0].clone()
        };
        assert!(!ended_today(&target_only) && target_only.running_round().is_none());
    }

    fn window(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
        DrawdownWindow {
            since_day,
            base: amt(base),
            peak: amt(peak),
            mdd: amt(mdd),
        }
    }

    /// An account PnL row of `market` and `ccy`.
    fn pnl_row(market: Market, ccy: Ccy) -> PnlSnapshot {
        PnlSnapshot {
            market,
            ccy,
            trading_day: DAY,
            positions: 1,
            figures: PnlAmounts::default(),
        }
    }

    /// The texts of a view's two cells, `—` for none.
    fn dd_texts(v: &DrawdownView) -> (String, String) {
        let text = |t: Option<String>| t.unwrap_or_else(|| "—".into());
        (text(v.mdd_cell().text), text(v.recovery_cell().text))
    }

    #[test]
    fn the_drawdowns_come_with_the_positions_and_the_accounts_pnl() {
        use crate::model::drawdown::{DrawdownLine, DrawdownStatus};
        use kunlun_client::DrawdownEnded;

        let cny = CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1000000"),
            flows: Amount::ZERO,
            cash: amt("900000"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: Amount::ZERO,
        };
        // 600519 measured since 2026-11-02 (high 90,000.00, max drawdown 2,000.00 to the last
        // close); 600036 sold out today after a round of 300.00 / 1,200.00; 600000 beyond the end
        // of the drawdowns.
        let snaps = vec![held("600519", 2_800, "1708.00"), flat("600036"), flat("600000")];
        let running = DrawdownTrack {
            window: Some(window(20_261_102, "0", "90000", "2000")),
            ended: None,
        };
        let sold = DrawdownTrack {
            window: None,
            ended: Some(DrawdownEnded {
                mdd: amt("300"),
                pnl: amt("1200"),
            }),
        };
        let mut s = PositionsState::default();
        assert_eq!(
            (s.account_window(), s.deposits(), s.totals(&[]).drawdown.status),
            (AccountWindow::Unknown, None, DrawdownStatus::Unknown)
        );
        let mut a = answer(RefreshKind::Positions, 0, snaps.clone(), vec![], vec![]);
        a.drawdowns = vec![running, sold];
        assert!(s.on_answer(RefreshKind::Positions, a));
        assert!(s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![cny.clone()])
        ));
        assert_eq!(s.deposits(), Some(amt("1000000")));
        let r = s.rows(&LivePrices::default(), NOW, 0);
        let of = |rows: &[PositionRow], symbol: &str| rows.iter().find(|r| r.symbol == symbol).cloned().unwrap();
        assert_eq!(
            (
                of(&r, "600519").drawdown,
                of(&r, "600036").drawdown,
                of(&r, "600000").drawdown
            ),
            (Some(running), Some(sold), None)
        );
        // 600519 at the server's 1,708.00: 82,500.00 to date, 7,500.00 below its high.
        let v = DrawdownView::of_row(&of(&r, "600519"), s.deposits());
        assert_eq!(DayPnl::of(&of(&r, "600519")).unwrap().to_date, amt("82500"));
        assert_eq!(dd_texts(&v), ("0.75%".into(), "11.00".into()));
        let v = DrawdownView::of_row(&of(&r, "600036"), s.deposits());
        assert_eq!(
            (dd_texts(&v), v.mdd_cell().hover),
            (
                ("0.00%".into(), "0.00".into()),
                vec![DrawdownLine::Ended {
                    mdd_bp: Some(3),
                    centi: 400
                }]
            )
        );
        assert_eq!(
            DrawdownView::of_row(&of(&r, "600000"), s.deposits()).status,
            DrawdownStatus::Unknown
        );

        // The account's PnL: a USD row and the A-share CNY row with its window.
        let mut a = answer(RefreshKind::Pnl, 0, vec![], vec![], vec![]);
        a.pnl = vec![pnl_row(Market::Fx, Ccy::USD), pnl_row(Market::CnA, Ccy::CNY)];
        a.pnl_drawdowns = vec![None, Some(window(20_261_102, "0", "90000", "1000"))];
        assert!(s.on_answer(RefreshKind::Pnl, a.clone()));
        assert_eq!(
            s.account_window(),
            AccountWindow::Known(Some(window(20_261_102, "0", "90000", "1000")))
        );
        let t = s.totals(&r);
        assert_eq!(
            (t.deposits, t.drawdown.capital, dd_texts(&t.drawdown)),
            (
                Some(amt("1000000")),
                Some(amt("1000000")),
                ("0.75%".into(), "11.00".into())
            )
        );
        // Before the account's first close, or without its A-share CNY row: not measured yet.
        let mut first = a.clone();
        first.pnl_drawdowns = vec![None, None];
        s.on_answer(RefreshKind::Pnl, first);
        assert_eq!(
            (s.account_window(), s.totals(&r).drawdown.status),
            (AccountWindow::Known(None), DrawdownStatus::Pending)
        );
        let mut usd_only = a.clone();
        (usd_only.pnl, usd_only.pnl_drawdowns) = (
            vec![pnl_row(Market::Fx, Ccy::USD)],
            vec![Some(window(20_261_102, "0", "1", "0"))],
        );
        s.on_answer(RefreshKind::Pnl, usd_only);
        assert_eq!(s.account_window(), AccountWindow::Known(None));
        // A failed answer keeps the window and is named after the others.
        s.on_answer(RefreshKind::Pnl, a.clone());
        assert!(!s.on_answer(RefreshKind::Pnl, answer(RefreshKind::Pnl, 6003, vec![], vec![], vec![])));
        assert_eq!(
            (s.failure(), s.pnl.len(), s.account_window()),
            (
                Some(QueryFailure::Status(6003)),
                2,
                AccountWindow::Known(Some(window(20_261_102, "0", "90000", "1000")))
            )
        );
        s.on_timeout(RefreshKind::Cash);
        assert_eq!(
            s.failure(),
            Some(QueryFailure::TimedOut),
            "the cash's failure comes first"
        );
        assert!(s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![cny])
        ));
        s.on_timeout(RefreshKind::Pnl);
        assert_eq!(s.failure(), Some(QueryFailure::TimedOut));
        assert!(s.on_answer(RefreshKind::Pnl, a));
        assert_eq!(s.failure(), None);

        // A server that predates the drawdowns answers the positions alone (or with their rounds)
        // and the account's rows alone: every drawdown is unknown.
        assert!(s.on_answer(
            RefreshKind::Positions,
            answer(RefreshKind::Positions, 0, snaps, vec![], vec![])
        ));
        let mut plain = answer(RefreshKind::Pnl, 0, vec![], vec![], vec![]);
        plain.pnl = vec![pnl_row(Market::CnA, Ccy::CNY)];
        assert!(s.on_answer(RefreshKind::Pnl, plain));
        let r = s.rows(&LivePrices::default(), NOW, 0);
        assert!(
            s.drawdowns.is_empty() && r.iter().all(|r| r.drawdown.is_none()),
            "{r:?}"
        );
        assert!(r
            .iter()
            .all(|r| DrawdownView::of_row(r, s.deposits()).status == DrawdownStatus::Unknown));
        assert_eq!(
            (s.account_window(), dd_texts(&s.totals(&r).drawdown)),
            (AccountWindow::Unknown, ("—".into(), "—".into()))
        );
    }

    /// An answer of `kind` with `status`, carrying the given rows.
    fn answer(
        kind: RefreshKind,
        status: u16,
        positions: Vec<PositionSnapshot>,
        targets: Vec<TargetSnapshot>,
        cash: Vec<CashSnapshot>,
    ) -> QueryResult {
        QueryResult {
            request_id: 1,
            kind: kind.query_kind(),
            status,
            orders: vec![],
            replies: vec![],
            positions,
            intraday: vec![],
            rounds: vec![],
            drawdowns: vec![],
            pnl: vec![],
            pnl_drawdowns: vec![],
            order_pnls: vec![],
            targets,
            cash,
            risk_plan: None,
            tasks: None,
            parts: 1,
        }
    }

    #[test]
    fn the_risk_plans_answers_keep_to_their_own_state() {
        use crate::model::risk::tests::plan as risk_plan;
        use crate::model::risk::RiskFailure;

        let mut s = PositionsState::default();
        let mut a = answer(RefreshKind::Plan, 0, vec![], vec![], vec![]);
        a.risk_plan = Some(risk_plan(DAY, true));
        assert!(s.on_answer(RefreshKind::Plan, a));
        assert_eq!(s.risk.plan(), Some(&risk_plan(DAY, true)));
        // Its failures are its own, not the positions tab's.
        assert!(!s.on_answer(
            RefreshKind::Plan,
            answer(RefreshKind::Plan, 6000, vec![], vec![], vec![])
        ));
        assert_eq!((s.failure(), s.risk.failure()), (None, Some(RiskFailure::Status(6000))));
        s.on_timeout(RefreshKind::Plan);
        assert_eq!((s.failure(), s.risk.failure()), (None, Some(RiskFailure::TimedOut)));
        assert!(s.risk.plan().is_some(), "the plan stays");
        // 4004: no risk control.
        assert!(s.on_answer(
            RefreshKind::Plan,
            answer(RefreshKind::Plan, 4004, vec![], vec![], vec![])
        ));
        assert_eq!((s.risk.plan(), s.risk.served(), s.failure()), (None, false, None));
    }

    #[test]
    fn answers_replace_their_data_and_failures_keep_it() {
        let cny = CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1200000"),
            flows: Amount::ZERO,
            cash: amt("1200000"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: amt("1200000"),
        };
        let mut s = PositionsState::default();
        assert_eq!(
            (s.failure(), s.targets_served(), s.targets_known()),
            (None, true, false)
        );
        assert_eq!(s.sold_today(Market::CnA, "600519"), None, "no targets answer yet");
        assert!(!s.positions_known());
        assert!(!s.on_answer(
            RefreshKind::Positions,
            answer(RefreshKind::Positions, 6003, vec![], vec![], vec![])
        ));
        assert!(!s.positions_known(), "a failure tells nothing of the positions");
        assert!(s.on_answer(
            RefreshKind::Positions,
            answer(
                RefreshKind::Positions,
                0,
                vec![held("600519", 2_800, "1708.00"), held("000001", 100, "10.00")],
                vec![],
                vec![]
            )
        ));
        assert!(s.positions_known());
        // The tasks are kept elsewhere: their answer and timeout change nothing here.
        let before = s.clone();
        assert!(!s.on_answer(
            RefreshKind::Tasks,
            answer(RefreshKind::Tasks, 6003, vec![], vec![], vec![])
        ));
        s.on_timeout(RefreshKind::Tasks);
        assert_eq!(s, before);
        assert!(s.on_answer(
            RefreshKind::Targets,
            answer(
                RefreshKind::Targets,
                0,
                vec![],
                vec![target("600519", Some(Side::Buy), "3000000")],
                vec![]
            )
        ));
        assert!(s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![cny.clone()])
        ));
        assert_eq!((s.snapshots.len(), s.targets.len(), s.cash.len()), (2, 1, 1));
        // The shares sold today come from the targets rows; a symbol without a row sold none.
        let mut sold = target("600519", Some(Side::Buy), "3000000");
        sold.day_sell_qty = 200;
        s.on_answer(
            RefreshKind::Targets,
            answer(RefreshKind::Targets, 0, vec![], vec![sold], vec![]),
        );
        assert!(s.targets_known());
        assert_eq!(
            (
                s.sold_today(Market::CnA, "600519"),
                s.sold_today(Market::CnA, "000001"),
                s.sold_today(Market::Fx, "600519")
            ),
            (Some(200), Some(0), Some(0))
        );

        // A failed answer keeps the data and is named until that kind answers again.
        assert!(!s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 6003, vec![], vec![], vec![])
        ));
        assert_eq!((s.cash.len(), s.failure()), (1, Some(QueryFailure::Status(6003))));
        s.on_timeout(RefreshKind::Positions);
        assert_eq!(
            (s.snapshots.len(), s.failure()),
            (2, Some(QueryFailure::TimedOut)),
            "the positions' failure comes first"
        );
        assert!(s.on_answer(
            RefreshKind::Positions,
            answer(
                RefreshKind::Positions,
                0,
                vec![held("600519", 2_800, "1708.00")],
                vec![],
                vec![]
            )
        ));
        assert_eq!((s.snapshots.len(), s.failure()), (1, Some(QueryFailure::Status(6003))));
        assert!(s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![cny])
        ));
        assert_eq!(s.failure(), None);
        // Positions answered 4004: the server serves no positions.
        assert!(!s.on_answer(
            RefreshKind::Positions,
            answer(RefreshKind::Positions, 4004, vec![], vec![], vec![])
        ));
        assert_eq!((s.snapshots.len(), s.failure()), (1, Some(QueryFailure::Status(4004))));

        // Targets answered 4004: no targets, which is no failure.
        let mut s = PositionsState::default();
        s.on_answer(
            RefreshKind::Targets,
            answer(
                RefreshKind::Targets,
                0,
                vec![],
                vec![target("600519", Some(Side::Buy), "3000000")],
                vec![],
            ),
        );
        assert!(s.on_answer(
            RefreshKind::Targets,
            answer(RefreshKind::Targets, 4004, vec![], vec![], vec![])
        ));
        assert!(s.targets.is_empty() && !s.targets_served() && !s.targets_known());
        assert_eq!(s.sold_today(Market::CnA, "600519"), None);
        assert_eq!(s.failure(), None);
        assert!(
            !s.on_answer(
                RefreshKind::Targets,
                answer(RefreshKind::Targets, 4004, vec![], vec![], vec![])
            ),
            "nothing left to drop"
        );
        assert!(s.on_answer(
            RefreshKind::Targets,
            answer(RefreshKind::Targets, 0, vec![], vec![], vec![])
        ));
        assert!(s.targets_served(), "served again");
        s.on_targets_unsupported();
        assert!(!s.targets_served());
    }

    #[test]
    fn a_target_change_answer_replaces_the_row_unless_it_is_older() {
        let mut s = PositionsState::default();
        s.on_answer(
            RefreshKind::Targets,
            answer(
                RefreshKind::Targets,
                0,
                vec![],
                vec![
                    target("600519", Some(Side::Buy), "3000000"),
                    target("000001", Some(Side::Sell), "100000"),
                ],
                vec![],
            ),
        );
        assert_eq!(
            (
                s.active_targets_except(Market::CnA, "600519"),
                s.active_targets_except(Market::CnA, "600000")
            ),
            (1, 2)
        );
        // The change answered with version 2.
        let changed = TargetSnapshot {
            rev: 2,
            side: Some(Side::Sell),
            amount: amt("2500000"),
            ..target("600519", Some(Side::Buy), "3000000")
        };
        assert!(s.on_target_row(changed.clone()));
        assert_eq!(s.target_of(Market::CnA, "600519"), Some(&changed));
        assert!(!s.on_target_row(changed.clone()), "the same row again changes nothing");
        // An older answer does not undo a newer row.
        assert!(!s.on_target_row(target("600519", Some(Side::Buy), "3000000")));
        assert_eq!(s.target_of(Market::CnA, "600519").map(|t| t.rev), Some(2));
        // A symbol without a row gets one; a cleared target is a row without a side.
        assert!(s.on_target_row(TargetSnapshot {
            rev: 1,
            ..target("600000", None, "0")
        }));
        assert_eq!(
            (s.targets.len(), s.active_targets_except(Market::CnA, "000001")),
            (3, 1)
        );
        assert_eq!(s.target_of(Market::Fx, "600000"), None);
    }

    #[test]
    fn the_cash_check_reads_the_cash_only_after_a_good_answer() {
        let cny = CashSnapshot {
            ccy: Ccy::CNY,
            transfers: amt("1200000"),
            flows: Amount::ZERO,
            cash: amt("1200000"),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: amt("1000000"),
        };
        let usd = CashSnapshot {
            ccy: Ccy::USD,
            ..cny.clone()
        };
        let mut s = PositionsState::default();
        assert_eq!(s.current_cash(), None);
        s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![usd, cny.clone()]),
        );
        assert_eq!(s.current_cash(), Some(&cny));
        // A failed or unanswered cash query: the tab keeps the row, the cash check does not use it.
        s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 6003, vec![], vec![], vec![]),
        );
        assert_eq!((s.cash.len(), s.current_cash()), (2, None));
        s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![cny.clone()]),
        );
        assert_eq!(s.current_cash(), Some(&cny));
        s.on_timeout(RefreshKind::Cash);
        assert_eq!(s.current_cash(), None);
        // A failure of another kind does not touch it.
        s.on_answer(
            RefreshKind::Cash,
            answer(RefreshKind::Cash, 0, vec![], vec![], vec![cny.clone()]),
        );
        s.on_answer(
            RefreshKind::Positions,
            answer(RefreshKind::Positions, 6003, vec![], vec![], vec![]),
        );
        assert_eq!(s.current_cash(), Some(&cny));
    }

    #[test]
    fn the_row_of_a_symbol_listed_or_not() {
        let mut live = LivePrices::default();
        live.on_data(&bar("600519", "1710.00", DAY), NOW);
        live.on_data(&bar("600000", "8.50", DAY - 1), NOW);
        let snaps = [held("600519", 2_800, "1708.00")];
        let targets = [
            target("600519", Some(Side::Buy), "3000000"),
            target("000001", None, "0"),
        ];
        let all = rows(&snaps, &targets, &live, NOW, 0);
        // A held symbol: its cash row, the target on it.
        let r = symbol_row(&all, &targets, &live, "600519", NOW, 0);
        assert_eq!(
            (r.qty(), r.live.source, r.live.price, r.has_target()),
            (2_800, PriceSource::Live, Some(px("1710.00")), true)
        );
        // Neither held nor with a target: no position, the latest bar of any day, its targets row.
        let r = symbol_row(&all, &targets, &live, "600000", NOW, 0);
        assert_eq!(
            (r.position.is_none(), r.live.price, r.target.is_none()),
            (true, Some(px("8.50")), true)
        );
        assert!(r.actions_enabled());
        let r = symbol_row(&all, &targets, &live, "000001", NOW, 0);
        assert_eq!(
            (
                r.live.price,
                r.target.as_ref().map(|t| t.symbol.as_str()),
                r.has_target()
            ),
            (None, Some("000001"), false)
        );
        // A disconnect after the bar greys it.
        assert!(symbol_row(&all, &targets, &live, "600000", NOW, NOW + 1).live.stale);
    }

    #[test]
    fn a_rows_quantity_and_prices_read_as_on_the_positions_tab() {
        let none = LivePrices::default();
        let row = |snap: PositionSnapshot| rows(&[snap], &[], &none, NOW, 0).remove(0);
        // A-shares: signed lots, prices rounded half away from zero to two decimals.
        let long = row(held("600519", 2_800, "1708.00"));
        assert_eq!(
            [
                long.qty_text(),
                long.price_text(px("1678.5714")),
                long.price_text(px("1678.575"))
            ],
            ["28", "1678.57", "1678.58"]
        );
        assert_eq!(
            [long.price_text(px("1700")), long.price_text(px("42.5"))],
            ["1700.00", "42.50"]
        );
        assert_eq!(row(held("600036", -350, "42.51")).qty_text(), "-3.5");
        assert_eq!(row(flat("600000")).qty_text(), "0");
        // Other markets: units and the price as it is.
        let mut fx = held("EURUSD", 100_000, "1.08");
        fx.market = Market::Fx;
        let fx = row(fx);
        assert_eq!([fx.qty_text(), fx.price_text(px("1.08345"))], ["100000", "1.08345"]);
    }
}
