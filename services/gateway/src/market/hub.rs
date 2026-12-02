//! [`MarketHub`]: every connection's market-data subscriptions, the reference count of each symbol
//! across connections, the latest value of each symbol, and the fan-out of what kunlun-quote
//! pushes. Everything is in memory; nothing outlives the process.
//!
//! ```text
//! connection ─subscribe / unsubscribe / close─► MarketHub ─desired set (symbols with refs > 0)─► K22
//!      ▲                                          │   0 → 1: the symbol joins the set (quote `add`)
//!      └──── Outbox (answers; latest per symbol) ◄┘   1 → 0: it leaves the set (quote `remove`)
//! K22 events (answers, bars, notices) ─on_event─► Latest ─one encoded frame per symbol─► every subscriber
//! ```
//!
//! # Subscriptions
//!
//! - A subscription belongs to one connection. Connections of the same account are independent;
//!   a symbol stays subscribed at kunlun-quote while at least one connection has it.
//! - Items are checked locally: only A-shares (market 2) with a six-digit symbol are accepted
//!   (`market_not_supported`, `unknown_symbol` otherwise); a connection holds at most
//!   `max_symbols_per_connection` symbols (`connection_limit` for the rest). Subscribing a symbol
//!   again changes nothing but answers with its current value again; unsubscribing a symbol the
//!   connection does not have lists it as `not_subscribed`.
//! - The answer ([`SubscribeResponse`]) is queued first, then the current value of every accepted
//!   symbol, then (while kunlun-quote is unavailable) a notice saying so. They are queued while the
//!   hub is locked, so a value pushed meanwhile can only follow them.
//! - A closed connection loses every subscription; symbols whose count drops to zero leave the
//!   desired set together.
//!
//! # Values
//!
//! The latest value of a symbol is its newest bar as a [`MarketData`]: prices of the bar, the
//! update's freshness deadline, the previous close of its trading day (from kunlun-quote's
//! snapshots, else the close of the last bar of the day before), and the market's state. Every
//! bar of a pushed update is passed on in order: the final value of a bar that a newer bar
//! already follows is sent as a correction of that bar (so a closed bar never keeps its last
//! forming value), while it does not replace the newest bar as the symbol's latest value; an
//! older bar that is not final is stale and dropped. Market notices change the values of every symbol
//! of the market (state and freshness) and are passed on as [`MarketNotice`]s to the connections
//! subscribing in that market. A lost link to kunlun-quote (or a refusal) is announced to every
//! subscribing connection as `source_degraded` with the text `quote unavailable`, its return as
//! `source_recovered`; local subscriptions keep working meanwhile. A published version of the
//! instrument master (`MarketEvent::Instruments`, pushed only while the link declares the
//! `instruments` feature) is announced to every logged-in connection, subscribing or not, as
//! [`MarketNoticeKind::InstrumentsUpdated`] ([`InstrumentsHead::market_notice`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use kunlun_common::instrument::InstrumentsHead;
use kunlun_common::market::{Market, Price};
use kunlun_common::quote::client::{AckReport, DesiredSet, SubscriptionEvent};
use kunlun_common::quote::cna::CnaBarUpdate;
use kunlun_common::quote::sub::{ControlOp, MarketEvent, MarketPhase, Notice, QuoteRefusal};
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::wire::client::{
    Downstream, MarketData, MarketItem, MarketNotice, MarketNoticeKind, MarketRejectReason, MarketState,
    MarketSubscribe, MarketUnsubscribe, RejectedItem, SubscribeResponse,
};
use tracing::{debug, info, warn};

use crate::session::Outbox;

/// Text of the notice sent while kunlun-quote cannot be reached.
pub const QUOTE_UNAVAILABLE_TEXT: &str = "quote unavailable";
/// Text of the notice sent when kunlun-quote answers again.
pub const QUOTE_AVAILABLE_TEXT: &str = "quote available";
/// Text of the notice about a symbol the data source does not know.
pub const UNKNOWN_SYMBOL_TEXT: &str = "the data source does not know this symbol";

/// Counters and gauges of the market-data side, written to the periodic stats line.
#[derive(Debug, Default)]
pub struct MarketMetrics {
    /// Logged-in connections on a market-enabled relay.
    pub connections: AtomicI64,
    /// Symbols subscribed, summed over connections.
    pub connection_subscriptions: AtomicI64,
    /// Symbols at least one connection subscribes (the desired set at kunlun-quote).
    pub symbols: AtomicI64,
    /// Symbols whose count went from 0 to 1.
    pub refs_add_total: AtomicU64,
    /// Symbols whose count went from 1 to 0.
    pub refs_remove_total: AtomicU64,
    /// 1 while kunlun-quote answers, else 0.
    pub quote_link_up: AtomicI64,
    /// Values and notices queued for connections.
    pub push_frames: AtomicU64,
    /// Values replaced by a newer one before they were written.
    pub conflated: AtomicU64,
    /// Market-data requests received.
    pub requests: AtomicU64,
    /// Market-data requests answered with a Reject.
    pub rejects: AtomicU64,
}

impl MarketMetrics {
    fn inc(c: &AtomicU64) {
        c.fetch_add(1, Ordering::Relaxed);
    }

    /// One line of `key=value` pairs.
    pub fn summary(&self) -> String {
        let g = |c: &AtomicI64| c.load(Ordering::Relaxed);
        let c = |c: &AtomicU64| c.load(Ordering::Relaxed);
        format!(
            "market_connections={} market_connection_subscriptions={} market_symbols={} market_refs_add_total={} market_refs_remove_total={} market_quote_link_up={} market_push_frames={} market_conflated={} market_requests={} market_rejects={}",
            g(&self.connections),
            g(&self.connection_subscriptions),
            g(&self.symbols),
            c(&self.refs_add_total),
            c(&self.refs_remove_total),
            g(&self.quote_link_up),
            c(&self.push_frames),
            c(&self.conflated),
            c(&self.requests),
            c(&self.rejects)
        )
    }

    /// Count one request.
    pub fn request(&self) {
        Self::inc(&self.requests);
    }

    /// Count one rejected request.
    pub fn reject(&self) {
        Self::inc(&self.rejects);
    }
}

/// One subscribing connection.
struct Conn {
    outbox: Arc<Outbox>,
    symbols: BTreeSet<MarketItem>,
}

/// The latest value of a symbol and its encoded frame.
struct Latest {
    data: MarketData,
    frame: Bytes,
}

/// What the hub knows about one market.
#[derive(Debug, Default, Clone, Copy)]
struct MarketView {
    phase: MarketPhase,
    degraded: bool,
}

impl MarketView {
    fn state(&self) -> u8 {
        if self.degraded {
            return MarketState::SourceDegraded.as_u8();
        }
        match self.phase {
            MarketPhase::Open => MarketState::Open.as_u8(),
            MarketPhase::Break => MarketState::Break.as_u8(),
            MarketPhase::Closed => MarketState::Closed.as_u8(),
            MarketPhase::NonTrading => MarketState::NonTrading.as_u8(),
            MarketPhase::Unknown => 0,
        }
    }
}

#[derive(Default)]
struct HubState {
    conns: HashMap<u64, Conn>,
    /// Connections of every symbol with at least one.
    refs: BTreeMap<MarketItem, BTreeSet<u64>>,
    latest: BTreeMap<MarketItem, Latest>,
    /// Previous close of a symbol's trading day, as kunlun-quote's snapshots report it.
    prev_close: BTreeMap<MarketItem, (u32, Price)>,
    /// Symbols kunlun-quote does not know or refused, with the reason text.
    unknown: BTreeMap<MarketItem, String>,
    markets: BTreeMap<Market, MarketView>,
    /// Whether kunlun-quote answers (`None` until the first outcome).
    available: Option<bool>,
    /// The desired set last handed to K22.
    published: Option<BTreeSet<MarketItem>>,
}

/// Publishes the desired set to K22.
pub type Publish = Box<dyn Fn(DesiredSet) + Send + Sync>;

/// Subscriptions of every connection and the values of every subscribed symbol.
pub struct MarketHub {
    max_symbols: usize,
    publish: Publish,
    state: Mutex<HubState>,
    /// Counters and gauges.
    pub metrics: MarketMetrics,
}

impl std::fmt::Debug for MarketHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarketHub")
            .field("max_symbols", &self.max_symbols)
            .finish_non_exhaustive()
    }
}

/// Why `item` cannot be subscribed, checked locally.
pub fn verdict(item: &MarketItem) -> Option<MarketRejectReason> {
    if item.market != Market::CnA {
        return Some(MarketRejectReason::MarketNotSupported);
    }
    let b = item.symbol.as_bytes();
    if b.len() != 6 || !b.iter().all(u8::is_ascii_digit) {
        return Some(MarketRejectReason::UnknownSymbol);
    }
    None
}

fn frame_of(msg: Downstream) -> Option<Bytes> {
    match msg.to_frame() {
        Ok(f) => Some(Bytes::from(f)),
        Err(e) => {
            warn!(
                "gateway.market: encode.failed msg_type=0x{:02X} err=\"{e}\"",
                msg.msg_type().as_u8()
            );
            None
        }
    }
}

fn notice(
    market: Option<Market>,
    kind: MarketNoticeKind,
    state: u8,
    symbol: &str,
    until_us: i64,
    text: &str,
) -> Option<Bytes> {
    frame_of(Downstream::MarketNotice(MarketNotice {
        market,
        kind: kind.as_u8(),
        state,
        symbol: symbol.to_string(),
        until_us,
        text: text.to_string(),
    }))
}

fn item_of(q: &QuoteSymbol) -> Option<MarketItem> {
    Market::from_u8(q.market).map(|m| MarketItem::new(m, q.symbol.clone()))
}

fn quote_symbol(item: &MarketItem) -> QuoteSymbol {
    QuoteSymbol {
        market: item.market.as_u8(),
        symbol: item.symbol.clone(),
    }
}

impl MarketHub {
    /// Hub allowing `max_symbols` symbols per connection; `publish` receives the desired set
    /// whenever it changes.
    pub fn new(max_symbols: usize, publish: impl Fn(DesiredSet) + Send + Sync + 'static) -> Self {
        Self {
            max_symbols,
            publish: Box::new(publish),
            state: Mutex::new(HubState::default()),
            metrics: MarketMetrics::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Hand the current desired set to K22 even when it did not change (at startup: the empty
    /// set, which unsubscribes whatever an earlier run of the gateway left at kunlun-quote).
    pub fn publish_now(&self) {
        let mut st = self.lock();
        st.published = None;
        self.publish_changes(&mut st);
    }

    fn publish_changes(&self, st: &mut HubState) {
        let desired: BTreeSet<MarketItem> = st.refs.keys().cloned().collect();
        let total: usize = st.conns.values().map(|c| c.symbols.len()).sum();
        self.metrics
            .connection_subscriptions
            .store(i64::try_from(total).unwrap_or(i64::MAX), Ordering::Relaxed);
        self.metrics
            .symbols
            .store(i64::try_from(desired.len()).unwrap_or(i64::MAX), Ordering::Relaxed);
        if st.published.as_ref() == Some(&desired) {
            return;
        }
        (self.publish)(desired.iter().map(|i| (quote_symbol(i), None)).collect());
        st.published = Some(desired);
    }

    /// A connection logged in.
    pub fn attach(&self, conn: u64, outbox: &Arc<Outbox>) {
        let mut st = self.lock();
        st.conns.entry(conn).or_insert_with(|| Conn {
            outbox: outbox.clone(),
            symbols: BTreeSet::new(),
        });
        self.metrics
            .connections
            .store(i64::try_from(st.conns.len()).unwrap_or(i64::MAX), Ordering::Relaxed);
    }

    /// A connection ended: every subscription of it ends.
    pub fn close(&self, conn: u64) {
        let mut st = self.lock();
        let Some(c) = st.conns.remove(&conn) else {
            return;
        };
        for item in &c.symbols {
            self.unref(&mut st, item, conn);
        }
        self.metrics
            .connections
            .store(i64::try_from(st.conns.len()).unwrap_or(i64::MAX), Ordering::Relaxed);
        if !c.symbols.is_empty() {
            debug!("gateway.market: conn.closed conn={conn} symbols={}", c.symbols.len());
        }
        self.publish_changes(&mut st);
    }

    fn add_ref(&self, st: &mut HubState, item: &MarketItem, conn: u64) {
        let set = st.refs.entry(item.clone()).or_default();
        if set.is_empty() {
            MarketMetrics::inc(&self.metrics.refs_add_total);
            debug!(
                "gateway.market: symbol.first market={} sym={}",
                item.market.as_str(),
                item.symbol
            );
        }
        set.insert(conn);
    }

    fn unref(&self, st: &mut HubState, item: &MarketItem, conn: u64) {
        if let Some(set) = st.refs.get_mut(item) {
            set.remove(&conn);
            if set.is_empty() {
                st.refs.remove(item);
                MarketMetrics::inc(&self.metrics.refs_remove_total);
                debug!(
                    "gateway.market: symbol.last market={} sym={}",
                    item.market.as_str(),
                    item.symbol
                );
            }
        }
    }

    /// Answer a subscribe request of `conn`: the answer and the current values are queued on
    /// `outbox`. Returns `false` when the outbox backlog is full (the connection should end).
    pub fn subscribe(&self, conn: u64, outbox: &Arc<Outbox>, req: &MarketSubscribe) -> bool {
        let mut st = self.lock();
        let mut rejected: Vec<RejectedItem> = Vec::new();
        let mut accepted: Vec<MarketItem> = Vec::new();
        for item in &req.items {
            if accepted.contains(item) || rejected.iter().any(|r| r.item == *item) {
                continue;
            }
            match verdict(item) {
                Some(reason) => rejected.push(RejectedItem {
                    item: item.clone(),
                    reason: reason.as_u8(),
                }),
                None => accepted.push(item.clone()),
            }
        }
        let old = st.conns.get(&conn).map(|c| c.symbols.clone()).unwrap_or_default();
        let mut next: BTreeSet<MarketItem> = if req.replace { BTreeSet::new() } else { old.clone() };
        let mut kept = Vec::new();
        for item in accepted {
            if !next.contains(&item) {
                if next.len() >= self.max_symbols {
                    rejected.push(RejectedItem {
                        item,
                        reason: MarketRejectReason::ConnectionLimit.as_u8(),
                    });
                    continue;
                }
                next.insert(item.clone());
            }
            kept.push(item);
        }
        let added: Vec<MarketItem> = next.difference(&old).cloned().collect();
        let removed: Vec<MarketItem> = old.difference(&next).cloned().collect();
        st.conns
            .entry(conn)
            .or_insert_with(|| Conn {
                outbox: outbox.clone(),
                symbols: BTreeSet::new(),
            })
            .symbols = next.clone();
        for item in &added {
            self.add_ref(&mut st, item, conn);
        }
        for item in &removed {
            self.unref(&mut st, item, conn);
        }
        // The answer carries the current values; a pending older value is superseded.
        outbox.forget(&removed);
        outbox.forget(&kept);
        let mut frames = Vec::new();
        frames.extend(frame_of(Downstream::SubscribeResponse(SubscribeResponse {
            request_id: req.request_id,
            status: 0,
            active: next.iter().cloned().collect(),
            rejected,
        })));
        for item in &kept {
            if let Some(l) = st.latest.get(item) {
                frames.push(l.frame.clone());
            }
            if let Some(text) = st.unknown.get(item) {
                frames.extend(notice(
                    Some(item.market),
                    MarketNoticeKind::SymbolUnknown,
                    0,
                    &item.symbol,
                    0,
                    text,
                ));
            }
        }
        if st.available == Some(false) && !kept.is_empty() {
            frames.extend(notice(
                None,
                MarketNoticeKind::SourceDegraded,
                MarketState::SourceDegraded.as_u8(),
                "",
                0,
                QUOTE_UNAVAILABLE_TEXT,
            ));
        }
        let ok = outbox.push_control(frames);
        debug!(
            "gateway.market: subscribe conn={conn} request_id={} replace={} active={} added={} removed={}",
            req.request_id,
            req.replace,
            next.len(),
            added.len(),
            removed.len()
        );
        self.publish_changes(&mut st);
        ok
    }

    /// Answer an unsubscribe request of `conn` on `outbox`. Returns `false` when the outbox
    /// backlog is full.
    pub fn unsubscribe(&self, conn: u64, outbox: &Arc<Outbox>, req: &MarketUnsubscribe) -> bool {
        let mut st = self.lock();
        let old = st.conns.get(&conn).map(|c| c.symbols.clone()).unwrap_or_default();
        let mut rejected: Vec<RejectedItem> = Vec::new();
        let removed: Vec<MarketItem> = if req.all {
            old.iter().cloned().collect()
        } else {
            let mut out = Vec::new();
            for item in &req.items {
                if old.contains(item) {
                    if !out.contains(item) {
                        out.push(item.clone());
                    }
                } else if !rejected.iter().any(|r| r.item == *item) {
                    rejected.push(RejectedItem {
                        item: item.clone(),
                        reason: MarketRejectReason::NotSubscribed.as_u8(),
                    });
                }
            }
            out
        };
        let next: BTreeSet<MarketItem> = old.iter().filter(|i| !removed.contains(i)).cloned().collect();
        if let Some(c) = st.conns.get_mut(&conn) {
            c.symbols = next.clone();
        }
        for item in &removed {
            self.unref(&mut st, item, conn);
        }
        outbox.forget(&removed);
        let ok = outbox.push_control(frame_of(Downstream::SubscribeResponse(SubscribeResponse {
            request_id: req.request_id,
            status: 0,
            active: next.iter().cloned().collect(),
            rejected,
        })));
        debug!(
            "gateway.market: unsubscribe conn={conn} request_id={} all={} active={} removed={}",
            req.request_id,
            req.all,
            next.len(),
            removed.len()
        );
        self.publish_changes(&mut st);
        ok
    }

    /// The symbols `conn` subscribes.
    pub fn symbols_of(&self, conn: u64) -> Vec<MarketItem> {
        self.lock()
            .conns
            .get(&conn)
            .map(|c| c.symbols.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Every symbol with its number of subscribing connections.
    pub fn refs(&self) -> Vec<(MarketItem, usize)> {
        self.lock().refs.iter().map(|(i, c)| (i.clone(), c.len())).collect()
    }

    /// The latest value of `item`.
    pub fn latest(&self, item: &MarketItem) -> Option<MarketData> {
        self.lock().latest.get(item).map(|l| l.data.clone())
    }

    /// Whether kunlun-quote answers (`None` until the first outcome).
    pub fn available(&self) -> Option<bool> {
        self.lock().available
    }

    /// One event of the K22 subscription client.
    pub fn on_event(&self, ev: SubscriptionEvent) {
        let mut st = self.lock();
        match ev {
            SubscriptionEvent::Ack(a) => {
                self.set_available(&mut st, true, "");
                self.on_ack(&mut st, &a);
            }
            SubscriptionEvent::Events(events) => {
                for ev in events {
                    match ev {
                        MarketEvent::Cna(u) => self.on_bars(&mut st, &u),
                        MarketEvent::Notice { notice } => self.on_notice(&mut st, notice),
                        MarketEvent::Instruments { head } => self.on_instruments(&st, &head),
                        MarketEvent::Calendar { .. } | MarketEvent::Unknown => {}
                    }
                }
            }
            SubscriptionEvent::Link { up, reason } => {
                if up {
                    self.set_available(&mut st, true, "");
                } else {
                    self.set_available(&mut st, false, &reason);
                }
            }
            SubscriptionEvent::Refused(f) => {
                let reason = format!("E{:04} {}", f.code, f.text);
                self.set_available(&mut st, false, &reason);
            }
        }
    }

    fn set_available(&self, st: &mut HubState, up: bool, reason: &str) {
        let before = st.available;
        if before == Some(up) {
            return;
        }
        st.available = Some(up);
        self.metrics.quote_link_up.store(i64::from(up), Ordering::Relaxed);
        if up {
            info!("gateway.market: quote.available");
            if before == Some(false) {
                if let Some(f) = notice(None, MarketNoticeKind::SourceRecovered, 0, "", 0, QUOTE_AVAILABLE_TEXT) {
                    self.notify_all(st, None, &f);
                }
            }
        } else {
            if before.is_none() {
                info!("gateway.market: quote.unavailable rsn=\"{reason}\" hint=\"kunlun-quote has not answered yet; subscriptions are kept locally and sent once it answers\"");
            } else {
                warn!("gateway.market: quote.unavailable rsn=\"{reason}\" hint=\"subscriptions are kept locally and synchronised once kunlun-quote answers again\"");
            }
            if let Some(f) = notice(
                None,
                MarketNoticeKind::SourceDegraded,
                MarketState::SourceDegraded.as_u8(),
                "",
                0,
                QUOTE_UNAVAILABLE_TEXT,
            ) {
                self.notify_all(st, None, &f);
            }
        }
    }

    fn on_ack(&self, st: &mut HubState, a: &AckReport) {
        // Every answer carries each market's state: a state change whose notice was lost is
        // applied here.
        for sch in a.schedules.iter().filter(|s| s.state != MarketPhase::Unknown) {
            if let Some(m) = Market::from_u8(sch.market) {
                let view = st.markets.entry(m).or_default();
                let before = view.state();
                view.phase = sch.state;
                let code = view.state();
                if code != before {
                    self.restate(st, m, |d| d.state = code);
                }
            }
        }
        // Values kunlun-quote no longer has for this gateway are dropped.
        let active: BTreeSet<MarketItem> = a.active.iter().filter_map(item_of).collect();
        let keep = |st: &HubState, i: &MarketItem| st.refs.contains_key(i) || active.contains(i);
        let drop_latest: Vec<MarketItem> = st.latest.keys().filter(|i| !keep(st, i)).cloned().collect();
        for i in drop_latest {
            st.latest.remove(&i);
            st.prev_close.remove(&i);
        }
        for q in &a.snapshots {
            let Some(item) = item_of(&q.symbol()) else {
                continue;
            };
            let Some(pc) = q.prev_close.as_deref().and_then(|s| Price::from_str(s).ok()) else {
                continue;
            };
            st.prev_close.insert(item.clone(), (q.trading_day, pc));
            let Some(l) = st.latest.get(&item) else {
                continue;
            };
            if l.data.trading_day == q.trading_day && l.data.prev_close != Some(pc) {
                let data = MarketData {
                    prev_close: Some(pc),
                    ..l.data.clone()
                };
                self.store(st, item, data);
            }
        }
        // Unknown and refused symbols: a sync answer lists all of them again; only symbols not
        // known as such before are announced.
        let before = if a.op == ControlOp::Sync {
            std::mem::take(&mut st.unknown)
        } else {
            st.unknown.clone()
        };
        let mut newly = Vec::new();
        let refused = a.rejected.iter().map(|r| {
            let text = match QuoteRefusal::from_code(r.code) {
                Some(QuoteRefusal::MarketNotServed) => "the market is not served".to_string(),
                _ => format!("refused by the quote service (E{:04})", r.code),
            };
            (r.symbol(), text)
        });
        let unknown = a.unknown.iter().map(|s| (s.clone(), UNKNOWN_SYMBOL_TEXT.to_string()));
        for (s, text) in unknown.chain(refused) {
            if let Some(item) = item_of(&s) {
                if !before.contains_key(&item) && !newly.contains(&item) {
                    newly.push(item.clone());
                }
                st.unknown.insert(item, text);
            }
        }
        for item in newly {
            info!(
                "gateway.market: symbol.unknown market={} sym={}",
                item.market.as_str(),
                item.symbol
            );
            let text = st.unknown.get(&item).cloned().unwrap_or_default();
            if let Some(f) = notice(
                Some(item.market),
                MarketNoticeKind::SymbolUnknown,
                0,
                &item.symbol,
                0,
                &text,
            ) {
                self.notify_symbol(st, &item, &f);
            }
        }
    }

    /// The previous close of `item` for a bar of `day`.
    fn prev_close_for(st: &HubState, item: &MarketItem, day: u32) -> Option<Price> {
        if let Some((d, p)) = st.prev_close.get(item) {
            if *d == day {
                return Some(*p);
            }
        }
        let known = st.latest.get(item)?;
        if known.data.trading_day == day {
            known.data.prev_close
        } else if known.data.trading_day < day && known.data.is_final {
            Some(known.data.close)
        } else {
            None
        }
    }

    fn on_bars(&self, st: &mut HubState, u: &CnaBarUpdate) {
        let item = MarketItem::new(Market::CnA, u.symbol.clone());
        let Ok(period_s) = u16::try_from(u.period_s) else {
            warn!("gateway.market: bar.invalid sym={} period_s={}", u.symbol, u.period_s);
            return;
        };
        // The bars are in ascending order: a final value of the previous bar comes before the
        // first value of the next one.
        for bar in &u.bars {
            let prices = match bar.prices() {
                Ok(p) => p,
                Err(e) => {
                    warn!(
                        "gateway.market: bar.invalid sym={} end.us={} err=\"{e}\"",
                        u.symbol, bar.bar_end_us
                    );
                    continue;
                }
            };
            let older = st
                .latest
                .get(&item)
                .is_some_and(|l| (u.trading_day, bar.bar_end_us) < (l.data.trading_day, l.data.bar_end_us));
            if older && !bar.is_final {
                continue;
            }
            // Bars come from fetches that work.
            let view = st.markets.entry(Market::CnA).or_default();
            view.degraded = false;
            let state = view.state();
            let data = MarketData {
                market: Market::CnA,
                symbol: u.symbol.clone(),
                trading_day: u.trading_day,
                period_s,
                bar_end_us: bar.bar_end_us,
                open: prices.open,
                high: prices.high,
                low: prices.low,
                close: prices.close,
                volume: bar.volume,
                is_final: bar.is_final,
                prev_close: Self::prev_close_for(st, &item, u.trading_day),
                fresh_until_us: u.fresh_until_us,
                state,
            };
            if older {
                self.send(st, &item, &data);
            } else {
                self.store(st, item.clone(), data);
            }
        }
    }

    /// Queue `data` for every subscriber of `item`; returns its frame.
    fn send(&self, st: &HubState, item: &MarketItem, data: &MarketData) -> Option<Bytes> {
        let frame = frame_of(Downstream::MarketData(data.clone()))?;
        if let Some(conns) = st.refs.get(item) {
            for id in conns {
                if let Some(c) = st.conns.get(id) {
                    MarketMetrics::inc(&self.metrics.push_frames);
                    if c.outbox.put_data(item, data.bar_end_us, frame.clone()) {
                        MarketMetrics::inc(&self.metrics.conflated);
                    }
                }
            }
        }
        Some(frame)
    }

    /// Keep `data` as the latest value of `item` and queue it for every subscriber.
    fn store(&self, st: &mut HubState, item: MarketItem, data: MarketData) {
        let Some(frame) = self.send(st, &item, &data) else {
            return;
        };
        st.latest.insert(item, Latest { data, frame });
    }

    /// Change every value of `market` with `f` and queue the changed ones again.
    fn restate(&self, st: &mut HubState, market: Market, f: impl Fn(&mut MarketData)) {
        let items: Vec<MarketItem> = st.latest.keys().filter(|i| i.market == market).cloned().collect();
        for item in items {
            let Some(l) = st.latest.get(&item) else {
                continue;
            };
            let mut data = l.data.clone();
            f(&mut data);
            if data != l.data {
                self.store(st, item, data);
            }
        }
    }

    fn on_notice(&self, st: &mut HubState, n: Notice) {
        match n {
            Notice::MarketState {
                market,
                state,
                fresh_until_us,
            } => {
                let Some(m) = Market::from_u8(market) else {
                    return;
                };
                let view = st.markets.entry(m).or_default();
                view.phase = state;
                let code = view.state();
                info!(
                    "gateway.market: market.state market={} state={state:?} fresh.until.us={fresh_until_us}",
                    m.as_str()
                );
                self.restate(st, m, |d| {
                    d.state = code;
                    if fresh_until_us > 0 {
                        d.fresh_until_us = d.fresh_until_us.max(fresh_until_us);
                    }
                });
                if let Some(f) = notice(Some(m), MarketNoticeKind::MarketState, code, "", fresh_until_us, "") {
                    self.notify_all(st, Some(m), &f);
                }
            }
            Notice::SourceDegraded {
                market,
                reason,
                until_us,
            } => {
                let Some(m) = Market::from_u8(market) else {
                    return;
                };
                st.markets.entry(m).or_default().degraded = true;
                warn!(
                    "gateway.market: source.degraded market={} until.us={until_us} rsn=\"{reason}\"",
                    m.as_str()
                );
                let code = MarketState::SourceDegraded.as_u8();
                self.restate(st, m, |d| d.state = code);
                if let Some(f) = notice(Some(m), MarketNoticeKind::SourceDegraded, code, "", until_us, &reason) {
                    self.notify_all(st, Some(m), &f);
                }
            }
            Notice::SourceRecovered { market } => {
                let Some(m) = Market::from_u8(market) else {
                    return;
                };
                let view = st.markets.entry(m).or_default();
                view.degraded = false;
                let code = view.state();
                info!("gateway.market: source.recovered market={}", m.as_str());
                self.restate(st, m, |d| d.state = code);
                if let Some(f) = notice(Some(m), MarketNoticeKind::SourceRecovered, code, "", 0, "") {
                    self.notify_all(st, Some(m), &f);
                }
            }
            Notice::SymbolUnknown { market, symbol } => {
                let Some(m) = Market::from_u8(market) else {
                    return;
                };
                let item = MarketItem::new(m, symbol);
                let text = UNKNOWN_SYMBOL_TEXT;
                if st.unknown.insert(item.clone(), text.into()).is_none() {
                    info!(
                        "gateway.market: symbol.unknown market={} sym={}",
                        m.as_str(),
                        item.symbol
                    );
                }
                if let Some(f) = notice(Some(m), MarketNoticeKind::SymbolUnknown, 0, &item.symbol, 0, text) {
                    self.notify_symbol(st, &item, &f);
                }
            }
            Notice::ShuttingDown => {
                warn!("gateway.market: quote.stopping rsn=\"kunlun-quote announced a planned stop\"");
                if let Some(f) = notice(
                    None,
                    MarketNoticeKind::ServiceShutdown,
                    0,
                    "",
                    0,
                    "the market-data service is stopping",
                ) {
                    self.notify_all(st, None, &f);
                }
            }
            Notice::SessionClosed { market, trading_day } => {
                debug!("gateway.market: session.closed market={market} day={trading_day}")
            }
            Notice::NonTradingDay { market, trading_day } => {
                debug!("gateway.market: non.trading.day market={market} day={trading_day}")
            }
            Notice::Unknown => {}
        }
    }

    /// A new version of the instrument master: the notice goes to every logged-in connection.
    fn on_instruments(&self, st: &HubState, head: &InstrumentsHead) {
        info!(
            "gateway.market: instruments.published market={} day={} rev={} phase={} rows={} conns={}",
            head.market,
            head.trading_day,
            head.rev,
            head.phase,
            head.rows,
            st.conns.len()
        );
        let Some(frame) = frame_of(Downstream::MarketNotice(head.market_notice())) else {
            return;
        };
        for c in st.conns.values() {
            MarketMetrics::inc(&self.metrics.push_frames);
            c.outbox.put_notice(frame.clone());
        }
    }

    /// Queue `frame` for every connection subscribing a symbol of `market` (of any market when
    /// `None`).
    fn notify_all(&self, st: &HubState, market: Option<Market>, frame: &Bytes) {
        for c in st.conns.values() {
            if c.symbols.iter().any(|i| market.is_none_or(|m| i.market == m)) {
                MarketMetrics::inc(&self.metrics.push_frames);
                c.outbox.put_notice(frame.clone());
            }
        }
    }

    /// Queue `frame` for every connection subscribing `item`.
    fn notify_symbol(&self, st: &HubState, item: &MarketItem, frame: &Bytes) {
        if let Some(conns) = st.refs.get(item) {
            for id in conns {
                if let Some(c) = st.conns.get(id) {
                    MarketMetrics::inc(&self.metrics.push_frames);
                    c.outbox.put_notice(frame.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::quote::client::AckReport;
    use kunlun_common::quote::cna::CnaBar;
    use kunlun_common::quote::sub::{MarketSchedule, Rejected};
    use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
    use kunlun_common::wire::client::{decode_frame, MsgType};

    /// 2026-11-02 10:00 Shanghai.
    const T1000: i64 = 1_793_584_800_000_000;
    const P: i64 = 300_000_000;

    fn cna(s: &str) -> MarketItem {
        MarketItem::new(Market::CnA, s)
    }

    fn fa() -> kunlun_common::account_id::FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn sub(request_id: u32, replace: bool, items: &[MarketItem]) -> MarketSubscribe {
        MarketSubscribe {
            full_account: fa(),
            request_id,
            replace,
            items: items.to_vec(),
        }
    }

    fn unsub(request_id: u32, all: bool, items: &[MarketItem]) -> MarketUnsubscribe {
        MarketUnsubscribe {
            full_account: fa(),
            request_id,
            all,
            items: items.to_vec(),
        }
    }

    /// Every desired set the hub published, as symbol lists.
    type Published = Arc<Mutex<Vec<Vec<String>>>>;

    fn hub(max: usize) -> (Arc<MarketHub>, Published) {
        let published = Arc::new(Mutex::new(Vec::new()));
        let p = published.clone();
        let hub = Arc::new(MarketHub::new(max, move |d: DesiredSet| {
            p.lock().unwrap().push(d.keys().map(|s| s.symbol.clone()).collect())
        }));
        (hub, published)
    }

    fn decode(frames: Vec<Bytes>) -> Vec<Downstream> {
        frames
            .iter()
            .map(|f| {
                let (raw, n) = decode_frame(f).unwrap().unwrap();
                assert_eq!(n, f.len(), "one whole frame");
                Downstream::from_raw(&raw).unwrap()
            })
            .collect()
    }

    fn response(d: &Downstream) -> &SubscribeResponse {
        match d {
            Downstream::SubscribeResponse(r) => r,
            other => panic!("expected a subscribe response, got {other:?}"),
        }
    }

    fn bar(end: i64, close: &str, rev: u32, is_final: bool) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: close.into(),
            high: close.into(),
            low: close.into(),
            close: close.into(),
            volume: 1_000,
            is_final,
            rev,
        }
    }

    fn bars(symbol: &str, day: u32, b: Vec<CnaBar>, fresh: i64) -> SubscriptionEvent {
        SubscriptionEvent::Events(vec![MarketEvent::Cna(CnaBarUpdate {
            symbol: symbol.into(),
            period_s: 300,
            trading_day: day,
            bars: b,
            fetched_us: 1,
            source: "file".into(),
            fresh_until_us: fresh,
        })])
    }

    fn ack(op: ControlOp, active: &[&str]) -> AckReport {
        AckReport {
            op,
            server_epoch: 1,
            epoch_changed: false,
            active: active
                .iter()
                .map(|s| QuoteSymbol {
                    market: 2,
                    symbol: s.to_string(),
                })
                .collect(),
            removed: vec![],
            unknown: vec![],
            rejected: vec![],
            snapshots: vec![],
            schedules: vec![MarketSchedule {
                market: 2,
                cycle_s: 300,
                bar_period_s: 300,
                state: MarketPhase::Open,
                fresh_until_us: 0,
                session_closed_day: None,
            }],
        }
    }

    fn data(d: &Downstream) -> &MarketData {
        match d {
            Downstream::MarketData(m) => m,
            other => panic!("expected market data, got {other:?}"),
        }
    }

    #[test]
    fn references_count_connections_and_publish_only_changes() {
        let (hub, published) = hub(20);
        hub.publish_now();
        assert_eq!(
            *published.lock().unwrap(),
            vec![Vec::<String>::new()],
            "the empty set at startup"
        );
        let boxes: Vec<Arc<Outbox>> = (0..5).map(|_| Arc::new(Outbox::new())).collect();
        for (i, b) in boxes.iter().enumerate() {
            let conn = i as u64 + 1;
            hub.attach(conn, b);
            assert!(hub.subscribe(conn, b, &sub(1, false, &[cna("600519")])));
        }
        assert_eq!(hub.refs(), vec![(cna("600519"), 5)]);
        assert_eq!(published.lock().unwrap().len(), 2, "one change for five connections");
        // Four of them leave in different ways; the symbol stays.
        assert!(hub.unsubscribe(1, &boxes[0], &unsub(2, false, &[cna("600519")])));
        assert!(hub.unsubscribe(2, &boxes[1], &unsub(2, true, &[])));
        hub.close(3);
        hub.close(4);
        assert_eq!(hub.refs(), vec![(cna("600519"), 1)]);
        assert_eq!(published.lock().unwrap().len(), 2);
        hub.close(5);
        assert_eq!(hub.refs(), vec![]);
        assert_eq!(published.lock().unwrap().last().unwrap(), &Vec::<String>::new());
        assert_eq!(published.lock().unwrap().len(), 3);
        assert_eq!(hub.metrics.refs_add_total.load(Ordering::Relaxed), 1);
        assert_eq!(hub.metrics.refs_remove_total.load(Ordering::Relaxed), 1);
        assert_eq!(
            hub.metrics.connections.load(Ordering::Relaxed),
            2,
            "connections 1 and 2 are still attached"
        );
    }

    #[test]
    fn answers_list_the_set_refusals_and_current_values() {
        let (hub, _) = hub(2);
        let b = Arc::new(Outbox::new());
        hub.attach(1, &b);
        let items = [
            cna("600519"),
            MarketItem::new(Market::Fx, "EURUSD"),
            cna("60051"),
            cna("600519"),
            cna("000001"),
            cna("300750"),
        ];
        assert!(hub.subscribe(1, &b, &sub(7, false, &items)));
        let out = decode(b.take());
        let r = response(&out[0]);
        assert_eq!((r.request_id, r.status), (7, 0));
        assert_eq!(r.active, vec![cna("000001"), cna("600519")]);
        let reasons: Vec<(String, u8)> = r.rejected.iter().map(|x| (x.item.symbol.clone(), x.reason)).collect();
        assert_eq!(
            reasons,
            vec![("EURUSD".into(), 3), ("60051".into(), 1), ("300750".into(), 2)]
        );
        assert_eq!(out.len(), 1, "no values known yet");

        // Values arrive; a repeated subscribe answers with them again and changes nothing.
        hub.on_event(SubscriptionEvent::Ack(ack(ControlOp::Sync, &["000001", "600519"])));
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000, "1700.00", 1, true)],
            T1000 + 2 * P,
        ));
        assert_eq!(decode(b.take()).len(), 1, "the pushed value");
        assert!(hub.subscribe(1, &b, &sub(8, false, &[cna("600519")])));
        let out = decode(b.take());
        assert_eq!(response(&out[0]).active, vec![cna("000001"), cna("600519")]);
        assert_eq!(data(&out[1]).close, Price::new(170_000, 2).unwrap());
        assert_eq!(hub.refs(), vec![(cna("000001"), 1), (cna("600519"), 1)]);

        // Unsubscribing a symbol the connection does not have lists it.
        assert!(hub.unsubscribe(1, &b, &unsub(9, false, &[cna("300750"), cna("000001")])));
        let out = decode(b.take());
        let r = response(&out[0]);
        assert_eq!(r.active, vec![cna("600519")]);
        assert_eq!(
            r.rejected,
            vec![RejectedItem {
                item: cna("300750"),
                reason: MarketRejectReason::NotSubscribed.as_u8()
            }]
        );

        // Replace: the items become the whole set.
        assert!(hub.subscribe(1, &b, &sub(10, true, &[cna("300750")])));
        let out = decode(b.take());
        assert_eq!(response(&out[0]).active, vec![cna("300750")]);
        assert_eq!(hub.refs(), vec![(cna("300750"), 1)]);
    }

    #[test]
    fn values_keep_the_newest_bar_with_the_previous_close_and_market_state() {
        let (hub, _) = hub(20);
        let b = Arc::new(Outbox::new());
        hub.attach(1, &b);
        assert!(hub.subscribe(1, &b, &sub(1, false, &[cna("600519")])));
        b.take();
        let mut a = ack(ControlOp::Add, &["600519"]);
        a.snapshots.push(QuoteSnapshot {
            market: 2,
            symbol: "600519".into(),
            trading_day: 20261102,
            last: Some("1700.00".into()),
            prev_close: Some("1690.00".into()),
            ts_us: T1000,
            status: QuoteStatus::Normal,
            ..QuoteSnapshot::default()
        });
        hub.on_event(SubscriptionEvent::Ack(a));
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000 - P, "1698.00", 1, true), bar(T1000, "1700.00", 1, false)],
            T1000 + 2 * P,
        ));
        let d = hub.latest(&cna("600519")).unwrap();
        assert_eq!(
            (d.bar_end_us, d.is_final, d.prev_close, d.state),
            (T1000, false, Some(Price::new(169_000, 2).unwrap()), 1)
        );
        // Conflation per bar: two values of the same bar before the connection writes keep only
        // the last one, and the final value of the bar before it is still written first.
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000, "1701.00", 2, false)],
            T1000 + 2 * P,
        ));
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000, "1702.00", 3, true)],
            T1000 + 2 * P,
        ));
        let out = decode(b.take());
        assert_eq!(out.len(), 2);
        assert_eq!((data(&out[0]).bar_end_us, data(&out[0]).is_final), (T1000 - P, true));
        assert_eq!(data(&out[1]).close, Price::new(170_200, 2).unwrap());
        assert!(hub.metrics.conflated.load(Ordering::Relaxed) >= 2);
        // A final value of an older bar is passed on as a correction of that bar but does not
        // replace the newer one; an older value that is not final is stale and dropped.
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000 - P, "1690.00", 2, true)],
            T1000,
        ));
        assert_eq!(
            hub.latest(&cna("600519")).unwrap().close,
            Price::new(170_200, 2).unwrap()
        );
        let out = decode(b.take());
        assert_eq!(out.len(), 1);
        assert_eq!(
            (data(&out[0]).bar_end_us, data(&out[0]).close),
            (T1000 - P, Price::new(169_000, 2).unwrap())
        );
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000 - P, "1680.00", 3, false)],
            T1000,
        ));
        assert!(b.take().is_empty());
        // Lunch: every value is restated with the break state and the longer deadline, and the
        // notice follows.
        let lunch_until = T1000 + 20 * P;
        hub.on_event(SubscriptionEvent::Events(vec![MarketEvent::notice(
            Notice::MarketState {
                market: 2,
                state: MarketPhase::Break,
                fresh_until_us: lunch_until,
            },
        )]));
        let out = decode(b.take());
        assert_eq!(
            (data(&out[0]).state, data(&out[0]).fresh_until_us),
            (MarketState::Break.as_u8(), lunch_until)
        );
        match &out[1] {
            Downstream::MarketNotice(n) => assert_eq!(
                (n.kind, n.state, n.until_us, n.market),
                (1, 2, lunch_until, Some(Market::CnA))
            ),
            other => panic!("{other:?}"),
        }
        // The next trading day: the close of the last bar of the day before is the previous close.
        hub.on_event(bars(
            "600519",
            20261103,
            vec![bar(T1000 + 288 * P, "1710.00", 1, true)],
            T1000 + 290 * P,
        ));
        let d = hub.latest(&cna("600519")).unwrap();
        assert_eq!(
            (d.trading_day, d.prev_close),
            (20261103, Some(Price::new(170_200, 2).unwrap()))
        );
        // A degraded source marks every value, bars clear it.
        hub.on_event(SubscriptionEvent::Events(vec![MarketEvent::notice(
            Notice::SourceDegraded {
                market: 2,
                reason: "HTTP 456".into(),
                until_us: 5,
            },
        )]));
        assert_eq!(
            hub.latest(&cna("600519")).unwrap().state,
            MarketState::SourceDegraded.as_u8()
        );
        let out = decode(b.take());
        assert!(
            matches!(&out[1], Downstream::MarketNotice(n) if n.kind == 2 && n.text == "HTTP 456"),
            "{out:?}"
        );
        hub.on_event(bars(
            "600519",
            20261103,
            vec![bar(T1000 + 289 * P, "1711.00", 1, true)],
            T1000 + 290 * P,
        ));
        assert_eq!(hub.latest(&cna("600519")).unwrap().state, MarketState::Break.as_u8());
    }

    #[test]
    fn a_closed_bar_reaches_the_client_with_its_final_value_before_the_next_bar() {
        let (hub, _) = hub(20);
        let b = Arc::new(Outbox::new());
        hub.attach(1, &b);
        assert!(hub.subscribe(1, &b, &sub(1, false, &[cna("600519")])));
        hub.on_event(SubscriptionEvent::Ack(ack(ControlOp::Add, &["600519"])));
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000, "1700.00", 1, false)],
            T1000 + P,
        ));
        b.take();
        // One fetch brings the closed bar (final) and the first value of the next one.
        hub.on_event(bars(
            "600519",
            20261102,
            vec![bar(T1000, "1701.50", 2, true), bar(T1000 + P, "1702.00", 1, false)],
            T1000 + 2 * P,
        ));
        let out = decode(b.take());
        let got: Vec<(i64, bool, Price)> = out
            .iter()
            .map(|d| (data(d).bar_end_us, data(d).is_final, data(d).close))
            .collect();
        assert_eq!(
            got,
            vec![
                (T1000, true, Price::new(170_150, 2).unwrap()),
                (T1000 + P, false, Price::new(170_200, 2).unwrap())
            ]
        );
        assert_eq!(
            hub.latest(&cna("600519")).unwrap().bar_end_us,
            T1000 + P,
            "the newest bar is the latest value"
        );
    }

    #[test]
    fn a_new_instrument_master_is_announced_to_every_logged_in_connection() {
        use kunlun_common::instrument::{InstrumentPhase, InstrumentsHead};
        let (hub, _) = hub(20);
        let watching = Arc::new(Outbox::new());
        let idle = Arc::new(Outbox::new());
        hub.attach(1, &watching);
        hub.attach(2, &idle);
        assert!(hub.subscribe(1, &watching, &sub(1, false, &[cna("600519")])));
        watching.take();
        let head = InstrumentsHead {
            market: 2,
            trading_day: 20261112,
            rev: 2,
            phase: InstrumentPhase::Confirmed,
            rows: 5310,
            published_us: T1000,
            limit_computed: 0,
            mismatch: 3,
        };
        hub.on_event(SubscriptionEvent::Events(vec![MarketEvent::instruments(head.clone())]));
        for b in [&watching, &idle] {
            let out = decode(b.take());
            assert_eq!(out.len(), 1, "{out:?}");
            match &out[0] {
                Downstream::MarketNotice(n) => {
                    assert_eq!(
                        (n.kind, n.market, n.state, n.symbol.as_str(), n.until_us),
                        (6, Some(Market::CnA), 0, "", T1000)
                    );
                    assert_eq!(n.text, "instruments day=20261112 rev=2 phase=confirmed rows=5310");
                    assert_eq!(
                        InstrumentsHead::from_notice(n).map(|h| (h.trading_day, h.rev, h.rows)),
                        Some((20261112, 2, 5310))
                    );
                }
                other => panic!("{other:?}"),
            }
        }
        // A closed connection is told nothing more.
        hub.close(2);
        hub.on_event(SubscriptionEvent::Events(vec![MarketEvent::instruments(
            InstrumentsHead { rev: 3, ..head },
        )]));
        assert_eq!(decode(watching.take()).len(), 1);
        assert!(idle.take().is_empty());
    }

    #[test]
    fn a_lost_quote_link_is_announced_and_subscriptions_keep_working() {
        let (hub, published) = hub(20);
        let b = Arc::new(Outbox::new());
        hub.attach(1, &b);
        assert!(hub.subscribe(1, &b, &sub(1, false, &[cna("600519")])));
        b.take();
        hub.on_event(SubscriptionEvent::Link {
            up: false,
            reason: "all standby down".into(),
        });
        assert_eq!(hub.available(), Some(false));
        let out = decode(b.take());
        assert!(
            matches!(&out[0], Downstream::MarketNotice(n) if n.kind == 2 && n.market.is_none() && n.text == QUOTE_UNAVAILABLE_TEXT),
            "{out:?}"
        );
        // A new subscription is still answered and counted, with the notice after it.
        assert!(hub.subscribe(1, &b, &sub(2, false, &[cna("000001")])));
        let out = decode(b.take());
        assert_eq!(response(&out[0]).active, vec![cna("000001"), cna("600519")]);
        assert!(matches!(&out[1], Downstream::MarketNotice(n) if n.text == QUOTE_UNAVAILABLE_TEXT));
        assert_eq!(
            published.lock().unwrap().last().unwrap(),
            &vec!["000001".to_string(), "600519".to_string()]
        );
        hub.on_event(SubscriptionEvent::Link {
            up: true,
            reason: String::new(),
        });
        let out = decode(b.take());
        assert!(
            matches!(&out[0], Downstream::MarketNotice(n) if n.kind == 3 && n.text == QUOTE_AVAILABLE_TEXT),
            "{out:?}"
        );
        // Unknown symbols are announced once to their subscribers.
        let mut a = ack(ControlOp::Sync, &["000001", "600519"]);
        a.unknown.push(QuoteSymbol {
            market: 2,
            symbol: "000001".into(),
        });
        a.rejected.push(Rejected {
            market: 2,
            symbol: "600519".into(),
            code: QuoteRefusal::SubscriberLimit.code(),
        });
        hub.on_event(SubscriptionEvent::Ack(a.clone()));
        let out = decode(b.take());
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out
            .iter()
            .all(|d| matches!(d, Downstream::MarketNotice(n) if n.kind == 4)));
        hub.on_event(SubscriptionEvent::Ack(a));
        assert!(b.take().is_empty(), "announced once");
        assert!(matches!(MsgType::from_u8(0xA3), Some(MsgType::MarketNotice)));
    }
}
