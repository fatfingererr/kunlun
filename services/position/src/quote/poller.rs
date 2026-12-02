//! [`QuotePoller`]: the task that fetches the quotes of the poll list.
//!
//! Every `[quote] poll_interval_ms` (the first poll right at the start) it takes the latest
//! [`PollList`], cuts it into chunks of at most `max_symbols_per_request`, and fetches the chunks
//! one after the other, each within `request_timeout_ms`. A chunk that fails or times out is
//! counted and logged through a [`PeerDownThrottle`]; the other chunks of the poll still run. The
//! valid snapshots of the requested symbols, and the requested symbols the source does not know,
//! go to the engine's quote lane; snapshots that break the snapshot rules or answer a symbol that
//! was not requested are dropped and counted. A poll that takes longer than the interval delays
//! the next one rather than piling polls up.
//!
//! Quotes a source pushes on its own ([`QuoteSource::subscribe`]) are filtered against the
//! current list and applied the same way. A source that pushes every change itself
//! ([`QuoteSource::polls`] is `false`, the subscription at the quote service) is never fetched on
//! the timer: the task only hands its pushes on.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::peer_down_throttle::{LogDecision, PeerDownThrottle};
use kunlun_common::quote::{QuoteResponse, QuoteSymbol};
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use super::poll_list::PollList;
use super::{QuoteError, QuoteSource, QuoteUpdate};
use crate::config::QuoteConfig;
use crate::engine::actor::{micros, Clock};
use crate::metrics::PositionMetrics;

/// `[quote]` settings of the poller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollerSettings {
    /// Interval between two polls.
    pub interval: Duration,
    /// Most symbols per request.
    pub max_per_request: usize,
    /// Longest wait for one request.
    pub timeout: Duration,
}

impl PollerSettings {
    /// Settings of `cfg`.
    pub fn from_config(cfg: &QuoteConfig) -> Self {
        Self {
            interval: Duration::from_millis(cfg.poll_interval_ms.max(1)),
            max_per_request: cfg.max_symbols_per_request.max(1),
            timeout: Duration::from_millis(cfg.request_timeout_ms.max(1)),
        }
    }
}

/// Poller statistics shown by the administration interface.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PollerSnapshot {
    /// Polls with at least one symbol.
    pub polls: u64,
    /// Requests sent.
    pub requests: u64,
    /// Requests that failed or timed out.
    pub failures: u64,
    /// Requests failed in a row, up to the last one.
    pub consecutive_failures: u64,
    /// Start of the last poll (engine time, microseconds).
    pub last_poll_us: Option<i64>,
    /// Last request answered.
    pub last_ok_us: Option<i64>,
    /// Last failure.
    pub last_error: Option<String>,
    /// Time of the last failure.
    pub last_error_us: Option<i64>,
    /// Answers the source handed in on its own.
    pub pushes: u64,
    /// Time of the last of them.
    pub last_push_us: Option<i64>,
}

/// Statistics shared by the poller and the administration interface.
#[derive(Debug, Default)]
pub struct PollerStats {
    inner: Mutex<PollerSnapshot>,
}

impl PollerStats {
    /// Current statistics.
    pub fn snapshot(&self) -> PollerSnapshot {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn update(&self, f: impl FnOnce(&mut PollerSnapshot)) {
        f(&mut self.inner.lock().unwrap_or_else(|p| p.into_inner()));
    }
}

/// What one poll did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollRound {
    /// Symbols on the list.
    pub symbols: usize,
    /// Requests sent.
    pub requests: usize,
    /// Requests answered.
    pub ok: usize,
    /// Requests that failed or timed out.
    pub failed: usize,
    /// Of which timed out.
    pub timeouts: usize,
    /// Snapshots handed to the engine.
    pub quotes: usize,
    /// Symbols reported unknown.
    pub unknown: usize,
    /// Snapshots dropped (invalid, or for a symbol not requested).
    pub dropped: usize,
}

/// The engine's quote lane is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineStopped;

/// The polling task.
pub struct QuotePoller {
    source: Arc<dyn QuoteSource>,
    list: watch::Receiver<Arc<PollList>>,
    sink: mpsc::Sender<QuoteUpdate>,
    settings: PollerSettings,
    stats: Arc<PollerStats>,
    metrics: Arc<PositionMetrics>,
    clock: Clock,
    throttle: PeerDownThrottle,
}

/// The parts of `resp` that answer `requested`: valid snapshots of requested symbols and the
/// requested unknown symbols, with the number of snapshots dropped.
pub fn filter_response(requested: &BTreeSet<QuoteSymbol>, resp: QuoteResponse) -> (QuoteUpdate, usize) {
    let mut update = QuoteUpdate::default();
    let mut dropped = 0;
    for q in resp.quotes {
        if q.validate().is_ok() && requested.contains(&q.symbol()) {
            update.quotes.push(q);
        } else {
            dropped += 1;
        }
    }
    update.unknown = resp.unknown.into_iter().filter(|s| requested.contains(s)).collect();
    (update, dropped)
}

impl QuotePoller {
    /// Poller of the lists published on `list`, delivering to `sink`.
    pub fn new(
        source: Arc<dyn QuoteSource>,
        list: watch::Receiver<Arc<PollList>>,
        sink: mpsc::Sender<QuoteUpdate>,
        settings: PollerSettings,
        stats: Arc<PollerStats>,
        metrics: Arc<PositionMetrics>,
        clock: Clock,
    ) -> Self {
        Self {
            source,
            list,
            sink,
            settings,
            stats,
            metrics,
            clock,
            throttle: PeerDownThrottle::new(),
        }
    }

    fn now_us(&self) -> i64 {
        micros((self.clock)())
    }

    fn failed(&mut self, e: &QuoteError, symbols: usize) {
        PositionMetrics::inc(&self.metrics.quote_failures);
        if matches!(e, QuoteError::Timeout(_)) {
            PositionMetrics::inc(&self.metrics.quote_timeouts);
        }
        let now = self.now_us();
        self.stats.update(|s| {
            s.failures += 1;
            s.consecutive_failures += 1;
            s.last_error = Some(e.to_string());
            s.last_error_us = Some(now);
        });
        let source = self.source.name();
        match self.throttle.on_failure() {
            LogDecision::Warn { suppressed_since_last } => {
                warn!("position.quote: fetch.failed source={source} symbols={symbols} suppressed={suppressed_since_last} err=\"{e}\"");
            }
            LogDecision::Escalate {
                down_for_ms,
                suppressed,
            } => {
                error!(
                    "position.quote: source.down source={source} down.ms={down_for_ms} suppressed={suppressed} err=\"{e}\" hint=\"marks fall back to the last trade once quotes turn stale\""
                );
            }
            LogDecision::Suppress => {}
        }
    }

    fn answered(&mut self) {
        let now = self.now_us();
        self.stats.update(|s| {
            s.consecutive_failures = 0;
            s.last_ok_us = Some(now);
        });
        if let Some(r) = self.throttle.on_success() {
            info!(
                "position.quote: source.recovered source={} downtime.ms={} suppressed={}",
                self.source.name(),
                r.downtime_ms,
                r.suppressed
            );
        }
    }

    async fn deliver(&self, update: QuoteUpdate) -> Result<(), EngineStopped> {
        if update.quotes.is_empty() && update.unknown.is_empty() {
            return Ok(());
        }
        self.sink.send(update).await.map_err(|_| EngineStopped)
    }

    /// Poll the current list once.
    pub async fn poll_once(&mut self) -> Result<PollRound, EngineStopped> {
        let list = self.list.borrow_and_update().clone();
        let symbols = list.symbols();
        let mut round = PollRound {
            symbols: symbols.len(),
            ..PollRound::default()
        };
        if symbols.is_empty() {
            return Ok(round);
        }
        PositionMetrics::inc(&self.metrics.quote_polls);
        let now = self.now_us();
        self.stats.update(|s| {
            s.polls += 1;
            s.last_poll_us = Some(now);
        });
        for chunk in symbols.chunks(self.settings.max_per_request) {
            round.requests += 1;
            PositionMetrics::inc(&self.metrics.quote_requests);
            self.stats.update(|s| s.requests += 1);
            let answer = match tokio::time::timeout(self.settings.timeout, self.source.fetch(chunk)).await {
                Ok(r) => r,
                Err(_) => Err(QuoteError::Timeout(
                    u64::try_from(self.settings.timeout.as_millis()).unwrap_or(u64::MAX),
                )),
            };
            match answer {
                Ok(resp) => {
                    round.ok += 1;
                    self.answered();
                    let requested: BTreeSet<QuoteSymbol> = chunk.iter().cloned().collect();
                    let (update, dropped) = filter_response(&requested, resp);
                    round.quotes += update.quotes.len();
                    round.unknown += update.unknown.len();
                    round.dropped += dropped;
                    PositionMetrics::add(&self.metrics.quote_snapshots, update.quotes.len() as u64);
                    PositionMetrics::add(&self.metrics.quote_unknown, update.unknown.len() as u64);
                    PositionMetrics::add(&self.metrics.quote_dropped, dropped as u64);
                    self.deliver(update).await?;
                }
                Err(e) => {
                    round.failed += 1;
                    if matches!(e, QuoteError::Timeout(_)) {
                        round.timeouts += 1;
                    }
                    self.failed(&e, chunk.len());
                }
            }
        }
        Ok(round)
    }

    async fn pushed(&self, resp: QuoteResponse) -> Result<(), EngineStopped> {
        let now = self.now_us();
        self.stats.update(|s| {
            s.pushes += 1;
            s.last_push_us = Some(now);
        });
        PositionMetrics::inc(&self.metrics.quote_pushes);
        let requested: BTreeSet<QuoteSymbol> = self.list.borrow().symbols().into_iter().collect();
        let (update, dropped) = filter_response(&requested, resp);
        PositionMetrics::add(&self.metrics.quote_snapshots, update.quotes.len() as u64);
        PositionMetrics::add(&self.metrics.quote_unknown, update.unknown.len() as u64);
        PositionMetrics::add(&self.metrics.quote_dropped, dropped as u64);
        self.deliver(update).await
    }

    /// Poll (when the source is polled) and hand pushed quotes on until `stop` turns `true` or
    /// the engine's quote lane closes.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(self.settings.interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut pushes = self.source.subscribe();
        let mut stop_in_poll = stop.clone();
        let polls = self.source.polls();
        if polls {
            info!(
                "position.quote: poller.started source={} interval.ms={} max.symbols={} timeout.ms={}",
                self.source.name(),
                self.settings.interval.as_millis(),
                self.settings.max_per_request,
                self.settings.timeout.as_millis()
            );
        } else {
            info!("position.quote: poller.started source={} mode=push", self.source.name());
        }
        loop {
            tokio::select! {
                _ = stopped(&mut stop) => break,
                _ = tick.tick(), if polls => {
                    let stopped = tokio::select! {
                        r = self.poll_once() => r.is_err(),
                        _ = stopped(&mut stop_in_poll) => true,
                    };
                    if stopped {
                        break;
                    }
                }
                r = next_push(&mut pushes) => match r {
                    Some(resp) => {
                        if self.pushed(resp).await.is_err() {
                            break;
                        }
                    }
                    None => pushes = None,
                },
            }
        }
        info!("position.quote: poller.stopped source={}", self.source.name());
    }
}

/// Completes once `stop` turns `true` (or its sender is gone).
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

/// The next pushed response; never ready without a subscription.
async fn next_push(rx: &mut Option<mpsc::Receiver<QuoteResponse>>) -> Option<QuoteResponse> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quote::poll_list::{PollSettings, PollTracker};
    use async_trait::async_trait;
    use kunlun_common::market::Market;
    use kunlun_common::position::SymbolKey;
    use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Answers every symbol at 10 except: chunks holding "FAIL" fail, chunks holding "SLOW" never
    /// answer in time, and "ODD" is answered with an invalid price plus a symbol not requested.
    struct Scripted {
        calls: AtomicUsize,
        sizes: Mutex<Vec<usize>>,
        push: Mutex<Option<mpsc::Receiver<QuoteResponse>>>,
    }

    impl Scripted {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
                sizes: Mutex::new(Vec::new()),
                push: Mutex::new(None),
            }
        }
    }

    fn snap(s: &QuoteSymbol, last: &str) -> QuoteSnapshot {
        QuoteSnapshot {
            market: s.market,
            symbol: s.symbol.clone(),
            trading_day: 20261030,
            last: Some(last.into()),
            bid: None,
            ask: None,
            prev_close: None,
            close: None,
            ts_us: 1,
            status: QuoteStatus::Normal,
            ..QuoteSnapshot::default()
        }
    }

    #[async_trait]
    impl QuoteSource for Scripted {
        fn name(&self) -> &'static str {
            "scripted"
        }

        async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.sizes.lock().unwrap().push(symbols.len());
            if symbols.iter().any(|s| s.symbol == "FAIL") {
                return Err(QuoteError::Unavailable("refused".into()));
            }
            if symbols.iter().any(|s| s.symbol == "SLOW") {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            let mut resp = QuoteResponse::default();
            for s in symbols {
                match s.symbol.as_str() {
                    "ODD" => {
                        resp.quotes.push(snap(s, "-1"));
                        resp.quotes.push(snap(
                            &QuoteSymbol {
                                market: 2,
                                symbol: "NOTASKED".into(),
                            },
                            "5",
                        ));
                    }
                    "GONE" => resp.unknown.push(s.clone()),
                    _ => resp.quotes.push(snap(s, "10")),
                }
            }
            resp.unknown.push(QuoteSymbol {
                market: 2,
                symbol: "OTHER".into(),
            });
            Ok(resp)
        }

        fn subscribe(&self) -> Option<mpsc::Receiver<QuoteResponse>> {
            self.push.lock().unwrap().take()
        }
    }

    fn tracker(symbols: &[&str]) -> PollTracker {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w.toml");
        let list = symbols
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ");
        std::fs::write(&path, format!("cna = [{list}]\n")).unwrap();
        let mut t = PollTracker::new(
            PollSettings {
                watchlist: Some(path),
                ..PollSettings::default()
            },
            &BTreeSet::new(),
        );
        t.reload_watchlist();
        t
    }

    fn poller(
        source: Arc<Scripted>,
        t: &PollTracker,
        max: usize,
        metrics: Arc<PositionMetrics>,
    ) -> (QuotePoller, mpsc::Receiver<QuoteUpdate>) {
        let (tx, rx) = mpsc::channel(64);
        let settings = PollerSettings {
            interval: Duration::from_millis(20),
            max_per_request: max,
            timeout: Duration::from_millis(100),
        };
        let p = QuotePoller::new(
            source,
            t.subscribe(),
            tx,
            settings,
            Arc::new(PollerStats::default()),
            metrics,
            crate::engine::actor::system_clock(),
        );
        (p, rx)
    }

    #[tokio::test]
    async fn the_list_is_fetched_in_chunks() {
        let names: Vec<String> = (0..7).map(|i| format!("60000{i}")).collect();
        let t = tracker(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let src = Arc::new(Scripted::new());
        let metrics = Arc::new(PositionMetrics::default());
        let (mut p, mut rx) = poller(src.clone(), &t, 3, metrics.clone());
        let round = p.poll_once().await.unwrap();
        assert_eq!(
            round,
            PollRound {
                symbols: 7,
                requests: 3,
                ok: 3,
                quotes: 7,
                ..PollRound::default()
            }
        );
        assert_eq!(*src.sizes.lock().unwrap(), vec![3, 3, 1]);
        let mut got = 0;
        while let Ok(u) = rx.try_recv() {
            got += u.quotes.len();
            assert!(
                u.unknown.is_empty(),
                "unknown symbols that were not requested are dropped"
            );
        }
        assert_eq!(got, 7);
        assert_eq!(PositionMetrics::get(&metrics.quote_requests), 3);
        assert_eq!(PositionMetrics::get(&metrics.quote_snapshots), 7);
        let s = p.stats.snapshot();
        assert_eq!((s.polls, s.requests, s.failures), (1, 3, 0));
        assert!(s.last_ok_us.is_some());
        // An empty list sends nothing.
        let empty = PollTracker::new(PollSettings::default(), &BTreeSet::new());
        let (mut p, _rx) = poller(src.clone(), &empty, 3, metrics.clone());
        assert_eq!(p.poll_once().await.unwrap(), PollRound::default());
    }

    #[tokio::test]
    async fn a_failed_or_slow_chunk_does_not_stop_the_others() {
        let t = tracker(&["000001", "000002", "FAIL", "GONE", "ODD", "SLOW", "600519"]);
        let src = Arc::new(Scripted::new());
        let metrics = Arc::new(PositionMetrics::default());
        let (mut p, mut rx) = poller(src.clone(), &t, 2, metrics.clone());
        let order: Vec<String> = t.current().entries.iter().map(|e| e.sym.symbol.to_string()).collect();
        assert_eq!(order, ["000001", "000002", "600519", "FAIL", "GONE", "ODD", "SLOW"]);
        // Chunks: [000001, 000002] [600519, FAIL] [GONE, ODD] [SLOW]
        let began = tokio::time::Instant::now();
        let round = p.poll_once().await.unwrap();
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "the slow chunk is cut at the timeout"
        );
        assert_eq!(
            round,
            PollRound {
                symbols: 7,
                requests: 4,
                ok: 2,
                failed: 2,
                timeouts: 1,
                quotes: 2,
                unknown: 1,
                dropped: 2
            }
        );
        let mut quotes = Vec::new();
        let mut unknown = Vec::new();
        while let Ok(u) = rx.try_recv() {
            quotes.extend(u.quotes.into_iter().map(|q| q.symbol));
            unknown.extend(u.unknown.into_iter().map(|q| q.symbol));
        }
        assert_eq!(quotes, ["000001", "000002"]);
        assert_eq!(unknown, ["GONE"]);
        assert_eq!(PositionMetrics::get(&metrics.quote_failures), 2);
        assert_eq!(PositionMetrics::get(&metrics.quote_timeouts), 1);
        assert_eq!(PositionMetrics::get(&metrics.quote_dropped), 2);
        let s = p.stats.snapshot();
        assert_eq!(
            (s.failures, s.consecutive_failures),
            (2, 1),
            "the last chunk timed out after one answered"
        );
        assert!(s.last_error.as_deref().unwrap().contains("no answer"), "{s:?}");
        // The next poll runs again from the start.
        p.poll_once().await.unwrap();
        assert_eq!(src.calls.load(Ordering::SeqCst), 8);
    }

    #[tokio::test]
    async fn run_polls_on_its_interval_and_forwards_pushes() {
        let t = tracker(&["600519"]);
        let src = Arc::new(Scripted::new());
        let (push_tx, push_rx) = mpsc::channel(4);
        *src.push.lock().unwrap() = Some(push_rx);
        let (p, mut rx) = poller(src.clone(), &t, 10, Arc::new(PositionMetrics::default()));
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(p.run(stop_rx));
        for _ in 0..3 {
            let u = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(u.quotes[0].symbol, "600519");
        }
        // A pushed answer is filtered against the list.
        let sym = QuoteSymbol::of(&SymbolKey::new(Market::CnA, "600519"));
        push_tx
            .send(QuoteResponse {
                request_id: 0,
                quotes: vec![
                    snap(&sym, "11"),
                    snap(
                        &QuoteSymbol {
                            market: 2,
                            symbol: "000001".into(),
                        },
                        "1",
                    ),
                ],
                ..QuoteResponse::default()
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let u = tokio::time::timeout_at(deadline, rx.recv()).await.unwrap().unwrap();
            if u.quotes[0].last.as_deref() == Some("11") {
                assert_eq!(u.quotes.len(), 1);
                break;
            }
        }
        stop_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        // A closed engine lane stops the poller.
        let (p, rx) = poller(src, &t, 10, Arc::new(PositionMetrics::default()));
        drop(rx);
        let (_stop_tx, stop_rx) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(5), p.run(stop_rx))
            .await
            .unwrap();
    }

    /// Pushes everything itself: never fetched.
    struct Pushing {
        calls: AtomicUsize,
        push: Mutex<Option<mpsc::Receiver<QuoteResponse>>>,
    }

    #[async_trait]
    impl QuoteSource for Pushing {
        fn name(&self) -> &'static str {
            "pushing"
        }

        async fn fetch(&self, _symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(QuoteResponse::default())
        }

        fn subscribe(&self) -> Option<mpsc::Receiver<QuoteResponse>> {
            self.push.lock().unwrap().take()
        }

        fn polls(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn a_pushing_source_is_never_fetched_on_the_timer() {
        let t = tracker(&["600519"]);
        let (push_tx, push_rx) = mpsc::channel(4);
        let src = Arc::new(Pushing {
            calls: AtomicUsize::new(0),
            push: Mutex::new(Some(push_rx)),
        });
        let (tx, mut rx) = mpsc::channel(64);
        let settings = PollerSettings {
            interval: Duration::from_millis(10),
            max_per_request: 10,
            timeout: Duration::from_millis(100),
        };
        let stats = Arc::new(PollerStats::default());
        let metrics = Arc::new(PositionMetrics::default());
        let p = QuotePoller::new(
            src.clone(),
            t.subscribe(),
            tx,
            settings,
            stats.clone(),
            metrics.clone(),
            crate::engine::actor::system_clock(),
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(p.run(stop_rx));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            src.calls.load(Ordering::SeqCst),
            0,
            "ten intervals passed without a fetch"
        );
        assert!(rx.try_recv().is_err());
        let sym = QuoteSymbol::of(&SymbolKey::new(Market::CnA, "600519"));
        push_tx
            .send(QuoteResponse {
                quotes: vec![
                    snap(&sym, "11"),
                    snap(
                        &QuoteSymbol {
                            market: 2,
                            symbol: "000001".into(),
                        },
                        "1",
                    ),
                ],
                unknown: vec![sym.clone()],
                ..QuoteResponse::default()
            })
            .await
            .unwrap();
        let u = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (u.quotes.len(), u.quotes[0].last.as_deref(), u.unknown.clone()),
            (1, Some("11"), vec![sym]),
            "filtered against the list"
        );
        let s = stats.snapshot();
        assert_eq!((s.polls, s.requests, s.pushes), (0, 0, 1));
        assert!(s.last_push_us.is_some());
        assert_eq!(
            (
                PositionMetrics::get(&metrics.quote_pushes),
                PositionMetrics::get(&metrics.quote_dropped)
            ),
            (1, 1)
        );
        stop_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(src.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn settings_of_the_configuration() {
        let s = PollerSettings::from_config(&QuoteConfig::default());
        assert_eq!(
            s,
            PollerSettings {
                interval: Duration::from_secs(3),
                max_per_request: 500,
                timeout: Duration::from_secs(1)
            }
        );
    }
}
