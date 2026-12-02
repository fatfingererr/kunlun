//! The history fetch of newly active symbols, with the store on a SQLite file and a scripted
//! source on the real clock (store reads need it): one request of `history_bars` bars per
//! symbol, bars written to the store and never pushed, no second request once the store covers
//! the window (also after a restart), retries after failures, rounds that keep their slots while
//! a slow history answer is on its way, each source asked for at most what it serves (the
//! fallbacks taking a failed request along the chain, the window the smallest request of the
//! chain), and `bars-reset` making the next start fetch again.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::quote::sub::MarketEvent;
use kunlun_quote::config::{CnaConfig, QuoteConfig};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::core::module::{AdminView, MarketModule, ModuleCtx, NamedTask};
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome};
use kunlun_quote::markets::cna::{CnaInstruments, CnaModule, CnaParts, FallbackSource};
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::{cli, Store, StoreRuntime};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

/// Bars of the history fetch in these tests: ten trading days.
const HISTORY: u32 = 480;

type Fallback = Box<dyn Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync>;

/// A service configuration whose store is the one of these tests (for the subcommands).
fn quote_config(dir: &Path) -> QuoteConfig {
    let mut cfg = QuoteConfig::default();
    cfg.database.sqlite_path = dir.join("quote.sqlite3");
    cfg.database.buffer.path = dir.join("quote-buffer.sqlite3");
    cfg.admin.bind = "127.0.0.1:0".into();
    cfg
}

/// The store of these tests.
async fn open_store(dir: &Path, metrics: &Arc<QuoteMetrics>) -> (Store, StoreRuntime) {
    Store::open(&quote_config(dir).database, metrics.clone(), None)
        .await
        .unwrap()
}

fn cna_config() -> CnaConfig {
    let mut cfg = CnaConfig::default();
    cfg.schedule.min_interval_ms = 50;
    cfg.schedule.history_bars = HISTORY;
    cfg
}

struct Harness {
    module: Arc<CnaModule>,
    source: Arc<ScriptedBars>,
    events: Arc<Mutex<Vec<(i64, MarketEvent)>>>,
    clock: Clock,
    stop: watch::Sender<bool>,
    tasks: Vec<NamedTask>,
}

fn harness(cfg: CnaConfig, clock: Clock, store: &Store, metrics: Arc<QuoteMetrics>, fallback: Fallback) -> Harness {
    let source = Arc::new(ScriptedBars::new(clock.clone(), fallback));
    harness_with(cfg, clock, store, metrics, source, None)
}

/// [`harness`] with the scripted `source` and a second scripted source as the fallback.
fn harness_with(
    cfg: CnaConfig,
    clock: Clock,
    store: &Store,
    metrics: Arc<QuoteMetrics>,
    source: Arc<ScriptedBars>,
    second: Option<Arc<ScriptedBars>>,
) -> Harness {
    harness_chain(cfg, clock, store, metrics, source, second.into_iter().collect())
}

/// [`harness`] with the scripted `source` and the scripted `fallbacks` in rank order.
fn harness_chain(
    cfg: CnaConfig,
    clock: Clock,
    store: &Store,
    metrics: Arc<QuoteMetrics>,
    source: Arc<ScriptedBars>,
    fallbacks: Vec<Arc<ScriptedBars>>,
) -> Harness {
    let module = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&cfg.market_params()),
        calendar: CnaCalendar::new(&cfg.trading_weekdays),
        cfg,
        source: source.clone(),
        clock: clock.clone(),
        metrics: metrics.clone(),
        jitter: Arc::new(|| 0),
        source_label: "scripted".into(),
        fallbacks: fallbacks
            .into_iter()
            .map(|s| FallbackSource {
                label: s.name().into(),
                source: s,
            })
            .collect(),
        revise: None,
        store: Some(store.clone()),
    })
    .unwrap();
    let (tx, mut rx) = mpsc::channel(65_536);
    let events = Arc::new(Mutex::new(Vec::new()));
    let (sink, c) = (events.clone(), clock.clone());
    tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            sink.lock().unwrap().push((c.now_us(), e));
        }
    });
    let (stop, stop_rx) = watch::channel(false);
    let tasks = module.clone().spawn(ModuleCtx {
        events: tx,
        stop: stop_rx,
    });
    Harness {
        module,
        source,
        events,
        clock,
        stop,
        tasks,
    }
}

impl Harness {
    fn activate(&self, symbols: &[&str]) {
        let v: Vec<String> = symbols.iter().map(|s| s.to_string()).collect();
        self.module.on_active_changed(&v, &[]);
    }

    fn deactivate(&self, symbols: &[&str]) {
        let v: Vec<String> = symbols.iter().map(|s| s.to_string()).collect();
        self.module.on_active_changed(&[], &v);
    }

    /// The history entry of `symbol` in `/admin/schedule`.
    fn history(&self, symbol: &str) -> Value {
        let view = self.module.admin(AdminView::Schedule, self.clock.now_us()).unwrap();
        view["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["symbol"] == symbol)
            .map(|s| s["history"].clone())
            .unwrap_or(Value::Null)
    }

    async fn wait_history(&self, symbol: &str, state: &str) {
        self.wait_until(symbol, state, |h| h["state"] == state).await;
    }

    async fn wait_until(&self, symbol: &str, what: &str, check: impl Fn(&Value) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !check(&self.history(symbol)) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{symbol}: history {} is not {what}",
                self.history(symbol)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn history_calls(&self, symbol: &str) -> Vec<i64> {
        self.source
            .calls_for(symbol)
            .into_iter()
            .filter(|c| c.req.datalen == HISTORY)
            .map(|c| c.at_us)
            .collect()
    }

    /// Every bar pushed: `(symbol, bar_end_us)`.
    fn pushed(&self) -> Vec<(String, i64)> {
        let ev: Vec<MarketEvent> = self.events.lock().unwrap().iter().map(|(_, e)| e.clone()).collect();
        bar_keys(&ev).into_iter().map(|(s, end, _, _)| (s, end)).collect()
    }

    async fn stop(self) {
        let _ = self.stop.send(true);
        for t in self.tasks {
            let _ = tokio::time::timeout(WAIT, t.handle).await;
        }
    }
}

/// Monday 2026-11-02 at `h:m:s`.
fn mon(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 2, h, m, s)
}

/// Bars stored for `symbol`.
async fn stored(store: &Store, symbol: &str) -> Vec<i64> {
    assert!(store.flush(WAIT).await, "store flush");
    store.bar_ends_between(symbol, 300, 0, i64::MAX).await
}

/// A newly active symbol: its first fetch, then one history request of `history_bars` bars whose
/// older bars land in the store without being pushed; the same symbol active again, or after a
/// restart, is compared with the store and not fetched again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_symbol_gets_its_history_once() {
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    let clock = Clock::starting_at(mon(16, 0, 0));
    let h = harness(
        cna_config(),
        clock.clone(),
        &store,
        metrics.clone(),
        Box::new(synthetic),
    );
    assert_eq!(h.history("600519"), Value::Null);
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    let calls = h.source.calls_for("600519");
    let asked: Vec<(u32, u64)> = calls.iter().map(|c| (c.req.datalen, c.req.timeout_ms)).collect();
    assert_eq!(
        asked,
        vec![(48, 5_000), (HISTORY, 60_000)],
        "the first fetch, then one history request"
    );
    // The store holds the ten days; only the first fetch's bars were pushed.
    let ends = stored(&store, "600519").await;
    assert_eq!(ends.len(), 480);
    assert_eq!(
        (ends[0], *ends.last().unwrap()),
        (sh(2026, 10, 20, 9, 35, 0), mon(15, 0, 0))
    );
    let pushed = h.pushed();
    assert_eq!(pushed.len(), 48, "{pushed:?}");
    assert!(
        pushed.iter().all(|(_, end)| *end >= mon(9, 35, 0)),
        "no history bar is pushed"
    );
    let hist = h.history("600519");
    assert_eq!(
        (
            hist["bars"].as_u64(),
            hist["written"].as_u64(),
            hist["failures"].as_u64()
        ),
        (Some(480), Some(432), Some(0)),
        "{hist}"
    );
    assert_eq!(
        (hist["earliest_us"].as_i64(), hist["latest_us"].as_i64()),
        (Some(sh(2026, 10, 20, 9, 35, 0)), Some(mon(15, 0, 0)))
    );
    assert!(
        hist["stored"].as_u64().is_some_and(|n| n <= 48),
        "the comparison saw at most the first fetch's bars: {hist}"
    );
    assert_eq!(metrics.history.get(&[("market", "cna"), ("outcome", "ok")]), 1);
    assert_eq!(QuoteMetrics::get(&metrics.history_bars), 432);
    assert_eq!(
        QuoteMetrics::get(&metrics.bars_new),
        48,
        "history bars are not new bars of the feed"
    );
    // Memory keeps what it kept: the first fetch's day.
    let mem = h
        .module
        .admin(
            AdminView::Bars {
                symbol: "600519",
                day: None,
            },
            clock.now_us(),
        )
        .unwrap();
    assert_eq!(mem["bars"].as_array().unwrap().len(), 48);
    // Active again: compared with the store, covered, no request.
    h.deactivate(&["600519"]);
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.history_calls("600519").len(), 1);
    assert_eq!(metrics.history.get(&[("market", "cna"), ("outcome", "covered")]), 1);
    h.stop().await;
    // A restart on the same store: the first fetch asks only for the missing bars and the window
    // is covered.
    let clock = Clock::starting_at(mon(16, 30, 0));
    let metrics2 = Arc::new(QuoteMetrics::default());
    let h = harness(cna_config(), clock, &store, metrics2.clone(), Box::new(synthetic));
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = h.source.calls_for("600519");
    assert_eq!(calls.len(), 1, "no history request after the restart: {calls:?}");
    assert!(calls[0].req.datalen < 48);
    assert_eq!(h.history("600519")["stored"].as_u64(), Some(480));
    assert_eq!(metrics2.history.get(&[("market", "cna"), ("outcome", "covered")]), 1);
    assert_eq!(metrics2.history.get(&[("market", "cna"), ("outcome", "ok")]), 0);
    assert!(h.pushed().is_empty(), "nothing pushed again");
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// A store holding only part of the window gets the history fetch; stored bars that were left
/// forming become complete with a higher revision, complete ones are left alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partial_store_is_completed() {
    use kunlun_common::quote::cna::CnaBar;
    use kunlun_quote::store::rows::BarRow;
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    // Two stored bars of 2026-10-27: one left forming, one complete with another close.
    let forming = sh(2026, 10, 27, 10, 0, 0);
    let complete = sh(2026, 10, 27, 10, 5, 0);
    let row = |end: i64, close: &str, is_final: bool, rev: u32| BarRow {
        symbol: "600519".into(),
        period_s: 300,
        trading_day: 20261027,
        bar: CnaBar {
            bar_end_us: end,
            open: "10.00".into(),
            high: "10.50".into(),
            low: "9.50".into(),
            close: close.into(),
            volume: 5,
            is_final,
            rev,
        },
        source: "scripted".into(),
        first_seen_us: end,
        updated_us: end,
    };
    store.bars(vec![row(forming, "10.00", false, 1), row(complete, "10.40", true, 2)]);
    assert!(store.flush(WAIT).await);
    let clock = Clock::starting_at(mon(16, 0, 0));
    let h = harness(cna_config(), clock, &store, metrics.clone(), Box::new(synthetic));
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    assert_eq!(h.history_calls("600519").len(), 1);
    assert_eq!(stored(&store, "600519").await.len(), 480);
    let rows = store.bars_between("600519", 300, forming - 1, complete + 1, 10).await;
    let got: Vec<(i64, u32, bool, String)> = rows
        .iter()
        .map(|r| (r.bar.bar_end_us, r.bar.rev, r.bar.is_final, r.bar.close.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (forming, 2, true, close_of(forming)),
            (complete, 3, true, close_of(complete))
        ],
        "both corrected with the next revision"
    );
    assert_eq!(h.history("600519")["written"].as_u64(), Some(432));
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// A failed history fetch is tried again after the breaker's first pause, doubled per failure;
/// two failures in a row do not open the breaker (it needs three).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_history_fetch_is_retried_with_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    let mut cfg = cna_config();
    cfg.breaker.backoff_initial_s = 1;
    cfg.breaker.backoff_max_s = 8;
    let failures = Arc::new(AtomicU32::new(0));
    let f = failures.clone();
    let fallback: Fallback = Box::new(move |req, now| {
        if req.datalen == HISTORY && f.fetch_add(1, Ordering::Relaxed) < 2 {
            return FetchOutcome::Anomaly {
                kind: AnomalyKind::Status(503),
                http_status: 503,
                detail: "busy".into(),
            };
        }
        synthetic(req, now)
    });
    let h = harness(
        cfg,
        Clock::starting_at(mon(16, 0, 0)),
        &store,
        metrics.clone(),
        fallback,
    );
    h.activate(&["600519"]);
    h.wait_until("600519", "failed once", |h| h["failures"] == 1).await;
    let first = h.history("600519");
    assert_eq!(
        (first["failures"].as_u64(), first["last_error"].as_str()),
        (Some(1), Some("status http 503: busy"))
    );
    h.wait_history("600519", "done").await;
    let at = h.history_calls("600519");
    assert_eq!(at.len(), 3);
    let gaps = [at[1] - at[0], at[2] - at[1]];
    assert!((1_000_000..1_500_000).contains(&gaps[0]), "{gaps:?}");
    assert!((2_000_000..2_500_000).contains(&gaps[1]), "{gaps:?}");
    assert_eq!(h.history("600519")["failures"].as_u64(), Some(0));
    assert_eq!(metrics.history.get(&[("market", "cna"), ("outcome", "anomaly")]), 2);
    assert_eq!(metrics.history.get(&[("market", "cna"), ("outcome", "ok")]), 1);
    assert_eq!(QuoteMetrics::get(&metrics.breaker_trips), 0);
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// Slow history answers run beside the runner: the round's slots keep their times, and a
/// history request starts only when no regular fetch is due within the pace interval.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rounds_keep_their_slots_while_history_answers_are_slow() {
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    let mut cfg = cna_config();
    cfg.schedule.reserve_pct = 98; // a round of 6 s: three symbols 2 s apart
    let clock = Clock::starting_at(mon(9, 35, 27));
    let h = harness(cfg, clock.clone(), &store, metrics.clone(), Box::new(synthetic));
    h.source.set_delay(|req| {
        if req.datalen == HISTORY {
            Duration::from_millis(2_500)
        } else {
            Duration::ZERO
        }
    });
    let symbols = ["000001", "300750", "600519"];
    h.activate(&symbols);
    while clock.now_us() < mon(9, 35, 37) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for s in symbols {
        assert_eq!(h.history(s)["state"], "done", "{s}");
    }
    let calls = h.source.calls();
    let round: Vec<(String, i64)> = calls
        .iter()
        .filter(|c| c.req.datalen != HISTORY && c.at_us >= mon(9, 35, 30) - 100_000)
        .map(|c| (c.req.symbol.clone(), c.at_us))
        .collect();
    assert_eq!(round.len(), 3, "{round:?}");
    for (i, (s, at)) in round.iter().enumerate() {
        let slot = mon(9, 35, 30) + i64::try_from(i).unwrap() * 2_000_000;
        assert_eq!(s, symbols[i]);
        assert!(
            (at - slot).abs() < 250_000,
            "{s} at {} instead of {}",
            hms(*at),
            hms(slot)
        );
    }
    // Three history requests, one at a time; slots came while their answers were on the way.
    let hist: Vec<i64> = calls
        .iter()
        .filter(|c| c.req.datalen == HISTORY)
        .map(|c| c.at_us)
        .collect();
    assert_eq!(hist.len(), 3, "{hist:?}");
    for w in hist.windows(2) {
        assert!(w[1] - w[0] >= 2_500_000, "one at a time: {hist:?}");
    }
    let slots: Vec<i64> = (0..3).map(|i| mon(9, 35, 30) + i * 2_000_000).collect();
    assert!(
        hist.iter().any(|t| slots.iter().any(|s| *t < *s && *s < t + 2_500_000)),
        "a slot came during a history answer"
    );
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// Each source is asked for at most the bars it serves: the window compared with the store is the
/// smallest request of the chain (here the primary's); its failed history request goes to the
/// fallback with the fallback's limit, and the bars written name the fallback. A restart finds the
/// window covered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_requests_ask_each_source_for_what_it_serves() {
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    let clock = Clock::starting_at(mon(16, 0, 0));
    let main: Fallback = Box::new(|req, now| {
        if req.datalen == 300 {
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Status(503),
                http_status: 503,
                detail: "busy".into(),
            }
        } else {
            synthetic(req, now)
        }
    });
    let main = Arc::new(ScriptedBars::new(clock.clone(), main).named("main").with_max_bars(300));
    let backup = Arc::new(
        ScriptedBars::new(clock.clone(), synthetic)
            .named("backup")
            .with_max_bars(400),
    );
    let h = harness_with(
        cna_config(),
        clock.clone(),
        &store,
        metrics.clone(),
        main.clone(),
        Some(backup.clone()),
    );
    assert_eq!(
        h.module.history_window(),
        300,
        "min(history_bars, the smallest limit of the chain)"
    );
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    let asked = |s: &ScriptedBars| s.calls().iter().map(|c| c.req.datalen).collect::<Vec<_>>();
    assert_eq!(
        asked(&main),
        vec![48, 300],
        "the first fetch, then the history request within the primary's limit"
    );
    assert_eq!(
        asked(&backup),
        vec![400],
        "the failed history request, within the fallback's limit"
    );
    let hist = h.history("600519");
    assert_eq!(
        (hist["bars"].as_u64(), hist["written"].as_u64()),
        (Some(400), Some(352)),
        "{hist}"
    );
    assert!(store.flush(WAIT).await);
    let rows = store.bars_between("600519", 300, 0, mon(9, 35, 0), 1_000).await;
    assert_eq!(rows.len(), 352);
    assert!(
        rows.iter().all(|r| r.source == "backup"),
        "the bars name the source that gave them"
    );
    assert_eq!(
        metrics.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]),
        1
    );
    assert_eq!(metrics.history.get(&[("market", "cna"), ("outcome", "ok")]), 1);
    assert_eq!(
        metrics
            .source_fetch
            .get(&[("market", "cna"), ("source", "main"), ("outcome", "anomaly")]),
        1
    );
    let sched = h.module.admin(AdminView::Schedule, clock.now_us()).unwrap();
    assert_eq!(sched["history_bars"], 300);
    h.stop().await;
    // A restart: the primary's window of 300 bars is covered.
    let main2 = Arc::new(
        ScriptedBars::new(clock.clone(), synthetic)
            .named("main")
            .with_max_bars(300),
    );
    let h = harness_with(
        cna_config(),
        Clock::starting_at(mon(16, 30, 0)),
        &store,
        metrics.clone(),
        main2.clone(),
        Some(backup.clone()),
    );
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(main2.calls().len(), 1, "no history request");
    assert_eq!(backup.calls().len(), 1);
    assert_eq!(main2.max_bars(), Some(300));
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// A history request goes along a chain of three: each source is asked for at most what it
/// serves, a failed request goes on to the next source, and the first that answers completes the
/// history (counted once as a request a fallback took). The window compared with the store is the
/// smallest request of the chain, so neither the run nor a restart asks again: the store holds
/// more bars than the window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_goes_along_the_chain_within_each_sources_limit() {
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    let clock = Clock::starting_at(mon(16, 0, 0));
    let failing = |n: u32, outcome: FetchOutcome| -> Fallback {
        Box::new(move |req, now| {
            if req.datalen == n {
                outcome.clone()
            } else {
                synthetic(req, now)
            }
        })
    };
    let busy = FetchOutcome::Anomaly {
        kind: AnomalyKind::Status(503),
        http_status: 503,
        detail: "busy".into(),
    };
    let refused = FetchOutcome::Anomaly {
        kind: AnomalyKind::Connect,
        http_status: 0,
        detail: "error sending request".into(),
    };
    let tencent = Arc::new(
        ScriptedBars::new(clock.clone(), failing(300, busy))
            .named("tencent")
            .with_max_bars(300),
    );
    let eastmoney = Arc::new(
        ScriptedBars::new(clock.clone(), failing(400, refused))
            .named("eastmoney")
            .with_max_bars(400),
    );
    let sina = Arc::new(
        ScriptedBars::new(clock.clone(), synthetic)
            .named("sina")
            .with_max_bars(500),
    );
    let h = harness_chain(
        cna_config(),
        clock.clone(),
        &store,
        metrics.clone(),
        tencent.clone(),
        vec![eastmoney.clone(), sina.clone()],
    );
    assert_eq!(h.module.history_window(), 300, "the smallest request of the chain");
    assert_eq!(
        (0..3).map(|r| h.module.history_datalen(r)).collect::<Vec<_>>(),
        [300, 400, HISTORY]
    );
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = |s: &ScriptedBars| {
        s.calls()
            .iter()
            .map(|c| (c.req.datalen, c.req.timeout_ms))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        asked(&tencent),
        vec![(48, 5_000), (300, 60_000)],
        "the first fetch, then the history request within its limit"
    );
    assert_eq!(asked(&eastmoney), vec![(400, 60_000)]);
    assert_eq!(asked(&sina), vec![(HISTORY, 60_000)], "min(history_bars, 500)");
    let hist = h.history("600519");
    assert_eq!(
        (
            hist["bars"].as_u64(),
            hist["written"].as_u64(),
            hist["failures"].as_u64()
        ),
        (Some(480), Some(432), Some(0)),
        "{hist}"
    );
    assert!(store.flush(WAIT).await);
    let rows = store.bars_between("600519", 300, 0, mon(9, 35, 0), 1_000).await;
    assert_eq!(rows.len(), 432);
    assert!(
        rows.iter().all(|r| r.source == "sina"),
        "the bars name the source that gave them"
    );
    assert_eq!(
        metrics.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]),
        1,
        "once, however many fallbacks it reached"
    );
    assert_eq!(metrics.history.get(&[("market", "cna"), ("outcome", "ok")]), 1);
    assert_eq!(
        metrics.history.get(&[("market", "cna"), ("outcome", "anomaly")]),
        0,
        "the history counts the answer that completed it"
    );
    for (source, outcome) in [("tencent", "anomaly"), ("eastmoney", "anomaly"), ("sina", "ok")] {
        assert_eq!(
            metrics
                .source_fetch
                .get(&[("market", "cna"), ("source", source), ("outcome", outcome)]),
            1,
            "{source}"
        );
    }
    assert_eq!(QuoteMetrics::get(&metrics.breaker_trips), 0);
    h.stop().await;
    // A restart: the store holds 480 bars, more than the window of 300: covered, no request.
    let restart = |name: &'static str, max: u32| {
        Arc::new(
            ScriptedBars::new(Clock::starting_at(mon(16, 30, 0)), synthetic)
                .named(name)
                .with_max_bars(max),
        )
    };
    let (t2, e2, s2) = (restart("tencent", 300), restart("eastmoney", 400), restart("sina", 500));
    let h = harness_chain(
        cna_config(),
        Clock::starting_at(mon(16, 30, 0)),
        &store,
        metrics.clone(),
        t2.clone(),
        vec![e2.clone(), s2.clone()],
    );
    h.activate(&["600519"]);
    h.wait_history("600519", "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        (t2.calls().len(), e2.calls().len(), s2.calls().len()),
        (1, 0, 0),
        "the first fetch only"
    );
    assert_eq!(
        h.history("600519")["stored"].as_u64(),
        Some(300),
        "the window's 300 bars, of the 480 stored"
    );
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// `bars-reset` on a stopped service: refused while the admin address is in use, only counted
/// without `--yes`; with `--symbol` only that symbol's bars go. The next start fetches that
/// symbol's history again; the other one is still covered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reset_store_gets_the_history_again() {
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = open_store(dir.path(), &metrics).await;
    let clock = Clock::starting_at(mon(16, 0, 0));
    let h = harness(cna_config(), clock, &store, metrics.clone(), Box::new(synthetic));
    h.activate(&["600519", "000001"]);
    h.wait_history("600519", "done").await;
    h.wait_history("000001", "done").await;
    assert_eq!(stored(&store, "600519").await.len(), 480);
    assert_eq!(stored(&store, "000001").await.len(), 480);
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);

    let cfg = quote_config(dir.path());
    // A running service (its admin address in use) is refused.
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut running = cfg.clone();
    running.admin.bind = busy.local_addr().unwrap().to_string();
    let out = cli::bars_reset(&running, None, true).await.unwrap();
    assert_eq!(out.code, 4, "{:?}", out.lines);
    assert_eq!(
        cli::bars_reset(&cfg, Some("60051"), true)
            .await
            .unwrap_err()
            .exit_code(),
        2
    );
    // Without --yes: counted, nothing deleted.
    let out = cli::bars_reset(&cfg, None, false).await.unwrap();
    assert_eq!(out.code, 2, "{:?}", out.lines);
    assert!(
        out.lines
            .contains(&"found store=primary bars=960 (every symbol)".to_string()),
        "{:?}",
        out.lines
    );
    let out = cli::bars_reset(&cfg, Some("600519"), true).await.unwrap();
    assert_eq!(out.code, 0, "{:?}", out.lines);
    assert!(
        out.lines
            .contains(&"deleted store=primary bars=480 (symbol 600519)".to_string()),
        "{:?}",
        out.lines
    );

    let (store, rt) = open_store(dir.path(), &metrics).await;
    assert!(stored(&store, "600519").await.is_empty());
    assert_eq!(stored(&store, "000001").await.len(), 480);
    let h = harness(
        cna_config(),
        Clock::starting_at(mon(16, 30, 0)),
        &store,
        metrics.clone(),
        Box::new(synthetic),
    );
    h.activate(&["600519", "000001"]);
    h.wait_history("600519", "done").await;
    h.wait_history("000001", "done").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.history_calls("600519").len(), 1, "the reset symbol is fetched again");
    assert_eq!(h.history_calls("000001").len(), 0, "the other one is still covered");
    assert_eq!(
        h.source.calls_for("600519")[0].req.datalen,
        48,
        "nothing stored: the first fetch asks for initial_bars"
    );
    assert_eq!(stored(&store, "600519").await.len(), 480);
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
    // Every symbol.
    let out = cli::bars_reset(&cfg, None, true).await.unwrap();
    assert!(
        out.lines
            .contains(&"deleted store=primary bars=960 (every symbol)".to_string()),
        "{:?}",
        out.lines
    );
    let out = cli::bars_reset(&cfg, None, false).await.unwrap();
    assert!(
        out.lines
            .contains(&"found store=primary bars=0 (every symbol)".to_string()),
        "{:?}",
        out.lines
    );
}
