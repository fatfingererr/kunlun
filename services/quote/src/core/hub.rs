//! [`Hub`]: the push hub. Every subscriber has one session: the push handle of its last control
//! request, a bounded queue of batches, and one task that pushes them in order.
//!
//! ```text
//! market module ─events (fetch order)─► router ─► session queue (bounded) ─► push task ─► [0x16] push
//! ```
//!
//! - **Numbering**: `push_seq` is given when a batch enters the queue and continues across the
//!   subscriber's sessions; a control answer carries the number the next batch will get. A
//!   batch dropped because the queue is full keeps its number, so the subscriber sees the gap
//!   and syncs; the catch-up of the sync fills it.
//! - **Lost connection**: a push that fails (no live connection) ends the session: its queue
//!   is dropped and nothing is queued (or numbered) until the subscriber's next control request
//!   starts a new session. Subscriptions are not touched.
//! - **Routing**: an event about a symbol goes to the subscribers of that symbol; a trading
//!   calendar event (`MarketEvent::Calendar`) goes to the subscribers whose last control request
//!   declared the `calendar` feature, a version of the instrument master
//!   (`MarketEvent::Instruments`) to those that declared `instruments`; a market or service
//!   notice goes to every session. One event is one batch.
//! - **Features**: every control request replaces the subscriber's declared features (an empty
//!   list declares none); they outlast a lost connection like the numbering does.
//! - **Order**: one queue and one task per session, so a subscriber receives its batches in the
//!   order the market module produced them (the close notice after the day's last bars).
//! - **Snapshot consistency**: a control answer reads the next number before it reads the
//!   catch-up and the trading calendar, and a module (or the calendar) changes its state before
//!   it sends the event, so every change numbered below the answer's number is already in the
//!   answer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use kunlun_common::quote::sub::{MarketEvent, QuoteEventBatch, FEATURE_CALENDAR, FEATURE_INSTRUMENTS};
use kunlun_common::redundant_tcp_server::SessionPushHandle;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::registry::Registry;
use crate::metrics::QuoteMetrics;

/// Where a session's batches go.
#[async_trait]
pub trait PushSink: Send + Sync {
    /// Push one payload; fails when no connection is live.
    async fn push(&self, payload: &[u8]) -> anyhow::Result<()>;
    /// Whether a connection is live.
    fn is_connected(&self) -> bool;
}

#[async_trait]
impl PushSink for SessionPushHandle {
    async fn push(&self, payload: &[u8]) -> anyhow::Result<()> {
        SessionPushHandle::push(self, payload).await
    }

    fn is_connected(&self) -> bool {
        SessionPushHandle::is_connected(self)
    }
}

struct Session {
    instance: u64,
    sink: Arc<dyn PushSink>,
    tx: mpsc::Sender<QuoteEventBatch>,
    failed: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

struct Subscriber {
    next_seq: u64,
    session: Option<Session>,
    sessions: u64,
    /// Features of the last control request.
    features: Vec<String>,
}

/// The push hub.
pub struct Hub {
    epoch: u64,
    capacity: usize,
    metrics: Arc<QuoteMetrics>,
    subs: Mutex<BTreeMap<String, Subscriber>>,
}

impl Hub {
    /// A hub of service start `epoch` with `queue_batches` batches per session.
    pub fn new(epoch: u64, queue_batches: usize, metrics: Arc<QuoteMetrics>) -> Arc<Self> {
        Arc::new(Self {
            epoch,
            capacity: queue_batches.max(1),
            metrics,
            subs: Mutex::new(BTreeMap::new()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Subscriber>> {
        self.subs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Start counter of the service.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// A control request of `subscriber` (`instance`) declaring `features` arrived on `sink`:
    /// record the features, keep its live session, or start a new one (first request, another
    /// instance, or the last one lost its connection). Returns the number the next batch will
    /// get.
    pub fn begin(&self, subscriber: &str, instance: u64, sink: Arc<dyn PushSink>, features: &[String]) -> u64 {
        let mut g = self.lock();
        let sub = g.entry(subscriber.to_string()).or_insert(Subscriber {
            next_seq: 1,
            session: None,
            sessions: 0,
            features: Vec::new(),
        });
        if sub.features != features {
            info!("quote.hub: features subscriber={subscriber} instance={instance} features={features:?}");
            sub.features = features.to_vec();
        }
        let keep = sub
            .session
            .as_ref()
            .is_some_and(|s| s.instance == instance && !s.failed.load(Ordering::Acquire) && !s.tx.is_closed());
        if !keep {
            if let Some(old) = sub.session.take() {
                old.task.abort();
            }
            let (tx, rx) = mpsc::channel(self.capacity);
            let failed = Arc::new(AtomicBool::new(false));
            let task = tokio::spawn(push_loop(
                subscriber.to_string(),
                rx,
                sink.clone(),
                failed.clone(),
                self.metrics.clone(),
            ));
            sub.sessions += 1;
            info!(
                "quote.hub: session.start subscriber={subscriber} instance={instance} next_push_seq={} sessions={}",
                sub.next_seq, sub.sessions
            );
            sub.session = Some(Session {
                instance,
                sink,
                tx,
                failed,
                task,
            });
        }
        sub.next_seq
    }

    /// The number the next batch of `subscriber` will get.
    pub fn next_push_seq(&self, subscriber: &str) -> Option<u64> {
        self.lock().get(subscriber).map(|s| s.next_seq)
    }

    /// Queue one batch of `events` for `subscriber`; `false` when it was dropped.
    pub fn send(&self, subscriber: &str, events: Vec<MarketEvent>) -> bool {
        let mut g = self.lock();
        let Some(sub) = g.get_mut(subscriber) else {
            return false;
        };
        let Some(session) = sub.session.as_ref() else {
            QuoteMetrics::inc(&self.metrics.push_dropped);
            return false;
        };
        if session.failed.load(Ordering::Acquire) {
            QuoteMetrics::inc(&self.metrics.push_dropped);
            return false;
        }
        let batch = QuoteEventBatch {
            server_epoch: self.epoch,
            push_seq: sub.next_seq,
            events,
        };
        match session.tx.try_send(batch) {
            Ok(()) => {
                sub.next_seq += 1;
                true
            }
            Err(TrySendError::Full(b)) => {
                // The number is used up: the subscriber sees the gap and syncs.
                sub.next_seq += 1;
                QuoteMetrics::inc(&self.metrics.push_dropped);
                debug!(
                    "quote.hub: push.dropped subscriber={subscriber} push_seq={} reason=queue_full",
                    b.push_seq
                );
                false
            }
            Err(TrySendError::Closed(_)) => {
                QuoteMetrics::inc(&self.metrics.push_dropped);
                false
            }
        }
    }

    /// Queue `event` for its recipients: the subscribers of its symbol, the subscribers that
    /// declared `calendar` for a trading calendar or `instruments` for a version of the
    /// instrument master, or every session.
    pub fn route(&self, registry: &Registry, event: MarketEvent) {
        let recipients: Vec<String> = match (&event, event.symbol()) {
            (MarketEvent::Calendar { .. }, _) => self.declaring(FEATURE_CALENDAR),
            (MarketEvent::Instruments { .. }, _) => self.declaring(FEATURE_INSTRUMENTS),
            (_, Some(sym)) => registry.subscribers_of(&sym),
            (_, None) => self.lock().keys().cloned().collect(),
        };
        for r in recipients {
            self.send(&r, vec![event.clone()]);
        }
    }

    /// Subscribers whose last control request declared `feature`.
    pub fn declaring(&self, feature: &str) -> Vec<String> {
        self.lock()
            .iter()
            .filter(|(_, s)| s.features.iter().any(|f| f == feature))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether each subscriber with a session has a live connection (a failed session counts as
    /// disconnected).
    pub fn connected(&self) -> Vec<(String, bool)> {
        self.lock()
            .iter()
            .map(|(name, s)| {
                let up = s
                    .session
                    .as_ref()
                    .is_some_and(|x| !x.failed.load(Ordering::Acquire) && x.sink.is_connected());
                (name.clone(), up)
            })
            .collect()
    }

    /// Administration view: each subscriber's session.
    pub fn view(&self) -> Value {
        let g = self.lock();
        let list: Vec<Value> = g
            .iter()
            .map(|(name, s)| {
                let session = s.session.as_ref().map(|x| {
                    json!({
                        "instance": x.instance,
                        "connected": x.sink.is_connected(),
                        "failed": x.failed.load(Ordering::Acquire),
                        "queued": self.capacity.saturating_sub(x.tx.capacity()),
                    })
                });
                json!({ "subscriber": name, "next_push_seq": s.next_seq, "sessions": s.sessions, "features": s.features, "session": session })
            })
            .collect();
        json!({ "server_epoch": self.epoch, "queue_batches": self.capacity, "sessions": list })
    }

    /// Stop: queue `last` (the shutting-down notice) for every session, then let each queue
    /// drain for up to `grace` and stop the push tasks.
    pub async fn close(&self, last: Option<MarketEvent>, grace: Duration) {
        if let Some(ev) = last {
            let names: Vec<String> = self.lock().keys().cloned().collect();
            for n in names {
                self.send(&n, vec![ev.clone()]);
            }
        }
        let tasks: Vec<JoinHandle<()>> = {
            let mut g = self.lock();
            g.values_mut()
                .filter_map(|s| s.session.take())
                .map(|s| {
                    drop(s.tx);
                    s.task
                })
                .collect()
        };
        for mut t in tasks {
            if tokio::time::timeout(grace, &mut t).await.is_err() {
                t.abort();
            }
        }
    }
}

async fn push_loop(
    subscriber: String,
    mut rx: mpsc::Receiver<QuoteEventBatch>,
    sink: Arc<dyn PushSink>,
    failed: Arc<AtomicBool>,
    metrics: Arc<QuoteMetrics>,
) {
    while let Some(batch) = rx.recv().await {
        let bytes = match batch.encode() {
            Ok(b) => b,
            Err(e) => {
                warn!(
                    "quote.hub: push.encode.failed subscriber={subscriber} push_seq={} err=\"{e}\"",
                    batch.push_seq
                );
                continue;
            }
        };
        match sink.push(&bytes).await {
            Ok(()) => metrics.push.inc(&[("subscriber", &subscriber)]),
            Err(e) => {
                failed.store(true, Ordering::Release);
                let mut dropped = 1u64;
                rx.close();
                while rx.try_recv().is_ok() {
                    dropped += 1;
                }
                QuoteMetrics::add(&metrics.push_dropped, dropped);
                info!("quote.hub: session.lost subscriber={subscriber} push_seq={} dropped={dropped} err=\"{e}\" hint=\"pushes resume after the subscriber's next sync\"", batch.push_seq);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::registry::Verdict;
    use super::*;
    use crate::config::RegistryConfig;
    use kunlun_common::quote::sub::{ControlOp, Notice, SubItem};
    use kunlun_common::quote::QuoteSymbol;

    /// A sink that records payloads, can be blocked (pushes wait) and can fail.
    struct TestSink {
        got: Mutex<Vec<QuoteEventBatch>>,
        fail: AtomicBool,
        gate: tokio::sync::Semaphore,
    }

    #[async_trait]
    impl PushSink for TestSink {
        async fn push(&self, payload: &[u8]) -> anyhow::Result<()> {
            let _permit = self.gate.acquire().await?;
            if self.fail.load(Ordering::Acquire) {
                anyhow::bail!("no live link");
            }
            self.got.lock().unwrap().push(QuoteEventBatch::decode(payload).unwrap());
            Ok(())
        }

        fn is_connected(&self) -> bool {
            !self.fail.load(Ordering::Acquire)
        }
    }

    fn sink(open: bool) -> Arc<TestSink> {
        let s = TestSink {
            got: Mutex::new(Vec::new()),
            fail: AtomicBool::new(false),
            gate: tokio::sync::Semaphore::new(0),
        };
        if open {
            s.gate.add_permits(1_000);
        }
        Arc::new(s)
    }

    fn notice(day: u32) -> MarketEvent {
        MarketEvent::notice(Notice::SessionClosed {
            market: 2,
            trading_day: day,
        })
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    #[tokio::test]
    async fn numbering_order_and_a_full_queue_leaves_a_gap() {
        let m = Arc::new(QuoteMetrics::default());
        let hub = Hub::new(7, 2, m.clone());
        let s = sink(false);
        assert_eq!(hub.begin("order-cna", 1, s.clone(), &[]), 1);
        // The push task holds batch 1 (blocked), the queue holds 2 and 3, batch 4 is dropped.
        for d in 1..=4 {
            hub.send("order-cna", vec![notice(d)]);
            settle().await;
        }
        assert_eq!(
            hub.next_push_seq("order-cna"),
            Some(5),
            "the dropped batch used its number"
        );
        assert_eq!(QuoteMetrics::get(&m.push_dropped), 1);
        s.gate.add_permits(100);
        settle().await;
        hub.send("order-cna", vec![notice(5)]);
        settle().await;
        let seqs: Vec<(u64, u64)> = s
            .got
            .lock()
            .unwrap()
            .iter()
            .map(|b| (b.server_epoch, b.push_seq))
            .collect();
        assert_eq!(seqs, vec![(7, 1), (7, 2), (7, 3), (7, 5)]);
        // The same instance keeps its session; the answer tells the next number.
        assert_eq!(hub.begin("order-cna", 1, s.clone(), &[]), 6);
        assert_eq!(m.push.get(&[("subscriber", "order-cna")]), 4);
        assert!(!hub.send("nobody", vec![notice(1)]));
    }

    #[tokio::test]
    async fn a_lost_connection_ends_the_session_until_the_next_request() {
        let m = Arc::new(QuoteMetrics::default());
        let hub = Hub::new(1, 8, m.clone());
        let s = sink(true);
        hub.begin("position", 9, s.clone(), &[]);
        s.fail.store(true, Ordering::Release);
        hub.send("position", vec![notice(1)]);
        settle().await;
        assert_eq!(hub.connected(), vec![("position".to_string(), false)]);
        // Nothing is queued or numbered while the session is lost.
        assert!(!hub.send("position", vec![notice(2)]));
        assert_eq!(hub.next_push_seq("position"), Some(2));
        // The subscriber's next request starts a new session; numbering continues.
        s.fail.store(false, Ordering::Release);
        assert_eq!(hub.begin("position", 9, s.clone(), &[]), 2);
        hub.send("position", vec![notice(3)]);
        settle().await;
        assert_eq!(s.got.lock().unwrap().last().map(|b| b.push_seq), Some(2));
        assert_eq!(hub.connected(), vec![("position".to_string(), true)]);
        let v = hub.view();
        assert_eq!(v["sessions"][0]["sessions"], 2);
        assert_eq!(QuoteMetrics::get(&m.push_dropped), 2);
    }

    #[tokio::test]
    async fn routing_by_symbol_and_close() {
        let m = Arc::new(QuoteMetrics::default());
        let hub = Hub::new(1, 8, m);
        let mut reg = Registry::new(&RegistryConfig::default(), []);
        let sym = QuoteSymbol {
            market: 2,
            symbol: "600519".into(),
        };
        reg.apply(
            "order-cna",
            ControlOp::Add,
            &[(SubItem::new(&sym, None), Verdict::Ok)],
            0,
        )
        .unwrap();
        let (a, b) = (sink(true), sink(true));
        hub.begin("order-cna", 1, a.clone(), &[]);
        hub.begin("gateway", 2, b.clone(), &[]);
        hub.route(
            &reg,
            MarketEvent::notice(Notice::SymbolUnknown {
                market: 2,
                symbol: "600519".into(),
            }),
        );
        hub.route(&reg, notice(20261102));
        hub.close(Some(MarketEvent::notice(Notice::ShuttingDown)), Duration::from_secs(1))
            .await;
        let kinds = |s: &TestSink| s.got.lock().unwrap().iter().map(|b| b.push_seq).collect::<Vec<_>>();
        assert_eq!(kinds(&a), vec![1, 2, 3], "symbol event, market notice, shutting down");
        assert_eq!(kinds(&b), vec![1, 2], "market notice and shutting down only");
        assert_eq!(
            b.got.lock().unwrap()[1].events,
            vec![MarketEvent::notice(Notice::ShuttingDown)]
        );
    }

    fn calendar(version: u64) -> MarketEvent {
        let holidays = vec![chrono::NaiveDate::from_ymd_opt(2026, 10, 1).unwrap()];
        MarketEvent::calendar(kunlun_common::market::trading_calendar::CalendarSnapshot {
            market: "cna".into(),
            version,
            sha256: kunlun_common::market::trading_calendar::sha256_of(&holidays, &[]),
            years: vec![2026],
            holidays,
            provisional: vec![],
            overrides: vec![],
            as_of_us: 1,
        })
    }

    #[tokio::test]
    async fn a_calendar_goes_only_to_the_subscribers_that_declared_it() {
        let m = Arc::new(QuoteMetrics::default());
        let hub = Hub::new(1, 8, m);
        let reg = Registry::new(&RegistryConfig::default(), []);
        let declared = vec![FEATURE_CALENDAR.to_string()];
        let (account, order, gateway) = (sink(true), sink(true), sink(true));
        assert_eq!(hub.begin("account", 1, account.clone(), &declared), 1);
        hub.begin("order-cna", 2, order.clone(), &declared);
        hub.begin("gateway", 3, gateway.clone(), &[]);
        assert_eq!(hub.declaring(FEATURE_CALENDAR), ["account", "order-cna"]);
        hub.route(&reg, calendar(1));
        hub.route(&reg, notice(20261109));
        // The next request of order-cna declares nothing: no calendar any more.
        hub.begin("order-cna", 2, order.clone(), &[]);
        hub.route(&reg, calendar(2));
        settle().await;
        let got = |s: &TestSink| {
            s.got
                .lock()
                .unwrap()
                .iter()
                .map(|b| (b.push_seq, b.events[0].clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            got(&account),
            vec![(1, calendar(1)), (2, notice(20261109)), (3, calendar(2))],
            "numbered in order like any batch"
        );
        assert_eq!(got(&order), vec![(1, calendar(1)), (2, notice(20261109))]);
        assert_eq!(got(&gateway), vec![(1, notice(20261109))], "the notice only");
        let v = hub.view();
        assert_eq!(v["sessions"][0]["features"], serde_json::json!(["calendar"]));
        assert_eq!(v["sessions"][2]["features"], serde_json::json!([]));
        // A lost connection keeps the declaration until the next request replaces it.
        account.fail.store(true, Ordering::Release);
        hub.route(&reg, calendar(3));
        settle().await;
        assert_eq!(hub.declaring(FEATURE_CALENDAR), ["account"]);
    }
}
