//! The A-share fetch task on a paused clock: whole trading days run in an instant. The source is
//! scripted; every request is recorded with its time, every event with the time it was sent.

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDate;
use common::*;
use kunlun_common::market::{HolidayCalendar, Market};
use kunlun_common::quote::sub::{MarketEvent, MarketPhase, Notice};
use kunlun_common::quote::QuoteStatus;
use kunlun_quote::config::{CnaConfig, Overflow};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::core::module::{MarketModule, ModuleCtx, NamedTask};
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::source::scripted::{Call, ScriptedBars};
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, FetchOutcome};
use kunlun_quote::markets::cna::{CnaInstruments, CnaModule, CnaParts};
use kunlun_quote::metrics::QuoteMetrics;
use tokio::sync::{mpsc, watch};

/// Updates of one symbol: when, and `(bar_end_us, rev, final)` of each bar.
type Updates = Vec<(i64, Vec<(i64, u32, bool)>)>;

/// Tolerance of the recorded times (the paused clock moves in whole milliseconds).
const TOL: i64 = 5_000;

struct Harness {
    module: Arc<CnaModule>,
    source: Arc<ScriptedBars>,
    events: Arc<Mutex<Vec<(i64, MarketEvent)>>>,
    metrics: Arc<QuoteMetrics>,
    clock: Clock,
    /// The module's calendar (clones share the holidays).
    calendar: CnaCalendar,
    stop: watch::Sender<bool>,
    _tasks: Vec<NamedTask>,
}

fn harness(
    cfg: CnaConfig,
    start: i64,
    holidays: &str,
    fallback: impl Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync + 'static,
) -> Harness {
    let clock = Clock::starting_at(start);
    let source = Arc::new(ScriptedBars::new(clock.clone(), fallback));
    let mut calendar = CnaCalendar::new(&cfg.trading_weekdays);
    calendar.parse_holidays(holidays).unwrap();
    let shared = calendar.clone();
    let metrics = Arc::new(QuoteMetrics::default());
    let module = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&cfg.market_params()),
        cfg,
        calendar,
        source: source.clone(),
        clock: clock.clone(),
        metrics: metrics.clone(),
        jitter: Arc::new(|| 0),
        source_label: "scripted".into(),
        fallbacks: Vec::new(),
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
        source,
        events,
        metrics,
        clock,
        calendar: shared,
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

    fn calls_in(&self, from: i64, to: i64) -> Vec<Call> {
        self.source
            .calls()
            .into_iter()
            .filter(|c| c.at_us >= from && c.at_us < to)
            .collect()
    }

    fn notices(&self) -> Vec<(i64, Notice)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(t, e)| match e {
                MarketEvent::Notice { notice } => Some((*t, notice.clone())),
                _ => None,
            })
            .collect()
    }

    fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

fn near(a: i64, b: i64) -> bool {
    (a - b).abs() <= TOL
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// Monday 2026-11-02 at `h:m:s`.
fn mon(h: u32, m: u32, s: u32) -> i64 {
    sh(2026, 11, 2, h, m, s)
}

/// A whole trading day: first fetches at the pace, rounds spread over the cycle, the lunch
/// and close sweeps, nothing outside the sessions, the market states, and the close notice
/// after the day's last bars.
#[tokio::test(start_paused = true)]
async fn a_trading_day_of_rounds_and_sweeps() {
    let h = harness(CnaConfig::default(), mon(8, 0, 0), "", synthetic);
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(15, 25, 0)).await;
    h.stop();
    let calls = h.source.calls();
    // First fetches: one per second, a day of bars each.
    let first: Vec<(String, i64, u32)> = calls[..3]
        .iter()
        .map(|c| (c.req.symbol.clone(), c.at_us, c.req.datalen))
        .collect();
    for (i, (s, at, datalen)) in first.iter().enumerate() {
        assert_eq!(s, ["000001", "300750", "600519"][i]);
        assert!(
            near(*at, mon(8, 0, 0) + i64::try_from(i).unwrap() * 1_000_000),
            "{}",
            hms(*at)
        );
        assert_eq!(*datalen, 48);
    }
    // Never more than one request per second.
    for w in calls.windows(2) {
        assert!(
            w[1].at_us - w[0].at_us >= 1_000_000 - TOL,
            "{} then {}",
            hms(w[0].at_us),
            hms(w[1].at_us)
        );
    }
    // Nothing between the first fetches and the first round.
    assert!(h.calls_in(mon(8, 0, 3), mon(9, 35, 30)).is_empty());
    // The first round: the most behind first, spread 90 s apart (270 s / 3), three bars each.
    let r1 = h.calls_in(mon(9, 35, 30), mon(9, 40, 0));
    let got: Vec<(String, String, u32)> = r1
        .iter()
        .map(|c| (c.req.symbol.clone(), hms(c.at_us), c.req.datalen))
        .collect();
    assert_eq!(
        got,
        vec![
            ("000001".to_string(), "09:35:30".to_string(), 3),
            ("300750".to_string(), "09:37:00".to_string(), 3),
            ("600519".to_string(), "09:38:30".to_string(), 3)
        ]
    );
    // The lunch break: only the sweep, at the minimum interval.
    let lunch: Vec<String> = h
        .calls_in(mon(11, 30, 0), mon(13, 5, 30))
        .iter()
        .map(|c| hms(c.at_us))
        .collect();
    assert_eq!(lunch, ["11:30:30", "11:30:31", "11:30:32"]);
    let close: Vec<String> = h
        .calls_in(mon(15, 0, 0), mon(15, 25, 0))
        .iter()
        .map(|c| hms(c.at_us))
        .collect();
    assert_eq!(close, ["15:00:30", "15:00:31", "15:00:32"]);
    // Every symbol: one first fetch, 46 regular rounds, two sweeps.
    for s in ["000001", "300750", "600519"] {
        assert_eq!(h.source.calls_for(s).len(), 49, "{s}");
    }
    assert_eq!(h.metrics.rounds.get(&[("kind", "regular")]), 46);
    assert_eq!(h.metrics.rounds.get(&[("kind", "break_sweep")]), 1);
    assert_eq!(h.metrics.rounds.get(&[("kind", "close_sweep")]), 1);
    assert_eq!(QuoteMetrics::get(&h.metrics.round_overrun), 0);
    // Market states at the session boundaries; the lunch break stays fresh until the first
    // afternoon round plus a cycle.
    let states: Vec<(String, MarketPhase, i64)> = h
        .notices()
        .into_iter()
        .filter_map(|(t, n)| match n {
            Notice::MarketState {
                state, fresh_until_us, ..
            } => Some((hms(t), state, fresh_until_us)),
            _ => None,
        })
        .collect();
    let names: Vec<(String, MarketPhase)> = states.iter().map(|(t, s, _)| (t.clone(), *s)).collect();
    assert_eq!(
        names,
        vec![
            ("08:00:00".to_string(), MarketPhase::Closed),
            ("09:30:00".to_string(), MarketPhase::Open),
            ("11:30:00".to_string(), MarketPhase::Break),
            ("13:00:00".to_string(), MarketPhase::Open),
            ("15:00:00".to_string(), MarketPhase::Closed)
        ]
    );
    assert_eq!(states[2].2, mon(13, 10, 30));
    assert_eq!(states[1].2, mon(9, 40, 30), "open: the first round plus a cycle");
    // Revisions: a forming bar is pushed, then again when complete.
    let updates: Updates = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(t, e)| match e {
            MarketEvent::Cna(u) if u.symbol == "600519" => {
                Some((*t, u.bars.iter().map(|b| (b.bar_end_us, b.rev, b.is_final)).collect()))
            }
            _ => None,
        })
        .collect();
    let at_0943 = updates
        .iter()
        .find(|(t, _)| near(*t, mon(9, 43, 30)))
        .expect("an update at 09:43:30");
    assert_eq!(at_0943.1, vec![(mon(9, 40, 0), 2, true), (mon(9, 45, 0), 1, false)]);
    // The close notice follows every symbol's complete 15:00 bar.
    let ev = h.events.lock().unwrap().clone();
    let closed = ev
        .iter()
        .position(|(_, e)| {
            matches!(
                e,
                MarketEvent::Notice {
                    notice: Notice::SessionClosed {
                        trading_day: 20261102,
                        ..
                    }
                }
            )
        })
        .expect("session closed");
    for s in ["000001", "300750", "600519"] {
        let last = ev[..closed]
            .iter()
            .rev()
            .find_map(|(_, e)| match e {
                MarketEvent::Cna(u) if u.symbol == s => u.bars.last().cloned(),
                _ => None,
            })
            .unwrap();
        assert_eq!((last.bar_end_us, last.is_final), (mon(15, 0, 0), true), "{s}");
    }
    assert!(ev[closed].0 >= mon(15, 0, 32) - TOL);
    let sched = h.module.schedule(h.clock.now_us());
    assert_eq!(
        (sched.state, sched.session_closed_day, sched.cycle_s),
        (MarketPhase::Closed, Some(20261102), 300)
    );
    // Overnight the price stays fresh until the next trading day's first round plus a cycle.
    let snap = h.module.snapshot("600519", h.clock.now_us()).unwrap();
    assert_eq!(snap.fresh_until_us, Some(sh(2026, 11, 3, 9, 40, 30)));
    assert_eq!(snap.close.as_deref(), Some(close_of(mon(15, 0, 0)).as_str()));
    assert_eq!(
        snap.prev_close.as_deref(),
        Some(close_of(sh(2026, 10, 30, 15, 0, 0)).as_str())
    );
}

/// More symbols than one cycle fetches: the cycle stretches to whole cycles, rounds stay
/// within it, and no boundary counts as an overrun.
#[tokio::test(start_paused = true)]
async fn overload_stretches_the_cycle() {
    let mut cfg = CnaConfig::default();
    cfg.schedule.reserve_pct = 90; // 30 s of a 300 s cycle: 30 symbols per cycle
    let h = harness(cfg.clone(), mon(9, 30, 0), "", synthetic);
    let symbols: Vec<String> = (0..40).map(|i| format!("6000{i:02}")).collect();
    let refs: Vec<&str> = symbols.iter().map(String::as_str).collect();
    h.activate(&refs);
    h.run_until(mon(10, 10, 0)).await;
    h.stop();
    assert_eq!(h.calls_in(mon(9, 30, 0), mon(9, 31, 0)).len(), 40, "first fetches");
    let r1 = h.calls_in(mon(9, 35, 30), mon(9, 45, 30));
    assert_eq!(r1.len(), 40);
    assert!(near(r1[1].at_us - r1[0].at_us, 1_500_000), "600 s x 10% / 40 symbols");
    assert!(
        h.calls_in(mon(9, 36, 30), mon(9, 45, 30)).is_empty(),
        "the 09:40:30 boundary is skipped"
    );
    assert_eq!(h.calls_in(mon(9, 45, 30), mon(9, 55, 30)).len(), 40);
    assert_eq!(h.calls_in(mon(9, 55, 30), mon(10, 5, 30)).len(), 40);
    assert_eq!(h.module.schedule(h.clock.now_us()).cycle_s, 600);
    assert_eq!(QuoteMetrics::get(&h.metrics.round_overrun), 0);
    // With overflow = "reject" the module reports its capacity instead.
    assert_eq!(h.module.capacity(), None);
    let mut rej = cfg;
    rej.schedule.overflow = Overflow::Reject;
    let m = CnaModule::new(CnaParts {
        instruments: CnaInstruments::none(&rej.market_params()),
        calendar: CnaCalendar::new(&rej.trading_weekdays),
        cfg: rej,
        source: h.source.clone(),
        clock: h.clock.clone(),
        metrics: h.metrics.clone(),
        jitter: Arc::new(|| 0),
        source_label: "scripted".into(),
        fallbacks: Vec::new(),
        revise: None,
        store: None,
    })
    .unwrap();
    assert_eq!(m.capacity(), Some(30));
}

/// Three consecutive anomalies open the breaker; nothing is sent during the pause, nor at its
/// end: the next slot's request probes the source. A failed probe doubles the pause, a successful
/// one closes the breaker. Prices are stale while it is open or waiting for its probe.
#[tokio::test(start_paused = true)]
async fn the_breaker_backs_off_and_recovers() {
    let h = harness(CnaConfig::default(), mon(10, 1, 0), "", synthetic);
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(10, 2, 0)).await;
    let fresh_before = h.module.snapshot("600519", h.clock.now_us()).unwrap().fresh_until_us;
    for _ in 0..3 {
        h.source.push(FetchOutcome::Anomaly {
            kind: AnomalyKind::Status(503),
            http_status: 503,
            detail: "busy".into(),
        });
    }
    h.run_until(mon(10, 8, 45)).await;
    let snap = h.module.snapshot("600519", h.clock.now_us()).unwrap();
    assert_eq!(snap.status, QuoteStatus::Stale);
    assert_eq!(snap.fresh_until_us, fresh_before, "not extended while the source fails");
    h.source.push(FetchOutcome::Anomaly {
        kind: AnomalyKind::Blocked(456),
        http_status: 456,
        detail: String::new(),
    });
    h.run_until(mon(10, 9, 30)).await;
    assert_eq!(
        h.module.snapshot("600519", h.clock.now_us()).unwrap().status,
        QuoteStatus::Stale,
        "the pause ended, the probe is still to come"
    );
    h.run_until(mon(10, 14, 0)).await;
    h.stop();
    let calls: Vec<(String, String)> = h
        .calls_in(mon(10, 5, 0), mon(10, 12, 30))
        .iter()
        .map(|c| (c.req.symbol.clone(), hms(c.at_us)))
        .collect();
    assert_eq!(
        calls,
        vec![
            ("000001".to_string(), "10:05:30".to_string()),
            ("300750".to_string(), "10:07:00".to_string()),
            ("600519".to_string(), "10:08:30".to_string()),
            ("000001".to_string(), "10:10:30".to_string()),
            ("300750".to_string(), "10:12:00".to_string())
        ],
        "the slots of the next round probe the source"
    );
    let breaker: Vec<(String, Notice)> = h
        .notices()
        .into_iter()
        .filter(|(_, n)| matches!(n, Notice::SourceDegraded { .. } | Notice::SourceRecovered { .. }))
        .map(|(t, n)| (hms(t), n))
        .collect();
    assert_eq!(breaker.len(), 3, "{breaker:?}");
    assert!(
        matches!(&breaker[0], (t, Notice::SourceDegraded { until_us, .. }) if t == "10:08:30" && *until_us == mon(10, 9, 0))
    );
    assert!(
        matches!(&breaker[1], (t, Notice::SourceDegraded { until_us, .. }) if t == "10:10:30" && *until_us == mon(10, 11, 30)),
        "{breaker:?}"
    );
    assert!(
        matches!(&breaker[2], (t, Notice::SourceRecovered { .. }) if t == "10:12:00"),
        "{breaker:?}"
    );
    assert_eq!(QuoteMetrics::get(&h.metrics.breaker_trips), 2);
    let snap = h.module.snapshot("600519", h.clock.now_us()).unwrap();
    assert_eq!(snap.status, QuoteStatus::Normal);
    assert_eq!(h.calls_in(mon(10, 12, 0), mon(10, 14, 0)).len(), 2, "the round goes on");
}

/// A holiday from the file: announced, no rounds, first fetches still made.
#[tokio::test(start_paused = true)]
async fn a_listed_holiday_has_no_rounds() {
    let closed: BTreeSet<NaiveDate> = [day(2026, 11, 2)].into();
    let h = harness(CnaConfig::default(), mon(8, 0, 0), "2026-11-02\n", move |r, now| {
        synthetic_except(r, now, &closed)
    });
    h.activate(&["600519"]);
    h.run_until(mon(16, 0, 0)).await;
    h.stop();
    assert_eq!(h.source.calls().len(), 1, "the first fetch only");
    let n: Vec<Notice> = h.notices().into_iter().map(|(_, n)| n).collect();
    assert_eq!(
        n[0],
        Notice::NonTradingDay {
            market: 2,
            trading_day: 20261102
        }
    );
    assert!(matches!(
        n[1],
        Notice::MarketState {
            state: MarketPhase::NonTrading,
            ..
        }
    ));
    assert_eq!(n.len(), 2);
    assert_eq!(h.module.schedule(h.clock.now_us()).state, MarketPhase::NonTrading);
}

/// A holiday missing from the file: after `holiday_probe_after` the answers show no bar of
/// today, so the day is judged closed; the stale answers do not trip the breaker.
#[tokio::test(start_paused = true)]
async fn an_unlisted_holiday_is_detected() {
    let closed: BTreeSet<NaiveDate> = [day(2026, 11, 2)].into();
    let h = harness(CnaConfig::default(), mon(9, 0, 0), "", move |r, now| {
        synthetic_except(r, now, &closed)
    });
    h.activate(&["000001", "300750", "600519"]);
    h.run_until(mon(16, 0, 0)).await;
    h.stop();
    assert_eq!(
        h.calls_in(mon(9, 35, 0), mon(9, 45, 0)).len(),
        6,
        "two rounds before the probe time"
    );
    assert!(h.calls_in(mon(9, 45, 0), mon(16, 0, 0)).is_empty());
    let n = h.notices();
    let detected = n
        .iter()
        .find(|(_, x)| matches!(x, Notice::NonTradingDay { .. }))
        .expect("detected");
    assert_eq!(hms(detected.0), "09:45:00");
    assert!(n.iter().any(|(_, x)| matches!(
        x,
        Notice::MarketState {
            state: MarketPhase::NonTrading,
            ..
        }
    )));
    assert!(!n.iter().any(|(_, x)| matches!(x, Notice::SourceDegraded { .. })));
    assert_eq!(h.module.schedule(h.clock.now_us()).state, MarketPhase::NonTrading);
}

/// The trading calendar changes during a trading day: today becomes a holiday (announced, the
/// rounds stop as for a detected holiday), then a trading day again (the remaining rounds run).
#[tokio::test(start_paused = true)]
async fn a_calendar_change_stops_and_resumes_the_day() {
    let h = harness(CnaConfig::default(), mon(9, 0, 0), "", synthetic);
    h.activate(&["600519"]);
    h.run_until(mon(10, 0, 0)).await;
    assert!(
        !h.calls_in(mon(9, 35, 0), mon(10, 0, 0)).is_empty(),
        "rounds before the change"
    );
    assert!(h.calendar.is_trading_day(day(2026, 11, 2)));
    let mut closed = HolidayCalendar::new();
    closed.add_holiday(Market::CnA, day(2026, 11, 2));
    h.calendar.replace(closed);
    assert_eq!(
        h.module.calendar_changed(),
        vec![MarketEvent::notice(Notice::NonTradingDay {
            market: 2,
            trading_day: 20261102
        })]
    );
    assert!(h.module.calendar_changed().is_empty(), "announced once");
    h.run_until(mon(10, 30, 0)).await;
    assert!(
        h.calls_in(mon(10, 0, 0), mon(10, 30, 0)).is_empty(),
        "no round of a holiday"
    );
    assert_eq!(h.module.schedule(h.clock.now_us()).state, MarketPhase::NonTrading);
    let states: Vec<(String, MarketPhase)> = h
        .notices()
        .into_iter()
        .filter_map(|(t, n)| match n {
            Notice::MarketState { state, .. } => Some((hms(t), state)),
            _ => None,
        })
        .collect();
    assert_eq!(states.last(), Some(&("10:00:00".to_string(), MarketPhase::NonTrading)));
    // Reopened: the remaining rounds of the day run.
    h.calendar.replace(HolidayCalendar::new());
    assert!(
        h.module.calendar_changed().is_empty(),
        "nothing to announce besides the market state"
    );
    h.run_until(mon(10, 40, 0)).await;
    h.stop();
    assert!(!h.calls_in(mon(10, 30, 0), mon(10, 40, 0)).is_empty(), "rounds again");
    assert_eq!(h.module.schedule(h.clock.now_us()).state, MarketPhase::Open);
    // A day not started yet takes the calendar when it starts.
    let mut tomorrow = HolidayCalendar::new();
    tomorrow.add_holiday(Market::CnA, day(2026, 11, 3));
    h.calendar.replace(tomorrow);
    assert!(h.module.calendar_changed().is_empty());
    assert!(!h.calendar.is_trading_day(day(2026, 11, 3)));
}

/// A symbol the source does not know: announced once, stays subscribed, asked for again every
/// 12th round.
#[tokio::test(start_paused = true)]
async fn unknown_symbols_are_asked_for_less_often() {
    let h = harness(CnaConfig::default(), mon(9, 30, 0), "", |_, _| FetchOutcome::Unknown {
        http_status: 200,
    });
    h.activate(&["600519"]);
    h.run_until(mon(11, 40, 0)).await;
    h.stop();
    let times: Vec<String> = h.source.calls().iter().map(|c| hms(c.at_us)).collect();
    assert_eq!(times, ["09:30:00", "10:30:30", "11:30:30"]);
    let unknown = h
        .notices()
        .into_iter()
        .filter(|(_, n)| matches!(n, Notice::SymbolUnknown { .. }))
        .count();
    assert_eq!(unknown, 1);
    assert!(h.module.is_unknown("600519"));
    assert_eq!(
        QuoteMetrics::get(&h.metrics.breaker_trips),
        0,
        "an unknown symbol is a proper answer"
    );
}

/// Started after the close but before the sweep deadline: the close sweep runs once the
/// subscribers had `settle_s` to come back, then the day is announced closed.
#[tokio::test(start_paused = true)]
async fn a_late_start_still_sweeps_the_close() {
    let h = harness(CnaConfig::default(), mon(15, 5, 0), "", synthetic);
    h.activate(&["600519"]);
    h.run_until(mon(15, 30, 0)).await;
    h.stop();
    let times: Vec<String> = h.source.calls().iter().map(|c| hms(c.at_us)).collect();
    assert_eq!(times, ["15:05:00", "15:05:30"], "the first fetch, then the sweep");
    let closed = h
        .notices()
        .into_iter()
        .find(|(_, n)| matches!(n, Notice::SessionClosed { .. }))
        .expect("closed");
    assert_eq!(hms(closed.0), "15:05:30");
    assert_eq!(h.module.schedule(h.clock.now_us()).session_closed_day, Some(20261102));
}
