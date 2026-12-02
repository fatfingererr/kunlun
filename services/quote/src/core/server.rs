//! The listener's worker: control requests (`0x15`) and queries (`0x14`) of the subscribers, and
//! the admin queries (`0x1A`) of kunlun-system.
//!
//! The `redundant_tcp_server` listener (`[listener] bind`, role `quote`) handles envelopes,
//! handshakes and acknowledgments; one worker answers every payload in arrival order with
//! `commit_with_reply`:
//!
//! | Payload | Answer |
//! |---|---|
//! | from a source outside `[listener] allowed_peers` | envelope status `STATUS_ERR` |
//! | `[0x15][QuoteControl]` | `QuoteControlAck` JSON (status OK); a malformed request gets an answer with `error` 4006 |
//! | `[0x14][QuoteRequest]` | `QuoteResponse` JSON (status OK); a malformed request gets `STATUS_ERR` |
//! | `[0x1A][QuoteAdminQuery]` | `QuoteAdminAnswer` JSON (status OK), `result` or `error`, a malformed query included |
//! | any other kind | `STATUS_ERR` |
//!
//! # A control request
//!
//! 1. A subscriber off the allowlist is refused as a whole (`error` 2207); nothing changes and
//!    no session starts.
//! 2. The session is (re)attached to the push hub with the request's `features`, which gives the
//!    answer's `next_push_seq`; the subscriber is marked connected.
//! 3. Each item gets the market's verdict: an unserved market is refused (4007), a malformed
//!    symbol refused (4006), an unknown symbol listed in `unknown`.
//! 4. The registry applies the operation; symbols that became active or inactive, and the tiers
//!    of the symbols whose subscribers changed, go to the market module, and the subscriptions
//!    added or removed (and the subscriber's session state when it changed) are queued for the
//!    store. The answer never waits for the store.
//! 5. For `sync` and `add`, every accepted item gets its current snapshot and its catch-up:
//!    bars after its `since_us`, or the newest bar without one, at most
//!    `[hub] max_catch_up_bars` over the whole answer (`truncated` beyond). Symbols the source
//!    reported unknown stay subscribed and are also listed in `unknown`.
//! 6. A subscriber that declared the `calendar` feature gets the trading calendar
//!    ([`CalendarService::served`], read after `next_push_seq`) in `calendar` while
//!    `[calendar] enabled = true`; the hub pushes it the calendar's changes from then on.
//! 7. Every answer carries `active` and the schedules of all markets.
//!
//! # A query
//!
//! Never subscribes. A symbol with data gets its snapshot; when nobody subscribes it, the
//! snapshot is `stale` without `fresh_until_us`. A known symbol without data that nobody
//! subscribes goes to `not_subscribed`; a symbol the market does not know goes to `unknown`.
//! `calendar: true` (with or without symbols) adds the trading calendar while the service keeps
//! one.
//!
//! # An admin query
//!
//! Read only: it changes nothing, never starts a crawl or a fetch, and is answered from memory
//! without waiting. Checked in this order:
//!
//! | Case | Answer |
//! |---|---|
//! | the query cannot be decoded or breaks a message rule | `error` `invalid` (with its `request_id` when that can be read, otherwise 0) |
//! | `[admin_query] enabled = false` | `error` `disabled` |
//! | `client` not in `[admin_query] clients` | `error` `not_allowed` |
//! | `kind` other than `calendar_status` and `fetch_status` | `error` `unknown_kind` |
//! | `market` other than `cna` | `error` `invalid` |
//! | `calendar_status` with `[calendar] enabled = false` | `error` `disabled` |
//! | `calendar_status` | `result`: [`CalendarService::status`] with [`StatusScope::Recent`] (last year, this year, next year and the years with a pending version) |
//! | `fetch_status` | `fetch`: [`ControlServer::fetch_status`] of the A-share market, the view of `/admin/fetch` |

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use kunlun_common::market::trading_calendar::CALENDAR_MARKET;
use kunlun_common::market::Market;
use kunlun_common::quote::admin::{
    FetchStatus, QuoteAdminAnswer, QuoteAdminQuery, ERROR_DISABLED, ERROR_INVALID, ERROR_NOT_ALLOWED,
    ERROR_UNKNOWN_KIND, KIND_CALENDAR_STATUS, KIND_FETCH_STATUS,
};
use kunlun_common::quote::sub::{
    ControlFailure, ControlOp, QuoteControl, QuoteControlAck, QuoteRefusal, SubItem, FEATURE_CALENDAR,
};
use kunlun_common::quote::{QuoteRequest, QuoteResponse, QuoteStatus, QuoteSymbol};
use kunlun_common::redundant_tcp_server::InboundPayload;
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_common::PayloadKind;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use super::clock::Clock;
use super::hub::{Hub, PushSink};
use super::module::{MarketModule, SymbolVerdict};
use super::registry::{Registry, Verdict};
use crate::calendar::state::StatusScope;
use crate::calendar::CalendarService;
use crate::config::AdminQueryConfig;
use crate::metrics::QuoteMetrics;
use crate::store::Store;

/// Whether `peer` may send; an empty list allows every source. IPv4-mapped IPv6 addresses
/// compare as IPv4.
pub fn peer_allowed(allowed: &[IpAddr], peer: IpAddr) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let peer = peer.to_canonical();
    allowed.iter().any(|a| a.to_canonical() == peer)
}

/// Market modules by market code.
pub type Modules = BTreeMap<u8, Arc<dyn MarketModule>>;

/// Hand the changes of a registry operation to the market modules: the symbols that became
/// active or inactive, then the tiers of the active symbols whose subscribers changed.
pub fn notify_modules(
    modules: &Modules,
    activated: &[QuoteSymbol],
    deactivated: &[QuoteSymbol],
    tiers: &[(QuoteSymbol, u8)],
) {
    for (market, module) in modules {
        let added: Vec<String> = activated
            .iter()
            .filter(|s| s.market == *market)
            .map(|s| s.symbol.clone())
            .collect();
        let removed: Vec<String> = deactivated
            .iter()
            .filter(|s| s.market == *market)
            .map(|s| s.symbol.clone())
            .collect();
        if !added.is_empty() || !removed.is_empty() {
            module.on_active_changed(&added, &removed);
        }
        let tiers: Vec<(String, u8)> = tiers
            .iter()
            .filter(|(s, _)| s.market == *market)
            .map(|(s, t)| (s.symbol.clone(), *t))
            .collect();
        if !tiers.is_empty() {
            module.on_tiers_changed(&tiers);
        }
    }
}

/// Answers control requests and queries.
#[derive(Clone)]
pub struct ControlServer {
    /// Subscription registry.
    pub registry: Arc<Mutex<Registry>>,
    /// Push hub.
    pub hub: Arc<Hub>,
    /// Market modules.
    pub modules: Modules,
    /// Wall clock.
    pub clock: Clock,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
    /// Source allow-list; empty allows every source.
    pub allowed_peers: Vec<IpAddr>,
    /// Most bars in one answer's catch-up.
    pub max_catch_up_bars: usize,
    /// A `sync` removing more symbols than this logs a warning.
    pub bulk_remove_warn: usize,
    /// Store of subscriptions and subscribers; `None` keeps them in memory only.
    pub store: Option<Store>,
    /// The trading calendar; `None` with `[calendar] enabled = false`.
    pub calendar: Option<Arc<CalendarService>>,
    /// `[admin_query]`.
    pub admin_query: AdminQueryConfig,
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow() {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

impl ControlServer {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Answer payloads until stopped or the listener closes.
    pub async fn run(self, mut rx: mpsc::Receiver<InboundPayload>, mut stop: watch::Receiver<bool>) {
        info!("quote.server: worker.start peers={:?}", self.allowed_peers);
        loop {
            let inbound = tokio::select! {
                biased;
                () = stopped(&mut stop) => break,
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
            };
            self.handle(inbound).await;
        }
        info!("quote.server: worker.stop {}", self.metrics.summary());
    }

    async fn handle(&self, p: InboundPayload) {
        if !peer_allowed(&self.allowed_peers, p.peer_addr.ip()) {
            QuoteMetrics::inc(&self.metrics.rejected_peer);
            warn!(
                "quote.server: peer.refused peer=\"{}\" hint=\"not in [listener] allowed_peers\"",
                p.peer_addr
            );
            let _ = p
                .committer
                .commit_with_reply(p.seq, STATUS_ERR, b"peer not allowed")
                .await;
            return;
        }
        let kind = p.payload.first().copied();
        let (status, reply) = if kind == Some(PayloadKind::QuoteControl.as_u8()) {
            let ack = match QuoteControl::decode(&p.payload) {
                Ok(req) => self.control(&req, p.push_handle.clone()).await,
                Err(e) => self.malformed(&p.payload[1..], &e.to_string()),
            };
            match ack.encode() {
                Ok(b) => (STATUS_OK, b),
                Err(e) => (STATUS_ERR, format!("cannot encode the answer: {e}").into_bytes()),
            }
        } else if kind == Some(PayloadKind::QuoteQuery.as_u8()) {
            match QuoteRequest::decode(&p.payload) {
                Ok(req) => match self.query(&req).encode() {
                    Ok(b) => (STATUS_OK, b),
                    Err(e) => (STATUS_ERR, format!("cannot encode the answer: {e}").into_bytes()),
                },
                Err(e) => {
                    debug!("quote.server: query.invalid peer=\"{}\" err=\"{e}\"", p.peer_addr);
                    (STATUS_ERR, e.to_string().into_bytes())
                }
            }
        } else if kind == Some(PayloadKind::QuoteAdminQuery.as_u8()) {
            match self.admin_query(&p.payload, p.peer_addr).encode() {
                Ok(b) => (STATUS_OK, b),
                Err(e) => (STATUS_ERR, format!("cannot encode the answer: {e}").into_bytes()),
            }
        } else {
            debug!(
                "quote.server: payload.unsupported peer=\"{}\" kind={kind:?}",
                p.peer_addr
            );
            (
                STATUS_ERR,
                format!("payload kind {kind:?} is not served by the quote service").into_bytes(),
            )
        };
        if let Err(e) = p.committer.commit_with_reply(p.seq, status, &reply).await {
            debug!("quote.server: reply.failed seq={} err=\"{e}\"", p.seq);
        }
    }

    /// Answer to a control request that could not be decoded: the request id when it can be
    /// read, `error` 4006.
    fn malformed(&self, body: &[u8], reason: &str) -> QuoteControlAck {
        QuoteMetrics::inc(&self.metrics.controls_refused);
        self.metrics.controls.inc(&[("op", "invalid")]);
        let request_id = request_id_of(body);
        warn!(
            "quote.server: control.invalid request_id={request_id} err=\"{}\"",
            reason.replace('"', "'")
        );
        QuoteControlAck {
            request_id,
            server_epoch: self.hub.epoch(),
            error: Some(ControlFailure::new(QuoteRefusal::InvalidControl, reason)),
            ..QuoteControlAck::default()
        }
    }

    fn verdict(&self, item: &SubItem) -> Verdict {
        match self.modules.get(&item.market) {
            None => Verdict::Refused(QuoteRefusal::MarketNotServed),
            Some(m) => match m.validate(&item.symbol) {
                Ok(()) => Verdict::Ok,
                Err(SymbolVerdict::Unknown) => Verdict::Unknown,
                Err(SymbolVerdict::Malformed) => Verdict::Refused(QuoteRefusal::InvalidControl),
            },
        }
    }

    /// Answer one control request arriving with the push handle `sink`.
    pub async fn control(&self, req: &QuoteControl, sink: Arc<dyn PushSink>) -> QuoteControlAck {
        let now = self.clock.now_us();
        self.metrics.controls.inc(&[("op", req.op.as_str())]);
        let mut ack = QuoteControlAck {
            request_id: req.request_id,
            server_epoch: self.hub.epoch(),
            ..QuoteControlAck::default()
        };
        if !self.registry().allowed(&req.subscriber) {
            QuoteMetrics::inc(&self.metrics.controls_refused);
            warn!(
                "quote.server: subscriber.refused subscriber={:?} instance={} hint=\"not in [registry.subscribers]\"",
                req.subscriber, req.instance
            );
            ack.error = Some(ControlFailure::new(
                QuoteRefusal::SubscriberNotAllowed,
                format!("subscriber {:?} is not on the allowlist", req.subscriber),
            ));
            return ack;
        }
        // The number is read before the catch-up and the calendar: see the hub's documentation.
        ack.next_push_seq = self.hub.begin(&req.subscriber, req.instance, sink, &req.features);
        let items: Vec<(SubItem, Verdict)> = req.items.iter().map(|it| (it.clone(), self.verdict(it))).collect();
        let (change, session) = {
            let mut reg = self.registry();
            let changed = reg.touch(&req.subscriber, req.instance, now);
            let change = reg.apply(&req.subscriber, req.op, &items, now);
            let session = (changed || req.op == ControlOp::Sync)
                .then(|| reg.subscriber(&req.subscriber).cloned())
                .flatten();
            (change, session)
        };
        let change = match change {
            Ok(c) => c,
            Err(f) => {
                ack.error = Some(f);
                return ack;
            }
        };
        if let Some(store) = &self.store {
            store.subscriptions(&req.subscriber, &change.added, &change.removed, now);
            if let Some(st) = &session {
                store.subscriber(&req.subscriber, st, now);
            }
        }
        notify_modules(&self.modules, &change.activated, &change.deactivated, &change.tiers);
        if !change.removed.is_empty() {
            self.metrics.sync_removed.add(
                &[("subscriber", &req.subscriber)],
                u64::try_from(change.removed.len()).unwrap_or(u64::MAX),
            );
            if req.op == ControlOp::Sync && change.removed.len() > self.bulk_remove_warn {
                warn!(
                    "quote.server: sync.bulk_remove subscriber={} instance={} removed={} hint=\"the subscriber declared a much smaller set\"",
                    req.subscriber,
                    req.instance,
                    change.removed.len()
                );
            }
        }
        ack.active = change.active;
        ack.removed = change.removed;
        ack.unknown = change.unknown;
        ack.rejected = change.rejected;
        if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
            let mut budget = self.max_catch_up_bars;
            for item in &change.accepted {
                let Some(module) = self.modules.get(&item.market) else {
                    continue;
                };
                if module.is_unknown(&item.symbol) {
                    ack.unknown.push(item.symbol());
                }
                if let Some(snap) = module.snapshot(&item.symbol, now) {
                    ack.snapshots.push(snap);
                }
                if budget == 0 {
                    ack.truncated = true;
                    continue;
                }
                let cu = module.catch_up(&item.symbol, item.since_us, budget).await;
                let bars: usize = cu
                    .events
                    .iter()
                    .map(|e| match e {
                        kunlun_common::quote::sub::MarketEvent::Cna(u) => u.bars.len(),
                        _ => 0,
                    })
                    .sum();
                budget = budget.saturating_sub(bars);
                ack.truncated |= cu.truncated;
                ack.catch_up.extend(cu.events);
                QuoteMetrics::add(&self.metrics.catch_up_bars, u64::try_from(bars).unwrap_or(u64::MAX));
            }
        }
        if req.has_feature(FEATURE_CALENDAR) {
            ack.calendar = self.calendar.as_ref().and_then(|c| c.served());
        }
        ack.schedules = self.modules.values().map(|m| m.schedule(now)).collect();
        let line = format!(
            "subscriber={} instance={} items={} active={} removed={} unknown={} rejected={} snapshots={} catch_up={} truncated={} next_push_seq={} calendar={}",
            req.subscriber,
            req.instance,
            req.items.len(),
            ack.active.len(),
            ack.removed.len(),
            ack.unknown.len(),
            ack.rejected.len(),
            ack.snapshots.len(),
            ack.catch_up.len(),
            ack.truncated,
            ack.next_push_seq,
            calendar_label(ack.calendar.as_ref())
        );
        if req.op == ControlOp::List {
            debug!("quote.server: control op=list {line}");
        } else {
            info!("quote.server: control op={} {line}", req.op.as_str());
        }
        ack
    }

    /// Answer one query; never subscribes.
    pub fn query(&self, req: &QuoteRequest) -> QuoteResponse {
        QuoteMetrics::inc(&self.metrics.queries);
        let now = self.clock.now_us();
        let mut resp = QuoteResponse {
            request_id: req.request_id,
            ..QuoteResponse::default()
        };
        for s in &req.symbols {
            let Some(module) = self.modules.get(&s.market) else {
                resp.unknown.push(s.clone());
                continue;
            };
            if module.validate(&s.symbol).is_err() {
                resp.unknown.push(s.clone());
                continue;
            }
            let active = self.registry().is_active(s);
            match module.snapshot(&s.symbol, now) {
                Some(mut snap) => {
                    if !active {
                        snap.status = QuoteStatus::Stale;
                        snap.fresh_until_us = None;
                    }
                    resp.quotes.push(snap);
                }
                None if !active => resp.not_subscribed.push(s.clone()),
                None => {}
            }
        }
        if req.calendar {
            resp.calendar = self.calendar.as_ref().and_then(|c| c.served());
        }
        debug!(
            "quote.server: query client={} symbols={} quotes={} unknown={} not_subscribed={} calendar={}",
            req.client,
            req.symbols.len(),
            resp.quotes.len(),
            resp.unknown.len(),
            resp.not_subscribed.len(),
            if req.calendar {
                calendar_label(resp.calendar.as_ref())
            } else {
                "-".to_string()
            }
        );
        resp
    }

    /// The fetch status of `market` at `now_us` ([`FetchStatus`]): the reasons of its active
    /// symbols, copied under the registry's lock, handed to the market module, which copies its
    /// statistics under its own lock; nothing is serialized under either lock and nothing waits.
    /// `None` when the market is not served or keeps no fetch statistics.
    pub fn fetch_status(&self, market: u8, now_us: i64) -> Option<FetchStatus> {
        let module = self.modules.get(&market)?;
        let reasons = self.registry().reasons(market);
        module.fetch_status(&reasons, now_us)
    }

    /// Answer one admin query (`payload` is the whole `[0x1A][JSON]`); see the module
    /// documentation. Read only.
    pub fn admin_query(&self, payload: &[u8], peer: std::net::SocketAddr) -> QuoteAdminAnswer {
        let answer = match QuoteAdminQuery::decode(payload) {
            Err(e) => {
                let request_id = payload.get(1..).map_or(0, request_id_of);
                warn!(
                    "quote.server: admin.invalid peer=\"{peer}\" request_id={request_id} err=\"{}\"",
                    e.to_string().replace('"', "'")
                );
                QuoteAdminAnswer::failed(request_id, ERROR_INVALID, e.to_string())
            }
            Ok(q) => self.admin_answer(&q, peer),
        };
        let outcome = answer.error.as_ref().map_or("ok", |e| e.code.as_str());
        self.metrics.admin_queries.inc(&[("outcome", outcome)]);
        answer
    }

    fn admin_answer(&self, q: &QuoteAdminQuery, peer: std::net::SocketAddr) -> QuoteAdminAnswer {
        let failed = |code: &str, text: String| QuoteAdminAnswer::failed(q.request_id, code, text);
        if !self.admin_query.enabled {
            debug!("quote.server: admin.disabled client={} kind={}", q.client, q.kind);
            return failed(
                ERROR_DISABLED,
                "admin queries are turned off ([admin_query] enabled = false)".into(),
            );
        }
        if !self.admin_query.allows(&q.client) {
            warn!(
                "quote.server: admin.refused peer=\"{peer}\" client={:?} kind={} hint=\"not in [admin_query] clients\"",
                q.client, q.kind
            );
            return failed(
                ERROR_NOT_ALLOWED,
                format!("client {:?} is not in [admin_query] clients", q.client),
            );
        }
        match q.kind.as_str() {
            KIND_CALENDAR_STATUS => self.calendar_answer(q),
            KIND_FETCH_STATUS => self.fetch_answer(q),
            _ => {
                debug!("quote.server: admin.unknown_kind client={} kind={:?}", q.client, q.kind);
                failed(
                    ERROR_UNKNOWN_KIND,
                    format!(
                        "kind {:?} is not served; known: {KIND_CALENDAR_STATUS}, {KIND_FETCH_STATUS}",
                        q.kind
                    ),
                )
            }
        }
    }

    /// `fetch_status`: the A-share market's fetch status, built from memory.
    fn fetch_answer(&self, q: &QuoteAdminQuery) -> QuoteAdminAnswer {
        let cna = Market::CnA;
        if q.market != cna.as_str() {
            debug!(
                "quote.server: admin.invalid client={} kind={} market={:?}",
                q.client, q.kind, q.market
            );
            return QuoteAdminAnswer::failed(
                q.request_id,
                ERROR_INVALID,
                format!("market {:?} has no fetch status; known: {}", q.market, cna.as_str()),
            );
        }
        let Some(status) = self.fetch_status(cna.as_u8(), self.clock.now_us()) else {
            debug!(
                "quote.server: admin.disabled client={} kind={} rsn=\"no fetch statistics\"",
                q.client, q.kind
            );
            return QuoteAdminAnswer::failed(
                q.request_id,
                ERROR_DISABLED,
                format!("market {} keeps no fetch statistics", cna.as_str()),
            );
        };
        debug!(
            "quote.server: admin.answered client={} kind={} request_id={} rounds={} sources={} symbols={}",
            q.client,
            q.kind,
            q.request_id,
            status.rounds.len(),
            status.sources.len(),
            status.symbols.len()
        );
        QuoteAdminAnswer::fetched(q.request_id, status)
    }

    /// `calendar_status`: the status of the A-share trading calendar.
    fn calendar_answer(&self, q: &QuoteAdminQuery) -> QuoteAdminAnswer {
        let failed = |code: &str, text: String| QuoteAdminAnswer::failed(q.request_id, code, text);
        if q.market != CALENDAR_MARKET {
            debug!(
                "quote.server: admin.invalid client={} kind={} market={:?}",
                q.client, q.kind, q.market
            );
            return failed(
                ERROR_INVALID,
                format!(
                    "market {:?} has no trading calendar; known: {CALENDAR_MARKET}",
                    q.market
                ),
            );
        }
        let Some(calendar) = &self.calendar else {
            debug!(
                "quote.server: admin.disabled client={} kind={} rsn=\"calendar off\"",
                q.client, q.kind
            );
            return failed(
                ERROR_DISABLED,
                "the trading calendar is turned off ([calendar] enabled = false)".into(),
            );
        };
        let status = calendar.status(StatusScope::Recent);
        debug!(
            "quote.server: admin.answered client={} kind={} request_id={} version={} years={} pending={} alerts={}",
            q.client,
            q.kind,
            q.request_id,
            status.calendar_version,
            status.years.len(),
            status.pending.len(),
            status.alerts.len()
        );
        QuoteAdminAnswer::ok(q.request_id, status)
    }
}

/// `request_id` of a JSON body that may not decode as a whole; 0 when it cannot be read.
fn request_id_of(body: &[u8]) -> u64 {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("request_id").and_then(serde_json::Value::as_u64))
        .unwrap_or(0)
}

/// `v<version>` of a served calendar for the logs, `-` without one.
fn calendar_label(calendar: Option<&kunlun_common::market::trading_calendar::CalendarSnapshot>) -> String {
    calendar.map_or_else(|| "-".to_string(), |c| format!("v{}", c.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list() {
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let other: IpAddr = "10.0.0.1".parse().unwrap();
        assert!(peer_allowed(&[], other));
        assert!(peer_allowed(&[local], mapped));
        assert!(!peer_allowed(&[local], other));
    }

    #[test]
    fn the_request_id_of_a_body_that_does_not_decode() {
        assert_eq!(request_id_of(br#"{"request_id":46,"client":"system"}"#), 46);
        assert_eq!(request_id_of(br#"{"request_id":"46"}"#), 0);
        assert_eq!(request_id_of(b"not json"), 0);
        assert_eq!(request_id_of(b""), 0);
        assert_eq!(calendar_label(None), "-");
    }
}
