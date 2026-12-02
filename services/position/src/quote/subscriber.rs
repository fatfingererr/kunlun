//! [`QuoteSubscriber`]: quotes pushed by the quote service (K18, subscriber `[quote] subscriber`),
//! built on the shared [`SubscriptionClient`]. The source of `[quote] source = "subscribe"`.
//!
//! ```text
//! engine ─watch─► PollList ─► subscription task ─set_desired(whole list)─► SubscriptionClient
//!                                                   ─[0x15] sync / add / remove─► quote service
//! quote service ─[0x16] bars and notices, answers with snapshots─► SubscriptionClient
//!   ─events in order─► subscription task ─► Board: one QuoteSnapshot per symbol
//!   ─► QuoteResponse ─subscribe()─► QuotePoller (filtered against the poll list) ─► engine quote lane
//!   └► the bars of the list's symbols (high, low, trading day) ─► QuoteUpdate.bars ─► engine quote lane
//! ```
//!
//! # Subscribed set
//!
//! The poll list is the subscribed set, every symbol without a catch-up start (only its current
//! value is wanted). It is declared once the engine has recovered (so the first request after a
//! restart is a `sync` of exactly the recovered list), and again whenever the list changes: a
//! symbol joining the list is added, a symbol leaving it is removed. A `sync` also follows every
//! new link, every restart of the quote service, a lost push, and every `[quote] resync_ms`.
//! Subscriptions last until they are removed: while this service is stopped the quote service
//! keeps fetching the symbols, and the first `sync` after the restart removes those that left the
//! list meanwhile.
//!
//! # From events to quotes
//!
//! | Event | Quotes handed to the engine |
//! |---|---|
//! | answer of a `sync` or `add` | its snapshots, as the quote service computes them (last, previous close, close, freshness deadline) |
//! | bars of a symbol | the newest bar: `last` = its close, `ts_us` = its end, the update's freshness deadline; the previous close of the service's snapshot of the same trading day (or the close of the day before); `close` when the bar is the complete last bar of the trading day's sessions |
//! | `market_state` | every known quote of the market again, fresh at least until the notice's deadline: prices stay marks through the lunch break, after the close and on non-trading days |
//! | `source_degraded` | every known quote of the market again, reported `stale`: marks fall back to the last trade at once; the next bars make them fresh again |
//! | `symbol_unknown`, unknown symbols of an answer | the symbol reported unknown |
//! | `session_closed`, `non_trading_day`, `source_recovered`, `shutting_down`, link changes, refusals | shown by the administration interface and logged |
//! | `calendar` (with `[calendar] source = "quote"`) | none: the trading calendar of the target day is replaced ([`PositionCalendar::apply`]) |
//!
//! With `[calendar] source = "quote"` every control request declares the `calendar` feature: the
//! quote service answers with its trading calendar (delivered right after the answer) and pushes
//! every change of it; the client delivers a calendar only when it differs from the last one.
//! While the quote service has no calendar it sends none, and the cached calendar or the holiday
//! file stays in use.
//!
//! A bar older than the quote already known (a correction of an earlier bar) does not replace
//! it. While the link is down nothing changes: each quote stays fresh until its deadline, then
//! marks fall back to the last trade. Every bar revision reaches the engine once (the client
//! drops repeats).
//!
//! # Bars
//!
//! Besides the quote of its newest bar, every bar of a symbol on the list (its high and low, its
//! end, and the trading day of its start, [`crate::bars::day_bar`]) goes straight to the engine's
//! quote lane ([`QuoteUpdate::bars`]), corrections of earlier bars included: the engine keeps the
//! latest version of each bar for the symbol's price range of the day
//! ([`crate::engine::actor::Engine::apply_bars`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::position::SymbolKey;
use kunlun_common::quote::client::{
    AckReport, DesiredSet, SubscriptionClient, SubscriptionEvent, SubscriptionSettings,
};
use kunlun_common::quote::cna::{CnaBarUpdate, CNA_BAR_PERIOD_S, CNA_MARKET};
use kunlun_common::quote::sub::{ControlOp, MarketEvent, MarketPhase, Notice, QuoteRefusal, FEATURE_CALENDAR};
use kunlun_common::quote::{QuoteResponse, QuoteSnapshot, QuoteStatus, QuoteSymbol};
use kunlun_common::uds_mux_protocol::SHARD_ID_NONE;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::poll_list::PollList;
use super::{QuoteError, QuoteSource, QuoteUpdate};
use crate::config::PositionConfig;
use crate::engine::actor::{micros, Clock};
use crate::engine::mark::DayBar;
use crate::metrics::PositionMetrics;
use crate::targets::PositionCalendar;

/// Quote answers that may wait for the poller.
pub const PUSH_LANE_CAPACITY: usize = 64;

/// What the subscription knows about one market.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarketView {
    /// Trading state as last announced (a notice or an answer's schedule).
    pub state: MarketPhase,
    /// Freshness deadline of the market's prices as last announced.
    pub fresh_until_us: Option<i64>,
    /// Effective fetch cycle (seconds) of the market.
    pub cycle_s: Option<u32>,
    /// Why the market's data source is failing, while it is.
    pub degraded: Option<String>,
    /// Latest trading day announced closed.
    pub session_closed_day: Option<u32>,
    /// Latest day announced as not a trading day.
    pub non_trading_day: Option<u32>,
}

/// Quotes and states of the subscription; the subscription task updates it, the administration
/// interface reads it.
#[derive(Debug, Default)]
pub struct Board {
    /// Parameters of every market (the session table tells the last bar of a trading day).
    params: BTreeMap<Market, MarketParams>,
    /// Symbols of the poll list.
    desired: BTreeSet<QuoteSymbol>,
    /// Latest quote of every subscribed symbol.
    latest: BTreeMap<QuoteSymbol, QuoteSnapshot>,
    /// The subscriber's set at the quote service, as last answered.
    active: BTreeSet<QuoteSymbol>,
    /// Symbols the quote service does not know (code 0) or refused (catalog code).
    refused: BTreeMap<QuoteSymbol, u32>,
    /// Every market the service reported on.
    markets: BTreeMap<u8, MarketView>,
    /// The quote service announced a planned stop and has not answered since.
    paused: bool,
    /// The quote service refused the whole request (code and text), until it answers again.
    refusal: Option<String>,
    /// Engine time of the last answer.
    last_answer_us: Option<i64>,
    /// Engine time of the last market events.
    last_events_us: Option<i64>,
    /// The trading calendar the quote service's calendars replace (`[calendar] source = "quote"`).
    calendar: Option<Arc<PositionCalendar>>,
}

impl Board {
    /// Empty board for markets with `params`.
    pub fn new(params: BTreeMap<Market, MarketParams>) -> Self {
        Self {
            params,
            ..Self::default()
        }
    }

    /// Hand every calendar the quote service delivers to `calendar`.
    pub fn follow_calendar(&mut self, calendar: Arc<PositionCalendar>) {
        self.calendar = Some(calendar);
    }

    /// A trading calendar of the quote service: it replaces the calendar of the target day.
    fn on_calendar(&self, snapshot: &CalendarSnapshot) {
        match &self.calendar {
            Some(c) => {
                c.apply(snapshot);
            }
            None => debug!(
                "position.calendar: ignored version={} rsn=\"[calendar] source is not quote\"",
                snapshot.version
            ),
        }
    }

    /// The symbols of the poll list; quotes and refusals of other symbols are forgotten.
    pub fn set_desired(&mut self, desired: BTreeSet<QuoteSymbol>) {
        self.latest.retain(|s, _| desired.contains(s));
        self.refused.retain(|s, _| desired.contains(s));
        self.desired = desired;
    }

    /// Latest quote of `sym`.
    pub fn quote(&self, sym: &QuoteSymbol) -> Option<&QuoteSnapshot> {
        self.latest.get(sym)
    }

    /// What the board shows of `market`.
    pub fn market(&self, market: u8) -> Option<&MarketView> {
        self.markets.get(&market)
    }

    /// Subscription state of `sym`: `unknown` (the service does not know it), `refused` (with
    /// the catalog code), `active` (subscribed), or `pending` (on the list, not answered yet).
    pub fn symbol_state(&self, sym: &QuoteSymbol) -> (&'static str, Option<u32>) {
        match self.refused.get(sym) {
            Some(0) => ("unknown", None),
            Some(code) => ("refused", Some(*code)),
            None if self.active.contains(sym) => ("active", None),
            None => ("pending", None),
        }
    }

    /// Whether `end_us` ends the last session of its trading day in `market` (the bar whose
    /// close is the official close).
    fn closes_the_day(&self, market: Market, end_us: i64) -> bool {
        let Some(params) = self.params.get(&market) else {
            return false;
        };
        let Some(last) = params.sessions.iter().map(|w| w.end).max() else {
            return false;
        };
        DateTime::<Utc>::from_timestamp_micros(end_us)
            .and_then(|t| params.local_time(t).ok())
            .is_some_and(|local| local.time() == last)
    }

    /// The quote of the newest bar of `u`, with the previous close and close it implies; `None`
    /// for an update without bars.
    pub fn bar_quote(&self, u: &CnaBarUpdate) -> Option<QuoteSnapshot> {
        let bar = u.latest()?;
        let mut q = u.to_snapshot(None)?;
        q.fresh_until_us = q.fresh_until_us.filter(|t| *t > 0);
        if let Some(known) = self.latest.get(&q.symbol()) {
            if known.trading_day == q.trading_day {
                q.prev_close.clone_from(&known.prev_close);
            } else if known.trading_day < q.trading_day {
                q.prev_close.clone_from(&known.close);
            }
        }
        if bar.is_final && self.closes_the_day(Market::CnA, bar.bar_end_us) {
            q.close = Some(bar.close.clone());
        }
        Some(q)
    }

    /// Keep `q` as the latest quote of its symbol unless it is invalid, not on the list, or older
    /// than the one known; returns whether it was kept (and added to `out`).
    fn keep(&mut self, mut q: QuoteSnapshot, out: &mut BTreeMap<QuoteSymbol, QuoteSnapshot>) -> bool {
        let sym = q.symbol();
        if !self.desired.contains(&sym) {
            return false;
        }
        if let Err(e) = q.validate() {
            debug!("position.quote: quote.invalid sym={} err=\"{e}\"", q.symbol);
            return false;
        }
        if self
            .latest
            .get(&sym)
            .is_some_and(|known| (q.trading_day, q.ts_us) < (known.trading_day, known.ts_us))
        {
            return false;
        }
        q.fresh_until_us = q.fresh_until_us.filter(|t| *t > 0);
        self.latest.insert(sym.clone(), q.clone());
        out.insert(sym, q);
        true
    }

    /// An answer of the quote service: the subscribed set, refusals, market schedules, and the
    /// snapshots it carries; returns the quotes for the engine.
    pub fn on_answer(&mut self, a: &AckReport, now_us: i64) -> QuoteResponse {
        self.last_answer_us = Some(now_us);
        self.paused = false;
        self.refusal = None;
        self.active = a.active.iter().cloned().collect();
        // A sync answer lists every refusal again; only changes are logged.
        let before = if a.op == ControlOp::Sync {
            std::mem::take(&mut self.refused)
        } else {
            self.refused.clone()
        };
        let mut unknown = Vec::new();
        for s in &a.unknown {
            self.refused.insert(s.clone(), 0);
            if before.get(s) != Some(&0) {
                warn!("position.quote: symbol.unknown market={} sym={} hint=\"the quote service does not know it; its mark comes from trades\"", s.market, s.symbol);
            }
            unknown.push(s.clone());
        }
        for r in &a.rejected {
            let sym = r.symbol();
            self.refused.insert(sym.clone(), r.code);
            if before.get(&sym) != Some(&r.code) {
                if QuoteRefusal::from_code(r.code) == Some(QuoteRefusal::MarketNotServed) {
                    info!("position.quote: symbol.refused market={} sym={} code={} hint=\"market not served by the quote service; its mark comes from trades\"", r.market, r.symbol, r.code);
                } else {
                    warn!(
                        "position.quote: symbol.refused market={} sym={} code={} hint=\"its mark comes from trades\"",
                        r.market, r.symbol, r.code
                    );
                }
            }
        }
        for s in &a.removed {
            info!(
                "position.quote: symbol.removed market={} sym={} rsn=\"no longer on the poll list\"",
                s.market, s.symbol
            );
        }
        for sch in &a.schedules {
            let view = self.markets.entry(sch.market).or_default();
            view.state = sch.state;
            view.cycle_s = Some(sch.cycle_s);
            view.fresh_until_us = Some(sch.fresh_until_us).filter(|t| *t > 0);
            if sch.session_closed_day.is_some() {
                view.session_closed_day = sch.session_closed_day;
            }
        }
        let mut out = BTreeMap::new();
        for q in &a.snapshots {
            let mut q = q.clone();
            // A degraded source stays degraded until its next bars: a snapshot repeats the bars
            // already known, so its quote stays stale and the mark keeps falling back to trades.
            if self.markets.get(&q.market).is_some_and(|m| m.degraded.is_some()) {
                q.status = QuoteStatus::Stale;
            }
            self.keep(q, &mut out);
        }
        QuoteResponse {
            quotes: out.into_values().collect(),
            unknown,
            ..QuoteResponse::default()
        }
    }

    /// The 5-minute bars of `events` of the symbols on the list, each with the trading day of its
    /// start ([`crate::bars::day_bar`]); a bar that is not a price range is left out.
    pub fn bars_of(&self, events: &[MarketEvent]) -> Vec<DayBar> {
        let Some(params) = self.params.get(&Market::CnA) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for ev in events {
            let MarketEvent::Cna(u) = ev else {
                continue;
            };
            if u.period_s != CNA_BAR_PERIOD_S
                || !self.desired.contains(&QuoteSymbol {
                    market: CNA_MARKET,
                    symbol: u.symbol.clone(),
                })
            {
                continue;
            }
            let sym = SymbolKey::new(Market::CnA, &u.symbol);
            out.extend(
                u.bars
                    .iter()
                    .filter_map(|b| crate::bars::day_bar(&sym, params, u.period_s, b)),
            );
        }
        out
    }

    /// Market events in delivery order; returns the quotes for the engine (the latest one per
    /// symbol).
    pub fn on_events(&mut self, events: Vec<MarketEvent>, now_us: i64) -> QuoteResponse {
        self.last_events_us = Some(now_us);
        let mut out = BTreeMap::new();
        let mut unknown = Vec::new();
        for ev in events {
            match ev {
                MarketEvent::Cna(u) => {
                    if let Some(q) = self.bar_quote(&u) {
                        if self.keep(q, &mut out) {
                            // Bars come from fetches that work.
                            self.markets.entry(CNA_MARKET).or_default().degraded = None;
                        }
                    }
                }
                MarketEvent::Notice { notice } => self.on_notice(notice, &mut out, &mut unknown),
                MarketEvent::Calendar { calendar } => self.on_calendar(&calendar),
                MarketEvent::Instruments { .. } | MarketEvent::Unknown => {}
            }
        }
        QuoteResponse {
            quotes: out.into_values().collect(),
            unknown,
            ..QuoteResponse::default()
        }
    }

    /// Every known quote of `market`, changed by `f`, again in `out`.
    fn resend(
        &mut self,
        market: u8,
        out: &mut BTreeMap<QuoteSymbol, QuoteSnapshot>,
        f: impl Fn(&mut QuoteSnapshot),
    ) -> usize {
        let mut n = 0;
        for (sym, q) in self.latest.iter_mut().filter(|(s, _)| s.market == market) {
            f(q);
            out.insert(sym.clone(), q.clone());
            n += 1;
        }
        n
    }

    fn on_notice(
        &mut self,
        notice: Notice,
        out: &mut BTreeMap<QuoteSymbol, QuoteSnapshot>,
        unknown: &mut Vec<QuoteSymbol>,
    ) {
        match notice {
            Notice::MarketState {
                market,
                state,
                fresh_until_us,
            } => {
                let view = self.markets.entry(market).or_default();
                view.state = state;
                view.fresh_until_us = Some(fresh_until_us).filter(|t| *t > 0);
                let n = if fresh_until_us > 0 {
                    self.resend(market, out, |q| {
                        q.fresh_until_us = Some(q.fresh_until_us.map_or(fresh_until_us, |t| t.max(fresh_until_us)));
                    })
                } else {
                    0
                };
                info!("position.quote: market.state market={market} state={state:?} fresh.until.us={fresh_until_us} quotes={n}");
            }
            Notice::SourceDegraded {
                market,
                reason,
                until_us,
            } => {
                self.markets.entry(market).or_default().degraded = Some(reason.clone());
                let n = self.resend(market, out, |q| q.status = QuoteStatus::Stale);
                warn!(
                    "position.quote: source.degraded market={market} until.us={until_us} quotes={n} rsn=\"{reason}\" hint=\"marks fall back to the last trade until the next bars\""
                );
            }
            Notice::SourceRecovered { market } => {
                self.markets.entry(market).or_default().degraded = None;
                info!("position.quote: source.recovered market={market}");
            }
            Notice::SymbolUnknown { market, symbol } => {
                let sym = QuoteSymbol { market, symbol };
                if self.desired.contains(&sym) {
                    if self.refused.insert(sym.clone(), 0) != Some(0) {
                        warn!("position.quote: symbol.unknown market={market} sym={} hint=\"the quote service does not know it; its mark comes from trades\"", sym.symbol);
                    }
                    unknown.push(sym);
                }
            }
            Notice::SessionClosed { market, trading_day } => {
                self.markets.entry(market).or_default().session_closed_day = Some(trading_day);
                info!("position.quote: session.closed market={market} day={trading_day}");
            }
            Notice::NonTradingDay { market, trading_day } => {
                self.markets.entry(market).or_default().non_trading_day = Some(trading_day);
                info!("position.quote: non.trading.day market={market} day={trading_day}");
            }
            Notice::ShuttingDown => {
                self.paused = true;
                warn!("position.quote: service.stopping hint=\"the quote service announced a planned stop; quotes stay fresh until their deadlines\"");
            }
            Notice::Unknown => {}
        }
    }
}

/// The subscription as the administration interface sees it.
#[derive(Clone)]
pub struct SubscriptionHandle {
    client: SubscriptionClient,
    board: Arc<Mutex<Board>>,
    addr: String,
}

fn lock(board: &Mutex<Board>) -> MutexGuard<'_, Board> {
    board.lock().unwrap_or_else(|p| p.into_inner())
}

impl SubscriptionHandle {
    /// Link, counters and market states.
    pub fn status(&self) -> Value {
        let st = self.client.status();
        let b = lock(&self.board);
        let markets: Vec<Value> = b
            .markets
            .iter()
            .map(|(m, v)| {
                json!({
                    "market": m,
                    "state": v.state,
                    "fresh_until_us": v.fresh_until_us,
                    "cycle_s": v.cycle_s,
                    "degraded": v.degraded,
                    "session_closed_day": v.session_closed_day,
                    "non_trading_day": v.non_trading_day,
                })
            })
            .collect();
        json!({
            "subscriber": self.client.subscriber(),
            "addr": self.addr,
            "instance": self.client.instance(),
            "link_up": st.link_up,
            "synced": st.synced,
            "paused": b.paused,
            "refusal": b.refusal,
            "server_epoch": st.server_epoch,
            "next_push_seq": st.next_push_seq,
            "desired": st.desired,
            "active": st.active,
            "held": st.held,
            "syncs": st.syncs,
            "gaps": st.gaps,
            "dropped_pushes": st.dropped_pushes,
            "last_error": st.last_error,
            "last_answer_us": b.last_answer_us,
            "last_events_us": b.last_events_us,
            "markets": markets,
        })
    }

    /// Subscription state of `sym` (`active`, `pending`, `unknown`, or `refused` with its code).
    pub fn symbol(&self, sym: &QuoteSymbol) -> Value {
        let (state, code) = lock(&self.board).symbol_state(sym);
        match code {
            Some(code) => json!({ "state": state, "code": code }),
            None => json!({ "state": state }),
        }
    }
}

/// The source of `[quote] source = "subscribe"`.
pub struct QuoteSubscriber {
    handle: SubscriptionHandle,
    pushes: Mutex<Option<mpsc::Receiver<QuoteResponse>>>,
}

impl QuoteSubscriber {
    /// Start the subscription client (K18 channel `position_quote` to `[quote] addr`) and the
    /// task that keeps the subscribed set equal to the poll list published on `list` and turns
    /// the events into quotes, handing the pushed bars to `bars` (the engine's quote lane). With
    /// `calendar` the client declares the `calendar` feature and every calendar it delivers
    /// replaces it. Returns the source and its tasks (abort them on shutdown). Must run inside a
    /// Tokio runtime.
    pub fn start(
        cfg: &PositionConfig,
        list: watch::Receiver<Arc<PollList>>,
        metrics: Arc<PositionMetrics>,
        clock: Clock,
        calendar: Option<Arc<PositionCalendar>>,
        bars: Option<mpsc::Sender<QuoteUpdate>>,
    ) -> (Self, Vec<JoinHandle<()>>) {
        let q = &cfg.quote;
        let settings = SubscriptionSettings {
            subscriber: q.subscriber.clone(),
            addr: q.addr.clone(),
            resync_ms: q.resync_ms,
            request_timeout_ms: q.request_timeout_ms,
            event_capacity: 1_024,
        };
        let channel = cfg.quote_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let features = if calendar.is_some() {
            vec![FEATURE_CALENDAR.to_string()]
        } else {
            Vec::new()
        };
        let (client, events, mut tasks) = SubscriptionClient::start_with_features(settings, features, channel);
        let mut b = Board::new(cfg.all_market_params());
        if let Some(c) = &calendar {
            b.follow_calendar(c.clone());
        }
        let board = Arc::new(Mutex::new(b));
        let (tx, rx) = mpsc::channel(PUSH_LANE_CAPACITY);
        info!(
            "position.quote: subscription.start addr=\"{}\" subscriber={} resync.ms={} timeout.ms={} symbols={} calendar={}",
            q.addr,
            q.subscriber,
            q.resync_ms,
            q.request_timeout_ms,
            list.borrow().len(),
            calendar.is_some()
        );
        let handle = SubscriptionHandle {
            client: client.clone(),
            board: board.clone(),
            addr: q.addr.clone(),
        };
        let task = SubscriptionTask {
            client,
            board,
            out: tx,
            bars,
            metrics,
            clock,
            was_up: false,
        };
        tasks.push(tokio::spawn(task.run(events, list)));
        (
            Self {
                handle,
                pushes: Mutex::new(Some(rx)),
            },
            tasks,
        )
    }

    /// The subscription, for the administration interface.
    pub fn handle(&self) -> SubscriptionHandle {
        self.handle.clone()
    }
}

#[async_trait]
impl QuoteSource for QuoteSubscriber {
    fn name(&self) -> &'static str {
        "subscribe"
    }

    /// The latest quotes the subscription received (nothing is requested from the service).
    async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
        let b = lock(&self.handle.board);
        let mut resp = QuoteResponse::default();
        for s in symbols {
            match b.quote(s) {
                Some(q) => resp.quotes.push(q.clone()),
                None if b.symbol_state(s).0 == "unknown" => resp.unknown.push(s.clone()),
                None => {}
            }
        }
        Ok(resp)
    }

    fn subscribe(&self) -> Option<mpsc::Receiver<QuoteResponse>> {
        self.pushes.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn polls(&self) -> bool {
        false
    }
}

/// The desired set of `list`: every symbol, without a catch-up start.
pub fn desired_of(list: &PollList) -> DesiredSet {
    list.symbols().into_iter().map(|s| (s, None)).collect()
}

struct SubscriptionTask {
    client: SubscriptionClient,
    board: Arc<Mutex<Board>>,
    out: mpsc::Sender<QuoteResponse>,
    /// The engine's quote lane, for the pushed bars.
    bars: Option<mpsc::Sender<QuoteUpdate>>,
    metrics: Arc<PositionMetrics>,
    clock: Clock,
    /// Whether the quote service answered at least once (a failure before that is the wait for
    /// the first connection, not an outage).
    was_up: bool,
}

impl SubscriptionTask {
    async fn run(mut self, mut events: mpsc::Receiver<SubscriptionEvent>, mut list: watch::Receiver<Arc<PollList>>) {
        let current = list.borrow_and_update().clone();
        self.declare(&current);
        loop {
            let open = tokio::select! {
                r = list.changed() => {
                    if r.is_ok() {
                        let current = list.borrow_and_update().clone();
                        self.declare(&current);
                    }
                    r.is_ok()
                }
                ev = events.recv() => match ev {
                    Some(ev) => self.on_event(ev).await,
                    None => false,
                },
            };
            if !open {
                break;
            }
        }
        PositionMetrics::set(&self.metrics.quote_subscription_up, 0);
        info!(
            "position.quote: subscription.stopped subscriber={}",
            self.client.subscriber()
        );
    }

    fn declare(&self, list: &PollList) {
        let desired = desired_of(list);
        lock(&self.board).set_desired(desired.keys().cloned().collect());
        self.client.set_desired(desired);
    }

    /// One client event; `false` once the poller is gone.
    async fn on_event(&mut self, ev: SubscriptionEvent) -> bool {
        let now = micros((self.clock)());
        let resp = match ev {
            SubscriptionEvent::Ack(a) => lock(&self.board).on_answer(&a, now),
            SubscriptionEvent::Events(evs) => {
                let (bars, resp) = {
                    let mut b = lock(&self.board);
                    (b.bars_of(&evs), b.on_events(evs, now))
                };
                if let (Some(tx), false) = (&self.bars, bars.is_empty()) {
                    if tx
                        .send(QuoteUpdate {
                            bars,
                            ..QuoteUpdate::default()
                        })
                        .await
                        .is_err()
                    {
                        return false;
                    }
                }
                resp
            }
            SubscriptionEvent::Link { up, reason } => {
                PositionMetrics::set(&self.metrics.quote_subscription_up, u64::from(up));
                if up {
                    self.was_up = true;
                    info!(
                        "position.quote: subscription.up subscriber={}",
                        self.client.subscriber()
                    );
                } else if !self.was_up {
                    info!("position.quote: subscription.waiting subscriber={} rsn=\"{reason}\" hint=\"the quote service has not answered yet; retried until it does\"", self.client.subscriber());
                } else {
                    warn!(
                        "position.quote: subscription.down subscriber={} rsn=\"{reason}\" hint=\"quotes stay fresh until their deadlines, then marks fall back to the last trade\"",
                        self.client.subscriber()
                    );
                }
                return true;
            }
            SubscriptionEvent::Refused(f) => {
                let text = format!("E{:04} {}", f.code, f.text);
                let mut b = lock(&self.board);
                if b.refusal.as_deref() != Some(text.as_str()) {
                    warn!("position.quote: subscription.refused subscriber={} code={} text=\"{}\" hint=\"check [registry.subscribers] of kunlun-quote\"", self.client.subscriber(), f.code, f.text);
                }
                b.refusal = Some(text);
                return true;
            }
        };
        if resp.quotes.is_empty() && resp.unknown.is_empty() {
            return true;
        }
        self.out.send(resp).await.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::quote::cna::CnaBar;
    use kunlun_common::quote::sub::{MarketSchedule, Rejected};

    /// 2026-10-30 11:25 Shanghai.
    const T1125: i64 = 1_793_330_700_000_000;
    /// 2026-10-30 11:30 Shanghai.
    const T1130: i64 = 1_793_331_000_000_000;
    /// 2026-10-30 15:00 Shanghai.
    const T1500: i64 = 1_793_343_600_000_000;
    /// 2026-10-30 13:10:30 Shanghai.
    const T1310: i64 = 1_793_337_030_000_000;
    const DAY_US: i64 = 86_400_000_000;

    fn sym(s: &str) -> QuoteSymbol {
        QuoteSymbol {
            market: 2,
            symbol: s.into(),
        }
    }

    fn board(symbols: &[&str]) -> Board {
        let mut b = Board::new(
            Market::ALL
                .into_iter()
                .map(|m| (m, MarketParams::default_for(m)))
                .collect(),
        );
        b.set_desired(symbols.iter().map(|s| sym(s)).collect());
        b
    }

    fn bar(end: i64, close: &str, is_final: bool, rev: u32) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: close.into(),
            high: close.into(),
            low: close.into(),
            close: close.into(),
            volume: 100,
            is_final,
            rev,
        }
    }

    fn cna(symbol: &str, day: u32, bars: Vec<CnaBar>, fresh_until_us: i64) -> MarketEvent {
        MarketEvent::Cna(CnaBarUpdate {
            symbol: symbol.into(),
            period_s: 300,
            trading_day: day,
            bars,
            fetched_us: 1,
            source: "file".into(),
            fresh_until_us,
        })
    }

    fn snapshot(symbol: &str, day: u32, last: &str, prev: &str, ts: i64, until: i64) -> QuoteSnapshot {
        QuoteSnapshot {
            market: 2,
            symbol: symbol.into(),
            trading_day: day,
            last: Some(last.into()),
            prev_close: Some(prev.into()),
            ts_us: ts,
            status: QuoteStatus::Normal,
            fresh_until_us: Some(until),
            bar_end_us: Some(ts),
            period_s: Some(300),
            bar_final: Some(true),
            ..QuoteSnapshot::default()
        }
    }

    fn answer(op: ControlOp, snapshots: Vec<QuoteSnapshot>) -> AckReport {
        AckReport {
            op,
            server_epoch: 1,
            epoch_changed: false,
            active: snapshots.iter().map(QuoteSnapshot::symbol).collect(),
            removed: Vec::new(),
            unknown: Vec::new(),
            rejected: Vec::new(),
            snapshots,
            schedules: Vec::new(),
        }
    }

    fn lasts(r: &QuoteResponse) -> Vec<(String, Option<String>, Option<i64>, QuoteStatus)> {
        r.quotes
            .iter()
            .map(|q| (q.symbol.clone(), q.last.clone(), q.fresh_until_us, q.status))
            .collect()
    }

    #[test]
    fn bars_become_quotes_with_the_previous_close_of_their_day() {
        let mut b = board(&["600519", "000001"]);
        // The answer of the sync: the service's snapshot, with its previous close.
        let r = b.on_answer(
            &answer(
                ControlOp::Sync,
                vec![snapshot(
                    "600519",
                    20261030,
                    "1700.00",
                    "1690.00",
                    T1125,
                    T1125 + 600_000_000,
                )],
            ),
            5,
        );
        assert_eq!(
            lasts(&r),
            vec![(
                "600519".into(),
                Some("1700.00".into()),
                Some(T1125 + 600_000_000),
                QuoteStatus::Normal
            )]
        );
        assert_eq!(b.symbol_state(&sym("600519")), ("active", None));
        assert_eq!(b.symbol_state(&sym("000001")), ("pending", None));
        // A pushed bar: last = its close, ts = its end, the update's deadline, the day's previous close.
        let r = b.on_events(
            vec![cna(
                "600519",
                20261030,
                vec![bar(T1130, "1702.50", false, 1)],
                T1130 + 330_000_000,
            )],
            6,
        );
        let q = &r.quotes[0];
        assert_eq!(
            (q.last.as_deref(), q.ts_us, q.bar_end_us, q.bar_final, q.fresh_until_us),
            (
                Some("1702.50"),
                T1130,
                Some(T1130),
                Some(false),
                Some(T1130 + 330_000_000)
            )
        );
        assert_eq!((q.prev_close.as_deref(), q.close.as_deref()), (Some("1690.00"), None));
        // A correction of an earlier bar does not replace the newer quote.
        let r = b.on_events(
            vec![cna(
                "600519",
                20261030,
                vec![bar(T1125, "1699.00", true, 2)],
                T1130 + 330_000_000,
            )],
            7,
        );
        assert!(r.quotes.is_empty());
        assert_eq!(b.quote(&sym("600519")).unwrap().last.as_deref(), Some("1702.50"));
        // The same bar completing replaces it; several updates of one symbol give one quote.
        let r = b.on_events(
            vec![
                cna(
                    "600519",
                    20261030,
                    vec![bar(T1130, "1703.00", false, 2)],
                    T1130 + 330_000_000,
                ),
                cna(
                    "600519",
                    20261030,
                    vec![bar(T1130, "1703.50", true, 3)],
                    T1130 + 330_000_000,
                ),
            ],
            8,
        );
        assert_eq!(
            lasts(&r),
            vec![(
                "600519".into(),
                Some("1703.50".into()),
                Some(T1130 + 330_000_000),
                QuoteStatus::Normal
            )]
        );
        // Bars of a symbol not on the list, and updates without bars, give nothing.
        assert!(b
            .on_events(
                vec![
                    cna("601318", 20261030, vec![bar(T1130, "45.00", true, 1)], 1),
                    cna("000001", 20261030, vec![], 1)
                ],
                9
            )
            .quotes
            .is_empty());
        // A deadline of 0 is no deadline.
        let r = b.on_events(vec![cna("000001", 20261030, vec![bar(T1130, "12.30", true, 1)], 0)], 10);
        assert_eq!(r.quotes[0].fresh_until_us, None);
        assert_eq!(r.quotes[0].prev_close, None, "no previous close known yet");
        assert_eq!(b.symbol_state(&sym("000001")), ("pending", None));
    }

    #[test]
    fn the_bars_of_the_list_go_to_the_ranges_with_the_day_of_their_start() {
        let b = board(&["600519"]);
        let mut hl = bar(T1130, "1702.50", false, 1);
        hl.high = "1705.00".into();
        hl.low = "1698.00".into();
        let mut broken = bar(T1500, "1710.00", true, 1);
        broken.low = "1720.00".into();
        let events = vec![
            cna(
                "600519",
                20261030,
                vec![bar(T1125, "1700.00", true, 2), hl, broken],
                T1310,
            ),
            cna("601318", 20261030, vec![bar(T1130, "45.00", true, 1)], T1310),
            MarketEvent::notice(Notice::SourceRecovered { market: 2 }),
        ];
        let px = |s: &str| s.parse::<kunlun_common::market::Price>().unwrap();
        let sym = SymbolKey::new(Market::CnA, "600519");
        // Bars of symbols off the list and bars that are not a range are left out; a correction
        // of an earlier bar is kept (the engine keeps its latest version).
        assert_eq!(
            b.bars_of(&events),
            vec![
                DayBar {
                    sym: sym.clone(),
                    trading_day: 20261030,
                    end_us: T1125,
                    high: px("1700.00"),
                    low: px("1700.00")
                },
                DayBar {
                    sym: sym.clone(),
                    trading_day: 20261030,
                    end_us: T1130,
                    high: px("1705.00"),
                    low: px("1698.00")
                }
            ]
        );
        // The first bar of a day belongs to the day it starts in: 09:35 Shanghai of Monday.
        let monday = T1500 + 3 * DAY_US - 19_500_000_000;
        let first = b.bars_of(&[cna("600519", 20261102, vec![bar(monday, "1720.00", false, 1)], monday)]);
        assert_eq!(first.iter().map(|d| d.trading_day).collect::<Vec<_>>(), vec![20261102]);
        // Bars of another period are not 5-minute bars.
        let mut other = cna("600519", 20261030, vec![bar(T1130, "1700.00", true, 1)], T1310);
        if let MarketEvent::Cna(u) = &mut other {
            u.period_s = 60;
        }
        assert!(b.bars_of(&[other]).is_empty());
    }

    #[test]
    fn the_last_bar_of_the_day_is_the_close_and_the_next_day_starts_from_it() {
        let mut b = board(&["600519"]);
        b.on_answer(
            &answer(
                ControlOp::Sync,
                vec![snapshot("600519", 20261030, "1700.00", "1690.00", T1125, T1310)],
            ),
            1,
        );
        // A forming 15:00 bar is not the close yet.
        let r = b.on_events(
            vec![cna(
                "600519",
                20261030,
                vec![bar(T1500, "1710.00", false, 1)],
                T1500 + DAY_US,
            )],
            2,
        );
        assert_eq!(r.quotes[0].close, None);
        let r = b.on_events(
            vec![cna(
                "600519",
                20261030,
                vec![
                    bar(T1500 - 300_000_000, "1709.00", true, 1),
                    bar(T1500, "1711.00", true, 2),
                ],
                T1500 + DAY_US,
            )],
            3,
        );
        assert_eq!(
            (r.quotes[0].close.as_deref(), r.quotes[0].prev_close.as_deref()),
            (Some("1711.00"), Some("1690.00"))
        );
        // The first bar of the next trading day carries that close as its previous close.
        // Monday 2026-11-02 09:35 Shanghai.
        let next = T1500 + 3 * DAY_US - 19_500_000_000;
        let r = b.on_events(
            vec![cna(
                "600519",
                20261102,
                vec![bar(next, "1720.00", false, 1)],
                next + 600_000_000,
            )],
            4,
        );
        assert_eq!(
            (
                r.quotes[0].trading_day,
                r.quotes[0].prev_close.as_deref(),
                r.quotes[0].close.as_deref()
            ),
            (20261102, Some("1711.00"), None)
        );
        // A quote of an earlier trading day never replaces it.
        assert!(b
            .on_answer(
                &answer(
                    ControlOp::Sync,
                    vec![snapshot(
                        "600519",
                        20261030,
                        "1711.00",
                        "1690.00",
                        T1500,
                        T1500 + DAY_US
                    )]
                ),
                5
            )
            .quotes
            .is_empty());
    }

    #[test]
    fn market_states_extend_freshness_and_a_degraded_source_makes_quotes_stale() {
        let mut b = board(&["600519", "000001"]);
        b.on_answer(
            &answer(
                ControlOp::Sync,
                vec![
                    snapshot("600519", 20261030, "1700.00", "1690.00", T1130, T1130 + 330_000_000),
                    snapshot("000001", 20261030, "12.30", "12.00", T1130, T1310 + 1),
                ],
            ),
            1,
        );
        // Lunch break: every quote of the market is fresh at least until the notice's deadline.
        let r = b.on_events(
            vec![MarketEvent::notice(Notice::MarketState {
                market: 2,
                state: MarketPhase::Break,
                fresh_until_us: T1310,
            })],
            2,
        );
        assert_eq!(
            lasts(&r),
            vec![
                (
                    "000001".into(),
                    Some("12.30".into()),
                    Some(T1310 + 1),
                    QuoteStatus::Normal
                ),
                (
                    "600519".into(),
                    Some("1700.00".into()),
                    Some(T1310),
                    QuoteStatus::Normal
                )
            ],
            "a later deadline of its own is kept"
        );
        assert_eq!(
            b.market(2).map(|m| (m.state, m.fresh_until_us)),
            Some((MarketPhase::Break, Some(T1310)))
        );
        // Notices of another market leave these quotes alone.
        assert!(b
            .on_events(
                vec![MarketEvent::notice(Notice::MarketState {
                    market: 1,
                    state: MarketPhase::Closed,
                    fresh_until_us: T1310 + DAY_US
                })],
                3
            )
            .quotes
            .is_empty());
        // The data source fails: the quotes are handed again as stale.
        let degraded = Notice::SourceDegraded {
            market: 2,
            reason: "HTTP 456".into(),
            until_us: T1310,
        };
        let r = b.on_events(vec![MarketEvent::notice(degraded)], 4);
        assert!(
            r.quotes.iter().all(|q| q.status == QuoteStatus::Stale) && r.quotes.len() == 2,
            "{r:?}"
        );
        assert_eq!(b.market(2).unwrap().degraded.as_deref(), Some("HTTP 456"));
        // Recovered: nothing changes until the next bars, which are fresh again.
        assert!(b
            .on_events(vec![MarketEvent::notice(Notice::SourceRecovered { market: 2 })], 5)
            .quotes
            .is_empty());
        assert_eq!(b.market(2).unwrap().degraded, None);
        let r = b.on_events(
            vec![cna(
                "600519",
                20261030,
                vec![bar(T1310 - 600_000_000, "1701.00", false, 1)],
                T1310 + 600_000_000,
            )],
            6,
        );
        assert_eq!(
            lasts(&r),
            vec![(
                "600519".into(),
                Some("1701.00".into()),
                Some(T1310 + 600_000_000),
                QuoteStatus::Normal
            )]
        );
    }

    #[test]
    fn a_degraded_source_keeps_the_snapshots_of_a_sync_stale_until_its_next_bars() {
        let mut b = board(&["600519"]);
        let snap = || snapshot("600519", 20261030, "1700.00", "1690.00", T1125, T1310);
        b.on_answer(&answer(ControlOp::Sync, vec![snap()]), 1);
        let degraded = Notice::SourceDegraded {
            market: 2,
            reason: "HTTP 456".into(),
            until_us: T1310,
        };
        let r = b.on_events(vec![MarketEvent::notice(degraded)], 2);
        assert_eq!(r.quotes[0].status, QuoteStatus::Stale);
        // The reconciling sync repeats the bar already known: the quote stays stale.
        let r = b.on_answer(&answer(ControlOp::Sync, vec![snap()]), 3);
        assert_eq!(
            lasts(&r),
            vec![("600519".into(), Some("1700.00".into()), Some(T1310), QuoteStatus::Stale)]
        );
        // The next bars come from a fetch that works: fresh again, and so are later snapshots.
        let r = b.on_events(
            vec![cna("600519", 20261030, vec![bar(T1130, "1701.00", true, 1)], T1310)],
            4,
        );
        assert_eq!(r.quotes[0].status, QuoteStatus::Normal);
        assert_eq!(b.market(2).unwrap().degraded, None);
        let later = snapshot("600519", 20261030, "1701.00", "1690.00", T1130, T1310);
        let r = b.on_answer(&answer(ControlOp::Sync, vec![later]), 5);
        assert_eq!(r.quotes[0].status, QuoteStatus::Normal);
    }

    #[test]
    fn unknown_and_refused_symbols_and_the_set_at_the_service() {
        let eur = QuoteSymbol {
            market: 1,
            symbol: "EURUSD".into(),
        };
        let mut b = board(&["600519", "699999"]);
        b.set_desired([sym("600519"), sym("699999"), eur.clone()].into_iter().collect());
        let mut a = answer(ControlOp::Sync, vec![]);
        a.active = vec![sym("600519"), sym("699999")];
        a.unknown = vec![sym("699999")];
        a.rejected = vec![Rejected::new(&eur, QuoteRefusal::MarketNotServed)];
        a.schedules = vec![MarketSchedule {
            market: 2,
            cycle_s: 300,
            bar_period_s: 300,
            state: MarketPhase::Open,
            fresh_until_us: T1310,
            session_closed_day: Some(20261029),
        }];
        let r = b.on_answer(&a, 1);
        assert_eq!(r.unknown, vec![sym("699999")]);
        assert_eq!(b.symbol_state(&sym("699999")), ("unknown", None));
        assert_eq!(b.symbol_state(&eur), ("refused", Some(4007)));
        assert_eq!(b.symbol_state(&sym("600519")), ("active", None));
        let m = b.market(2).unwrap();
        assert_eq!(
            (m.state, m.cycle_s, m.fresh_until_us, m.session_closed_day),
            (MarketPhase::Open, Some(300), Some(T1310), Some(20261029))
        );
        // A symbol the source turns out not to know.
        let r = b.on_events(
            vec![MarketEvent::notice(Notice::SymbolUnknown {
                market: 2,
                symbol: "600519".into(),
            })],
            2,
        );
        assert_eq!(r.unknown, vec![sym("600519")]);
        assert_eq!(b.symbol_state(&sym("600519")), ("unknown", None));
        // The next sync answer starts over.
        let mut a = answer(ControlOp::Sync, vec![]);
        a.active = vec![sym("600519")];
        b.on_answer(&a, 3);
        assert_eq!(b.symbol_state(&sym("600519")), ("active", None));
        assert_eq!(b.symbol_state(&sym("699999")), ("pending", None));
        // Leaving the list forgets the symbol's quote.
        b.on_events(
            vec![cna("600519", 20261030, vec![bar(T1130, "1700.00", true, 1)], T1310)],
            4,
        );
        assert!(b.quote(&sym("600519")).is_some());
        b.set_desired(BTreeSet::from([sym("000001")]));
        assert!(b.quote(&sym("600519")).is_none());
        // A planned stop is shown until the service answers again.
        b.on_events(vec![MarketEvent::notice(Notice::ShuttingDown), MarketEvent::Unknown], 5);
        assert!(b.paused);
        b.on_answer(&answer(ControlOp::Sync, vec![]), 6);
        assert!(!b.paused);
        assert_eq!((b.last_answer_us, b.last_events_us), (Some(6), Some(5)));
    }

    #[test]
    fn calendars_replace_the_calendar_of_the_target_day_and_give_no_quotes() {
        use kunlun_common::market::trading_calendar::cache::CalendarCache;
        use kunlun_common::market::trading_calendar::sha256_of;
        use kunlun_common::market::TradingCalendar;

        let d = |m, day| chrono::NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let holidays = vec![d(11, 11)];
        let snapshot = CalendarSnapshot {
            market: "cna".into(),
            version: 4,
            sha256: sha256_of(&holidays, &[]),
            years: vec![2026],
            holidays,
            provisional: vec![],
            overrides: vec![],
            as_of_us: 1,
        };
        // Without a calendar to follow the event is ignored.
        let mut b = board(&["600519"]);
        assert!(b
            .on_events(vec![MarketEvent::calendar(snapshot.clone())], 1)
            .quotes
            .is_empty());
        let tmp = tempfile::tempdir().unwrap();
        let cal = Arc::new(PositionCalendar::start(
            None,
            Some(CalendarCache::new(tmp.path().join("calendar"))),
        ));
        b.follow_calendar(cal.clone());
        let r = b.on_events(
            vec![
                MarketEvent::calendar(snapshot),
                cna("600519", 20261030, vec![bar(T1130, "1700.00", true, 1)], T1310),
            ],
            2,
        );
        assert_eq!(r.quotes.len(), 1, "only the bar is a quote");
        assert_eq!(cal.version(), Some(4));
        assert!(!cal.calendar().is_trading_day(Market::CnA, d(11, 11)));
    }

    #[test]
    fn the_desired_set_is_the_poll_list() {
        let list = PollList {
            entries: ["600519", "000001"]
                .iter()
                .map(|s| super::super::poll_list::PollEntry {
                    sym: kunlun_common::position::SymbolKey::new(Market::CnA, s),
                    held: true,
                    traded: false,
                    watchlist: false,
                    instrument: false,
                })
                .collect(),
        };
        let d = desired_of(&list);
        assert_eq!(
            d.into_iter().collect::<Vec<_>>(),
            vec![(sym("000001"), None), (sym("600519"), None)]
        );
        assert!(desired_of(&PollList::default()).is_empty());
    }
}
