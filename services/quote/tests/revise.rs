//! The after-close revision of the day's Shanghai bars by the exchange source: a chain source
//! (scripted, named `tencent`) serves the day, a scripted source named `sse` that serves the
//! Shanghai exchange only answers after the close. The day's bars become the exchange's (revised,
//! relabeled, inserted) through the runner's path, so memory, the store and the subscribers agree
//! and no chain source changes them afterwards; symbols that fail are retried until `give_up_at`;
//! a start after `at` revises at once and a second run changes nothing; nothing runs after
//! `give_up_at` or on a day without trading. Most tests run on a paused clock without a store; the
//! restart test uses a SQLite store on the real clock, and one test runs the whole service with a
//! subscriber.

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::market::Exchange;
use kunlun_common::quote::admin::FetchRevise;
use kunlun_common::quote::client::SubscriptionEvent;
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
use kunlun_common::quote::sub::MarketEvent;
use kunlun_quote::config::{CnaConfig, QuoteConfig};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::core::module::{AdminView, MarketModule, ModuleCtx, NamedTask};
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, FetchOutcome};
use kunlun_quote::markets::cna::{CnaInstruments, CnaModule, CnaParts, ReviseSource};
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::rows::BarRow;
use kunlun_quote::store::{Store, StoreRuntime};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

type Answer = Box<dyn Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync>;

/// Monday 2026-11-02 at `h:m:s` in Shanghai.
fn mon(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 2, h, m, s)
}

/// The high the exchange gives the bars it corrects.
const HIGH: &str = "99.990";

/// The chain's answer: the synthetic bars, without the bars of `symbol` ending at the local
/// times `missing`.
fn chain_without(symbol: &'static str, missing: &'static [(u32, u32)]) -> Answer {
    Box::new(move |req, now| match synthetic(req, now) {
        FetchOutcome::Bars {
            bars,
            http_status,
            elapsed_ms,
            server_now_us,
        } if req.symbol == symbol => {
            let gone: BTreeSet<i64> = missing.iter().map(|(h, m)| mon(*h, *m, 0)).collect();
            FetchOutcome::Bars {
                bars: bars.into_iter().filter(|b| !gone.contains(&b.bar_end_us)).collect(),
                http_status,
                elapsed_ms,
                server_now_us,
            }
        }
        other => other,
    })
}

/// The exchange's answer: the synthetic bars, those of `symbol` ending at the local times
/// `changed` with the high [`HIGH`].
fn exchange_changing(symbol: &'static str, changed: &'static [(u32, u32)]) -> Answer {
    Box::new(move |req, now| match synthetic(req, now) {
        FetchOutcome::Bars {
            mut bars,
            http_status,
            elapsed_ms,
            server_now_us,
        } => {
            let ends: BTreeSet<i64> = changed.iter().map(|(h, m)| mon(*h, *m, 0)).collect();
            if req.symbol == symbol {
                for b in bars.iter_mut().filter(|b| ends.contains(&b.bar_end_us)) {
                    b.high = HIGH.into();
                }
            }
            FetchOutcome::Bars {
                bars,
                http_status,
                elapsed_ms,
                server_now_us,
            }
        }
        other => other,
    })
}

fn bad_gateway() -> FetchOutcome {
    FetchOutcome::Anomaly {
        kind: AnomalyKind::Status(502),
        http_status: 502,
        detail: "Bad Gateway".into(),
    }
}

/// The settings of these tests: a fast pace, the revision on at 15:20, retries a minute apart.
fn revise_config() -> CnaConfig {
    let mut cfg = CnaConfig::default();
    cfg.schedule.min_interval_ms = 50;
    cfg.schedule.history_bars = 0;
    cfg.revise.enabled = true;
    cfg.revise.retry_s = 60;
    cfg
}

struct Harness {
    module: Arc<CnaModule>,
    chain: Arc<ScriptedBars>,
    sse: Arc<ScriptedBars>,
    events: Arc<Mutex<Vec<(i64, MarketEvent)>>>,
    metrics: Arc<QuoteMetrics>,
    clock: Clock,
    stop: watch::Sender<bool>,
    tasks: Vec<NamedTask>,
}

/// The module with the chain's and the exchange's answers, started at `start`; with a store, the
/// stored bars of `seed` are loaded before the runner starts, as the service does at startup.
async fn harness(
    cfg: CnaConfig,
    start: i64,
    chain: Answer,
    sse: Answer,
    store: Option<Store>,
    seed: &[&str],
) -> Harness {
    let clock = Clock::starting_at(start);
    let chain = Arc::new(
        ScriptedBars::new(clock.clone(), chain)
            .named("tencent")
            .with_max_bars(800),
    );
    let sse = Arc::new(
        ScriptedBars::new(clock.clone(), sse)
            .named("sse")
            .serving(&[Exchange::Sse]),
    );
    let metrics = Arc::new(QuoteMetrics::default());
    let module = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&cfg.market_params()),
        calendar: CnaCalendar::new(&cfg.trading_weekdays),
        cfg,
        source: chain.clone(),
        clock: clock.clone(),
        metrics: metrics.clone(),
        jitter: Arc::new(|| 0),
        source_label: "tencent:stub".into(),
        fallbacks: Vec::new(),
        revise: Some(ReviseSource {
            source: sse.clone(),
            label: "sse:stub".into(),
        }),
        store,
    })
    .unwrap();
    for s in seed {
        module.seed(s).await;
    }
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
        chain,
        sse,
        events,
        metrics,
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

    async fn run_until(&self, t: i64) {
        while self.clock.now_us() < t {
            let left = u64::try_from(t - self.clock.now_us()).unwrap();
            tokio::time::sleep(Duration::from_micros(left).min(Duration::from_secs(60))).await;
        }
    }

    /// The revision in the fetch status.
    fn revise(&self) -> FetchRevise {
        self.module
            .fetch_status(&Default::default(), self.clock.now_us())
            .unwrap()
            .revise
            .expect("the status shows the revision")
    }

    /// Wait (on the real clock) until the revision is `state`.
    async fn wait_state(&self, state: &str) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.revise().state != state {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the revision is {:?}, not {state}",
                self.revise()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Updates of `source` sent at or after `from`.
    fn updates(&self, source: &str, from: i64) -> Vec<CnaBarUpdate> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t >= from)
            .filter_map(|(_, e)| match e {
                MarketEvent::Cna(u) if u.source == source => Some(u.clone()),
                _ => None,
            })
            .collect()
    }

    /// The bars of `symbol` in memory: `(end, rev, final, high)`.
    fn memory(&self, symbol: &str) -> Vec<(i64, u64, bool, String)> {
        let v = self
            .module
            .admin(AdminView::Bars { symbol, day: None }, self.clock.now_us())
            .unwrap();
        v["bars"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["bar_end_us"].as_i64().unwrap(),
                    b["rev"].as_u64().unwrap(),
                    b["final"].as_bool().unwrap(),
                    b["high"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    async fn stop(self) {
        let _ = self.stop.send(true);
        for t in self.tasks {
            let _ = tokio::time::timeout(WAIT, t.handle).await;
        }
    }
}

/// At 15:20 the day's bars of the Shanghai symbols become the exchange's: the bars that differ
/// are revised, the identical ones relabeled, the one the chain missed inserted, each symbol in
/// one update named `sse` with the next revisions and the freshness of the next session; the
/// Shenzhen symbol is not asked for and keeps the chain's bars. A chain answer afterwards changes
/// none of the exchange's bars.
#[tokio::test(start_paused = true)]
async fn the_days_shanghai_bars_become_the_exchanges() {
    let changed: &'static [(u32, u32)] = &[(9, 35), (9, 40), (9, 45), (9, 50), (9, 55), (15, 0)];
    let h = harness(
        revise_config(),
        mon(15, 19, 0),
        chain_without("601318", &[(10, 0)]),
        exchange_changing("600519", changed),
        None,
        &[],
    )
    .await;
    h.activate(&["000001", "600519", "601318"]);
    h.run_until(mon(15, 19, 59)).await;
    assert_eq!(h.revise().state, "idle", "not before 15:20");
    assert!(h.sse.calls().is_empty());
    h.run_until(mon(15, 21, 0)).await;
    // One request per Shanghai symbol for the day's 48 bars, at the schedule's pace.
    let calls = h.sse.calls();
    let asked: Vec<(&str, u32, u64)> = calls
        .iter()
        .map(|c| (c.req.symbol.as_str(), c.req.datalen, c.req.timeout_ms))
        .collect();
    assert_eq!(
        asked,
        [("600519", 48, 60_000), ("601318", 48, 60_000)],
        "000001 is not served"
    );
    assert!(
        calls[0].at_us >= mon(15, 20, 0) && calls[1].at_us - calls[0].at_us >= 50_000,
        "{calls:?}"
    );
    // The updates: 600519 revised and relabeled, 601318 relabeled with one bar inserted.
    let ups = h.updates("sse", mon(15, 20, 0));
    assert_eq!(
        ups.iter().map(|u| u.symbol.as_str()).collect::<Vec<_>>(),
        ["600519", "601318"]
    );
    let first = &ups[0];
    assert_eq!(first.bars.len(), 48);
    assert!(
        first.bars.iter().all(|b| b.rev == 2 && b.is_final),
        "the next revision of every bar"
    );
    let high: Vec<i64> = first
        .bars
        .iter()
        .filter(|b| b.high == "99.99")
        .map(|b| b.bar_end_us)
        .collect();
    assert_eq!(high, changed.iter().map(|(h, m)| mon(*h, *m, 0)).collect::<Vec<_>>());
    assert_eq!(
        (first.trading_day, first.fresh_until_us),
        (20261102, sh(2026, 11, 3, 9, 40, 30)),
        "fresh until the next session's first round plus a cycle"
    );
    let second = &ups[1];
    let revs: Vec<(i64, u32)> = second
        .bars
        .iter()
        .filter(|b| b.rev != 2)
        .map(|b| (b.bar_end_us, b.rev))
        .collect();
    assert_eq!(
        (second.bars.len(), revs),
        (48, vec![(mon(10, 0, 0), 1)]),
        "the missing bar inserted at revision 1"
    );
    // Memory: every Shanghai bar of the day is the exchange's; Shenzhen's stay.
    assert!(h
        .memory("600519")
        .iter()
        .filter(|b| b.0 >= mon(9, 35, 0))
        .all(|b| b.1 == 2));
    assert!(
        h.memory("000001").iter().all(|b| b.1 == 1),
        "the Shenzhen symbol keeps the chain's bars"
    );
    assert!(h.updates("sse", 0).iter().all(|u| u.symbol != "000001"));
    // The view and the counters.
    let rv = h.revise();
    assert_eq!(
        (
            rv.enabled,
            rv.source.as_str(),
            rv.at.as_str(),
            rv.day,
            rv.state.as_str(),
            rv.symbols,
            rv.served
        ),
        (true, "sse", "15:20", Some(20261102), "done", 3, 2)
    );
    assert_eq!(
        (rv.changed, rv.relabeled, rv.inserted, rv.failed, rv.attempts),
        (6, 89, 1, 0, 1)
    );
    assert!(rv.finished_us.is_some_and(|t| t >= calls[1].at_us), "{rv:?}");
    let m = &h.metrics;
    let bars = |o: &str| m.revise_bars.get(&[("market", "cna"), ("outcome", o)]);
    assert_eq!((bars("changed"), bars("relabeled"), bars("inserted")), (6, 89, 1));
    assert_eq!(m.revise_runs.get(&[("market", "cna"), ("state", "done")]), 1);
    assert_eq!(
        m.source_fetch
            .get(&[("market", "cna"), ("source", "sse"), ("outcome", "ok")]),
        2
    );
    let status = h.module.fetch_status(&Default::default(), h.clock.now_us()).unwrap();
    assert_eq!(
        status.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["tencent"],
        "the exchange source is not in the chain"
    );
    // A chain answer afterwards (the symbol active again): its 15:00 bar differs and stays out.
    h.deactivate(&["600519"]);
    h.activate(&["600519"]);
    h.run_until(mon(15, 22, 0)).await;
    assert!(h.chain.calls_for("600519").len() >= 2, "the chain was asked again");
    assert!(
        h.updates("tencent", mon(15, 21, 0))
            .iter()
            .all(|u| u.symbol != "600519" || u.bars.is_empty()),
        "no complete bar of the exchange changes"
    );
    let close = h.memory("600519").into_iter().find(|b| b.0 == mon(15, 0, 0)).unwrap();
    assert_eq!((close.1, close.3.as_str()), (2, "99.99"));
    assert_eq!(h.revise().attempts, 1, "once a day");
    h.stop().await;
}

/// A symbol that fails is asked again `retry_s` after its attempt, alone with the others that
/// failed; one that answers the second time is done; one that keeps failing is given up when the
/// next attempt would not start before `give_up_at`.
#[tokio::test(start_paused = true)]
async fn failed_symbols_are_retried_until_the_day_is_given_up() {
    let mut cfg = revise_config();
    cfg.revise.give_up_at = chrono::NaiveTime::from_hms_opt(15, 23, 0).unwrap();
    let sse: Answer = Box::new(|req, now| {
        if req.symbol == "601318" {
            bad_gateway()
        } else {
            synthetic(req, now)
        }
    });
    let h = harness(cfg, mon(15, 19, 0), Box::new(synthetic), sse, None, &[]).await;
    h.sse.push_for("600036", bad_gateway());
    h.activate(&["600036", "600519", "601318"]);
    h.run_until(mon(15, 20, 30)).await;
    let rv = h.revise();
    assert_eq!((rv.state.as_str(), rv.failed, rv.attempts), ("waiting", 2, 1));
    h.run_until(mon(15, 25, 0)).await;
    let at = |s: &str| h.sse.calls_for(s).iter().map(|c| c.at_us).collect::<Vec<_>>();
    assert_eq!(at("600519").len(), 1, "done in the first attempt");
    assert_eq!(at("600036").len(), 2, "failed once, then done");
    let failing = at("601318");
    assert_eq!(failing.len(), 3, "three attempts before 15:23");
    for w in failing.windows(2) {
        assert!(
            (60_000_000..61_000_000).contains(&(w[1] - w[0])),
            "retry_s apart: {failing:?}"
        );
    }
    let rv = h.revise();
    assert_eq!(
        (rv.state.as_str(), rv.failed, rv.attempts, rv.relabeled, rv.changed),
        ("failed", 1, 3, 96, 0)
    );
    assert!(
        rv.finished_us.is_some_and(|t| t < mon(15, 23, 0)),
        "given up after the last attempt that could start: {rv:?}"
    );
    assert_eq!(h.metrics.revise_runs.get(&[("market", "cna"), ("state", "failed")]), 1);
    assert_eq!(
        h.metrics
            .source_fetch
            .get(&[("market", "cna"), ("source", "sse"), ("outcome", "anomaly")]),
        4
    );
    // The given-up symbol keeps the chain's bars; nothing more is asked that day.
    assert!(h.updates("sse", 0).iter().all(|u| u.symbol != "601318"));
    h.run_until(mon(17, 0, 0)).await;
    assert_eq!(h.sse.calls().len(), 6);
    h.stop().await;
}

/// No revision after `give_up_at`, nor on a day without trading; the view says so.
#[tokio::test(start_paused = true)]
async fn nothing_runs_after_give_up_at_or_on_a_weekend() {
    let h = harness(
        revise_config(),
        mon(18, 30, 0),
        Box::new(synthetic),
        Box::new(synthetic),
        None,
        &[],
    )
    .await;
    h.activate(&["600519"]);
    h.run_until(mon(18, 40, 0)).await;
    assert!(h.sse.calls().is_empty());
    let rv = h.revise();
    assert_eq!((rv.state.as_str(), rv.day, rv.attempts), ("idle", None, 0));
    h.stop().await;
    let saturday = sh(2026, 10, 31, 15, 19, 0);
    let h = harness(
        revise_config(),
        saturday,
        Box::new(synthetic),
        Box::new(synthetic),
        None,
        &[],
    )
    .await;
    h.activate(&["600519"]);
    h.run_until(saturday + 600_000_000).await;
    assert!(h.sse.calls().is_empty());
    assert_eq!(h.revise().state, "idle");
    h.stop().await;
    // Disabled: off, whatever the source.
    let mut off = revise_config();
    off.revise.enabled = false;
    let h = harness(off, mon(15, 19, 0), Box::new(synthetic), Box::new(synthetic), None, &[]).await;
    h.activate(&["600519"]);
    h.run_until(mon(15, 25, 0)).await;
    assert!(h.sse.calls().is_empty());
    assert_eq!((h.revise().state.as_str(), h.revise().enabled), ("off", false));
    h.stop().await;
}

/// The store of the restart test.
async fn open_store(dir: &Path) -> (Store, StoreRuntime) {
    let mut cfg = QuoteConfig::default();
    cfg.database.sqlite_path = dir.join("quote.sqlite3");
    cfg.database.buffer.path = dir.join("quote-buffer.sqlite3");
    Store::open(&cfg.database, Arc::new(QuoteMetrics::default()), None)
        .await
        .unwrap()
}

/// Monday's bars of `symbol` as the chain gave them, stored before the service starts.
fn chain_rows(symbol: &str) -> Vec<BarRow> {
    let req = BarFetch {
        symbol: symbol.into(),
        exchange: Exchange::Sse,
        period_s: 300,
        datalen: 48,
        timeout_ms: 1,
    };
    let FetchOutcome::Bars { bars, .. } = synthetic(&req, mon(15, 10, 0)) else {
        panic!("synthetic bars");
    };
    bars.into_iter()
        .map(|b| BarRow {
            symbol: symbol.into(),
            period_s: 300,
            trading_day: 20261102,
            bar: CnaBar {
                bar_end_us: b.bar_end_us,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
                volume: b.volume,
                is_final: true,
                rev: 1,
            },
            source: "tencent".into(),
            first_seen_us: b.bar_end_us,
            updated_us: b.bar_end_us,
        })
        .collect()
}

/// A start after 15:20 revises the stored day at once; the store holds the exchange's bars with
/// the next revision and the chain's first fetch changes none of them. A second start the same
/// day asks again and changes nothing: the bars are the exchange's already, in memory and in the
/// store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_start_revises_at_once_and_a_second_run_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = open_store(dir.path()).await;
    store.bars(chain_rows("600519"));
    assert!(store.flush(WAIT).await);
    let changed: &'static [(u32, u32)] = &[(9, 35), (15, 0)];
    let h = harness(
        revise_config(),
        mon(16, 30, 0),
        Box::new(synthetic),
        exchange_changing("600519", changed),
        Some(store.clone()),
        &["600519"],
    )
    .await;
    h.activate(&["600519"]);
    h.wait_state("done").await;
    let rv = h.revise();
    assert_eq!(
        (
            rv.symbols,
            rv.served,
            rv.changed,
            rv.relabeled,
            rv.inserted,
            rv.attempts
        ),
        (1, 1, 2, 46, 0, 1)
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(store.flush(WAIT).await);
    let rows = store.bars_from_day("600519", 300, 20261102).await;
    assert_eq!(rows.len(), 48);
    assert!(
        rows.iter()
            .all(|r| r.source == "sse" && r.bar.rev == 2 && r.bar.is_final),
        "{:?}",
        rows[0]
    );
    let high: Vec<i64> = rows
        .iter()
        .filter(|r| r.bar.high == "99.99")
        .map(|r| r.bar.bar_end_us)
        .collect();
    assert_eq!(high, [mon(9, 35, 0), mon(15, 0, 0)]);
    assert!(
        rows.iter().all(|r| r.first_seen_us == r.bar.bar_end_us),
        "first_seen_us stays"
    );
    assert_eq!(h.chain.calls_for("600519").len(), 1, "the first fetch of the run");
    h.stop().await;
    // The second start: asked again, nothing changes.
    let h = harness(
        revise_config(),
        mon(16, 40, 0),
        Box::new(synthetic),
        exchange_changing("600519", changed),
        Some(store.clone()),
        &["600519"],
    )
    .await;
    h.activate(&["600519"]);
    h.wait_state("done").await;
    let rv = h.revise();
    assert_eq!((rv.changed, rv.relabeled, rv.inserted, rv.failed), (0, 0, 0, 0));
    assert_eq!(h.sse.calls().len(), 1);
    assert!(h.updates("sse", 0).is_empty(), "nothing to send");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(store.flush(WAIT).await);
    let again = store.bars_from_day("600519", 300, 20261102).await;
    assert_eq!(again, rows, "the store is unchanged");
    assert!(h
        .memory("600519")
        .iter()
        .filter(|b| b.0 >= mon(9, 35, 0))
        .all(|b| b.1 == 2));
    h.stop().await;
    assert!(rt.close(&store, WAIT).await);
}

/// The whole service: a subscriber receives the revised bars as an ordinary update with higher
/// revisions after the close, and `/admin/fetch` shows the revision done.
#[tokio::test]
async fn subscribers_receive_the_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.markets.cna.revise.enabled = true;
    // Time for the subscriber to connect and the first fetch to land before 15:20.
    let clock = Clock::starting_at(mon(15, 19, 50));
    let source = Arc::new(ScriptedBars::new(clock.clone(), synthetic));
    let sse = Arc::new(
        ScriptedBars::new(clock.clone(), exchange_changing("600519", &[(15, 0)]))
            .named("sse")
            .serving(&[Exchange::Sse]),
    );
    let svc = start_with_revise(cfg, clock.clone(), source, sse.clone()).await;
    let (client, mut rx, tasks) = subscriber("position", svc.listener);
    client.set_desired(desired(&[("600519", None)]));
    let first = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Events(ev) if !bar_keys(ev).is_empty() => Some(ev.clone()),
        _ => None,
    })
    .await;
    assert_eq!(bar_keys(&first).len(), 48);
    let revised = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Events(ev) => ev.iter().find_map(|x| match x {
            MarketEvent::Cna(u) if u.source == "sse" => Some(u.clone()),
            _ => None,
        }),
        _ => None,
    })
    .await;
    assert_eq!(revised.bars.len(), 48);
    assert!(revised.bars.iter().all(|b| b.rev == 2 && b.is_final));
    let close = revised.bars.last().unwrap();
    assert_eq!((close.bar_end_us, close.high.as_str()), (mon(15, 0, 0), "99.99"));
    assert!(
        revised.fresh_until_us >= sh(2026, 11, 3, 9, 40, 30),
        "{}",
        revised.fresh_until_us
    );
    let admin = svc.admin;
    eventually("the revision to be done", || async move {
        let v: Value = get_json(admin, "/admin/fetch").await;
        v["revise"]["state"] == "done"
    })
    .await;
    let v = get_json(svc.admin, "/admin/fetch").await;
    assert_eq!(
        (
            v["revise"]["relabeled"].clone(),
            v["revise"]["changed"].clone(),
            v["revise"]["served"].clone()
        ),
        (Value::from(47), Value::from(1), Value::from(1))
    );
    let metrics = get(svc.admin, "/metrics").await.1;
    assert!(
        metrics.contains("kunlun_quote_revise_runs_total{market=\"cna\",state=\"done\"} 1"),
        "{metrics}"
    );
    assert_eq!(sse.calls().len(), 1);
    for t in tasks {
        t.abort();
    }
    svc.stop().await;
}
