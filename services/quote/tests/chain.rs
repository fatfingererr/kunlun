//! A chain of three ranked sources on a paused clock, all scripted and named after their kinds so
//! that the per-kind settings apply (Eastmoney: a 2 s request timeout and a breaker pausing 300 s
//! to 3600 s): requests go to the first source whose breaker lets them, a failed request goes on
//! through the chain in the same slot, open breakers are skipped without a request, a half-open
//! breaker is probed only by a request that reaches it in chain order, nothing is sent while every
//! breaker is open, complete bars change only by a source ranked before the one that gave them,
//! and the statistics, the fetch status and `/admin/source` show each source with its rank.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::quote::admin::FetchStatus;
use kunlun_common::quote::sub::{MarketEvent, Notice};
use kunlun_common::quote::QuoteStatus;
use kunlun_quote::config::{BreakerOverride, CnaConfig};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::core::module::{AdminView, MarketModule, ModuleCtx, NamedTask};
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::source::scripted::{Call, ScriptedBars};
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, FetchOutcome};
use kunlun_quote::markets::cna::{CnaInstruments, CnaModule, CnaParts, FallbackSource};
use kunlun_quote::metrics::QuoteMetrics;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

type Answer = Box<dyn Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync>;

/// An update as seen: time, source, and `(bar_end_us, rev, final, volume)` of each bar.
type Seen = (String, String, Vec<(i64, u32, bool, u64)>);

struct Harness {
    module: Arc<CnaModule>,
    tencent: Arc<ScriptedBars>,
    eastmoney: Arc<ScriptedBars>,
    sina: Arc<ScriptedBars>,
    events: Arc<Mutex<Vec<(i64, MarketEvent)>>>,
    metrics: Arc<QuoteMetrics>,
    clock: Clock,
    stop: watch::Sender<bool>,
    _tasks: Vec<NamedTask>,
}

/// The synthetic answer with every bar's volume set to `volume`, so that each source's bars differ.
fn bars_with(volume: u64) -> impl Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync + 'static {
    move |req, now| match synthetic(req, now) {
        FetchOutcome::Bars {
            mut bars,
            http_status,
            elapsed_ms,
            server_now_us,
        } => {
            for b in &mut bars {
                b.volume = volume;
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

fn connect() -> FetchOutcome {
    FetchOutcome::Anomaly {
        kind: AnomalyKind::Connect,
        http_status: 0,
        detail: "error sending request".into(),
    }
}

/// The settings of the development configuration's chain: Eastmoney with a 2 s timeout and long
/// pauses, the shared settings otherwise.
fn chain_config() -> CnaConfig {
    let mut cfg = CnaConfig::default();
    cfg.source.eastmoney.request_timeout_ms = Some(2_000);
    cfg.breaker.eastmoney = Some(BreakerOverride {
        backoff_initial_s: Some(300),
        backoff_max_s: Some(3_600),
        ..BreakerOverride::default()
    });
    cfg
}

fn harness(cfg: CnaConfig, start: i64, tencent: Answer, eastmoney: Answer, sina: Answer) -> Harness {
    let clock = Clock::starting_at(start);
    let tencent = Arc::new(
        ScriptedBars::new(clock.clone(), tencent)
            .named("tencent")
            .with_max_bars(800),
    );
    let eastmoney = Arc::new(
        ScriptedBars::new(clock.clone(), eastmoney)
            .named("eastmoney")
            .with_max_bars(1_536),
    );
    let sina = Arc::new(
        ScriptedBars::new(clock.clone(), sina)
            .named("sina")
            .with_max_bars(5_025),
    );
    let metrics = Arc::new(QuoteMetrics::default());
    let module = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&cfg.market_params()),
        calendar: CnaCalendar::new(&cfg.trading_weekdays),
        cfg,
        source: tencent.clone(),
        clock: clock.clone(),
        metrics: metrics.clone(),
        jitter: Arc::new(|| 0),
        source_label: "tencent:stub".into(),
        fallbacks: vec![
            FallbackSource {
                source: eastmoney.clone(),
                label: "eastmoney:stub".into(),
            },
            FallbackSource {
                source: sina.clone(),
                label: "sina:stub".into(),
            },
        ],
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
        tencent,
        eastmoney,
        sina,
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

    fn status(&self) -> FetchStatus {
        self.module
            .fetch_status(&Default::default(), self.clock.now_us())
            .unwrap()
    }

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

/// `(time, symbol, timeout)` of the calls between `from` (inclusive) and `to`.
fn calls(calls: &[Call], from: i64, to: i64) -> Vec<(String, String, u64)> {
    calls
        .iter()
        .filter(|c| c.at_us >= from && c.at_us < to)
        .map(|c| (hms(c.at_us), c.req.symbol.clone(), c.req.timeout_ms))
        .collect()
}

fn mon(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 2, h, m, s)
}

fn row(t: &str, s: &str, timeout: u64) -> (String, String, u64) {
    (t.to_string(), s.to_string(), timeout)
}

/// While the primary answers, nothing reaches the fallbacks. A request the primary fails goes on
/// to Eastmoney (failing too) and then Sina, in the same slot, without another pace token, each
/// with its own timeout. The slot's time covers all three requests; the statistics count each
/// request for its source, the fallback once; the fetch status and `/admin/source` list the
/// chain in rank order.
#[tokio::test(start_paused = true)]
async fn a_failed_request_goes_through_the_chain_in_one_slot() {
    let eastmoney: Answer = Box::new(|_, _| connect());
    let h = harness(
        chain_config(),
        mon(10, 1, 0),
        Box::new(bars_with(1_000)),
        eastmoney,
        Box::new(bars_with(3_000)),
    );
    h.tencent.set_delay(|_| Duration::from_millis(300));
    h.eastmoney.set_delay(|_| Duration::from_millis(1_500));
    h.sina.set_delay(|_| Duration::from_millis(200));
    h.activate(&["600519"]);
    h.run_until(mon(10, 2, 0)).await;
    h.tencent.push(status(503));
    h.run_until(mon(10, 12, 0)).await;
    h.stop();
    let all = (mon(10, 0, 0), mon(10, 12, 0));
    assert_eq!(
        calls(&h.tencent.calls(), all.0, all.1),
        vec![
            row("10:01:00", "600519", 5_000),
            row("10:05:30", "600519", 5_000),
            row("10:10:30", "600519", 5_000)
        ]
    );
    assert_eq!(
        calls(&h.eastmoney.calls(), all.0, all.1),
        vec![row("10:05:30", "600519", 2_000)],
        "Eastmoney's own timeout, right after the primary's answer"
    );
    assert_eq!(h.eastmoney.calls()[0].at_us, mon(10, 5, 30) + 300_000);
    assert_eq!(
        h.sina
            .calls()
            .iter()
            .map(|c| (c.at_us, c.req.timeout_ms))
            .collect::<Vec<_>>(),
        [(mon(10, 5, 31) + 800_000, 5_000)]
    );
    // Sina's bars: the complete 10:00 bar of the primary stays, the forming 10:05 completes, the
    // 10:10 bar is new; the primary's next answer corrects Sina's complete bar.
    let u = h.updates();
    assert_eq!((u[1].0.as_str(), u[1].1.as_str()), ("10:05:32", "sina"));
    assert_eq!(
        u[1].2,
        vec![(mon(10, 5, 0), 2, true, 3_000), (mon(10, 10, 0), 1, false, 3_000)]
    );
    assert_eq!(
        (u[2].1.as_str(), u[2].2[0]),
        ("tencent", (mon(10, 5, 0), 3, true, 1_000))
    );
    // Statistics: one slot, three requests, one request a fallback took.
    let s = h.status();
    let r = &s.rounds[0];
    assert_eq!(
        (r.at.as_str(), r.need_ms, r.fallback, r.ok, r.anomaly),
        ("10:05:30", 2_000, 1, 1, 0),
        "300 + 1500 + 200 ms in one slot"
    );
    assert_eq!(
        (
            s.today.requests,
            s.today.fallback.primary_failed,
            s.today.fallback.primary_paused
        ),
        (5, 1, 0)
    );
    let srcs: Vec<(&str, &str, u8, bool, u64, u64)> = s
        .sources
        .iter()
        .map(|x| {
            (
                x.name.as_str(),
                x.role.as_str(),
                x.rank,
                x.serving,
                x.today.ok,
                x.today.anomaly,
            )
        })
        .collect();
    assert_eq!(
        srcs,
        [
            ("tencent", "primary", 0, true, 2, 1),
            ("eastmoney", "fallback", 1, false, 0, 1),
            ("sina", "fallback", 2, false, 1, 0)
        ]
    );
    let recent: Vec<(String, String, String, Option<u64>)> = s.symbols[0]
        .recent
        .iter()
        .map(|x| (x.job.clone(), x.source.clone(), x.outcome.clone(), x.late_ms))
        .collect();
    let rec = |j: &str, src: &str, o: &str, late: Option<u64>| (j.to_string(), src.to_string(), o.to_string(), late);
    assert_eq!(
        recent,
        [
            rec("first", "tencent", "ok", None),
            rec("round", "tencent", "anomaly", Some(0)),
            rec("round", "eastmoney", "anomaly", Some(300)),
            rec("round", "sina", "ok", Some(1_800)),
            rec("round", "tencent", "ok", Some(0))
        ]
    );
    // `/admin/source`: the chain with each source's settings.
    let src = h.source_view();
    assert_eq!(
        (
            src["active"].clone(),
            src["active_rank"].clone(),
            src["on_fallback"].clone(),
            src["taken"]["primary_failed"].clone()
        ),
        (
            Value::from("tencent"),
            Value::from(0),
            Value::from(false),
            Value::from(1)
        )
    );
    let view: Vec<(Value, Value, Value, Value, Value)> = src["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["rank"].clone(),
                x["name"].clone(),
                x["max_bars"].clone(),
                x["request_timeout_ms"].clone(),
                x["breaker"]["backoff_initial_s"].clone(),
            )
        })
        .collect();
    let v = |r: u64, n: &str, m: u64, t: u64, b: u64| {
        (
            Value::from(r),
            Value::from(n),
            Value::from(m),
            Value::from(t),
            Value::from(b),
        )
    };
    assert_eq!(
        view,
        [
            v(0, "tencent", 800, 5_000, 30),
            v(1, "eastmoney", 1_536, 2_000, 300),
            v(2, "sina", 5_025, 5_000, 30)
        ]
    );
    assert_eq!(src["sources"][1]["breaker"]["backoff_max_s"], 3_600);
    let m = &h.metrics;
    assert_eq!(
        (
            m.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]),
            m.source_switch.total(),
            QuoteMetrics::get(&m.breaker_trips)
        ),
        (1, 0, 0)
    );
    assert_eq!(
        m.source_fetch
            .get(&[("market", "cna"), ("source", "eastmoney"), ("outcome", "anomaly")]),
        1
    );
    assert!(h.breaker_notices().is_empty());
}

/// Tencent blocked for 300 s and Eastmoney failing: during Tencent's pause no request goes to it,
/// each slot goes to Eastmoney and on to Sina, until Eastmoney's breaker opens (300 s) and the
/// slots go straight to Sina. The next slot after Tencent's pause probes it and the requests
/// return to it. While Tencent answers, Eastmoney gets no request, even after its pause ended;
/// the request Tencent fails next reaches Eastmoney as its probe, which fails and doubles the
/// pause. Every change of the active source is logged and counted.
#[tokio::test(start_paused = true)]
async fn open_breakers_are_skipped_and_probes_follow_the_chain() {
    let mut cfg = chain_config();
    cfg.breaker.tencent = Some(BreakerOverride {
        backoff_initial_s: Some(300),
        ..BreakerOverride::default()
    });
    let eastmoney: Answer = Box::new(|_, _| connect());
    let h = harness(
        cfg,
        mon(10, 1, 0),
        Box::new(bars_with(1_000)),
        eastmoney,
        Box::new(bars_with(3_000)),
    );
    h.eastmoney.set_delay(|_| Duration::from_millis(1_000));
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(10, 2, 0)).await;
    h.tencent.push(FetchOutcome::Anomaly {
        kind: AnomalyKind::Blocked(456),
        http_status: 456,
        detail: String::new(),
    });
    h.run_until(mon(10, 9, 0)).await;
    let src = h.source_view();
    assert_eq!(
        (
            src["active"].clone(),
            src["sources"][0]["breaker"]["state"].clone(),
            src["sources"][1]["breaker"]["state"].clone()
        ),
        (Value::from("sina"), Value::from("open"), Value::from("open"))
    );
    assert_eq!(
        h.module.snapshot("600519", h.clock.now_us()).unwrap().status,
        QuoteStatus::Normal,
        "Sina keeps the prices fresh"
    );
    h.run_until(mon(10, 14, 0)).await;
    h.tencent.push(status(503));
    h.run_until(mon(10, 17, 0)).await;
    h.stop();
    let at = |c: &ScriptedBars, from: i64, to: i64| {
        calls(&c.calls(), from, to)
            .into_iter()
            .map(|(t, s, _)| (t, s))
            .collect::<Vec<_>>()
    };
    let s = |t: &str, x: &str| (t.to_string(), x.to_string());
    let (from, to) = (mon(10, 5, 0), mon(10, 16, 0));
    assert_eq!(
        at(&h.tencent, from, to),
        vec![
            s("10:05:30", "000001"),
            s("10:10:30", "000001"),
            s("10:12:00", "300750"),
            s("10:13:30", "600519"),
            s("10:15:30", "000001")
        ],
        "no request during its pause; the 10:10:30 slot probes it"
    );
    assert_eq!(
        at(&h.eastmoney, from, to),
        vec![s("10:05:30", "000001"), s("10:07:00", "300750"), s("10:08:30", "600519"), s("10:15:30", "000001")],
        "three failures open it; nothing reaches it while Tencent answers; the request Tencent fails at 10:15:30 probes it"
    );
    assert_eq!(
        at(&h.sina, from, to),
        vec![
            s("10:05:31", "000001"),
            s("10:07:01", "300750"),
            s("10:08:31", "600519"),
            s("10:15:31", "000001")
        ]
    );
    let src = h.source_view();
    let em = &src["sources"][1]["breaker"];
    assert_eq!(
        (em["state"].clone(), em["backoff_s"].clone(), em["trips"].clone()),
        (Value::from("open"), Value::from(600), Value::from(2)),
        "the failed probe doubles the 300 s pause"
    );
    assert_eq!(
        (
            src["active"].clone(),
            src["sources"][0]["breaker"]["state"].clone(),
            src["sources"][0]["breaker"]["trips"].clone()
        ),
        (Value::from("tencent"), Value::from("closed"), Value::from(1))
    );
    let m = &h.metrics;
    let switches = |to: &str| m.source_switch.get(&[("market", "cna"), ("to", to)]);
    assert_eq!(
        (switches("eastmoney"), switches("sina"), switches("tencent")),
        (1, 1, 1)
    );
    assert_eq!(
        (
            m.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]),
            m.fallback.get(&[("market", "cna"), ("reason", "primary_paused")])
        ),
        (2, 2)
    );
    assert!(h.breaker_notices().is_empty(), "Sina always answered");
    let st = h.status();
    assert_eq!(
        st.sources
            .iter()
            .map(|x| (x.name.as_str(), x.serving, x.today.trips))
            .collect::<Vec<_>>(),
        [("tencent", true, 1), ("eastmoney", false, 2), ("sina", false, 0)]
    );
    // Updates name the source that answered.
    let by: Vec<(String, String)> = h
        .updates()
        .into_iter()
        .filter(|(t, _, _)| t.as_str() >= "10:05")
        .map(|(t, s, _)| (t, s))
        .collect();
    assert!(
        by.iter()
            .filter(|(t, _)| t.as_str() < "10:10:30" || (t.as_str() >= "10:15:30" && t.as_str() < "10:15:32"))
            .all(|(_, s)| s == "sina"),
        "{by:?}"
    );
}

/// Every source fails at once (each breaker opens on its first failure): the market is announced
/// degraded and nothing is sent until the earliest pause ends; the slot due in the meantime waits
/// for it and then probes the primary, which answers. Eastmoney, paused longer, gets nothing.
#[tokio::test(start_paused = true)]
async fn with_every_breaker_open_the_slot_waits_for_the_earliest_pause() {
    let mut cfg = chain_config();
    cfg.breaker.trip_after = 1;
    cfg.breaker.backoff_initial_s = 120;
    let failing = |volume: u64| -> Answer {
        let ok = bars_with(volume);
        Box::new(move |req, now| {
            if now >= mon(10, 5, 0) && now < mon(10, 7, 15) {
                status(503)
            } else {
                ok(req, now)
            }
        })
    };
    let h = harness(cfg, mon(10, 1, 0), failing(1_000), failing(2_000), failing(3_000));
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(10, 7, 10)).await;
    assert_eq!(
        h.module.snapshot("000001", h.clock.now_us()).unwrap().status,
        QuoteStatus::Stale
    );
    assert_eq!(h.source_view()["active"], Value::Null);
    h.run_until(mon(10, 9, 0)).await;
    h.stop();
    let between = |c: &ScriptedBars| {
        calls(&c.calls(), mon(10, 5, 0), mon(10, 9, 0))
            .into_iter()
            .map(|(t, s, _)| (t, s))
            .collect::<Vec<_>>()
    };
    let s = |t: &str, x: &str| (t.to_string(), x.to_string());
    assert_eq!(
        between(&h.tencent),
        vec![
            s("10:05:30", "000001"),
            s("10:07:30", "300750"),
            s("10:08:30", "600519")
        ],
        "the 10:07:00 slot waits for the end of the pause"
    );
    assert_eq!(between(&h.eastmoney), vec![s("10:05:30", "000001")]);
    assert_eq!(between(&h.sina), vec![s("10:05:30", "000001")]);
    let n = h.breaker_notices();
    assert_eq!(n.len(), 2, "{n:?}");
    assert!(
        matches!(&n[0], (t, Notice::SourceDegraded { until_us, .. }) if t == "10:05:30" && *until_us == mon(10, 7, 30)),
        "{n:?}"
    );
    assert!(
        matches!(&n[1], (t, Notice::SourceRecovered { .. }) if t == "10:07:30"),
        "{n:?}"
    );
    let st = h.status();
    assert_eq!(
        st.rounds[0].max_late_ms, 30_000,
        "the waiting slot is late by the rest of the pause"
    );
    assert_eq!(st.sources[1].breaker.state, "open", "Eastmoney's 300 s pause runs on");
    assert_eq!(QuoteMetrics::get(&h.metrics.breaker_trips), 3);
}

/// Complete bars change only by a source ranked before the one that gave them (the primary always):
/// Eastmoney leaves Tencent's complete bar, Sina leaves Eastmoney's, Eastmoney fixes Sina's,
/// Tencent fixes Eastmoney's, and Sina leaves Tencent's. Forming bars take every answer.
#[tokio::test(start_paused = true)]
async fn complete_bars_change_only_by_a_source_ranked_before_theirs() {
    let mut cfg = chain_config();
    cfg.breaker.trip_after = 10;
    let tencent: Answer = {
        let ok = bars_with(1_000);
        Box::new(move |req, now| {
            if (now >= mon(10, 5, 0) && now < mon(10, 20, 0)) || now >= mon(10, 25, 0) {
                status(503)
            } else {
                ok(req, now)
            }
        })
    };
    let eastmoney: Answer = {
        let ok = bars_with(2_000);
        Box::new(move |req, now| {
            if (now >= mon(10, 10, 0) && now < mon(10, 15, 0)) || now >= mon(10, 25, 0) {
                connect()
            } else {
                ok(req, now)
            }
        })
    };
    let h = harness(cfg, mon(10, 1, 0), tencent, eastmoney, Box::new(bars_with(3_000)));
    h.activate(&["600519"]);
    h.run_until(mon(10, 27, 0)).await;
    h.stop();
    let u: Vec<Seen> = h.updates().into_iter().skip(1).collect();
    let b = |h: u32, m: u32, rev: u32, fin: bool, vol: u64| (mon(h, m, 0), rev, fin, vol);
    let seen = |t: &str, s: &str, bars: Vec<(i64, u32, bool, u64)>| (t.to_string(), s.to_string(), bars);
    assert_eq!(
        u,
        vec![
            // Eastmoney: Tencent's complete 10:00 bar stays; the forming 10:05 bar is Eastmoney's now.
            seen(
                "10:05:30",
                "eastmoney",
                vec![b(10, 5, 2, true, 2_000), b(10, 10, 1, false, 2_000)]
            ),
            // Sina: Eastmoney's complete 10:05 bar stays.
            seen(
                "10:10:30",
                "sina",
                vec![b(10, 10, 2, true, 3_000), b(10, 15, 1, false, 3_000)]
            ),
            // Eastmoney fixes Sina's complete 10:10 bar.
            seen(
                "10:15:30",
                "eastmoney",
                vec![
                    b(10, 10, 3, true, 2_000),
                    b(10, 15, 2, true, 2_000),
                    b(10, 20, 1, false, 2_000)
                ]
            ),
            // Tencent fixes Eastmoney's complete 10:15 bar.
            seen(
                "10:20:30",
                "tencent",
                vec![
                    b(10, 15, 3, true, 1_000),
                    b(10, 20, 2, true, 1_000),
                    b(10, 25, 1, false, 1_000)
                ]
            ),
            // Sina leaves Tencent's complete 10:20 bar.
            seen(
                "10:25:30",
                "sina",
                vec![b(10, 25, 2, true, 3_000), b(10, 30, 1, false, 3_000)]
            )
        ]
    );
    assert_eq!(QuoteMetrics::get(&h.metrics.final_bar_revised), 2);
    // Memory: each bar with the source that gave it last.
    let mem = h
        .module
        .admin(
            AdminView::Bars {
                symbol: "600519",
                day: None,
            },
            h.clock.now_us(),
        )
        .unwrap();
    let vols: Vec<(i64, u64)> = mem["bars"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["bar_end_us"].as_i64().unwrap() >= mon(10, 0, 0))
        .map(|x| (x["bar_end_us"].as_i64().unwrap(), x["volume"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        vols,
        [
            (mon(10, 0, 0), 1_000),
            (mon(10, 5, 0), 2_000),
            (mon(10, 10, 0), 2_000),
            (mon(10, 15, 0), 1_000),
            (mon(10, 20, 0), 1_000),
            (mon(10, 25, 0), 3_000),
            (mon(10, 30, 0), 3_000)
        ]
    );
}
