//! Position engine: FIFO lots that carry their fee and tax, books per account × symbol × trade
//! class, order attribution, figures at every PnL level, the incremental fund and total
//! rollup, mark prices, and the actor that owns all of it.
//!
//! The computing modules (`fifo`, `book`, `round`, `drawdown`, `backfill`, `calc`, `rollup`,
//! `charges`, `mark`) touch neither tokio, files, nor the clock: every function is a deterministic function of its inputs, so the
//! same fills in the same order always produce the same books, and every number can be checked
//! by the golden and property tests. [`actor`], [`day`], and [`rebase`] add the task, the WAL,
//! the clock, the rollover, and the startup rebase around them.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`fifo`] | [`fifo::apply_fill`]: FIFO matching with per-lot charges, close/open split of a fill, multi-lot closes, flips |
//! | [`book`] | [`book::ClassBook`], [`book::SymbolPosition`], [`book::OrderPnL`], and the [`book::Ledger`] that applies fills and order events, rolls a market to the next trading day, and reads figures at every level |
//! | [`calc`] | [`calc::PnlFigures`] of a symbol, an order, the carry row, or an aggregate; average cost and average price |
//! | [`round`] | [`round::Round`]: the round of a track from flat back to flat, the leg of its closes, and its liquidation cost |
//! | [`drawdown`] | the drawdown window of every track (its round) and of every account, fund, and the total per market and currency: [`drawdown::DdStep`] when a position leaves or returns to zero, the adverse points of the day's price ranges and the close points of the rollover, the node windows |
//! | [`backfill`] | the drawdown a market's tracks, accounts, funds, and total carry into its oldest kept day, from the end-of-day exports of the days before it, for a state written before the drawdown was kept |
//! | [`rollup`] | [`rollup::SymbolAgg`] additive quantities, the fund and total [`rollup::Rollup`], full recompute and comparison |
//! | [`intraday`] | [`intraday::match_fills`]: the day's fills of a track matched against each other first in, first out (round trips and the one-sided rest), read from the fills the book keeps |
//! | [`charges`] | [`charges::ChargeModel`] and the per-market [`charges::ConfigCharges`] |
//! | [`mark`] | [`mark::MarkBoard`]: manual, quote, last-trade, previous-close, and opening-lot prices in priority order; the bars of each symbol's trading day and its price range |
//! | [`actor`] | [`actor::Engine`]: the single task owning the ledger, marks, dedup set, and WAL; recovery, ingest, snapshots, verification |
//! | [`day`] | Trading day of each market, rollover, end-of-day export |
//! | [`rebase`] | The drawdown basis, and the drawdown windows measured once again with the daily price ranges at the first start that finds them measured at the closes only |
//! | [`transfer`] | kunlun-system's funding transfers: cash and lots in and out of the accounts, what can be recalled |
//!
//! One fill through the engine:
//!
//! ```text
//! Fill (fee and tax already decided by a ChargeModel)
//!   └► Ledger::apply_fill: validate ─► exec_id dedup ─► trading-day check
//!        ├► ClassBook::apply_fill ─► fifo::apply_fill: matches against the oldest lots, opened lot
//!        │                      ├► Round::on_fill: closing part into the round's LC leg, round end and start
//!        │                      └► drawdown: back at zero ─► the round's window ends; off zero ─► a window starts
//!        ├► order attribution: realized, fee, tax ─► the filling order
//!        │                     matched lots ─► their opening order, or the carry row for earlier days
//!        └► rollup: (book after − book before) added to the fund and the total
//! ```
//!
//! Figures that depend on prices are computed when read, from the mark and the previous close of
//! each symbol supplied by a [`calc::MarkSource`]; a mark change therefore touches no book.

pub mod actor;
pub mod backfill;
pub mod book;
pub mod calc;
pub mod charges;
pub mod day;
pub mod drawdown;
pub mod fifo;
pub mod intraday;
pub mod mark;
pub mod rebase;
pub mod rollup;
pub mod round;
pub mod transfer;

use std::sync::Arc;

use kunlun_common::market::Price;
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::{Amount, Ccy, ChargeSource, Charges, OrderKey, PositionKey, Qty};

use self::charges::ChargeCtx;

/// Largest quantity of one fill.
pub const MAX_FILL_QTY: Qty = 1_000_000_000_000;

/// Largest notional of one fill, in whole currency units. Together with [`MAX_FILL_QTY`] it keeps
/// every sum the engine forms far inside the [`Amount`] range.
pub const MAX_FILL_NOTIONAL_UNITS: i64 = 1_000_000_000_000_000_000;

/// `+1` for a buy, `-1` for a sell.
pub const fn side_sign(side: Side) -> Qty {
    match side {
        Side::Buy => 1,
        Side::Sell => -1,
    }
}

/// Where a fill came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillSource {
    /// Live report stream from reply.
    #[default]
    Live,
    /// Recovered from reply's FIX log.
    FixLog,
    /// Opening position import.
    Seed,
}

impl FillSource {
    /// Text form: `live`, `fix_log`, `seed`.
    pub const fn as_str(self) -> &'static str {
        match self {
            FillSource::Live => "live",
            FillSource::FixLog => "fix_log",
            FillSource::Seed => "seed",
        }
    }

    /// Parse the text form.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "live" => Some(FillSource::Live),
            "fix_log" => Some(FillSource::FixLog),
            "seed" => Some(FillSource::Seed),
            _ => None,
        }
    }
}

/// One execution (FIX 150=F) as the engine applies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fill {
    /// ExecID (Tag 17); unique per fill.
    pub exec_id: Arc<str>,
    /// Sequence number within the market and trading day, from the ExecID.
    pub exec_seq: u64,
    /// Trading day (YYYYMMDD) of the fill.
    pub trading_day: u32,
    /// Order ID (Tag 37).
    pub order_id: u64,
    /// Position track.
    pub key: PositionKey,
    /// Trade currency.
    pub ccy: Ccy,
    /// Side.
    pub side: Side,
    /// Quantity (positive).
    pub qty: Qty,
    /// Price.
    pub px: Price,
    /// Notional `px × qty`, exact.
    pub amount: Amount,
    /// Fee and tax, decided before the fill is applied.
    pub ch: Charges,
    /// Where the fee and tax came from.
    pub ch_source: ChargeSource,
    /// Transaction time (microseconds since the Unix epoch).
    pub transact_time_us: i64,
    /// Cumulative filled quantity of the order after this fill (Tag 14).
    pub cum_qty: u64,
    /// Order quantity (Tag 38).
    pub order_qty: u64,
    /// Source.
    pub source: FillSource,
}

impl Fill {
    /// Key of the filling order.
    pub const fn order_key(&self) -> OrderKey {
        OrderKey {
            trading_day: self.trading_day,
            order_id: self.order_id,
        }
    }

    /// `+1` for a buy, `-1` for a sell.
    pub const fn sign(&self) -> Qty {
        side_sign(self.side)
    }

    /// Input of a [`ChargeModel`](charges::ChargeModel) for this fill.
    pub fn charge_ctx(&self) -> ChargeCtx<'_> {
        ChargeCtx {
            market: self.key.sym.market,
            account: &self.key.account,
            symbol: &self.key.sym.symbol,
            ccy: self.ccy,
            side: self.side,
            qty: self.qty,
            px: &self.px,
            amount: self.amount,
            reported: None,
        }
    }
}

/// An order status change (new, replaced, canceled, expired, rejected) without a fill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderEvent {
    /// Order.
    pub key: OrderKey,
    /// Position track of the order.
    pub pos: PositionKey,
    /// Side.
    pub side: Side,
    /// Status after the event.
    pub status: OrdStatus,
    /// Order quantity.
    pub order_qty: u64,
    /// Cumulative filled quantity.
    pub cum_qty: u64,
    /// Limit price (Tag 44), when the report carries one.
    pub px: Option<Price>,
}
