//! Shared core for simulation engines: a single actor (tokio task + mpsc); each market
//! only needs to provide its [`MarketRules`].
//!
//! # Structure
//!
//! ```text
//! SimEngine<R> (TradingEngine implementation; &self can be shared)
//!   |- precheck: synchronous checks (quantity, trading unit, tick size, reference price,
//!   |            session, market-specific rules)
//!   +- submit / cancel / replace --mpsc--> Actor<R> (single task, processed in order)
//!                                          |- Book: order book (BTreeMap, fixed iteration order)
//!                                          |- delayed-fill timers (BinaryHeap, same task as commands)
//!                                          |- day rollover check: DAY orders expire
//!                                          +- ReportSender --> EngineOutput
//! ```
//!
//! # Fill rules (fill at price)
//!
//! - No reference price: limit orders fill at the order price.
//! - With a reference price: a buy fills only when its limit >= reference price, a sell
//!   only when its limit <= reference price, and the fill price is the reference price;
//!   DAY orders that have not reached the price rest, IOC/FOK expire immediately
//!   (150=C). Market orders always fill at the reference price; without a reference
//!   price they are rejected at precheck.
//! - When `partial_fill_pct < 100`, the first fill covers only that percentage (rounded
//!   down to the trading unit); the remainder expires for IOC, expires entirely without
//!   filling for FOK, and for DAY either completes or rests depending on
//!   `complete_partial`.
//! - When `fill_delay_ms > 0`, fills are delayed; timers are handled in the same task as
//!   commands, with no extra task spawned.
//!
//! # Report fields
//!
//! - `exec_id` is left empty; the downstream report layer assigns it uniformly (the
//!   engine output of a market and the intake-layer rejections share the same sequence).
//! - Quantities follow FIX 4.4: `38` is the order quantity (the new quantity after a
//!   replace), `14` the cumulative filled quantity, `151` the open quantity.
//! - 150=0 / F / 5: `38 = 14 + 151`.
//! - 150=4 / C / 8: `151 = 0`; the canceled or expired quantity is `38 - 14`.
//!
//! # Bar-driven matching (`fill_mode = "quote_bar"`)
//!
//! Orders fill only when complete bars of the quote service reach them; the rules are the pure
//! functions of [`crate::bar_match`].
//!
//! ```text
//! QuoteLink (service) --BarSink: Bars / SessionClosed / FeedStatus--> Actor
//! Actor --interest (symbol -> earliest acceptance of its resting orders)--> QuoteLink
//! ```
//!
//! | Order | Handling |
//! |---|---|
//! | Day (limit or market) | Rests for bars (hold `AwaitBar`); each complete bar of its trading day that started at or after its acceptance and touches it fills `min(leaves, pool left)` rounded to the lot, at the limit or the bar's open when that is better (a market order at the bar's least favourable price) |
//! | IOC / FOK | Decided at once on the latest complete bar of the symbol (its close and its pool) |
//! | Entry | Accepted only on trading days (weekdays of the market parameters, minus the holidays) inside `entry_window`; outside it 150=8. The holidays may be replaced while the engine runs ([`SimEngine::set_calendar`]): each check reads the calendar in use once, and orders already resting are not affected |
//! | Expiry | Day orders expire (150=C) on the quote service's session close of their trading day, at `expire_deadline` at the latest, and at the trading-day rollover as the last resort |
//! | Cancel | Takes effect in processing order; a later bar no longer sees the order |
//!
//! - **Acceptance time**: the time the order service journaled the order
//!   ([`TradingEngine::submit_at`], [`TradingEngine::replay_at`]); a bar is used only when it
//!   started at or after it.
//! - **Transaction time**: every fill carries the end of the bar whose volume it took (tag 60).
//!   Journal replay rebuilds from these fills, per order, the end of the last bar it filled on
//!   (later bars only), and per `(symbol, bar end)` the volume taken from each side's pool, so
//!   bars sent again after a restart fill nothing twice.
//! - **Bars once**: per symbol only complete bars ending after the last processed one are used;
//!   a revision of a bar already processed is ignored.
//! - **Interest**: the set of symbols with resting orders, each with its earliest acceptance
//!   time, is published on a `watch` channel ([`SimEngine::interest`]) whenever it changes; the
//!   service subscribes exactly these symbols at the quote service.
//!
//! # Reproducibility
//!
//! All state changes happen only inside the actor; the order book is iterated sorted by
//! `order_id`, and the chaos mode samples its random numbers in command order, so the
//! same seed and the same command sequence produce the same sequence of outcomes. Bars
//! allocate their volume by price, then acceptance time, then order id. The time source is
//! injectable ([`Clock`]), so tests can pin the time.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use kunlun_common::engine::{
    cxl_rej_reason, ord_rej_reason, CancelReject, CxlRejResponseTo, EngineDown, EngineOutput, EngineReject, ExecReport,
    ExecType, JournalEvent, OrdStatus, OrdType, ReportSender, Side, TimeInForce, TradingEngine,
};
use kunlun_common::error::RejectCode;
use kunlun_common::fix_protocol::decimal::average_price;
use kunlun_common::market::{
    Exchange, HolidayCalendar, Market, MarketParams, Price, SwappableCalendar, TradingCalendar,
};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace};
use kunlun_common::wire::ReplaceChange;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::bar_match::{self, BarView, Immediate, ImmediateOrder, OrderPx, PoolUse, Resting};
use crate::chaos::{ChaosRoller, Outcome};
use crate::config::{MarketOrderMode, SimConfig};

/// Symbols with orders resting for bars, each with the acceptance time (UTC unix microseconds)
/// of its earliest such order.
pub type Interest = BTreeMap<String, i64>;

/// Text of a day order expiring at the market close (`quote_bar`).
pub const EXPIRED_AT_CLOSE: &str = "DAY order expired at market close";
/// Text of the remainder of an IOC order expiring.
const IOC_REMAINDER: &str = "IOC remainder expired";
/// Pool usage older than this is dropped at the trading-day rollover (two days).
const POOL_RETENTION_US: i64 = 2 * 86_400 * 1_000_000;

/// Time source; defaults to the system clock, and tests can inject a fixed time.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// System clock.
pub fn system_clock() -> Clock {
    Arc::new(Utc::now)
}

/// Market-specific rules.
pub trait MarketRules: Send + Sync + 'static {
    /// The market this instance is responsible for.
    fn market(&self) -> Market;

    /// The exchange a symbol belongs to (Tag 207); always `None` for FX.
    fn exchange_of(&self, symbol: &str) -> Option<Exchange>;

    /// Market-specific synchronous checks (e.g. price limits); called after all shared
    /// checks pass.
    fn check(&self, _cmd: &OrderNew, _params: &MarketParams) -> Result<(), EngineReject> {
        Ok(())
    }
}

/// Configuration shared by precheck and the actor; read-only except the holidays, which the
/// service may replace as a whole through its own clone of the [`SwappableCalendar`].
struct Shared<R> {
    rules: R,
    params: MarketParams,
    cfg: SimConfig,
    ref_prices: BTreeMap<String, Price>,
    clock: Clock,
    /// Exchange holidays (`quote_bar` entry check)
    holidays: Option<SwappableCalendar>,
}

impl<R: MarketRules> Shared<R> {
    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    fn now_us(&self) -> i64 {
        self.now().timestamp_micros()
    }

    fn trading_date(&self) -> Option<NaiveDate> {
        self.params.trading_date(self.now()).ok()
    }

    /// Trading day of a UTC instant in microseconds.
    fn trading_day_of(&self, us: i64) -> Option<NaiveDate> {
        DateTime::<Utc>::from_timestamp_micros(us).and_then(|t| self.params.trading_date(t).ok())
    }

    fn quote_bar(&self) -> bool {
        self.cfg.quote_bar()
    }

    /// Whether `day` is a trading day: a trading weekday of the market that is not a holiday of
    /// the calendar in use.
    fn is_trading_day(&self, day: NaiveDate) -> bool {
        self.params.is_trading_weekday(day)
            && self
                .holidays
                .as_ref()
                .is_none_or(|h| h.is_trading_day(self.params.market, day))
    }

    /// `quote_bar` entry window: trading days only, local time inside `[open, close)`.
    fn entry_check(&self, at: DateTime<Utc>) -> Result<(), EngineReject> {
        let closed = || EngineReject::new(RejectCode::MarketHalted, ord_rej_reason::OTHER, "market is closed");
        let Ok(local) = self.params.local_time(at) else {
            return Err(closed());
        };
        if !self.is_trading_day(self.params.trading_date_at_local(local)) {
            return Err(closed());
        }
        let [open, close] = self.cfg.quote_bar.entry_window;
        let t = local.time();
        if t < open {
            return Err(closed());
        }
        if t >= close {
            return Err(EngineReject::new(
                RejectCode::MarketHalted,
                ord_rej_reason::OTHER,
                "order entry closed for the day",
            ));
        }
        Ok(())
    }

    fn ref_price(&self, symbol: &str) -> Option<Price> {
        self.ref_prices.get(symbol).copied()
    }

    /// Minimum tick size of a symbol: `10^-scale`, with scale taken from the market
    /// parameters (FX uses the quote currency; A-shares use 2 digits).
    fn tick_for(&self, symbol: &str) -> Price {
        Price::new(1, self.params.price_scale_for(symbol)).unwrap_or(Price::ZERO)
    }

    fn lot_for(&self, side: Side) -> u64 {
        match side {
            Side::Buy => self.params.buy_lot_size.max(1),
            Side::Sell => self.params.sell_lot_size.max(1),
        }
    }

    fn check_price(&self, symbol: &str, price: &Price) -> Result<(), EngineReject> {
        if !price.is_positive() {
            return Err(EngineReject::new(
                RejectCode::InvalidPrice,
                ord_rej_reason::OTHER,
                "limit price must be positive",
            ));
        }
        let tick = self.tick_for(symbol);
        if !price.is_multiple_of_tick(tick) {
            return Err(EngineReject::new(
                RejectCode::InvalidPrice,
                ord_rej_reason::OTHER,
                format!("price {price} is not a multiple of tick {tick}"),
            ));
        }
        Ok(())
    }

    fn check_qty(&self, side: Side, qty: u64) -> Result<(), EngineReject> {
        if qty == 0 {
            return Err(EngineReject::new(
                RejectCode::InvalidQuantity,
                ord_rej_reason::OTHER,
                "qty must be positive",
            ));
        }
        if let Some(max) = self.params.max_order_qty {
            if qty > max {
                return Err(EngineReject::new(
                    RejectCode::InvalidQuantity,
                    ord_rej_reason::EXCEEDS_LIMIT,
                    format!("qty {qty} exceeds max {max}"),
                ));
            }
        }
        if !self.params.qty_allowed(side, qty) {
            return Err(EngineReject::new(
                RejectCode::InvalidQuantity,
                ord_rej_reason::OTHER,
                format!("qty {qty} is not a multiple of lot {}", self.lot_for(side)),
            ));
        }
        Ok(())
    }

    fn precheck(&self, cmd: &OrderNew) -> Result<(), EngineReject> {
        self.precheck_at(cmd, self.now())
    }

    /// Precheck with `at` as the acceptance time of the `quote_bar` entry window.
    fn precheck_at(&self, cmd: &OrderNew, at: DateTime<Utc>) -> Result<(), EngineReject> {
        self.check_qty(cmd.side, cmd.qty)?;
        match cmd.ord_type {
            OrdType::Limit => self.check_price(&cmd.symbol, &cmd.price)?,
            OrdType::Market if self.quote_bar() => {
                if self.cfg.quote_bar.market_order == MarketOrderMode::Reject {
                    return Err(EngineReject::new(
                        RejectCode::InvalidPrice,
                        ord_rej_reason::OTHER,
                        "market orders are not supported in quote_bar mode",
                    ));
                }
            }
            OrdType::Market => {
                if self.ref_price(&cmd.symbol).is_none() {
                    return Err(EngineReject::new(
                        RejectCode::InvalidPrice,
                        ord_rej_reason::OTHER,
                        "market order requires a reference price",
                    ));
                }
            }
        }
        if self.cfg.session_check {
            let open = self
                .params
                .session_phase(self.now())
                .map(|p| p.accepts_orders())
                .unwrap_or(false);
            if !open {
                return Err(EngineReject::new(
                    RejectCode::MarketHalted,
                    ord_rej_reason::OTHER,
                    "market is closed",
                ));
            }
        }
        if self.quote_bar() {
            self.entry_check(at)?;
        }
        self.rules.check(cmd, &self.params)
    }
}

/// Reason an order rests without filling automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// Not resting
    None,
    /// Chaos mode drew "acknowledge only, do not fill"
    Chaos,
    /// Resting per configuration after a partial fill
    Partial,
    /// Has a reference price but the limit has not reached it
    AwaitPrice,
    /// Restored from journal replay; does not fill automatically
    Restored,
    /// Resting for complete bars of the quote service (`quote_bar`)
    AwaitBar,
}

/// A single order in the order book.
#[derive(Debug, Clone)]
struct SimOrder {
    /// Current order state (after a replace, the new price/quantity; `client_order_id`
    /// is the ID of the most recent request)
    order: OrderNew,
    exchange: Option<Exchange>,
    status: OrdStatus,
    cum_qty: u64,
    fills: Vec<(Price, u64)>,
    hold: Hold,
    /// A delayed fill has been scheduled
    fill_pending: bool,
    /// Whether the first (partial) fill has happened
    first_fill_done: bool,
    /// Accepted but not yet acknowledged (pending reprocessing after journal replay)
    pending_new: bool,
    /// Acceptance time (UTC unix microseconds)
    accepted_us: i64,
    /// Trading day of the acceptance
    trading_day: Option<NaiveDate>,
    /// End of the last bar the order filled on (0 when none); only later bars are used
    last_bar_checked_us: i64,
}

impl SimOrder {
    fn new(order: OrderNew, exchange: Option<Exchange>, accepted_us: i64, trading_day: Option<NaiveDate>) -> Self {
        Self {
            order,
            exchange,
            status: OrdStatus::PendingNew,
            cum_qty: 0,
            fills: Vec::new(),
            hold: Hold::None,
            fill_pending: false,
            first_fill_done: false,
            pending_new: true,
            accepted_us,
            trading_day,
            last_bar_checked_us: 0,
        }
    }

    fn order_px(&self) -> OrderPx {
        match self.order.ord_type {
            OrdType::Limit => OrderPx::Limit(self.order.price),
            OrdType::Market => OrderPx::Market,
        }
    }

    fn is_day(&self) -> bool {
        self.order.tif == TimeInForce::Day
    }

    fn is_active(&self) -> bool {
        !self.status.is_terminal()
    }

    fn leaves(&self) -> u64 {
        if self.is_active() {
            self.order.qty.saturating_sub(self.cum_qty)
        } else {
            0
        }
    }

    fn limit_price(&self) -> Option<Price> {
        match self.order.ord_type {
            OrdType::Limit => Some(self.order.price),
            OrdType::Market => None,
        }
    }

    fn avg_px(&self) -> Option<Price> {
        let first = self.fills.first()?.0;
        if self.fills.iter().all(|(p, _)| p.eq_value(&first)) {
            return Some(first);
        }
        average_price(&self.fills)
    }
}

/// Order book; also receives journal replay before the actor starts.
#[derive(Debug, Default)]
struct Book {
    orders: BTreeMap<u64, SimOrder>,
    /// Volume taken from each bar's pools, per `(symbol, bar end)`
    pools: BTreeMap<(String, i64), PoolUse>,
}

impl Book {
    /// Replay one journal event written at `ts_us` (the acceptance time of an accepted order).
    fn replay<R: MarketRules>(&mut self, ev: &JournalEvent, ts_us: i64, shared: &Shared<R>) {
        match ev {
            JournalEvent::Accepted(cmd) => {
                self.orders.entry(cmd.order_id).or_insert_with(|| {
                    SimOrder::new(
                        cmd.clone(),
                        shared.rules.exchange_of(&cmd.symbol),
                        ts_us,
                        shared.trading_day_of(ts_us),
                    )
                });
            }
            JournalEvent::CancelAccepted(_) | JournalEvent::ReplaceAccepted(_) => {}
            JournalEvent::Report(EngineOutput::Exec(er)) => {
                let Some(o) = self.orders.get_mut(&er.order_id) else {
                    return;
                };
                o.pending_new = false;
                o.status = er.ord_status;
                o.cum_qty = er.cum_qty;
                if er.exchange.is_some() {
                    o.exchange = er.exchange;
                }
                match er.exec_type {
                    ExecType::Trade => {
                        if let Some(px) = er.last_px {
                            o.fills.push((px, er.last_qty));
                        }
                        o.first_fill_done = true;
                        if er.last_qty > 0 {
                            // A fill's transaction time is the end of the bar whose volume it took.
                            o.last_bar_checked_us = o.last_bar_checked_us.max(er.transact_time_us);
                            self.pools
                                .entry((o.order.symbol.clone(), er.transact_time_us))
                                .or_default()
                                .take(o.order.side, er.last_qty);
                        }
                    }
                    ExecType::Replaced => {
                        o.order.qty = er.order_qty;
                        if let Some(px) = er.price {
                            o.order.price = px;
                        }
                        o.order.client_order_id = er.client_order_id.clone();
                    }
                    _ => {}
                }
                if o.is_active() {
                    o.hold = Hold::Restored;
                }
            }
            JournalEvent::Report(EngineOutput::CancelReject(_)) => {}
        }
    }
}

enum Command {
    /// New order with its acceptance time when the caller knows it.
    New(OrderNew, Option<i64>),
    Cancel(OrderCancel),
    Replace(OrderReplace),
    /// Bars of one symbol in ascending end time.
    Bars {
        symbol: String,
        bars: Vec<BarView>,
    },
    /// The quote service closed the session of this trading day.
    SessionClosed(NaiveDate),
    /// Whether the quote service answers.
    FeedStatus(bool),
}

/// Narrow handle that feeds market data into a running engine (`fill_mode = "quote_bar"`).
/// Commands are processed in the order they are sent, interleaved with orders and cancels.
#[derive(Clone)]
pub struct BarSink {
    tx: mpsc::Sender<Command>,
    market: Market,
}

impl BarSink {
    async fn send(&self, cmd: Command) -> Result<(), EngineDown> {
        self.tx.send(cmd).await.map_err(|_| EngineDown { market: self.market })
    }

    /// Bars of `symbol` (complete or forming; forming bars are skipped with `final_only`).
    pub async fn bars(&self, symbol: impl Into<String>, bars: Vec<BarView>) -> Result<(), EngineDown> {
        self.send(Command::Bars {
            symbol: symbol.into(),
            bars,
        })
        .await
    }

    /// The quote service announced the close of `trading_day`: day orders of that day (and
    /// earlier) still open expire.
    pub async fn session_closed(&self, trading_day: NaiveDate) -> Result<(), EngineDown> {
        self.send(Command::SessionClosed(trading_day)).await
    }

    /// Whether the quote service answers (logged; orders are not affected).
    pub async fn feed_status(&self, up: bool) -> Result<(), EngineDown> {
        self.send(Command::FeedStatus(up)).await
    }
}

/// Simulation engine; `R` provides the market-specific rules.
///
/// Lifecycle: [`SimEngine::new`] -> (optional) [`SimEngine::set_holidays`] or
/// [`SimEngine::set_calendar`] -> (optional) [`TradingEngine::replay_at`] to replay the journal ->
/// [`SimEngine::start`] to launch the actor -> `submit` / `cancel` / `replace`, and with
/// `quote_bar` [`SimEngine::bar_sink`] and [`SimEngine::interest`]. The holidays are given before
/// the start; a calendar given with [`SimEngine::set_calendar`] can be replaced at any time, the
/// running engine included, through any clone of it.
pub struct SimEngine<R: MarketRules> {
    shared: Arc<Shared<R>>,
    book: Option<Book>,
    tx: Option<mpsc::Sender<Command>>,
    interest_tx: Option<watch::Sender<Interest>>,
    interest_rx: watch::Receiver<Interest>,
}

impl<R: MarketRules> SimEngine<R> {
    /// Create with the system clock.
    pub fn new(rules: R, params: MarketParams, cfg: SimConfig) -> Result<Self, String> {
        Self::with_clock(rules, params, cfg, system_clock())
    }

    /// Create with the given time source.
    pub fn with_clock(rules: R, params: MarketParams, cfg: SimConfig, clock: Clock) -> Result<Self, String> {
        cfg.validate()?;
        params.validate()?;
        if params.market != rules.market() {
            return Err(format!(
                "market params are for {}, engine is for {}",
                params.market,
                rules.market()
            ));
        }
        params.tz()?;
        let ref_prices = cfg.parsed_reference_prices()?;
        let (interest_tx, interest_rx) = watch::channel(Interest::new());
        Ok(Self {
            shared: Arc::new(Shared {
                rules,
                params,
                cfg,
                ref_prices,
                clock,
                holidays: None,
            }),
            book: Some(Book::default()),
            tx: None,
            interest_tx: Some(interest_tx),
            interest_rx,
        })
    }

    /// Exchange holidays for the `quote_bar` entry check, fixed for the engine's lifetime; only
    /// before [`SimEngine::start`].
    pub fn set_holidays(&mut self, holidays: HolidayCalendar) -> Result<(), String> {
        self.set_calendar(SwappableCalendar::new(holidays))
    }

    /// Exchange holidays for the `quote_bar` entry check, shared with the caller: a
    /// [`SwappableCalendar::replace`] through any clone of `calendar` takes effect from the next
    /// check on, also while the engine runs. Only before [`SimEngine::start`].
    pub fn set_calendar(&mut self, calendar: SwappableCalendar) -> Result<(), String> {
        let late = format!(
            "engine {}: holidays must be set before start",
            self.shared.rules.market()
        );
        if self.book.is_none() {
            return Err(late);
        }
        let shared = Arc::get_mut(&mut self.shared).ok_or(late)?;
        shared.holidays = Some(calendar);
        Ok(())
    }

    /// Symbols with orders resting for bars and their earliest acceptance times; current from
    /// [`SimEngine::start`] on (empty with `fill_mode = "instant"`).
    pub fn interest(&self) -> watch::Receiver<Interest> {
        self.interest_rx.clone()
    }

    /// Handle to feed bars and session notices; `None` before [`SimEngine::start`].
    pub fn bar_sink(&self) -> Option<BarSink> {
        self.tx.as_ref().map(|tx| BarSink {
            tx: tx.clone(),
            market: self.shared.rules.market(),
        })
    }

    /// Market parameters.
    pub fn params(&self) -> &MarketParams {
        &self.shared.params
    }

    /// Whether the actor has started.
    pub fn is_running(&self) -> bool {
        self.tx.as_ref().is_some_and(|tx| !tx.is_closed())
    }

    /// Current order book size, available before startup for replay checks.
    pub fn replayed_order_count(&self) -> Option<usize> {
        self.book.as_ref().map(|b| b.orders.len())
    }

    /// Start the actor and send reports through `reports`. After journal replay,
    /// accepted but unacknowledged orders are revalidated and processed.
    pub fn start(&mut self, reports: ReportSender) -> Result<JoinHandle<()>, String> {
        let market = self.shared.rules.market();
        let (Some(book), Some(interest_tx)) = (self.book.take(), self.interest_tx.take()) else {
            return Err(format!("engine {market} has already started"));
        };
        let (tx, rx) = mpsc::channel(self.shared.cfg.queue_capacity);
        let mut actor = Actor {
            shared: self.shared.clone(),
            chaos: ChaosRoller::new(self.shared.cfg.chaos.clone()),
            book,
            timers: BinaryHeap::new(),
            timer_seq: 0,
            trading_date: self.shared.trading_date(),
            reports,
            rx,
            closed: false,
            resting: BTreeMap::new(),
            latest_final: BTreeMap::new(),
            processed_up_to: BTreeMap::new(),
            interest_tx,
            feed_up: None,
        };
        actor.restore_resting();
        self.tx = Some(tx);
        info!(
            "sim.engine: engine.start market={market} fill.mode={} chaos={} fill.delay.ms={} partial.pct={}",
            self.shared.cfg.fill_mode.as_str(),
            self.shared.cfg.chaos.enabled,
            self.shared.cfg.fill_delay_ms,
            self.shared.cfg.partial_fill_pct
        );
        Ok(tokio::spawn(actor.run()))
    }

    async fn send(&self, cmd: Command) -> Result<(), EngineDown> {
        let down = EngineDown {
            market: self.shared.rules.market(),
        };
        match &self.tx {
            Some(tx) => tx.send(cmd).await.map_err(|_| down),
            None => Err(down),
        }
    }
}

#[async_trait]
impl<R: MarketRules> TradingEngine for SimEngine<R> {
    fn market(&self) -> Market {
        self.shared.rules.market()
    }

    fn precheck(&self, cmd: &OrderNew) -> Result<(), EngineReject> {
        self.shared.precheck(cmd)
    }

    async fn submit(&self, cmd: OrderNew) -> Result<(), EngineDown> {
        self.send(Command::New(cmd, None)).await
    }

    async fn submit_at(&self, cmd: OrderNew, accepted_us: i64) -> Result<(), EngineDown> {
        self.send(Command::New(cmd, Some(accepted_us))).await
    }

    async fn cancel(&self, cmd: OrderCancel) -> Result<(), EngineDown> {
        self.send(Command::Cancel(cmd)).await
    }

    async fn replace(&self, cmd: OrderReplace) -> Result<(), EngineDown> {
        self.send(Command::Replace(cmd)).await
    }

    fn replay(&mut self, ev: &JournalEvent) {
        let now = self.shared.now_us();
        self.replay_at(ev, now);
    }

    fn replay_at(&mut self, ev: &JournalEvent, ts_us: i64) {
        let shared = self.shared.clone();
        match &mut self.book {
            Some(book) => book.replay(ev, ts_us, &shared),
            None => warn!(
                "sim.engine: replay.after.start.ignored market={}",
                shared.rules.market()
            ),
        }
    }
}

/// Engine actor: only this task mutates the order book, timers, and trading date.
struct Actor<R: MarketRules> {
    shared: Arc<Shared<R>>,
    chaos: ChaosRoller,
    book: Book,
    timers: BinaryHeap<Reverse<(Instant, u64, u64)>>,
    timer_seq: u64,
    trading_date: Option<NaiveDate>,
    reports: ReportSender,
    rx: mpsc::Receiver<Command>,
    closed: bool,
    /// Orders resting for bars, by symbol (`quote_bar`)
    resting: BTreeMap<String, BTreeSet<u64>>,
    /// Latest complete bar per symbol (IOC/FOK decisions)
    latest_final: BTreeMap<String, BarView>,
    /// End of the newest complete bar processed per symbol
    processed_up_to: BTreeMap<String, i64>,
    interest_tx: watch::Sender<Interest>,
    /// Last reported state of the quote feed
    feed_up: Option<bool>,
}

impl<R: MarketRules> Actor<R> {
    async fn run(mut self) {
        self.resume_pending().await;
        let interval = Duration::from_millis(self.shared.cfg.day_check_interval_ms.max(10));
        let mut day_tick = tokio::time::interval(interval);
        day_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !self.closed {
            let next_due = self.timers.peek().map(|Reverse((t, _, _))| *t);
            tokio::select! {
                cmd = self.rx.recv() => {
                    match cmd {
                        Some(cmd) => self.handle(cmd).await,
                        None => break,
                    }
                }
                _ = tokio::time::sleep_until(next_due.unwrap_or_else(Instant::now)), if next_due.is_some() => {
                    self.fire_due_timers().await;
                }
                _ = day_tick.tick() => {
                    if self.shared.quote_bar() {
                        self.check_expire_deadline().await;
                    }
                    self.check_day_rollover().await;
                }
            }
        }
        info!("sim.engine: engine.stop market={}", self.shared.rules.market());
    }

    async fn emit(&mut self, out: EngineOutput) {
        if self.reports.send(out).await.is_err() {
            warn!("sim.engine: report.sink.closed market={}", self.shared.rules.market());
            self.closed = true;
        }
    }

    async fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::New(o, accepted_us) => self.on_new(o, accepted_us).await,
            Command::Cancel(c) => self.on_cancel(c).await,
            Command::Replace(r) => self.on_replace(r).await,
            Command::Bars { symbol, bars } => self.on_bars(&symbol, bars).await,
            Command::SessionClosed(day) => self.on_session_closed(day).await,
            Command::FeedStatus(up) => self.on_feed_status(up),
        }
    }

    /// Revalidate accepted but unacknowledged orders after journal replay, then process normally.
    async fn resume_pending(&mut self) {
        let pending: Vec<u64> = self
            .book
            .orders
            .iter()
            .filter(|(_, o)| o.pending_new && o.status == OrdStatus::PendingNew)
            .map(|(id, _)| *id)
            .collect();
        for id in pending {
            let check = self.book.orders.get(&id).map(|o| {
                if self.shared.quote_bar() {
                    let at = DateTime::<Utc>::from_timestamp_micros(o.accepted_us).unwrap_or_else(|| self.shared.now());
                    self.shared.precheck_at(&o.order, at)
                } else {
                    self.shared.precheck(&o.order)
                }
            });
            match check {
                Some(Ok(())) => self.process_new(id).await,
                Some(Err(rej)) => self.reject_new(id, &rej).await,
                None => {}
            }
        }
    }

    async fn on_new(&mut self, cmd: OrderNew, accepted_us: Option<i64>) {
        if self.book.orders.contains_key(&cmd.order_id) {
            warn!(
                "sim.engine: order.duplicate.ignored market={} oid={}",
                self.shared.rules.market(),
                cmd.order_id
            );
            return;
        }
        let id = cmd.order_id;
        let exchange = self.shared.rules.exchange_of(&cmd.symbol);
        let accepted_us = accepted_us.unwrap_or_else(|| self.shared.now_us());
        let trading_day = self.shared.trading_day_of(accepted_us);
        self.book
            .orders
            .insert(id, SimOrder::new(cmd, exchange, accepted_us, trading_day));
        self.process_new(id).await;
    }

    async fn process_new(&mut self, id: u64) {
        match self.chaos.roll() {
            Outcome::Reject => {
                let rej = EngineReject::new(RejectCode::RiskRejected, ord_rej_reason::OTHER, "simulated reject");
                self.reject_new(id, &rej).await;
            }
            Outcome::NewOnly => {
                self.ack_new(id).await;
                if let Some(o) = self.book.orders.get_mut(&id) {
                    o.hold = Hold::Chaos;
                }
            }
            Outcome::NewAndFilled => {
                self.ack_new(id).await;
                self.arrange_fill(id).await;
            }
        }
    }

    async fn reject_new(&mut self, id: u64, rej: &EngineReject) {
        let Some(o) = self.book.orders.get_mut(&id) else {
            return;
        };
        o.pending_new = false;
        o.status = OrdStatus::Rejected;
        let qty = o.order.qty;
        let er = self.exec(
            &self.book.orders[&id],
            ReportSpec {
                exec_type: ExecType::Rejected,
                ord_status: OrdStatus::Rejected,
                order_qty: qty,
                leaves_qty: 0,
                text: Some(format!("{} {}", rej.code.fix_text(), rej.text)),
                ord_rej_reason: Some(rej.ord_rej_reason),
                ..ReportSpec::default()
            },
        );
        self.emit(EngineOutput::Exec(er)).await;
    }

    async fn ack_new(&mut self, id: u64) {
        let Some(o) = self.book.orders.get_mut(&id) else {
            return;
        };
        o.pending_new = false;
        o.status = OrdStatus::New;
        let o = &self.book.orders[&id];
        let er = self.exec(
            o,
            ReportSpec {
                exec_type: ExecType::New,
                ord_status: OrdStatus::New,
                order_qty: o.order.qty,
                leaves_qty: o.leaves(),
                ..ReportSpec::default()
            },
        );
        self.emit(EngineOutput::Exec(er)).await;
    }

    /// Determine execution price: market orders use the reference price; limit
    /// orders require a marketable reference price or use their limit when none exists.
    fn fill_price(&self, o: &SimOrder) -> Option<Price> {
        let reference = self.shared.ref_price(&o.order.symbol);
        match (o.limit_price(), reference) {
            (None, r) => r,
            (Some(limit), None) => Some(limit),
            (Some(limit), Some(r)) => {
                let marketable = match o.order.side {
                    Side::Buy => limit.cmp_value(&r).is_ge(),
                    Side::Sell => limit.cmp_value(&r).is_le(),
                };
                marketable.then_some(r)
            }
        }
    }

    /// Schedule an execution after new-order acknowledgment or replacement.
    async fn arrange_fill(&mut self, id: u64) {
        if self.shared.quote_bar() {
            self.arrange_bar_fill(id).await;
            return;
        }
        let Some(o) = self.book.orders.get(&id) else {
            return;
        };
        if !o.is_active() || o.leaves() == 0 || o.fill_pending {
            return;
        }
        if self.fill_price(o).is_none() {
            match o.order.tif {
                TimeInForce::Ioc | TimeInForce::Fok => {
                    self.expire(id, "no executable price").await;
                }
                TimeInForce::Day => {
                    if let Some(o) = self.book.orders.get_mut(&id) {
                        o.hold = Hold::AwaitPrice;
                    }
                }
            }
            return;
        }
        let delay = self.shared.cfg.fill_delay_ms;
        if delay > 0 {
            self.schedule(id, Duration::from_millis(delay));
        } else {
            self.execute_fill(id).await;
        }
    }

    fn schedule(&mut self, id: u64, after: Duration) {
        self.timer_seq += 1;
        self.timers.push(Reverse((Instant::now() + after, self.timer_seq, id)));
        if let Some(o) = self.book.orders.get_mut(&id) {
            o.fill_pending = true;
        }
    }

    async fn fire_due_timers(&mut self) {
        let now = Instant::now();
        while let Some(Reverse((due, _, id))) = self.timers.peek().copied() {
            if due > now {
                break;
            }
            self.timers.pop();
            if let Some(o) = self.book.orders.get_mut(&id) {
                o.fill_pending = false;
            }
            self.execute_fill(id).await;
        }
    }

    /// First execution uses `partial_fill_pct`, rounded down to a trading unit with
    /// at least one unit; subsequent executions fill the remaining quantity.
    fn fill_qty(&self, o: &SimOrder) -> u64 {
        let leaves = o.leaves();
        let pct = u64::from(self.shared.cfg.partial_fill_pct);
        if o.first_fill_done || pct >= 100 {
            return leaves;
        }
        let lot = self.shared.lot_for(o.order.side);
        let raw = leaves.saturating_mul(pct) / 100;
        let q = (raw / lot) * lot;
        let q = if q == 0 { lot.min(leaves) } else { q };
        q.min(leaves)
    }

    async fn execute_fill(&mut self, id: u64) {
        let Some(o) = self.book.orders.get(&id) else {
            return;
        };
        if !o.is_active() || o.leaves() == 0 {
            return;
        }
        let Some(px) = self.fill_price(o) else {
            match o.order.tif {
                TimeInForce::Ioc | TimeInForce::Fok => self.expire(id, "no executable price").await,
                TimeInForce::Day => {
                    if let Some(o) = self.book.orders.get_mut(&id) {
                        o.hold = Hold::AwaitPrice;
                    }
                }
            }
            return;
        };
        let qty = self.fill_qty(o);
        let leaves_before = o.leaves();
        let tif = o.order.tif;
        if tif == TimeInForce::Fok && qty < leaves_before {
            self.expire(id, "FOK order cannot be fully filled").await;
            return;
        }

        let Some(o) = self.book.orders.get_mut(&id) else {
            return;
        };
        o.cum_qty += qty;
        o.fills.push((px, qty));
        o.first_fill_done = true;
        o.hold = Hold::None;
        let leaves = o.leaves();
        o.status = if leaves == 0 {
            OrdStatus::Filled
        } else {
            OrdStatus::PartiallyFilled
        };
        let o = &self.book.orders[&id];
        let er = self.exec(
            o,
            ReportSpec {
                exec_type: ExecType::Trade,
                ord_status: o.status,
                order_qty: o.order.qty,
                leaves_qty: leaves,
                last_qty: qty,
                last_px: Some(px),
                ..ReportSpec::default()
            },
        );
        self.emit(EngineOutput::Exec(er)).await;

        if leaves == 0 {
            return;
        }
        match tif {
            TimeInForce::Ioc | TimeInForce::Fok => self.expire(id, "IOC remainder expired").await,
            TimeInForce::Day => {
                if self.shared.cfg.complete_partial {
                    // With zero delay, schedule an immediately due timer for the next loop, avoiding recursion.
                    self.schedule(id, Duration::from_millis(self.shared.cfg.fill_delay_ms));
                } else if let Some(o) = self.book.orders.get_mut(&id) {
                    o.hold = Hold::Partial;
                }
            }
        }
    }

    /// Expire remaining quantity (150=C) for IOC/FOK orders or DAY orders at the trading-date rollover.
    async fn expire(&mut self, id: u64, why: &str) {
        let Some(o) = self.book.orders.get_mut(&id) else {
            return;
        };
        if !o.is_active() {
            return;
        }
        o.status = OrdStatus::Expired;
        o.fill_pending = false;
        let o = &self.book.orders[&id];
        let er = self.exec(
            o,
            ReportSpec {
                exec_type: ExecType::Expired,
                ord_status: OrdStatus::Expired,
                order_qty: o.order.qty,
                leaves_qty: 0,
                text: Some(why.to_string()),
                ..ReportSpec::default()
            },
        );
        self.emit(EngineOutput::Exec(er)).await;
        self.leave_resting(id);
    }

    async fn on_cancel(&mut self, cmd: OrderCancel) {
        let lookup = self.book.orders.get(&cmd.orig_order_id);
        let (status, ok) = match lookup {
            None => (
                OrdStatus::Rejected,
                Err((cxl_rej_reason::UNKNOWN_ORDER, RejectCode::OrderNotFound)),
            ),
            Some(o) if o.order.full_account != cmd.full_account => (
                OrdStatus::Rejected,
                Err((cxl_rej_reason::UNKNOWN_ORDER, RejectCode::OrderNotFound)),
            ),
            Some(o) if !o.is_active() => (
                o.status,
                Err((cxl_rej_reason::TOO_LATE, RejectCode::OrderAlreadyClosed)),
            ),
            Some(o) => (o.status, Ok(())),
        };
        if let Err((reason, code)) = ok {
            let cr = self.cancel_reject(
                &cmd.client_order_id,
                &cmd.orig_client_order_id,
                cmd.orig_order_id,
                cmd.full_account,
                status,
                CxlRejResponseTo::Cancel,
                reason,
                code.fix_text(),
            );
            self.emit(EngineOutput::CancelReject(cr)).await;
            return;
        }
        let Some(o) = self.book.orders.get_mut(&cmd.orig_order_id) else {
            return;
        };
        o.status = OrdStatus::Canceled;
        o.fill_pending = false;
        let o = &self.book.orders[&cmd.orig_order_id];
        let er = self.exec(
            o,
            ReportSpec {
                exec_type: ExecType::Canceled,
                ord_status: OrdStatus::Canceled,
                order_qty: o.order.qty,
                leaves_qty: 0,
                client_order_id: Some(cmd.client_order_id.clone()),
                orig_client_order_id: Some(cmd.orig_client_order_id.clone()),
                ..ReportSpec::default()
            },
        );
        self.emit(EngineOutput::Exec(er)).await;
        self.leave_resting(cmd.orig_order_id);
    }

    async fn on_replace(&mut self, cmd: OrderReplace) {
        let (status, side, ord_type, symbol, cum) = match self.book.orders.get(&cmd.orig_order_id) {
            Some(o) if o.order.full_account == cmd.full_account => (
                o.status,
                o.order.side,
                o.order.ord_type,
                o.order.symbol.clone(),
                o.cum_qty,
            ),
            _ => {
                let cr = self.cancel_reject(
                    &cmd.client_order_id,
                    &cmd.orig_client_order_id,
                    cmd.orig_order_id,
                    cmd.full_account,
                    OrdStatus::Rejected,
                    CxlRejResponseTo::Replace,
                    cxl_rej_reason::UNKNOWN_ORDER,
                    RejectCode::OrderNotFound.fix_text(),
                );
                self.emit(EngineOutput::CancelReject(cr)).await;
                return;
            }
        };
        let verdict: Result<(), (u16, String)> = if !self.shared.params.replace_supported {
            Err((cxl_rej_reason::OTHER, RejectCode::ReplaceNotSupported.fix_text()))
        } else if status.is_terminal() {
            Err((cxl_rej_reason::TOO_LATE, RejectCode::OrderAlreadyClosed.fix_text()))
        } else {
            match &cmd.change {
                ReplaceChange::Price(px) => {
                    if ord_type == OrdType::Market {
                        Err((
                            cxl_rej_reason::OTHER,
                            format!(
                                "{} market order price cannot be replaced",
                                RejectCode::ReplaceFieldConflict.fix_text()
                            ),
                        ))
                    } else {
                        self.shared
                            .check_price(&symbol, px)
                            .map_err(|r| (cxl_rej_reason::OTHER, format!("{} {}", r.code.fix_text(), r.text)))
                    }
                }
                ReplaceChange::Qty(q) => {
                    if *q <= cum {
                        Err((
                            cxl_rej_reason::OTHER,
                            format!(
                                "{} new qty {q} must exceed cum qty {cum}",
                                RejectCode::InvalidQuantity.fix_text()
                            ),
                        ))
                    } else {
                        self.shared
                            .check_qty(side, *q)
                            .map_err(|r| (cxl_rej_reason::OTHER, format!("{} {}", r.code.fix_text(), r.text)))
                    }
                }
            }
        };
        if let Err((reason, text)) = verdict {
            let cr = self.cancel_reject(
                &cmd.client_order_id,
                &cmd.orig_client_order_id,
                cmd.orig_order_id,
                cmd.full_account,
                status,
                CxlRejResponseTo::Replace,
                reason,
                text,
            );
            self.emit(EngineOutput::CancelReject(cr)).await;
            return;
        }

        let Some(o) = self.book.orders.get_mut(&cmd.orig_order_id) else {
            return;
        };
        match cmd.change {
            ReplaceChange::Price(px) => o.order.price = px,
            ReplaceChange::Qty(q) => o.order.qty = q,
        }
        o.order.client_order_id = cmd.client_order_id.clone();
        o.status = if o.cum_qty == 0 {
            OrdStatus::New
        } else {
            OrdStatus::PartiallyFilled
        };
        let o = &self.book.orders[&cmd.orig_order_id];
        let er = self.exec(
            o,
            ReportSpec {
                exec_type: ExecType::Replaced,
                ord_status: o.status,
                order_qty: o.order.qty,
                leaves_qty: o.leaves(),
                client_order_id: Some(cmd.client_order_id.clone()),
                orig_client_order_id: Some(cmd.orig_client_order_id.clone()),
                ..ReportSpec::default()
            },
        );
        let await_price = o.hold == Hold::AwaitPrice;
        self.emit(EngineOutput::Exec(er)).await;
        if await_price {
            self.arrange_fill(cmd.orig_order_id).await;
        }
    }

    /// On trading-date rollover, expire live DAY orders and retain only open orders in the book.
    async fn check_day_rollover(&mut self) {
        let Some(today) = self.shared.trading_date() else {
            return;
        };
        let prev = match self.trading_date {
            Some(d) if today > d => d,
            Some(_) => {
                return;
            }
            None => {
                self.trading_date = Some(today);
                return;
            }
        };
        self.trading_date = Some(today);
        let day_orders: Vec<u64> = self
            .book
            .orders
            .iter()
            .filter(|(_, o)| o.is_active() && o.order.tif == TimeInForce::Day)
            .map(|(id, _)| *id)
            .collect();
        info!(
            "sim.engine: day.rollover market={} from={prev} to={today} day.expire.n={}",
            self.shared.rules.market(),
            day_orders.len()
        );
        for id in day_orders {
            self.expire(id, "DAY order expired at end of trading day").await;
        }
        self.book.orders.retain(|_, o| o.is_active());
        self.timers
            .retain(|Reverse((_, _, id))| self.book.orders.contains_key(id));
        let oldest = self.shared.now_us().saturating_sub(POOL_RETENTION_US);
        self.book.pools.retain(|(_, end), _| *end >= oldest);
    }

    /// `quote_bar` start: orders restored by replay that are open day orders rest for bars again;
    /// with `instant` the pool usage of the replay is dropped.
    fn restore_resting(&mut self) {
        if !self.shared.quote_bar() {
            self.book.pools.clear();
            return;
        }
        let ids: Vec<u64> = self
            .book
            .orders
            .iter()
            .filter(|(_, o)| o.is_active() && !o.pending_new && o.hold == Hold::Restored && o.is_day())
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            if let Some(o) = self.book.orders.get_mut(id) {
                o.hold = Hold::AwaitBar;
            }
            self.rest(*id);
        }
        self.publish_interest();
        info!(
            "sim.engine: resting.restored market={} orders={} symbols={} pools={}",
            self.shared.rules.market(),
            ids.len(),
            self.resting.len(),
            self.book.pools.len()
        );
    }

    fn rest(&mut self, id: u64) {
        if let Some(o) = self.book.orders.get(&id) {
            self.resting.entry(o.order.symbol.clone()).or_default().insert(id);
        }
    }

    /// Remove `id` from the resting orders and publish the interest when it changed.
    fn leave_resting(&mut self, id: u64) {
        let Some(symbol) = self.book.orders.get(&id).map(|o| o.order.symbol.clone()) else {
            return;
        };
        let Some(ids) = self.resting.get_mut(&symbol) else {
            return;
        };
        if ids.remove(&id) {
            if ids.is_empty() {
                self.resting.remove(&symbol);
            }
            self.publish_interest();
        }
    }

    fn publish_interest(&self) {
        let interest: Interest = self
            .resting
            .iter()
            .filter_map(|(symbol, ids)| {
                ids.iter()
                    .filter_map(|id| self.book.orders.get(id))
                    .map(|o| o.accepted_us)
                    .min()
                    .map(|t| (symbol.clone(), t))
            })
            .collect();
        self.interest_tx.send_if_modified(|cur| {
            if *cur == interest {
                false
            } else {
                *cur = interest;
                true
            }
        });
    }

    /// `quote_bar`: a day order rests for bars; an IOC/FOK order is decided at once.
    async fn arrange_bar_fill(&mut self, id: u64) {
        let Some(o) = self.book.orders.get_mut(&id) else {
            return;
        };
        if !o.is_active() || o.leaves() == 0 {
            return;
        }
        if o.is_day() {
            o.hold = Hold::AwaitBar;
            self.rest(id);
            self.publish_interest();
            return;
        }
        self.immediate_fill(id).await;
    }

    /// IOC/FOK on the latest complete bar of the symbol: its close decides, its pool (after what
    /// other orders took) bounds the quantity.
    async fn immediate_fill(&mut self, id: u64) {
        let Some(o) = self.book.orders.get(&id) else {
            return;
        };
        let side = o.order.side;
        let symbol = o.order.symbol.clone();
        let order = ImmediateOrder {
            side,
            px: o.order_px(),
            fok: o.order.tif == TimeInForce::Fok,
            qty: o.leaves(),
            lot: self.shared.lot_for(side),
        };
        let latest = self.latest_final.get(&symbol).copied();
        let used = latest.map_or(0, |b| {
            self.book
                .pools
                .get(&(symbol.clone(), b.end_us))
                .map_or(0, |u| u.of(side))
        });
        let qb = &self.shared.cfg.quote_bar;
        let max_age_us = i64::try_from(qb.ioc_max_bar_age_ms.saturating_mul(1_000)).unwrap_or(i64::MAX);
        let decision = bar_match::immediate(
            &order,
            latest.as_ref(),
            self.shared.now_us(),
            max_age_us,
            qb.volume_rule(),
            used,
        );
        match decision {
            Immediate::Fill { qty, px, bar_end_us } => {
                self.book.pools.entry((symbol, bar_end_us)).or_default().take(side, qty);
                self.apply_bar_fill(id, qty, px, bar_end_us).await;
                if self.book.orders.get(&id).is_some_and(|o| o.leaves() > 0) {
                    self.expire(id, IOC_REMAINDER).await;
                }
            }
            Immediate::Cancel(why) => self.expire(id, why.text()).await,
        }
    }

    /// One fill caused by a bar: `qty` at `px`, transaction time = the bar's end. A day order
    /// with a remainder keeps resting.
    async fn apply_bar_fill(&mut self, id: u64, qty: u64, px: Price, bar_end_us: i64) {
        let Some(o) = self.book.orders.get_mut(&id) else {
            return;
        };
        if !o.is_active() || o.leaves() == 0 || qty == 0 {
            return;
        }
        let qty = qty.min(o.leaves());
        o.cum_qty += qty;
        o.fills.push((px, qty));
        o.first_fill_done = true;
        o.last_bar_checked_us = o.last_bar_checked_us.max(bar_end_us);
        let leaves = o.leaves();
        o.status = if leaves == 0 {
            OrdStatus::Filled
        } else {
            OrdStatus::PartiallyFilled
        };
        if leaves == 0 {
            o.hold = Hold::None;
        }
        let o = &self.book.orders[&id];
        let er = self.exec(
            o,
            ReportSpec {
                exec_type: ExecType::Trade,
                ord_status: o.status,
                order_qty: o.order.qty,
                leaves_qty: leaves,
                last_qty: qty,
                last_px: Some(px),
                transact_time_us: Some(bar_end_us),
                ..ReportSpec::default()
            },
        );
        self.emit(EngineOutput::Exec(er)).await;
        if leaves == 0 {
            self.leave_resting(id);
        }
    }

    /// Bars of one symbol: each complete bar ending after the last processed one becomes the
    /// latest and is matched against the symbol's resting orders.
    async fn on_bars(&mut self, symbol: &str, mut bars: Vec<BarView>) {
        if !self.shared.quote_bar() {
            debug!(
                "sim.engine: bars.ignored market={} sym={symbol} rsn=\"fill_mode=instant\"",
                self.shared.rules.market()
            );
            return;
        }
        bars.sort_by_key(|b| b.end_us);
        for mut bar in bars {
            if !self.shared.cfg.quote_bar.final_only {
                bar.is_final = true;
            }
            if !bar.is_final {
                continue;
            }
            if self.processed_up_to.get(symbol).is_some_and(|t| bar.end_us <= *t) {
                debug!(
                    "sim.engine: bar.skipped market={} sym={symbol} end.us={} rsn=\"already processed\"",
                    self.shared.rules.market(),
                    bar.end_us
                );
                continue;
            }
            self.processed_up_to.insert(symbol.to_string(), bar.end_us);
            self.latest_final.insert(symbol.to_string(), bar);
            self.match_resting(symbol, &bar).await;
        }
    }

    /// Match one complete bar against the resting day orders of its trading day.
    async fn match_resting(&mut self, symbol: &str, bar: &BarView) {
        let Some(ids) = self.resting.get(symbol) else {
            return;
        };
        let day = self.shared.trading_day_of(bar.end_us);
        let orders: Vec<Resting> = ids
            .iter()
            .filter_map(|id| self.book.orders.get(id))
            .filter(|o| o.is_active() && o.hold == Hold::AwaitBar && o.trading_day.is_some() && o.trading_day == day)
            .map(|o| Resting {
                order_id: o.order.order_id,
                side: o.order.side,
                px: o.order_px(),
                accepted_us: o.accepted_us,
                leaves: o.leaves(),
                lot: self.shared.lot_for(o.order.side),
                last_bar_checked_us: o.last_bar_checked_us,
            })
            .collect();
        if orders.is_empty() {
            return;
        }
        let qb = &self.shared.cfg.quote_bar;
        let key = (symbol.to_string(), bar.end_us);
        let used = self.book.pools.get(&key).copied().unwrap_or_default();
        let (fills, used) = bar_match::match_bar(bar, qb.rule, qb.volume_rule(), used, &orders);
        debug!(
            "sim.engine: bar.matched market={} sym={symbol} end.us={} vol={} orders={} fills={}",
            self.shared.rules.market(),
            bar.end_us,
            bar.volume,
            orders.len(),
            fills.len()
        );
        if fills.is_empty() {
            return;
        }
        self.book.pools.insert(key, used);
        for f in fills {
            self.apply_bar_fill(f.order_id, f.qty, f.px, f.transact_time_us).await;
        }
    }

    /// Open day orders of `day` and earlier.
    fn day_orders_through(&self, past: impl Fn(NaiveDate) -> bool) -> Vec<u64> {
        self.book
            .orders
            .iter()
            .filter(|(_, o)| o.is_active() && o.is_day() && o.trading_day.is_some_and(&past))
            .map(|(id, _)| *id)
            .collect()
    }

    /// The quote service closed `day`'s session (its last bars were processed before this).
    async fn on_session_closed(&mut self, day: NaiveDate) {
        if !self.shared.quote_bar() {
            return;
        }
        let ids = self.day_orders_through(|d| d <= day);
        info!(
            "sim.engine: session.closed market={} day={day} day.expire.n={}",
            self.shared.rules.market(),
            ids.len()
        );
        for id in ids {
            self.expire(id, EXPIRED_AT_CLOSE).await;
        }
    }

    /// Day orders whose trading day reached `expire_deadline` without a session close expire.
    async fn check_expire_deadline(&mut self) {
        let Ok(local) = self.shared.params.local_time(self.shared.now()) else {
            return;
        };
        let today = self.shared.params.trading_date_at_local(local);
        let after_deadline = local.time() >= self.shared.cfg.quote_bar.expire_deadline;
        let ids = self.day_orders_through(|d| d < today || (d == today && after_deadline));
        if ids.is_empty() {
            return;
        }
        warn!(
            "sim.engine: day.expire.deadline market={} day={today} n={} rsn=\"no session close from the quote service\"",
            self.shared.rules.market(),
            ids.len()
        );
        for id in ids {
            self.expire(id, EXPIRED_AT_CLOSE).await;
        }
    }

    fn on_feed_status(&mut self, up: bool) {
        if self.feed_up == Some(up) {
            return;
        }
        self.feed_up = Some(up);
        if up {
            info!(
                "sim.engine: feed.up market={} resting.symbols={}",
                self.shared.rules.market(),
                self.resting.len()
            );
        } else {
            warn!(
                "sim.engine: feed.down market={} resting.symbols={} rsn=\"resting orders wait for bars\"",
                self.shared.rules.market(),
                self.resting.len()
            );
        }
    }

    fn exec(&self, o: &SimOrder, spec: ReportSpec) -> ExecReport {
        let er = ExecReport {
            exec_id: String::new(),
            order_id: o.order.order_id,
            full_account: o.order.full_account,
            client_order_id: spec.client_order_id.unwrap_or_else(|| o.order.client_order_id.clone()),
            orig_client_order_id: spec.orig_client_order_id,
            market: self.shared.rules.market(),
            exchange: o.exchange,
            symbol: o.order.symbol.clone(),
            side: o.order.side,
            ord_type: o.order.ord_type,
            tif: o.order.tif,
            exec_type: spec.exec_type,
            ord_status: spec.ord_status,
            order_qty: spec.order_qty,
            price: o.limit_price(),
            last_qty: spec.last_qty,
            last_px: spec.last_px,
            cum_qty: o.cum_qty,
            leaves_qty: spec.leaves_qty,
            avg_px: o.avg_px(),
            text: spec.text,
            ord_rej_reason: spec.ord_rej_reason,
            transact_time_us: spec.transact_time_us.unwrap_or_else(|| self.shared.now_us()),
        };
        debug!(
            "sim.engine: report market={} oid={} etyp={} ost={} cum={} leaves={}",
            er.market,
            er.order_id,
            er.exec_type.as_fix(),
            er.ord_status.as_fix(),
            er.cum_qty,
            er.leaves_qty
        );
        er
    }

    #[allow(clippy::too_many_arguments)]
    fn cancel_reject(
        &self,
        cl: &str,
        orig_cl: &str,
        orig_order_id: u64,
        full_account: kunlun_common::account_id::FullAccount,
        ord_status: OrdStatus,
        response_to: CxlRejResponseTo,
        reason: u16,
        text: String,
    ) -> CancelReject {
        CancelReject {
            order_id: orig_order_id,
            full_account,
            client_order_id: cl.to_string(),
            orig_client_order_id: orig_cl.to_string(),
            market: self.shared.rules.market(),
            ord_status,
            response_to,
            reason,
            text,
            transact_time_us: self.shared.now_us(),
        }
    }
}

/// Fields that vary while constructing a report.
struct ReportSpec {
    exec_type: ExecType,
    ord_status: OrdStatus,
    order_qty: u64,
    leaves_qty: u64,
    last_qty: u64,
    last_px: Option<Price>,
    text: Option<String>,
    ord_rej_reason: Option<u16>,
    client_order_id: Option<String>,
    orig_client_order_id: Option<String>,
    /// Tag 60; the current time when `None`
    transact_time_us: Option<i64>,
}

impl Default for ReportSpec {
    fn default() -> Self {
        Self {
            exec_type: ExecType::New,
            ord_status: OrdStatus::New,
            order_qty: 0,
            leaves_qty: 0,
            last_qty: 0,
            last_px: None,
            text: None,
            ord_rej_reason: None,
            client_order_id: None,
            orig_client_order_id: None,
            transact_time_us: None,
        }
    }
}
