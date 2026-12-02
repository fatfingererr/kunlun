//! The fetch statistics and the order within a round: the A-share fetch task on a paused clock
//! with scripted sources (time needed, slot delays, overruns, requests the fallback takes, the day
//! change, next fetches, the capacity warning, each symbol's newest fetches, tiers),
//! `/admin/fetch` of a running service with the registry's reasons and tiers, and the K31
//! `fetch_status` query of kunlun-system answering the same status.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use kunlun_common::quote::admin::{
    FetchStatus, FetchSymbol, QuoteAdminQuery, ERROR_INVALID, ERROR_NOT_ALLOWED, ERROR_UNKNOWN_KIND,
};
use kunlun_common::quote::sub::ControlOp;
use kunlun_quote::config::CnaConfig;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::core::module::{MarketModule, ModuleCtx, NamedTask};
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::{AnomalyKind, FetchOutcome};
use kunlun_quote::markets::cna::{CnaInstruments, CnaModule, CnaParts, FallbackSource};
use kunlun_quote::metrics::QuoteMetrics;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

struct Harness {
    module: Arc<CnaModule>,
    main: Arc<ScriptedBars>,
    backup: Arc<ScriptedBars>,
    clock: Clock,
    stop: watch::Sender<bool>,
    _tasks: Vec<NamedTask>,
}

/// The module of `cfg` from `start` on, with the synthetic primary `main` and, when `fallback`,
/// the synthetic fallback `backup`; no jitter.
fn harness(cfg: CnaConfig, start: i64, fallback: bool) -> Harness {
    let clock = Clock::starting_at(start);
    let main = Arc::new(ScriptedBars::new(clock.clone(), synthetic).named("main"));
    let backup = Arc::new(ScriptedBars::new(clock.clone(), synthetic).named("backup"));
    let module = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&cfg.market_params()),
        calendar: CnaCalendar::new(&cfg.trading_weekdays),
        cfg,
        source: main.clone(),
        clock: clock.clone(),
        metrics: Arc::new(QuoteMetrics::default()),
        jitter: Arc::new(|| 0),
        source_label: "main".into(),
        fallbacks: fallback
            .then(|| FallbackSource {
                source: backup.clone(),
                label: "backup".into(),
            })
            .into_iter()
            .collect(),
        revise: None,
        store: None,
    })
    .unwrap();
    let (tx, mut rx) = mpsc::channel(65_536);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let (stop, stop_rx) = watch::channel(false);
    let tasks = module.clone().spawn(ModuleCtx {
        events: tx,
        stop: stop_rx,
    });
    Harness {
        module,
        main,
        backup,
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

    fn tiers(&self, tiers: &[(&str, u8)]) {
        let v: Vec<(String, u8)> = tiers.iter().map(|(s, t)| (s.to_string(), *t)).collect();
        self.module.on_tiers_changed(&v);
    }

    async fn run_until(&self, t: i64) {
        while self.clock.now_us() < t {
            let left = u64::try_from(t - self.clock.now_us()).unwrap();
            tokio::time::sleep(Duration::from_micros(left).min(Duration::from_secs(60))).await;
        }
    }

    fn status(&self) -> FetchStatus {
        self.module.fetch_status(&BTreeMap::new(), self.clock.now_us()).unwrap()
    }

    fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

fn symbol<'a>(s: &'a FetchStatus, code: &str) -> &'a FetchSymbol {
    s.symbols
        .iter()
        .find(|x| x.symbol == code)
        .unwrap_or_else(|| panic!("{code} not in the status"))
}

/// Symbols of the calls between `from` (inclusive) and `to`.
fn order(src: &ScriptedBars, from: i64, to: i64) -> Vec<String> {
    src.calls()
        .into_iter()
        .filter(|c| c.at_us >= from && c.at_us < to)
        .map(|c| c.req.symbol)
        .collect()
}

fn mon(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 2, h, m, s)
}

fn tue(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 3, h, m, s)
}

fn status_503() -> FetchOutcome {
    FetchOutcome::Anomaly {
        kind: AnomalyKind::Status(503),
        http_status: 503,
        detail: "busy".into(),
    }
}

/// Each fetch of a round counts `max(min_interval, duration)` of time needed, the fallback's
/// request included; a request the fallback takes is counted for the round, the day and both
/// sources; each symbol keeps its requests with their source, outcome, duration and delay.
#[tokio::test(start_paused = true)]
async fn rounds_count_the_time_their_requests_needed() {
    let mut cfg = CnaConfig::default();
    cfg.source.request_timeout_ms = 200_000;
    let h = harness(cfg, mon(10, 1, 0), true);
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(10, 2, 0)).await;
    // From now on 300750 takes 1.5 s at the primary (its next answer fails) and 2 s at the
    // fallback; 600519 takes 2.5 s.
    h.main.set_delay(|r| match r.symbol.as_str() {
        "300750" => Duration::from_millis(1_500),
        "600519" => Duration::from_millis(2_500),
        _ => Duration::ZERO,
    });
    h.backup.set_delay(|_| Duration::from_millis(2_000));
    h.main.push_for("300750", status_503());
    h.run_until(mon(10, 6, 0)).await;
    let s = h.status();
    let run = s.round.clone().expect("the 10:05:30 round runs");
    assert_eq!(
        (run.kind.as_str(), run.at.as_str(), run.done, run.total, run.spacing_ms),
        ("regular", "10:05:30", 1, 3, 90_000)
    );
    assert_eq!((run.need_ms, run.late_ms), (1_000, 0), "a fast answer counts the pace");
    h.run_until(mon(10, 14, 0)).await;
    h.stop();
    let s = h.status();
    assert_eq!(s.rounds.len(), 2);
    let r = &s.rounds[0];
    assert_eq!(
        (
            r.trading_day,
            r.kind.as_str(),
            r.at.as_str(),
            r.symbols,
            r.spacing_ms,
            r.effective_cycle_s
        ),
        (20261102, "regular", "10:05:30", 3, 90_000, 300)
    );
    assert_eq!(
        r.need_ms,
        1_000 + 3_500 + 2_500,
        "the failed request and the fallback's are one fetch of 3.5 s"
    );
    assert_eq!(
        (
            r.ok,
            r.anomaly,
            r.fallback,
            r.first,
            r.max_late_ms,
            r.overrun_skipped,
            r.end.as_str()
        ),
        (3, 0, 1, 0, 0, 0, "done")
    );
    assert_eq!(r.started_us, mon(10, 5, 30));
    assert_eq!(r.ended_us, mon(10, 8, 32) + 500_000, "after the last answer");
    assert_eq!(s.rounds[1].need_ms, 1_000 + 1_500 + 2_500);
    // The day and the sources.
    assert_eq!(
        (
            s.today.requests,
            s.today.fallback.primary_failed,
            s.today.fallback.primary_paused,
            s.today.overruns,
            s.today.max_active
        ),
        (10, 1, 0, 0, 3)
    );
    let (main, backup) = (&s.sources[0], &s.sources[1]);
    assert_eq!(
        (
            main.name.as_str(),
            main.role.as_str(),
            main.rank,
            main.serving,
            main.breaker.state.as_str()
        ),
        ("main", "primary", 0, true, "closed")
    );
    assert_eq!(
        (backup.name.as_str(), backup.role.as_str(), backup.rank, backup.serving),
        ("backup", "fallback", 1, false)
    );
    assert_eq!((main.today.ok, main.today.anomaly, backup.today.ok), (8, 1, 1));
    assert_eq!(
        (
            main.today.latency_ms.max,
            backup.today.latency_ms.max,
            main.today.latency_ms.p50
        ),
        (Some(2_500), Some(2_000), Some(100)),
        "five of nine requests in the first bucket"
    );
    assert_eq!(main.today.latency_ms.p95, Some(2_500));
    assert_eq!(
        main.today.latency_ms.buckets[4],
        (Some(2_000), 2),
        "two answers of 1.5 s"
    );
    // Each symbol's requests, the failed one and the fallback's included.
    let x = symbol(&s, "300750");
    let recent: Vec<(&str, &str, &str, u64, Option<u64>)> = x
        .recent
        .iter()
        .map(|r| (r.job.as_str(), r.source.as_str(), r.outcome.as_str(), r.ms, r.late_ms))
        .collect();
    assert_eq!(
        recent,
        [
            ("first", "main", "ok", 0, None),
            ("round", "main", "anomaly", 1_500, Some(0)),
            ("round", "backup", "ok", 2_000, Some(1_500)),
            ("round", "main", "ok", 1_500, Some(0))
        ]
    );
    assert_eq!(
        (
            x.today.fetches,
            x.today.ok,
            x.today.failed,
            x.today.max_ms,
            x.today.avg_ms
        ),
        (4, 3, 1, 2_000, Some(5_000 / 4))
    );
    assert_eq!((x.last_source.as_str(), x.last_outcome.as_str()), ("main", "ok"));
    // The fallback's answer at 10:07:03.5 sees the 10:05 bar as the newest complete one.
    assert_eq!(x.recent[2].bar_lag_s, Some(123));
    assert_eq!((x.recent[1].bar_lag_s, x.recent[1].t_us), (None, mon(10, 7, 0)));
}

/// A slow source delays the slots after it and makes the round run past the next boundary: the
/// round records the delay, the skipped boundary and the time needed; the day counts the overrun.
#[tokio::test(start_paused = true)]
async fn a_slow_source_delays_the_slots_and_overruns() {
    let mut cfg = CnaConfig::default();
    cfg.source.request_timeout_ms = 200_000;
    let h = harness(cfg, mon(10, 1, 0), false);
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(10, 2, 0)).await;
    h.main.set_delay(|_| Duration::from_secs(120));
    h.run_until(mon(10, 13, 0)).await;
    h.stop();
    let times: Vec<String> = h.main.calls().iter().skip(3).map(|c| hms(c.at_us)).collect();
    assert_eq!(
        times,
        ["10:05:30", "10:07:30", "10:09:30"],
        "each slot waits for the answer before it"
    );
    let s = h.status();
    let r = &s.rounds[0];
    assert_eq!(
        (r.at.as_str(), r.need_ms, r.max_late_ms, r.overrun_skipped),
        ("10:05:30", 360_000, 60_000, 1)
    );
    assert_eq!(r.ended_us, mon(10, 11, 30));
    assert_eq!(s.today.overruns, 1);
    assert_eq!(
        s.next_round.as_ref().map(|n| n.at.as_str()),
        Some("10:15:30"),
        "the 10:10:30 boundary is skipped"
    );
    let x = symbol(&s, "600519");
    let last = x.recent.last().unwrap();
    assert_eq!(
        (last.t_us, last.ms, last.late_ms),
        (mon(10, 9, 30), 120_000, Some(60_000))
    );
    assert_eq!(
        last.bar_lag_s,
        Some(6 * 60 + 30),
        "the answer at 10:11:30, with the 10:05 bar complete by the source's clock at 10:09:30"
    );
}

/// A whole day and the next: rounds of the current and the previous trading day are kept, the
/// counts of the day start over at midnight, each symbol keeps its newest ten fetches.
#[tokio::test(start_paused = true)]
async fn the_statistics_of_a_day_and_the_next() {
    let h = harness(CnaConfig::default(), mon(8, 0, 0), false);
    h.activate(&["600519"]);
    h.run_until(mon(15, 25, 0)).await;
    let s = h.status();
    assert_eq!(s.rounds.len(), 48, "46 regular rounds and two sweeps");
    let kinds: Vec<&str> = s
        .rounds
        .iter()
        .map(|r| r.kind.as_str())
        .filter(|k| *k != "regular")
        .collect();
    assert_eq!(kinds, ["break_sweep", "close_sweep"]);
    assert!(s
        .rounds
        .iter()
        .all(|r| r.trading_day == 20261102 && r.need_ms == 1_000 && r.first == 0 && r.end == "done"));
    assert_eq!(
        (
            s.today.requests,
            s.today.max_active,
            s.today.overruns,
            s.today.stretched_s,
            s.today.since_us
        ),
        (49, 1, 0, 0, mon(8, 0, 0))
    );
    let x = symbol(&s, "600519");
    assert_eq!((x.today.fetches, x.today.ok, x.today.failed), (49, 49, 0));
    let jobs: Vec<&str> = x.recent.iter().map(|r| r.job.as_str()).collect();
    assert_eq!(
        jobs,
        ["round", "round", "round", "round", "round", "round", "round", "round", "round", "sweep"],
        "the newest ten"
    );
    assert_eq!(hms(x.recent[0].t_us), "14:15:30");
    assert!(
        x.recent
            .iter()
            .all(|r| r.bar_lag_s == Some(30) && r.late_ms == Some(0) && r.outcome == "ok"),
        "{:?}",
        x.recent
    );
    assert_eq!(s.state, "closed");
    // The next day: Monday's rounds stay, the counts start over at midnight.
    h.run_until(tue(9, 50, 0)).await;
    let s = h.status();
    let days: Vec<u32> = s.rounds.iter().map(|r| r.trading_day).collect();
    assert_eq!(
        (
            days.iter().filter(|d| **d == 20261102).count(),
            days.iter().filter(|d| **d == 20261103).count()
        ),
        (48, 3)
    );
    assert_eq!((s.trading_day, s.today.requests), (20261103, 3));
    assert!(
        s.today.since_us >= tue(0, 0, 0) && s.today.since_us < tue(0, 1, 0),
        "{}",
        hms(s.today.since_us)
    );
    let x = symbol(&s, "600519");
    assert_eq!(
        (x.today.fetches, x.recent.len()),
        (3, 10),
        "the newest fetches outlive the day"
    );
    // Wednesday: Monday's rounds go.
    h.run_until(sh(2026, 11, 4, 9, 40, 0)).await;
    h.stop();
    let s = h.status();
    let days: Vec<u32> = s.rounds.iter().map(|r| r.trading_day).collect();
    assert_eq!(
        (days.len(), days.first().copied(), days.last().copied()),
        (49, Some(20261103), Some(20261104))
    );
}

/// The next fetch: a symbol's slot in the running round, else its place in the next round by
/// tier and success (estimated); at once while it waits for its first fetch; none for an inactive
/// symbol and an unknown one waiting; after the close, the next trading day's first round.
#[tokio::test(start_paused = true)]
async fn the_next_fetch_of_each_symbol() {
    let h = harness(CnaConfig::default(), mon(10, 1, 0), false);
    h.activate(&["000001", "300750", "600519"]);
    let s = h.status();
    assert_eq!(s.capacity.first_queue, 3);
    assert!(
        s.symbols
            .iter()
            .all(|x| x.next_fetch_us == Some(mon(10, 1, 0)) && x.next_fetch_estimated),
        "first fetches at once"
    );
    h.run_until(mon(10, 6, 0)).await;
    // The 10:05:30 round runs: 000001 is done, the other two have their slots.
    let s = h.status();
    let next = |s: &FetchStatus, code: &str| {
        let x = symbol(s, code);
        (x.next_fetch_us.map(hms), x.next_fetch_estimated)
    };
    assert_eq!(next(&s, "300750"), (Some("10:07:00".into()), false));
    assert_eq!(next(&s, "600519"), (Some("10:08:30".into()), false));
    assert_eq!(
        next(&s, "000001"),
        (Some("10:10:30".into()), true),
        "first in the next round: its success is the oldest"
    );
    assert_eq!(
        s.next_round.as_ref().map(|r| (r.kind.as_str(), r.at.as_str(), r.at_us)),
        Some(("regular", "10:10:30", mon(10, 10, 30)))
    );
    // A tier changes: it applies from the next round on.
    h.tiers(&[("600519", 1)]);
    let s = h.status();
    assert_eq!(next(&s, "600519"), (Some("10:08:30".into()), false));
    assert_eq!(next(&s, "000001"), (Some("10:12:00".into()), true));
    assert_eq!(
        (symbol(&s, "600519").tier, symbol(&s, "000001").tier),
        (Some(1), Some(3))
    );
    h.run_until(mon(10, 9, 0)).await;
    let s = h.status();
    assert!(s.round.is_none());
    let all: Vec<(String, Option<String>, bool)> = ["600519", "000001", "300750"]
        .iter()
        .map(|c| {
            let (t, e) = next(&s, c);
            (c.to_string(), t, e)
        })
        .collect();
    assert_eq!(
        all,
        [
            ("600519".to_string(), Some("10:10:30".to_string()), true),
            ("000001".to_string(), Some("10:12:00".to_string()), true),
            ("300750".to_string(), Some("10:13:30".to_string()), true)
        ]
    );
    // An unknown symbol waiting to be asked again, and an inactive one, have none.
    h.main.push_for("002594", FetchOutcome::Unknown { http_status: 200 });
    h.activate(&["002594"]);
    h.run_until(mon(10, 9, 30)).await;
    h.module.on_active_changed(&[], &["300750".to_string()]);
    let s = h.status();
    let (u, gone) = (symbol(&s, "002594"), symbol(&s, "300750"));
    assert_eq!((u.unknown, u.next_fetch_us, u.tier), (true, None, Some(3)));
    assert_eq!((gone.active, gone.next_fetch_us, gone.tier), (false, None, None));
    // Two symbols in the next round now, 135 s apart; the estimate is what the round does.
    assert_eq!(next(&s, "600519"), (Some("10:10:30".into()), true));
    assert_eq!(next(&s, "000001"), (Some("10:12:45".into()), true));
    h.run_until(mon(10, 14, 0)).await;
    let round: Vec<(String, String)> = h
        .main
        .calls()
        .into_iter()
        .filter(|c| c.at_us >= mon(10, 10, 30) && c.at_us < mon(10, 14, 0))
        .map(|c| (c.req.symbol, hms(c.at_us)))
        .collect();
    assert_eq!(
        round,
        [
            ("600519".to_string(), "10:10:30".to_string()),
            ("000001".to_string(), "10:12:45".to_string())
        ]
    );
    // After the close: the next trading day's first round.
    h.run_until(mon(15, 30, 0)).await;
    h.stop();
    let s = h.status();
    assert_eq!(
        s.next_round.as_ref().map(|r| (r.at.as_str(), r.at_us)),
        Some(("09:35:30", tue(9, 35, 30)))
    );
    assert_eq!(next(&s, "600519"), (Some("09:35:30".into()), true));
}

/// Three regular rounds in a row needing more than 85 % of the round budget log the capacity
/// warning once a day.
#[tokio::test(start_paused = true)]
async fn the_capacity_warning_comes_once_a_day() {
    let mut cfg = CnaConfig::default();
    cfg.schedule.reserve_pct = 90; // a budget of 30 s: 26 symbols need 26 s, 87 %
    let h = harness(cfg, mon(9, 30, 0), false);
    let symbols: Vec<String> = (0..26).map(|i| format!("6000{i:02}")).collect();
    let refs: Vec<&str> = symbols.iter().map(String::as_str).collect();
    h.activate(&refs);
    h.run_until(mon(9, 45, 0)).await;
    let s = h.status();
    assert_eq!(s.capacity.budget_ms, 30_000);
    assert_eq!(s.rounds.iter().map(|r| r.need_ms).collect::<Vec<_>>(), [26_000, 26_000]);
    assert_eq!(s.today.capacity_high_us, None, "two rounds are not enough");
    h.run_until(mon(9, 50, 0)).await;
    let at = h.status().today.capacity_high_us.expect("the third round warns");
    assert!(at > mon(9, 45, 30) && at < mon(9, 46, 30), "{}", hms(at));
    h.run_until(mon(11, 0, 0)).await;
    assert_eq!(h.status().today.capacity_high_us, Some(at), "once a day");
    // The next day warns again after its own three rounds.
    h.run_until(tue(9, 45, 0)).await;
    assert_eq!(h.status().today.capacity_high_us, None);
    h.run_until(tue(9, 50, 0)).await;
    h.stop();
    let again = h.status().today.capacity_high_us.expect("warned on Tuesday");
    assert!(again > tue(9, 45, 30) && again < tue(9, 46, 30), "{}", hms(again));
}

/// Tier 1 first, then tier 2, then the rest; within a tier the most behind first; the requests
/// of a day are the same as without tiers.
#[tokio::test(start_paused = true)]
async fn rounds_fetch_by_tier_then_the_most_behind() {
    let codes = ["000001", "300750", "600519", "601318"];
    let tiered = harness(CnaConfig::default(), mon(9, 30, 0), false);
    let plain = harness(CnaConfig::default(), mon(9, 30, 0), false);
    tiered.activate(&codes);
    plain.activate(&codes);
    tiered.tiers(&[("600519", 1), ("300750", 1), ("000001", 2)]);
    tiered.run_until(mon(9, 35, 0)).await;
    // 600519 fails in the first round: it stays the most behind of tier 1.
    tiered.main.push_for("600519", status_503());
    plain.run_until(mon(9, 35, 0)).await;
    tiered.run_until(mon(9, 45, 0)).await;
    plain.run_until(mon(9, 45, 0)).await;
    let first = order(&tiered.main, mon(9, 35, 30), mon(9, 40, 30));
    assert_eq!(
        first,
        ["300750", "600519", "000001", "601318"],
        "tier 1 by success, tier 2, tier 3"
    );
    let second = order(&tiered.main, mon(9, 40, 30), mon(9, 45, 30));
    assert_eq!(
        second,
        ["600519", "300750", "000001", "601318"],
        "the failed tier-1 symbol is the most behind of its tier"
    );
    assert_eq!(
        order(&plain.main, mon(9, 35, 30), mon(9, 40, 30)),
        codes,
        "without tiers: the most behind first"
    );
    let s = tiered.status();
    let tiers: Vec<(&str, Option<u8>)> = s.symbols.iter().map(|x| (x.symbol.as_str(), x.tier)).collect();
    assert_eq!(
        tiers,
        [
            ("000001", Some(2)),
            ("300750", Some(1)),
            ("600519", Some(1)),
            ("601318", Some(3))
        ]
    );
    // The whole day: the same requests with and without tiers.
    tiered.run_until(mon(15, 25, 0)).await;
    plain.run_until(mon(15, 25, 0)).await;
    tiered.stop();
    plain.stop();
    assert_eq!((tiered.main.calls().len(), plain.main.calls().len()), (4 * 49, 4 * 49));
    for code in codes {
        assert_eq!(tiered.main.calls_for(code).len(), 49, "{code}");
    }
}

/// `/admin/fetch` of a running service: the registry's reasons and the tiers it hands to the
/// module (the smallest subscriber tier, the watchlist, the linger time), the JSON field names,
/// and the market parameter.
#[tokio::test]
async fn the_admin_fetch_view() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.markets.cna.watchlist = vec!["000002".into()];
    cfg.registry.linger_ms = 600_000;
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(
        cfg,
        clock.clone(),
        Arc::new(ScriptedBars::new(clock.clone(), synthetic)),
    )
    .await;
    let raw = Raw::connect(svc.listener);
    raw.control(
        "gateway",
        1,
        ControlOp::Add,
        vec![item("600519", None), item("300750", None)],
    )
    .await;
    raw.control("order-cna", 1, ControlOp::Sync, vec![item("600519", None)])
        .await;
    let removed_at = clock.now_us();
    raw.control("gateway", 1, ControlOp::Remove, vec![item("300750", None)])
        .await;
    let src = svc.source.clone();
    eventually("the first fetches", || {
        let src = src.clone();
        async move {
            ["000002", "300750", "600519"]
                .iter()
                .all(|s| !src.calls_for(s).is_empty())
        }
    })
    .await;
    let admin = svc.admin;
    eventually("the answers to be counted", || async move {
        get_json(admin, "/admin/fetch").await["today"]["requests"].as_u64() >= Some(3)
    })
    .await;
    let v = get_json(svc.admin, "/admin/fetch").await;
    let keys = |v: &Value| {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(&v),
        [
            "as_of_us",
            "capacity",
            "market",
            "next_round",
            "revise",
            "round",
            "rounds",
            "settings",
            "sources",
            "state",
            "symbols",
            "today",
            "trading_day"
        ]
    );
    assert_eq!(
        (v["market"].clone(), v["state"].clone(), v["trading_day"].clone()),
        (Value::from("cna"), Value::from("open"), Value::from(20261102))
    );
    assert_eq!(
        keys(&v["revise"]),
        [
            "at",
            "attempts",
            "changed",
            "day",
            "enabled",
            "failed",
            "finished_us",
            "inserted",
            "relabeled",
            "served",
            "source",
            "state",
            "symbols"
        ]
    );
    assert_eq!(
        (
            v["revise"]["enabled"].clone(),
            v["revise"]["state"].clone(),
            v["revise"]["source"].clone(),
            v["revise"]["at"].clone(),
            v["revise"]["day"].clone()
        ),
        (
            Value::from(false),
            Value::from("off"),
            Value::from("sse"),
            Value::from("15:20"),
            Value::Null
        )
    );
    assert_eq!(
        keys(&v["settings"]),
        [
            "bar_period_s",
            "cycle_s",
            "history_bars",
            "jitter_pct",
            "max_symbols",
            "min_interval_ms",
            "overflow",
            "request_timeout_ms",
            "reserve_pct",
            "settle_s"
        ]
    );
    assert_eq!(
        (
            v["settings"]["cycle_s"].clone(),
            v["settings"]["overflow"].clone(),
            v["settings"]["min_interval_ms"].clone()
        ),
        (Value::from(300), Value::from("stretch"), Value::from(50))
    );
    assert_eq!(
        keys(&v["capacity"]),
        [
            "active",
            "budget_ms",
            "effective_cycle_s",
            "first_queue",
            "history_pending",
            "symbols"
        ]
    );
    assert_eq!(
        (
            v["capacity"]["budget_ms"].clone(),
            v["capacity"]["symbols"].clone(),
            v["capacity"]["active"].clone()
        ),
        (Value::from(270_000), Value::from(5_400), Value::from(3))
    );
    assert_eq!(
        keys(&v["today"]),
        [
            "capacity_high_us",
            "fallback",
            "max_active",
            "overruns",
            "requests",
            "since_us",
            "stretched_s"
        ]
    );
    assert_eq!(keys(&v["next_round"]), ["at", "at_us", "kind"]);
    assert_eq!(v["next_round"]["at"], "10:05:30");
    assert_eq!(v["round"], Value::Null);
    assert_eq!(v["rounds"], serde_json::json!([]));
    let main = &v["sources"][0];
    assert_eq!(
        keys(main),
        ["breaker", "clock_skew_ms", "name", "rank", "role", "serving", "today"]
    );
    assert_eq!(
        keys(&main["breaker"]),
        ["backoff_s", "consecutive", "last_reason", "state", "trips", "until_us"]
    );
    assert_eq!(
        keys(&main["today"]),
        ["anomaly", "blocked", "empty", "latency_ms", "ok", "trips", "unknown"]
    );
    assert_eq!(keys(&main["today"]["latency_ms"]), ["buckets", "max", "p50", "p95"]);
    assert_eq!(
        (
            main["name"].clone(),
            main["role"].clone(),
            main["rank"].clone(),
            main["serving"].clone(),
            main["breaker"]["state"].clone()
        ),
        (
            Value::from("scripted"),
            Value::from("primary"),
            Value::from(0),
            Value::from(true),
            Value::from("closed")
        )
    );
    assert_eq!(main["today"]["latency_ms"]["buckets"].as_array().unwrap().len(), 8);
    assert_eq!(main["today"]["latency_ms"]["buckets"][7][0], Value::Null);
    assert_eq!(v["sources"].as_array().unwrap().len(), 1, "no fallback configured");
    let syms: BTreeMap<String, Value> = v["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["symbol"].as_str().unwrap().to_string(), x.clone()))
        .collect();
    assert_eq!(syms.keys().collect::<Vec<_>>(), ["000002", "300750", "600519"]);
    let s = &syms["600519"];
    assert_eq!(
        keys(s),
        [
            "active",
            "empty_streak",
            "exchange",
            "fresh_until_us",
            "history",
            "last_fetch_us",
            "last_outcome",
            "last_source",
            "last_success_us",
            "lingering_until_us",
            "newest_bar_us",
            "next_fetch_estimated",
            "next_fetch_us",
            "recent",
            "subscribers",
            "symbol",
            "tier",
            "today",
            "unknown",
            "watchlist"
        ]
    );
    assert_eq!(
        (
            s["tier"].clone(),
            s["subscribers"].clone(),
            s["watchlist"].clone(),
            s["lingering_until_us"].clone()
        ),
        (
            Value::from(1),
            serde_json::json!(["gateway", "order-cna"]),
            Value::from(false),
            Value::Null
        )
    );
    assert_eq!(
        (s["exchange"].clone(), s["active"].clone(), s["history"].clone()),
        (Value::from("sse"), Value::from(true), Value::from("off"))
    );
    assert_eq!(keys(&s["today"]), ["avg_ms", "failed", "fetches", "max_ms", "ok"]);
    assert_eq!(
        keys(&s["recent"][0]),
        ["bar_lag_s", "job", "late_ms", "ms", "outcome", "source", "t_us"]
    );
    assert_eq!(
        (
            s["recent"][0]["job"].clone(),
            s["recent"][0]["outcome"].clone(),
            s["recent"][0]["late_ms"].clone()
        ),
        (Value::from("first"), Value::from("ok"), Value::Null)
    );
    assert_eq!(
        (s["next_fetch_us"].clone(), s["next_fetch_estimated"].clone()),
        (Value::from(sh(2026, 11, 2, 10, 5, 30)), Value::from(true)),
        "first in the 10:05:30 round"
    );
    let w = &syms["000002"];
    assert_eq!(
        (w["tier"].clone(), w["watchlist"].clone(), w["subscribers"].clone()),
        (Value::from(4), Value::from(true), serde_json::json!([]))
    );
    let l = &syms["300750"];
    assert_eq!(
        (l["tier"].clone(), l["subscribers"].clone()),
        (Value::from(5), serde_json::json!([]))
    );
    let until = l["lingering_until_us"].as_i64().unwrap();
    assert!(
        until >= removed_at + 600_000_000 && until < removed_at + 605_000_000,
        "{until}"
    );
    // The next round goes by tier: the order symbol first, the lingering one last.
    let starts: Vec<(i64, &str)> = ["600519", "000002", "300750"]
        .iter()
        .map(|c| (syms[*c]["next_fetch_us"].as_i64().unwrap(), *c))
        .collect();
    assert!(starts[0].0 < starts[1].0 && starts[1].0 < starts[2].0, "{starts:?}");
    // The market parameter.
    assert_eq!(get(svc.admin, "/admin/fetch?market=cna").await.0, 200);
    assert_eq!(get(svc.admin, "/admin/fetch?market=fx").await.0, 404);
    assert_eq!(get(svc.admin, "/admin/fetch?market=nyse").await.0, 400);
    assert_eq!(post(svc.admin, "/admin/fetch").await.0, 404);
    drop(raw);
    svc.stop().await;
}

fn admin_query(request_id: u64, client: &str, kind: &str, market: &str) -> Vec<u8> {
    QuoteAdminQuery {
        request_id,
        client: client.into(),
        kind: kind.into(),
        market: market.into(),
    }
    .encode()
    .unwrap()
}

/// `0x1A` `fetch_status` from `system`: the status of `/admin/fetch` in `fetch`, with the
/// registry's reasons and tiers; asking changes nothing (no request to the source, the same
/// subscriptions and counts). A market other than `cna`, a client off the list and a kind the
/// service does not know are answered with their error codes.
#[tokio::test]
async fn k31_answers_the_fetch_status_of_admin_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.admin_query.enabled = true;
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(
        cfg,
        clock.clone(),
        Arc::new(ScriptedBars::new(clock.clone(), synthetic)),
    )
    .await;
    let raw = Raw::connect(svc.listener);
    raw.control("order-cna", 1, ControlOp::Sync, vec![item("600519", None)])
        .await;
    raw.control(
        "gateway",
        1,
        ControlOp::Add,
        vec![item("600519", None), item("300750", None)],
    )
    .await;
    let admin = svc.admin;
    eventually("the first fetches to be counted", || async move {
        get_json(admin, "/admin/fetch").await["today"]["requests"].as_u64() >= Some(2)
    })
    .await;
    let calls = svc.source.calls().len();
    let subscriptions = || async move {
        let mut v = get_json(admin, "/admin/subscriptions").await;
        v.as_object_mut().unwrap().remove("as_of_us");
        v
    };
    let subscribed = subscriptions().await;
    let view = get_json(svc.admin, "/admin/fetch").await;

    let a = raw.admin(admin_query(41, "system", "fetch_status", "cna")).await;
    assert_eq!((a.request_id, a.result.is_none(), a.error.clone()), (41, true, None));
    let f: FetchStatus = a.fetch.expect("the status in `fetch`");
    assert_eq!(
        (f.market.as_str(), f.trading_day, f.state.as_str(), f.capacity.active),
        ("cna", 20261102, "open", 2)
    );
    let tiers: Vec<(&str, Option<u8>, Vec<String>)> = f
        .symbols
        .iter()
        .map(|s| (s.symbol.as_str(), s.tier, s.subscribers.clone()))
        .collect();
    assert_eq!(
        tiers,
        [
            ("300750", Some(3), vec!["gateway".to_string()]),
            ("600519", Some(1), vec!["gateway".to_string(), "order-cna".to_string()])
        ]
    );
    f.validate().unwrap();
    // The same JSON as `/admin/fetch`, read a moment earlier.
    let mut k31 = serde_json::to_value(&f).unwrap();
    assert!(k31["as_of_us"].as_i64() >= view["as_of_us"].as_i64());
    k31["as_of_us"] = view["as_of_us"].clone();
    assert_eq!(k31, view);
    // Asking again gives the same status and changed nothing.
    let again = raw
        .admin(admin_query(42, "system", "fetch_status", "cna"))
        .await
        .fetch
        .unwrap();
    assert_eq!(
        (again.today.clone(), again.rounds.len(), again.symbols.clone()),
        (f.today.clone(), f.rounds.len(), f.symbols.clone())
    );
    assert_eq!(svc.source.calls().len(), calls, "no request to the source");
    assert_eq!(subscriptions().await, subscribed);
    assert_eq!(get_json(svc.admin, "/admin/fetch").await["today"], view["today"]);

    // Refusals, each an answer with the query's request_id.
    for (payload, code, request_id) in [
        (admin_query(43, "system", "fetch_status", "fx"), ERROR_INVALID, 43),
        (admin_query(44, "system", "fetch_status", "nyse"), ERROR_INVALID, 44),
        (
            admin_query(45, "intruder", "fetch_status", "cna"),
            ERROR_NOT_ALLOWED,
            45,
        ),
        (
            admin_query(46, "system", "fetch_history", "cna"),
            ERROR_UNKNOWN_KIND,
            46,
        ),
    ] {
        let a = raw.admin(payload).await;
        assert_eq!(
            (a.request_id, a.result.is_none(), a.fetch.is_none()),
            (request_id, true, true)
        );
        assert_eq!(a.error.map(|e| e.code), Some(code.to_string()), "request {request_id}");
    }
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for line in [
        "kunlun_quote_admin_queries_total{outcome=\"ok\"} 2",
        "kunlun_quote_admin_queries_total{outcome=\"invalid\"} 2",
        "kunlun_quote_admin_queries_total{outcome=\"not_allowed\"} 1",
        "kunlun_quote_admin_queries_total{outcome=\"unknown_kind\"} 1",
    ] {
        assert!(metrics.contains(line), "{line}\n{metrics}");
    }
    drop(raw);
    svc.stop().await;
}
