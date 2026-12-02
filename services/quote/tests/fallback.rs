//! A primary source and one fallback on a paused clock, both scripted: a failed request of the
//! primary goes to the fallback in the same slot, a paused primary hands every request to the
//! fallback until a request probes it successfully, the market is announced degraded only when
//! both sources are paused, and the fallback never changes a complete bar of the primary. Updates
//! name the source that answered. Chains of three sources have their own tests (`chain.rs`).

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::quote::sub::{MarketEvent, Notice};
use kunlun_common::quote::QuoteStatus;
use kunlun_quote::config::CnaConfig;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::core::module::{AdminView, MarketModule, ModuleCtx, NamedTask};
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::source::scripted::{Call, ScriptedBars};
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, FetchOutcome};
use kunlun_quote::markets::cna::{CnaInstruments, CnaModule, CnaParts, FallbackSource};
use kunlun_quote::metrics::QuoteMetrics;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

struct Harness {
    module: Arc<CnaModule>,
    main: Arc<ScriptedBars>,
    backup: Arc<ScriptedBars>,
    events: Arc<Mutex<Vec<(i64, MarketEvent)>>>,
    metrics: Arc<QuoteMetrics>,
    clock: Clock,
    stop: watch::Sender<bool>,
    _tasks: Vec<NamedTask>,
}

type Answer = Box<dyn Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync>;

/// An update as seen: time, source, and `(bar_end_us, rev, final, volume)` of each bar.
type Seen = (String, String, Vec<(i64, u32, bool, u64)>);

/// The fallback's answers: the synthetic bars with another volume, so that its bars differ from
/// the primary's.
fn backup_bars(req: &BarFetch, now: i64) -> FetchOutcome {
    match synthetic(req, now) {
        FetchOutcome::Bars {
            mut bars,
            http_status,
            elapsed_ms,
            server_now_us,
        } => {
            for b in &mut bars {
                b.volume = 2_000;
            }
            FetchOutcome::Bars {
                bars,
                http_status,
                elapsed_ms,
                server_now_us,
            }
        }
        other => other,
    }
}

fn status(code: u16) -> FetchOutcome {
    FetchOutcome::Anomaly {
        kind: AnomalyKind::Status(code),
        http_status: code,
        detail: "busy".into(),
    }
}

fn harness(cfg: CnaConfig, start: i64, main: Answer, backup: Answer) -> Harness {
    let clock = Clock::starting_at(start);
    let main = Arc::new(ScriptedBars::new(clock.clone(), main).named("main"));
    let backup = Arc::new(ScriptedBars::new(clock.clone(), backup).named("backup"));
    let metrics = Arc::new(QuoteMetrics::default());
    let module = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&cfg.market_params()),
        calendar: CnaCalendar::new(&cfg.trading_weekdays),
        cfg,
        source: main.clone(),
        clock: clock.clone(),
        metrics: metrics.clone(),
        jitter: Arc::new(|| 0),
        source_label: "main".into(),
        fallbacks: vec![FallbackSource {
            source: backup.clone(),
            label: "backup".into(),
        }],
        revise: None,
        store: None,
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
        main,
        backup,
        events,
        metrics,
        clock,
        stop,
        _tasks: tasks,
    }
}

impl Harness {
    fn activate(&self, symbols: &[&str]) {
        let v: Vec<String> = symbols.iter().map(|s| s.to_string()).collect();
        self.module.on_active_changed(&v, &[]);
    }

    async fn run_until(&self, t: i64) {
        while self.clock.now_us() < t {
            let left = u64::try_from(t - self.clock.now_us()).unwrap();
            tokio::time::sleep(Duration::from_micros(left).min(Duration::from_secs(60))).await;
        }
    }

    fn source_view(&self) -> Value {
        self.module.admin(AdminView::Source, self.clock.now_us()).unwrap()
    }

    /// Source breaker notices: `(time, notice)`.
    fn breaker_notices(&self) -> Vec<(String, Notice)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(t, e)| match e {
                MarketEvent::Notice {
                    notice: n @ (Notice::SourceDegraded { .. } | Notice::SourceRecovered { .. }),
                } => Some((hms(*t), n.clone())),
                _ => None,
            })
            .collect()
    }

    /// Updates: `(time, source, [(bar_end_us, rev, final, volume)])`.
    fn updates(&self) -> Vec<Seen> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(t, e)| match e {
                MarketEvent::Cna(u) => Some((
                    hms(*t),
                    u.source.clone(),
                    u.bars
                        .iter()
                        .map(|b| (b.bar_end_us, b.rev, b.is_final, b.volume))
                        .collect(),
                )),
                _ => None,
            })
            .collect()
    }

    fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

fn times(calls: &[Call]) -> Vec<(String, String, u32)> {
    calls
        .iter()
        .map(|c| (hms(c.at_us), c.req.symbol.clone(), c.req.datalen))
        .collect()
}

fn mon(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 2, h, m, s)
}

/// One failed request of the primary: the same request goes to the fallback at once and its bars
/// are pushed under its name; a bar already complete keeps its content; the primary's next answer
/// applies as usual. The breaker stays closed and nothing is announced.
#[tokio::test(start_paused = true)]
async fn a_failed_request_goes_to_the_fallback_once() {
    let h = harness(
        CnaConfig::default(),
        mon(10, 1, 0),
        Box::new(synthetic),
        Box::new(backup_bars),
    );
    h.activate(&["600519"]);
    h.run_until(mon(10, 2, 0)).await;
    h.main.push(status(503));
    h.run_until(mon(10, 12, 0)).await;
    h.stop();
    let main = times(&h.main.calls());
    assert_eq!(
        main.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>(),
        ["10:01:00", "10:05:30", "10:10:30"]
    );
    let backup = times(&h.backup.calls());
    assert_eq!(
        backup,
        vec![("10:05:30".to_string(), "600519".to_string(), main[1].2)],
        "the same request, once"
    );
    let u = h.updates();
    assert_eq!(u.len(), 3, "{u:?}");
    assert_eq!((u[0].0.as_str(), u[0].1.as_str()), ("10:01:00", "main"));
    // From the fallback: the forming 10:05 bar completes with its volume, the 10:10 bar is new;
    // the complete 10:00 bar is not changed.
    assert_eq!((u[1].0.as_str(), u[1].1.as_str()), ("10:05:30", "backup"));
    assert_eq!(
        u[1].2,
        vec![(mon(10, 5, 0), 2, true, 2_000), (mon(10, 10, 0), 1, false, 2_000)]
    );
    // The primary corrects the fallback's complete bar.
    assert_eq!((u[2].0.as_str(), u[2].1.as_str()), ("10:10:30", "main"));
    assert_eq!(
        u[2].2,
        vec![
            (mon(10, 5, 0), 3, true, 1_000),
            (mon(10, 10, 0), 2, true, 1_000),
            (mon(10, 15, 0), 1, false, 1_000)
        ]
    );
    assert!(h.breaker_notices().is_empty());
    let src = h.source_view();
    let main = &src["sources"][0];
    assert_eq!(
        (main["name"].clone(), main["rank"].clone(), main["role"].clone()),
        (Value::from("main"), Value::from(0), Value::from("primary"))
    );
    assert_eq!(
        (
            src["active"].clone(),
            src["active_rank"].clone(),
            src["on_fallback"].clone()
        ),
        (Value::from("main"), Value::from(0), Value::from(false))
    );
    assert_eq!(
        (main["breaker"]["state"].clone(), main["breaker"]["consecutive"].clone()),
        (Value::from("closed"), Value::from(0))
    );
    assert_eq!(
        (src["sources"][1]["name"].clone(), src["sources"][1]["role"].clone()),
        (Value::from("backup"), Value::from("fallback"))
    );
    assert_eq!(src["taken"]["primary_failed"], 1);
    assert_eq!(
        (main["requests"]["ok"].clone(), main["requests"]["anomaly"].clone()),
        (Value::from(2), Value::from(1))
    );
    assert_eq!(src["sources"][1]["requests"]["ok"], 1);
    let m = &h.metrics;
    assert_eq!(
        (
            m.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]),
            m.source_switch.total()
        ),
        (1, 0)
    );
    assert_eq!(m.fetch.get(&[("market", "cna"), ("outcome", "anomaly")]), 1);
    assert_eq!(
        QuoteMetrics::get(&m.final_bar_revised),
        1,
        "the primary's correction of the fallback's complete bar"
    );
    assert_eq!(
        h.module.snapshot("600519", h.clock.now_us()).unwrap().status,
        QuoteStatus::Normal
    );
}

/// A blocking status opens the primary's breaker: the request goes to the fallback, and so does
/// every request during the pause, without a request to the primary; the first request after the
/// pause (the round's first slot, not a request of its own) probes the primary, succeeds, and the
/// requests return to it. The switch is counted both ways and nothing is announced: prices stay
/// fresh.
#[tokio::test(start_paused = true)]
async fn a_paused_primary_hands_its_requests_to_the_fallback() {
    let mut cfg = CnaConfig::default();
    cfg.breaker.backoff_initial_s = 300;
    let h = harness(cfg, mon(10, 1, 0), Box::new(synthetic), Box::new(backup_bars));
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(10, 2, 0)).await;
    h.main.push(FetchOutcome::Anomaly {
        kind: AnomalyKind::Blocked(456),
        http_status: 456,
        detail: String::new(),
    });
    h.run_until(mon(10, 9, 0)).await;
    let src = h.source_view();
    assert_eq!(
        (
            src["active"].clone(),
            src["on_fallback"].clone(),
            src["sources"][0]["breaker"]["state"].clone()
        ),
        (Value::from("backup"), Value::from(true), Value::from("open"))
    );
    assert_eq!(src["sources"][1]["breaker"]["state"], "closed");
    assert_eq!(
        (
            src["sources"][0]["clock_skew_ms"].clone(),
            src["sources"][1]["clock_skew_ms"].clone()
        ),
        (Value::from(0), Value::from(0)),
        "each source has its own clock"
    );
    assert_eq!(
        (
            src["sources"][0]["breaker"]["backoff_initial_s"].clone(),
            src["sources"][1]["request_timeout_ms"].clone()
        ),
        (Value::from(300), Value::from(5_000))
    );
    let snap = h.module.snapshot("600519", h.clock.now_us()).unwrap();
    assert_eq!(snap.status, QuoteStatus::Normal, "the fallback keeps the prices fresh");
    assert!(snap.fresh_until_us.unwrap() > mon(10, 10, 0));
    let gauges: Vec<(String, String, i64)> = h
        .module
        .gauges(h.clock.now_us())
        .into_iter()
        .map(|g| (g.name, g.labels, g.value))
        .collect();
    let g = |name: &str, labels: &str, v: i64| (name.to_string(), labels.to_string(), v);
    for want in [
        g("breaker_open", "market=\"cna\"", 1),
        g("fallback_active", "market=\"cna\"", 1),
        g("source_breaker_open", "market=\"cna\",source=\"main\"", 1),
        g("source_breaker_open", "market=\"cna\",source=\"backup\"", 0),
        g("source_clock_skew_ms", "market=\"cna\",source=\"backup\"", 0),
    ] {
        assert!(gauges.contains(&want), "{want:?} {gauges:?}");
    }
    h.run_until(mon(10, 11, 30)).await;
    h.stop();
    let in_pause = |calls: Vec<Call>| {
        times(&calls)
            .into_iter()
            .filter(|(t, _, _)| t.as_str() >= "10:05" && t.as_str() < "10:10:30")
            .map(|(t, s, _)| (t, s))
            .collect::<Vec<_>>()
    };
    let s = |t: &str, x: &str| (t.to_string(), x.to_string());
    assert_eq!(
        in_pause(h.main.calls()),
        vec![s("10:05:30", "000001")],
        "the primary is not asked during its pause"
    );
    assert_eq!(
        in_pause(h.backup.calls()),
        vec![
            s("10:05:30", "000001"),
            s("10:07:00", "300750"),
            s("10:08:30", "600519")
        ]
    );
    let after: Vec<(String, String)> = times(&h.main.calls())
        .into_iter()
        .filter(|(t, _, _)| t.as_str() >= "10:10:30")
        .map(|(t, s, _)| (t, s))
        .collect();
    assert_eq!(
        after,
        vec![s("10:10:30", "000001")],
        "the round's first slot probes the primary: no request of its own"
    );
    assert!(times(&h.backup.calls()).iter().all(|(t, _, _)| t.as_str() < "10:10:30"));
    let sources: Vec<(String, String)> = h
        .updates()
        .into_iter()
        .filter(|(t, _, _)| t.as_str() >= "10:05")
        .map(|(t, s, _)| (t, s))
        .collect();
    assert!(
        sources
            .iter()
            .filter(|(t, _)| t.as_str() < "10:10:30")
            .all(|(_, s)| s == "backup"),
        "{sources:?}"
    );
    assert!(
        sources
            .iter()
            .filter(|(t, _)| t.as_str() >= "10:10:30")
            .all(|(_, s)| s == "main"),
        "{sources:?}"
    );
    assert!(h.breaker_notices().is_empty(), "{:?}", h.breaker_notices());
    let m = &h.metrics;
    assert_eq!(m.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]), 1);
    assert_eq!(m.fallback.get(&[("market", "cna"), ("reason", "primary_paused")]), 2);
    assert_eq!(
        (
            m.source_switch.get(&[("market", "cna"), ("to", "backup")]),
            m.source_switch.get(&[("market", "cna"), ("to", "main")])
        ),
        (1, 1)
    );
    assert_eq!(QuoteMetrics::get(&m.breaker_trips), 1);
    let src = h.source_view();
    assert_eq!(
        (
            src["active"].clone(),
            src["on_fallback"].clone(),
            src["sources"][0]["breaker"]["state"].clone()
        ),
        (Value::from("main"), Value::from(false), Value::from("closed"))
    );
}

/// Both sources failing: each breaker opens after three failures and the market is announced
/// degraded when the second one opens; prices turn stale and nothing is sent while both pauses
/// run or after they end, until a slot comes. That slot's request probes the primary (failing,
/// its pause doubles) and goes on to probe the fallback in the same slot, which answers and
/// announces the recovery while the primary stays paused.
#[tokio::test(start_paused = true)]
async fn with_both_sources_paused_the_market_is_degraded() {
    let main: Answer = Box::new(|req, now| {
        if now >= mon(10, 5, 0) {
            status(503)
        } else {
            synthetic(req, now)
        }
    });
    let backup: Answer = Box::new(|req, now| {
        if now >= mon(10, 5, 0) && now < mon(10, 16, 30) {
            status(502)
        } else {
            backup_bars(req, now)
        }
    });
    let h = harness(CnaConfig::default(), mon(10, 1, 0), main, backup);
    h.activate(&["600519"]);
    h.run_until(mon(10, 15, 45)).await;
    assert_eq!(h.source_view()["active"], Value::Null, "every breaker is open");
    h.run_until(mon(10, 16, 30)).await;
    assert_eq!(
        h.module.snapshot("600519", h.clock.now_us()).unwrap().status,
        QuoteStatus::Stale,
        "no breaker is closed"
    );
    assert_eq!(
        (
            h.source_view()["active"].clone(),
            h.source_view()["active_rank"].clone()
        ),
        (Value::from("main"), Value::from(0)),
        "the pauses ended: the next request probes the primary"
    );
    h.run_until(mon(10, 21, 0)).await;
    h.stop();
    let in_pause = |calls: Vec<Call>| {
        times(&calls)
            .into_iter()
            .filter(|(t, _, _)| t.as_str() > "10:15:30" && t.as_str() < "10:20:30")
            .count()
    };
    assert_eq!(
        (in_pause(h.main.calls()), in_pause(h.backup.calls())),
        (0, 0),
        "no request of its own at the end of a pause"
    );
    let at = |calls: Vec<Call>| {
        times(&calls)
            .into_iter()
            .filter(|(t, _, _)| t.as_str() >= "10:20:30")
            .map(|(t, _, _)| t)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        (at(h.main.calls()), at(h.backup.calls())),
        (vec!["10:20:30".to_string()], vec!["10:20:30".to_string()]),
        "one slot probes both"
    );
    let n = h.breaker_notices();
    assert_eq!(n.len(), 2, "{n:?}");
    assert!(
        matches!(&n[0], (t, Notice::SourceDegraded { until_us, reason, .. }) if t == "10:15:30" && *until_us == mon(10, 16, 0) && reason.contains("502")),
        "{n:?}"
    );
    assert!(
        matches!(&n[1], (t, Notice::SourceRecovered { .. }) if t == "10:20:30"),
        "{n:?}"
    );
    let src = h.source_view();
    assert_eq!(
        (
            src["active"].clone(),
            src["sources"][0]["breaker"]["state"].clone(),
            src["sources"][1]["breaker"]["state"].clone()
        ),
        (Value::from("backup"), Value::from("open"), Value::from("closed"))
    );
    assert_eq!(
        src["sources"][0]["breaker"]["backoff_s"], 60,
        "the primary's probe failed once"
    );
    assert_eq!(
        h.module.snapshot("600519", h.clock.now_us()).unwrap().status,
        QuoteStatus::Normal
    );
    assert_eq!(QuoteMetrics::get(&h.metrics.breaker_trips), 3);
    let last = h.updates().pop().unwrap();
    assert_eq!((last.0.as_str(), last.1.as_str()), ("10:20:30", "backup"));
}
