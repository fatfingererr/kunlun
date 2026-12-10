//! The daily instrument master: the job on a clock the test sets (the pre-open version at
//! 08:00 with computed limits, the confirmation at 09:20 with the source's values, retries with
//! their waits, the fallback, giving up at the deadline, days that do not trade, a start after
//! the open, the retention over several days, the industries read after the close), the HTTP sources against a loopback stub serving
//! hand-built answers (pages per board, a blocked primary handing over to Sina, the ex-dividend
//! list), and the service with `source = "file"` (the catch-up at startup, the push to a
//! subscriber that declared `instruments`, `/admin/instruments*`, the gauges).
//!
//! The recorded answers in `tests/fixtures/instruments/` are the sources' lists of a trading day
//! before the open: each row's last price is the previous day's close, so the computed limits of
//! the next day are the ones the exchanges published that day.

mod common;

#[cfg(feature = "cn-vendor-sources")]
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::NaiveTime;
use common::*;
use kunlun_common::instrument::{Board, DayStatus, Flags, InstrumentPhase, InstrumentRow, LimitSource};
use kunlun_common::quote::client::SubscriptionEvent;
use kunlun_common::quote::sub::{MarketEvent, FEATURE_INSTRUMENTS};
use kunlun_quote::config::{ExdivSourceKind, IndustrySourceKind, InstrumentSourceKind, InstrumentsConfig, QuoteConfig};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::calendar::CnaCalendar;
use kunlun_quote::markets::cna::instruments::file::{FileClist, FileExdiv, FileIndustries, INDUSTRIES_FILE};
use kunlun_quote::markets::cna::instruments::job::{FetchRefused, InstrumentJob, JobParts};
use kunlun_quote::markets::cna::instruments::source::{ExdivSource, IndustrySource, PageOutcome, PageSource, Paging};
#[cfg(feature = "cn-vendor-sources")]
use kunlun_quote::markets::cna::instruments::{build_sources, sina};
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::AnomalyKind;
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::{Store, StoreRuntime};
#[cfg(feature = "cn-vendor-sources")]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

const CNA: u8 = 2;
const DAY: u32 = 20261112;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("instruments")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

/// A copy of the recorded answers the test may change.
fn files() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for e in std::fs::read_dir(fixtures()).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), dir.path().join(e.file_name())).unwrap();
    }
    dir
}

/// A clock the test sets.
#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn new(us: i64) -> Self {
        Self(Arc::new(AtomicI64::new(us)))
    }

    fn set(&self, us: i64) {
        self.0.store(us, Ordering::SeqCst);
    }

    fn clock(&self) -> Clock {
        let c = self.0.clone();
        Clock::from_fn(move || c.load(Ordering::SeqCst))
    }
}

fn cfg() -> InstrumentsConfig {
    InstrumentsConfig {
        enabled: true,
        source: InstrumentSourceKind::File,
        fallback: InstrumentSourceKind::None,
        exdiv: ExdivSourceKind::File,
        min_interval_ms: 1,
        jitter_pct: 0,
        min_rows: 10,
        ..InstrumentsConfig::default()
    }
}

struct Harness {
    job: Arc<InstrumentJob>,
    store: Store,
    rt: Option<StoreRuntime>,
    events: mpsc::Receiver<MarketEvent>,
    clock: ManualClock,
    _db: tempfile::TempDir,
}

impl Harness {
    async fn close(mut self) {
        if let Some(rt) = self.rt.take() {
            rt.close(&self.store, WAIT).await;
        }
    }

    async fn head(&self, day: u32) -> kunlun_quote::store::instruments::DayRow {
        self.store.instrument_day(CNA, day).await.unwrap().unwrap()
    }

    async fn rows(&self, day: u32) -> Vec<InstrumentRow> {
        self.store
            .instrument_rows(day, None, "", 10_000)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.row)
            .collect()
    }

    fn event(&mut self) -> Option<MarketEvent> {
        self.events.try_recv().ok()
    }
}

fn files_exdiv(dir: &Path) -> Option<Arc<dyn ExdivSource>> {
    Some(Arc::new(FileExdiv::new(dir.to_path_buf())))
}

async fn harness(
    cfg: InstrumentsConfig,
    primary: Arc<dyn PageSource>,
    fallback: Option<Arc<dyn PageSource>>,
    exdiv: Option<Arc<dyn ExdivSource>>,
    at: i64,
) -> Harness {
    harness_with(cfg, primary, fallback, exdiv, None, at).await
}

async fn harness_with(
    cfg: InstrumentsConfig,
    primary: Arc<dyn PageSource>,
    fallback: Option<Arc<dyn PageSource>>,
    exdiv: Option<Arc<dyn ExdivSource>>,
    industries: Option<Arc<dyn IndustrySource>>,
    at: i64,
) -> Harness {
    let db = tempfile::tempdir().unwrap();
    let mut qc = QuoteConfig::default();
    qc.database.sqlite_path = db.path().join("quote.sqlite3");
    let (store, rt) = Store::open(&qc.database, Arc::new(QuoteMetrics::default()), None)
        .await
        .unwrap();
    let clock = ManualClock::new(at);
    let (tx, rx) = mpsc::channel(16);
    let job = InstrumentJob::new(JobParts {
        cfg,
        tz: tz(),
        opening: NaiveTime::from_hms_opt(9, 15, 0).unwrap(),
        calendar: CnaCalendar::new(&[1, 2, 3, 4, 5]),
        store: store.clone(),
        clock: clock.clock(),
        metrics: Arc::new(QuoteMetrics::default()),
        events: Some(tx),
        primary,
        fallback,
        exdiv,
        industries,
        jitter: Arc::new(|| 0.0),
    });
    Harness {
        job,
        store,
        rt: Some(rt),
        events: rx,
        clock,
        _db: db,
    }
}

fn row<'a>(rows: &'a [InstrumentRow], symbol: &str) -> &'a InstrumentRow {
    rows.iter()
        .find(|r| r.symbol == symbol)
        .unwrap_or_else(|| panic!("{symbol} missing"))
}

fn limits(r: &InstrumentRow) -> (Option<i64>, Option<i64>, Option<i64>) {
    (r.prev_close_m, r.limit_up_m, r.limit_down_m)
}

/// The day of a pre-open version, its confirmation, and the days after it.
#[tokio::test]
async fn a_trading_day_from_the_preopen_version_to_the_confirmation() {
    let dir = files();
    let mut h = harness(
        cfg(),
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        sh(2026, 11, 12, 7, 0, 0),
    )
    .await;
    // Before fetch_at: the day's header, then a wait until 08:00.
    assert_eq!(h.job.poll().await, sh(2026, 11, 12, 8, 0, 0));
    assert_eq!(h.head(DAY).await.status, DayStatus::Pending);
    // 08:00: the pre-open version, limits computed from the previous day's close.
    h.clock.set(sh(2026, 11, 12, 8, 0, 0));
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!(
        (
            head.status,
            head.rev,
            head.phase,
            head.row_count,
            head.limit_computed,
            head.attempts
        ),
        (DayStatus::Ready, 1, Some(InstrumentPhase::Preopen), 16, 16, 1)
    );
    assert_eq!(head.board_counts.get("sse_main"), Some(&4));
    assert_eq!(head.board_counts.get("bse"), None, "BSE is not collected by default");
    let rows = h.rows(DAY).await;
    let expect = [
        ("600000", (Some(1017), Some(1119), Some(915))),
        ("600519", (Some(169_050), Some(185_955), Some(152_145))),
        ("601091", (Some(1902), Some(2092), Some(1712))),
        ("603998", (Some(978), Some(1076), Some(880))),
        ("688777", (Some(7254), Some(8705), Some(5803))),
        ("688801", (Some(49_400), Some(59_280), Some(39_520))),
        ("688827", (Some(10_810), None, None)),
        ("688981", (Some(10_931), Some(13_117), Some(8745))),
        ("000001", (Some(1171), Some(1288), Some(1054))),
        ("000002", (Some(320), Some(352), Some(288))),
        ("000010", (Some(112), Some(123), Some(101))),
        ("000488", (Some(187), Some(206), Some(168))),
        ("001381", (Some(4142), Some(4556), Some(3728))),
        ("300750", (Some(24_666), Some(29_599), Some(19_733))),
        ("301608", (Some(6512), Some(7814), Some(5210))),
        ("301660", (Some(2871), Some(3445), Some(2297))),
    ];
    for (symbol, want) in expect {
        assert_eq!(limits(row(&rows, symbol)), want, "{symbol}");
    }
    assert!(
        !rows
            .iter()
            .any(|r| ["601989", "000003", "000004"].contains(&r.symbol.as_str())),
        "delisted shares are dropped"
    );
    assert_eq!(row(&rows, "688777").flags, Flags::EX_DIVIDEND);
    assert_eq!(row(&rows, "688827").flags, Flags::NEW_LISTING | Flags::NO_LIMIT);
    assert_eq!(row(&rows, "000010").flags, Flags::RISK_WARNING | Flags::DELISTING_RISK);
    assert_eq!(row(&rows, "301660").flags, Flags::UNPROFITABLE);
    assert_eq!(row(&rows, "000002").name, "万  科Ａ");
    assert_eq!((row(&rows, "688981").min_qty, row(&rows, "688981").qty_step), (200, 1));
    assert!(rows.iter().all(|r| r.limit_source == LimitSource::Computed.as_u8()));
    let Some(MarketEvent::Instruments { head: pushed }) = h.event() else {
        panic!("no event for the publication")
    };
    assert_eq!(
        (
            pushed.trading_day,
            pushed.rev,
            pushed.phase,
            pushed.rows,
            pushed.limit_computed
        ),
        (DAY, 1, InstrumentPhase::Preopen, 16, 16)
    );
    // Then the confirmation at 09:20.
    assert_eq!(h.job.poll().await, sh(2026, 11, 12, 9, 20, 0));
    // The source's list of the new day: no last price, its base prices and limits; the ex-date
    // prefix on the name; a share listed today; one share left out.
    let confirmed = fixture("clist_sse_main.json")
        .replace(r#""f2":10.17"#, r#""f2":"-""#)
        .replace(r#""f18":10.2,"#, r#""f18":10.17,"#)
        .replace(r#""f350":11.22,"f351":9.18"#, r#""f350":11.19,"f351":9.15"#)
        .replace(r#""f14":"方盛制药""#, r#""f14":"XD方盛制""#)
        .replace(r#""total":5,"#, r#""total":6,"#)
        .replace(
            r#"{"f1":2,"f2":"-","f12":"601989""#,
            r#"{"f1":2,"f2":"-","f12":"603999","f13":1,"f14":"N新股","f18":10.0,"f26":20261112,"f38":100000000.0,"f39":25000000.0,"f100":"软件","f292":3,"f350":"-","f351":"-"},{"f1":2,"f2":"-","f12":"601989""#
        );
    std::fs::write(dir.path().join("clist_sse_main.json"), confirmed).unwrap();
    let chinext = fixture("clist_chinext.json").replace(r#",
{"f1":2,"f2":28.71,"f12":"301660","f13":0,"f14":"粤芯半导-U","f18":27.5,"f26":20261013,"f38":1500000000.0,"f39":110000000.0,"f100":"半导体","f292":3,"f350":33.0,"f351":22.0}"#, "");
    std::fs::write(dir.path().join("clist_chinext.json"), chinext).unwrap();
    h.clock.set(sh(2026, 11, 12, 9, 20, 0));
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!(
        (head.rev, head.phase, head.row_count, head.attempts),
        (2, Some(InstrumentPhase::Confirmed), 16, 2)
    );
    // 600000 is the same, 603998 has another name and the source's limits, 603999 is new,
    // 301660 is gone, and every other row now carries the source's (previous day's) limits.
    assert!(head.mismatch_count >= 3, "{}", head.mismatch_count);
    let rows = h.rows(DAY).await;
    assert_eq!(limits(row(&rows, "600000")), (Some(1017), Some(1119), Some(915)));
    assert!(rows.iter().all(|r| r.limit_source == LimitSource::Source.as_u8()));
    let new = row(&rows, "603999");
    assert_eq!(
        (new.limit_up_m, new.flags),
        (None, Flags::NEW_LISTING | Flags::NO_LIMIT)
    );
    assert_eq!(row(&rows, "603998").flags, Flags::EX_DIVIDEND);
    assert!(!rows.iter().any(|r| r.symbol == "301660"));
    let Some(MarketEvent::Instruments { head: pushed }) = h.event() else {
        panic!("no event for the confirmation")
    };
    assert_eq!(
        (pushed.rev, pushed.phase, pushed.mismatch),
        (2, InstrumentPhase::Confirmed, head.mismatch_count)
    );
    // Nothing more that day.
    let midnight = sh(2026, 11, 13, 0, 0, 0);
    assert_eq!(h.job.poll().await, midnight);
    let st = h.job.day_state().unwrap();
    assert_eq!(
        (st.ready, st.confirm_done),
        (Some((2, InstrumentPhase::Confirmed)), true)
    );
    h.close().await;
}

/// Days after days: the weekend writes `non_trading` headers, and the newest three ready days
/// stay.
#[tokio::test]
async fn the_newest_three_ready_days_stay() {
    let dir = files();
    let quick = InstrumentsConfig {
        confirm_at: None,
        ..cfg()
    };
    let mut h = harness(
        quick,
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        sh(2026, 11, 12, 8, 0, 0),
    )
    .await;
    for (d, at) in [(12, 8), (13, 8), (14, 8), (15, 8), (16, 8), (17, 8)] {
        h.clock.set(sh(2026, 11, d, at, 0, 0));
        h.job.poll().await;
        h.job.poll().await;
    }
    let days: Vec<(u32, DayStatus)> = h
        .store
        .instrument_days(CNA, 10)
        .await
        .unwrap()
        .iter()
        .map(|d| (d.trading_day, d.status))
        .collect();
    assert_eq!(
        days,
        [
            (20261117, DayStatus::Ready),
            (20261116, DayStatus::Ready),
            (20261115, DayStatus::NonTrading),
            (20261114, DayStatus::NonTrading),
            (20261113, DayStatus::Ready)
        ],
        "everything before the third newest ready day is gone"
    );
    assert!(h.rows(20261112).await.is_empty());
    assert_eq!(h.rows(20261113).await.len(), 16);
    let mut n = 0;
    while let Some(MarketEvent::Instruments { .. }) = h.event() {
        n += 1;
    }
    assert_eq!(n, 4, "one push per trading day");
    // A Saturday waits for Sunday, a weekday's master by hand needs no force.
    h.clock.set(sh(2026, 11, 21, 10, 0, 0));
    assert_eq!(h.job.poll().await, sh(2026, 11, 22, 0, 0, 0));
    assert_eq!(h.head(20261121).await.status, DayStatus::NonTrading);
    assert_eq!(
        h.job.fetch_now(false, false).await,
        Err(FetchRefused::NotTradingDay(20261121))
    );
    let p = h.job.fetch_now(false, true).await.unwrap();
    assert_eq!((p.trading_day, p.rev, p.phase), (20261121, 1, InstrumentPhase::Manual));
    assert_eq!(h.head(20261121).await.status, DayStatus::Ready);
    h.close().await;
}

/// Pages answered by a test: one outcome after the other, the last one repeating.
struct Scripted {
    name: &'static str,
    paging: Paging,
    answers: Mutex<Vec<PageOutcome>>,
    asked: AtomicU64,
}

impl Scripted {
    fn new(name: &'static str, paging: Paging, answers: Vec<PageOutcome>) -> Arc<Self> {
        Arc::new(Self {
            name,
            paging,
            answers: Mutex::new(answers),
            asked: AtomicU64::new(0),
        })
    }
}

#[async_trait]
impl PageSource for Scripted {
    fn name(&self) -> &'static str {
        self.name
    }

    fn paging(&self) -> Paging {
        self.paging
    }

    async fn page(&self, _board: Option<Board>, _page: u32) -> PageOutcome {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let mut a = self.answers.lock().unwrap();
        if a.len() > 1 {
            a.remove(0)
        } else {
            a[0].clone()
        }
    }
}

fn bad_gateway() -> PageOutcome {
    PageOutcome::Anomaly {
        kind: AnomalyKind::Status(502),
        http_status: 502,
        detail: "<html>502 Bad Gateway</html>".into(),
    }
}

/// Failed attempts wait 1, 2, 4 … minutes; the deadline gives up the day.
#[tokio::test]
async fn failures_wait_fall_back_and_give_up() {
    let failing = Scripted::new("eastmoney", Paging::PerBoard, vec![bad_gateway()]);
    let mut h = harness(cfg(), failing.clone(), None, None, sh(2026, 11, 12, 8, 0, 0)).await;
    h.job.poll().await;
    assert_eq!(
        failing.asked.load(Ordering::SeqCst),
        3,
        "three failed pages open the breaker"
    );
    let head = h.head(DAY).await;
    assert_eq!((head.status, head.attempts), (DayStatus::Pending, 1));
    assert!(
        head.last_error.as_deref().is_some_and(|e| e.contains("502")),
        "{:?}",
        head.last_error
    );
    assert_eq!(
        h.job.poll().await,
        sh(2026, 11, 12, 8, 1, 0),
        "the first retry after one minute"
    );
    h.clock.set(sh(2026, 11, 12, 8, 1, 0));
    h.job.poll().await;
    assert_eq!(
        failing.asked.load(Ordering::SeqCst),
        4,
        "the open breaker lets one probe through"
    );
    assert_eq!(h.job.poll().await, sh(2026, 11, 12, 8, 3, 0), "then two minutes");
    // The deadline gives up the day; nothing more until the next day.
    h.clock.set(sh(2026, 11, 12, 15, 0, 0));
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!(head.status, DayStatus::Failed);
    assert!(
        head.last_error
            .as_deref()
            .is_some_and(|e| e.starts_with("fetch gave up at 15:00")),
        "{:?}",
        head.last_error
    );
    assert_eq!(h.job.poll().await, sh(2026, 11, 13, 0, 0, 0));
    assert!(h.event().is_none());
    // By hand it can still be fetched; a failed fetch says why.
    assert!(
        matches!(h.job.fetch_now(false, false).await, Err(FetchRefused::Failed(e)) if e.contains("paused") || e.contains("502"))
    );
    h.close().await;
}

/// The industries are read once after the close, put into the day's version as its next revision and
/// carried into every later version, also one whose list names none.
#[tokio::test]
async fn the_industries_are_put_into_the_version_and_stay() {
    let dir = files();
    let mut h = harness_with(
        cfg(),
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        Some(Arc::new(FileIndustries::new(dir.path().to_path_buf()))),
        sh(2026, 11, 12, 9, 25, 0),
    )
    .await;
    h.job.poll().await;
    assert!(h.event().is_some());
    let before = h.rows(DAY).await;
    assert_eq!(
        row(&before, "000001").industry.as_deref(),
        Some("银行Ⅱ"),
        "the list's own"
    );
    assert_eq!(h.head(DAY).await.rev, 1);
    // Nothing is due before the hour, the deadline included.
    assert_eq!(h.job.poll().await, sh(2026, 11, 12, 16, 30, 0));
    h.clock.set(sh(2026, 11, 12, 15, 0, 0));
    assert_eq!(h.job.poll().await, sh(2026, 11, 12, 16, 30, 0));
    h.clock.set(sh(2026, 11, 12, 16, 30, 0));
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!((head.rev, head.row_count), (2, 16));
    assert!(
        matches!(h.event(), Some(MarketEvent::Instruments { head }) if head.rev == 2),
        "the readers hear of it"
    );
    let after = h.rows(DAY).await;
    assert_eq!(row(&after, "000001").industry.as_deref(), Some("银行·股份制银行"));
    assert_eq!(row(&after, "688981").industry.as_deref(), Some("电子·半导体"));
    for (b, a) in before.iter().zip(&after) {
        let mut b = b.clone();
        b.industry = a.industry.clone();
        assert_eq!(&b, a, "only the industry changes");
    }
    assert_eq!(h.job.poll().await, sh(2026, 11, 13, 0, 0, 0), "once");
    // By hand nothing has changed, so nothing is published.
    let again = h.job.read_industries().await.unwrap();
    assert_eq!((again.rev, again.changed, again.trading_day), (None, 0, Some(DAY)));
    assert!(h.event().is_none());
    // The next day starts with them, and they are not due again for a week.
    h.clock.set(sh(2026, 11, 13, 8, 0, 0));
    h.job.poll().await;
    let next = h.rows(20261113).await;
    assert_eq!(row(&next, "000001").industry.as_deref(), Some("银行·股份制银行"));
    assert_eq!(h.head(20261113).await.rev, 1);
    h.clock.set(sh(2026, 11, 13, 16, 30, 0));
    h.job.poll().await;
    assert_eq!(h.job.poll().await, sh(2026, 11, 14, 0, 0, 0));
    assert_eq!(h.head(20261113).await.rev, 1);
    h.close().await;
}

/// A reading that fails or covers too little changes nothing, and is tried again the next trading
/// day.
#[tokio::test]
async fn a_reading_without_the_industries_changes_nothing() {
    let dir = files();
    std::fs::remove_file(dir.path().join(INDUSTRIES_FILE)).unwrap();
    let mut h = harness_with(
        cfg(),
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        Some(Arc::new(FileIndustries::new(dir.path().to_path_buf()))),
        sh(2026, 11, 12, 9, 25, 0),
    )
    .await;
    h.job.poll().await;
    assert!(h.event().is_some());
    let rev = h.head(DAY).await.rev;
    h.clock.set(sh(2026, 11, 12, 16, 30, 0));
    h.job.poll().await;
    assert_eq!(h.job.poll().await, sh(2026, 11, 13, 0, 0, 0), "not again on this day");
    let e = h.job.read_industries().await.unwrap_err();
    assert!(e.contains(INDUSTRIES_FILE), "{e}");
    std::fs::write(
        dir.path().join(INDUSTRIES_FILE),
        r#"{"industries":{"银行·股份制银行":["000001","600000"]}}"#,
    )
    .unwrap();
    let e = h.job.read_industries().await.unwrap_err();
    assert!(e.contains("2 codes cover 2 of 16 rows"), "{e}");
    assert_eq!(h.head(DAY).await.rev, rev);
    assert!(h.event().is_none());
    h.close().await;
}

/// With Sina as the fallback the day is published from it, limits computed (the node list in its
/// recorded format, cargo feature cn-vendor-sources).
#[cfg(feature = "cn-vendor-sources")]
#[tokio::test]
async fn a_blocked_primary_hands_the_day_to_the_fallback() {
    let sina_rows = sina::parse_page(&fixture("sina_hs_a.json")).unwrap();
    let fallback = Scripted::new(
        "sina",
        Paging::Whole,
        vec![PageOutcome::Rows {
            rows: sina_rows,
            total: None,
            http_status: 200,
            elapsed_ms: 1,
        }],
    );
    let failing = Scripted::new(
        "eastmoney",
        Paging::PerBoard,
        vec![PageOutcome::Anomaly {
            kind: AnomalyKind::Blocked(456),
            http_status: 456,
            detail: String::new(),
        }],
    );
    let dir = files();
    let mut h = harness(
        cfg(),
        failing.clone(),
        Some(fallback.clone()),
        files_exdiv(dir.path()),
        sh(2026, 11, 12, 8, 0, 0),
    )
    .await;
    h.job.poll().await;
    assert_eq!(
        failing.asked.load(Ordering::SeqCst),
        1,
        "a blocking status opens the breaker at once"
    );
    let head = h.head(DAY).await;
    assert_eq!(
        (head.status, head.source.as_deref(), head.row_count, head.limit_computed),
        (DayStatus::Ready, Some("sina"), 16, 16),
        "BSE codes of the node list are dropped"
    );
    let rows = h.rows(DAY).await;
    assert_eq!(
        limits(row(&rows, "688777")),
        (Some(7254), Some(8705), Some(5803)),
        "the ex-dividend list applies to the fallback too"
    );
    assert_eq!(limits(row(&rows, "001381")), (Some(4142), Some(4556), Some(3728)));
    assert_eq!(
        row(&rows, "688827").limit_up_m,
        None,
        "C stands for a new listing without a listing date"
    );
    assert!(rows.iter().all(|r| r.list_date.is_none() && r.industry.is_none()));
    let last = h.job.last_attempt().unwrap();
    assert!(last
        .published
        .as_ref()
        .is_some_and(|p| p.fallback && p.source == "sina"));
    assert!(matches!(h.event(), Some(MarketEvent::Instruments { .. })));
    // The confirmation never uses the fallback: it fails while the primary does.
    h.clock.set(sh(2026, 11, 12, 9, 20, 0));
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!((head.rev, head.phase), (1, Some(InstrumentPhase::Preopen)));
    assert_eq!(fallback.asked.load(Ordering::SeqCst), 1);
    h.close().await;
}

/// A start after the opening auction takes the source's values at once; a check that fails
/// publishes nothing.
#[tokio::test]
async fn a_late_start_and_a_failed_check() {
    let dir = files();
    let mut h = harness(
        cfg(),
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        sh(2026, 11, 12, 10, 30, 0),
    )
    .await;
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!(
        (head.rev, head.phase, head.limit_computed),
        (1, Some(InstrumentPhase::Confirmed), 0)
    );
    let rows = h.rows(DAY).await;
    assert_eq!(
        limits(row(&rows, "000001")),
        (Some(1160), Some(1276), Some(1044)),
        "the list's own base and limits"
    );
    assert_eq!(h.job.poll().await, sh(2026, 11, 13, 0, 0, 0), "already confirmed");
    assert!(matches!(h.event(), Some(MarketEvent::Instruments { .. })));
    h.close().await;

    // Too few rows: the attempt fails and nothing is published.
    let strict = InstrumentsConfig {
        min_rows: 4000,
        ..cfg()
    };
    let mut h = harness(
        strict,
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        sh(2026, 11, 12, 8, 0, 0),
    )
    .await;
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!((head.status, head.rev), (DayStatus::Pending, 0));
    assert!(
        head.last_error.as_deref().is_some_and(|e| e.contains("at least 4000")),
        "{:?}",
        head.last_error
    );
    assert!(h.event().is_none());
    // The Beijing Stock Exchange when configured: its codes, a share not listed yet.
    let with_bse = InstrumentsConfig {
        boards: vec![Board::SseMain, Board::Star, Board::SzseMain, Board::Chinext, Board::Bse],
        ..cfg()
    };
    let mut h2 = harness(
        with_bse,
        Arc::new(FileClist::new(dir.path().to_path_buf())),
        None,
        files_exdiv(dir.path()),
        sh(2026, 11, 12, 8, 0, 0),
    )
    .await;
    h2.job.poll().await;
    let rows = h2.rows(DAY).await;
    assert_eq!(rows.len(), 19);
    assert_eq!(limits(row(&rows, "920002")), (Some(5058), Some(6575), Some(3541)));
    let pending = row(&rows, "920309");
    assert_eq!(
        (pending.status, pending.limit_up_m, pending.exchange, pending.board),
        (3, None, 3, 5)
    );
    assert!(h2.event().is_some());
    h2.close().await;
    h.close().await;
}

/// A stub of the three endpoints: Eastmoney's list (per `fs`, paged), the ex-dividend list and
/// Sina's node list; `block` makes the list answer 456.
#[cfg(feature = "cn-vendor-sources")]
async fn stub(block: Arc<std::sync::atomic::AtomicBool>) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let log = log.clone();
            let block = block.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut got = 0;
                while !buf[..got].windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf[got..]).await {
                        Ok(0) | Err(_) => {
                            return;
                        }
                        Ok(k) => got += k,
                    }
                }
                let head = String::from_utf8_lossy(&buf[..got]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or_default().to_string();
                log.lock().unwrap().push(path.clone());
                let (status, body) = answer(&path, block.load(Ordering::SeqCst));
                let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, seen)
}

#[cfg(feature = "cn-vendor-sources")]
fn query<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    path.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
}

/// 150 synthetic SSE main-board shares on two pages, the other boards from the recorded files.
#[cfg(feature = "cn-vendor-sources")]
fn answer(path: &str, block: bool) -> (u16, String) {
    if path.starts_with("/api/qt/clist/get") {
        if block {
            return (456, String::new());
        }
        let page: usize = query(path, "pn").and_then(|p| p.parse().ok()).unwrap_or(1);
        return match query(path, "fs").unwrap_or_default() {
            "m:1+t:2" => {
                let rows: Vec<String> = (0..150)
                    .skip((page - 1) * 100)
                    .take(100)
                    .map(|i| format!(r#"{{"f1":2,"f2":10.0,"f12":"{}","f13":1,"f14":"股票{i}","f18":9.9,"f26":20100101,"f38":1000000.0,"f39":1000000.0,"f100":"银行Ⅱ","f292":3,"f350":10.89,"f351":8.91}}"#, 600_000 + i))
                    .collect();
                (
                    200,
                    format!(r#"{{"rc":0,"data":{{"total":150,"diff":[{}]}}}}"#, rows.join(",")),
                )
            }
            "m:1+t:23" => (200, fixture("clist_star.json")),
            "m:0+t:6" => (200, fixture("clist_szse_main.json")),
            "m:0+t:80" => (200, fixture("clist_chinext.json")),
            _ => (200, r#"{"rc":0,"data":null}"#.to_string()),
        };
    }
    if path.starts_with("/api/data/v1/get") {
        return if path.contains("EX_DIVIDEND_DATE%3D%272026-11-12%27") {
            (200, fixture("exdiv_20261112.json"))
        } else {
            (200, r#"{"result":null,"success":false,"code":9201}"#.to_string())
        };
    }
    if path.starts_with("/node") {
        return match (query(path, "node"), query(path, "page")) {
            (Some("hs_a"), Some("1")) => (200, fixture("sina_hs_a.json")),
            (Some("sw2_480300"), Some("1")) => (200, fixture("sina_hs_a.json")),
            (Some("sw2_270100"), Some("1")) => (
                200,
                r#"[{"symbol":"sh688981","code":"688981","name":"中芯国际"}]"#.to_string(),
            ),
            _ => (200, "null".to_string()),
        };
    }
    if path.starts_with("/tree") {
        return (
            200,
            r#"["行情中心",[["A股",[["申万一级",[["银行","","sw1_480000"],["电子","","sw1_270000"]],""],
                ["申万二级",[["股份制银行Ⅱ","","sw2_480300"],["半导体","","sw2_270100"]],""]]]]]"#
                .to_string(),
        );
    }
    (404, String::new())
}

#[cfg(feature = "cn-vendor-sources")]
fn stub_config(dir: &Path, addr: SocketAddr) -> QuoteConfig {
    let mut c = config(dir);
    c.markets.cna.instruments = InstrumentsConfig {
        source: InstrumentSourceKind::Eastmoney,
        fallback: InstrumentSourceKind::Sina,
        exdiv: ExdivSourceKind::Eastmoney,
        industries: IndustrySourceKind::Sina,
        request_timeout_ms: 2_000,
        ..cfg()
    };
    let inst = &mut c.markets.cna.instruments;
    inst.eastmoney.clist_url = format!("http://{addr}/api/qt/clist/get");
    inst.eastmoney.exdiv_url = format!("http://{addr}/api/data/v1/get");
    inst.sina.node_url = format!("http://{addr}/node");
    inst.sina.tree_url = format!("http://{addr}/tree");
    c
}

/// The HTTP sources against the stub: four boards over five pages and the ex-dividend list; with
/// the list blocked, Sina's node list (cargo feature cn-vendor-sources).
#[cfg(feature = "cn-vendor-sources")]
#[tokio::test]
async fn the_http_sources_against_a_local_stub() {
    let block = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (addr, seen) = stub(block.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let qc = stub_config(dir.path(), addr);
    let src = build_sources(&qc).unwrap();
    assert_eq!(
        (
            src.primary.name(),
            src.fallback.as_ref().map(|f| f.name()),
            src.exdiv.as_ref().map(|e| e.name())
        ),
        ("eastmoney", Some("sina"), Some("eastmoney"))
    );
    let h = harness_with(
        qc.markets.cna.instruments.clone(),
        src.primary,
        src.fallback,
        src.exdiv,
        src.industries,
        sh(2026, 11, 12, 8, 0, 0),
    )
    .await;
    h.job.poll().await;
    let head = h.head(DAY).await;
    assert_eq!(
        (head.status, head.source.as_deref(), head.row_count),
        (DayStatus::Ready, Some("eastmoney"), 162),
        "150 + 4 + 5 + 3"
    );
    let paths = seen.lock().unwrap().clone();
    let pages: Vec<String> = paths
        .iter()
        .filter(|p| p.starts_with("/api/qt/clist"))
        .map(|p| format!("{}:{}", query(p, "fs").unwrap_or("-"), query(p, "pn").unwrap_or("-")))
        .collect();
    assert_eq!(
        pages,
        ["m:1+t:2:1", "m:1+t:2:2", "m:1+t:23:1", "m:0+t:6:1", "m:0+t:80:1"]
    );
    assert!(
        paths
            .iter()
            .all(|p| !p.starts_with("/api/qt/clist") || p.contains("pz=100&po=0&np=1&fltt=2&invt=2&fid=f12")),
        "{paths:?}"
    );
    assert_eq!(paths.iter().filter(|p| p.starts_with("/api/data/v1/get")).count(), 1);
    let rows = h.rows(DAY).await;
    assert_eq!(limits(row(&rows, "600149")), (Some(1000), Some(1100), Some(900)));
    assert_eq!(limits(row(&rows, "688777")), (Some(7254), Some(8705), Some(5803)));
    assert_eq!(row(&rows, "688777").flags, Flags::EX_DIVIDEND);
    // Blocked: the whole attempt goes to Sina.
    block.store(true, Ordering::SeqCst);
    let p = h.job.fetch_now(false, false).await.unwrap();
    assert_eq!(
        (p.source.as_str(), p.fallback, p.rev, p.rows, p.phase),
        ("sina", true, 2, 16, InstrumentPhase::Manual)
    );
    assert!(p.mismatch > 140, "the synthetic shares are gone: {}", p.mismatch);
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.starts_with("/node?page=1&num=100&sort=symbol&asc=1&node=hs_a")));
    let rows = h.rows(DAY).await;
    assert_eq!(limits(row(&rows, "000001")), (Some(1171), Some(1288), Some(1054)));
    // The industries: the tree, then every second-level node until a short page.
    seen.lock().unwrap().clear();
    let r = h.job.read_industries().await.unwrap();
    assert_eq!((r.source.as_str(), r.rev, r.trading_day), ("sina", Some(3), Some(DAY)));
    let asked: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|p| {
            format!(
                "{}:{}",
                p.split('?').next().unwrap_or_default(),
                query(p, "node").unwrap_or("-")
            )
        })
        .collect();
    assert_eq!(asked, ["/tree:-", "/node:sw2_480300", "/node:sw2_270100"]);
    let rows = h.rows(DAY).await;
    assert_eq!(row(&rows, "000001").industry.as_deref(), Some("银行·股份制银行"));
    assert_eq!(row(&rows, "688981").industry.as_deref(), Some("电子·半导体"));
    h.close().await;
}

/// The service with recorded files: the catch-up at startup, a fetch by hand pushed to a
/// subscriber of `instruments`, the administration views and the gauges.
#[tokio::test]
async fn the_service_publishes_and_tells_its_subscribers() {
    let dir = tempfile::tempdir().unwrap();
    let mut qc = config(dir.path());
    qc.markets.cna.instruments = InstrumentsConfig {
        files_dir: fixtures(),
        industries: IndustrySourceKind::File,
        ..cfg()
    };
    let clock = Clock::starting_at(sh(2026, 11, 12, 8, 30, 0));
    let svc = start(qc, clock, Arc::new(ScriptedBars::empty(Clock::system()))).await;
    // The catch-up publishes at once.
    eventually("the startup version", || async {
        let v = get_json(svc.admin, "/admin/instruments").await;
        v["today"]["rev"] == 1 && v["next_run_us"].as_i64() == Some(sh(2026, 11, 12, 9, 20, 0))
    })
    .await;
    let v = get_json(svc.admin, "/admin/instruments").await;
    assert_eq!(
        (
            v["enabled"].as_bool(),
            v["source"].as_str(),
            v["fallback"].is_null(),
            v["exdiv"].as_str()
        ),
        (Some(true), Some("file"), true, Some("file"))
    );
    assert_eq!(
        (v["today"]["trading_day"].as_u64(), v["today"]["phase"].as_str()),
        (Some(u64::from(DAY)), Some("preopen"))
    );
    assert_eq!(
        (
            v["days"][0]["status"].as_str(),
            v["days"][0]["rows"].as_u64(),
            v["days"][0]["limit_computed"].as_u64()
        ),
        (Some("ready"), Some(16), Some(16))
    );
    assert_eq!(
        v["next_run_us"].as_i64(),
        Some(sh(2026, 11, 12, 9, 20, 0)),
        "the confirmation is next"
    );
    assert_eq!(v["last_attempt"]["published"]["rows"].as_u64(), Some(16));
    // A subscriber of the master gets the next version.
    let (client, mut rx, tasks) = subscriber_with_features("gateway", svc.listener, &[FEATURE_INSTRUMENTS]);
    client.set_desired(desired(&[]));
    next_matching(&mut rx, |e| matches!(e, SubscriptionEvent::Ack(_)).then_some(())).await;
    let (status, body) = post(svc.admin, "/admin/instruments/fetch?market=cna&phase=preopen").await;
    assert_eq!(status, 200, "{body}");
    let published: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (
            published["published"]["rev"].as_u64(),
            published["published"]["phase"].as_str()
        ),
        (Some(2), Some("manual"))
    );
    let head = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Events(evs) => evs.iter().find_map(|ev| match ev {
            MarketEvent::Instruments { head } => Some(head.clone()),
            _ => None,
        }),
        _ => None,
    })
    .await;
    assert_eq!(
        (head.trading_day, head.rev, head.phase, head.rows),
        (DAY, 2, InstrumentPhase::Manual, 16)
    );
    // The industries by hand: the next revision, and a second time nothing to change.
    let (status, body) = post(svc.admin, "/admin/instruments/industries").await;
    assert_eq!(status, 200, "{body}");
    let read: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (
            read["industries"]["source"].as_str(),
            read["industries"]["rev"].as_u64(),
            read["industries"]["trading_day"].as_u64()
        ),
        (Some("file"), Some(3), Some(u64::from(DAY)))
    );
    let head = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Events(evs) => evs.iter().find_map(|ev| match ev {
            MarketEvent::Instruments { head } => Some(head.clone()),
            _ => None,
        }),
        _ => None,
    })
    .await;
    assert_eq!((head.rev, head.phase), (3, InstrumentPhase::Manual));
    let v = get_json(svc.admin, "/admin/instruments").await;
    assert_eq!(
        (
            v["industries"]["source"].as_str(),
            v["industries"]["at"].as_str(),
            v["industries"]["codes"].as_u64(),
            v["today"]["rev"].as_u64()
        ),
        (
            Some("file"),
            Some("16:30"),
            read["industries"]["codes"].as_u64(),
            Some(3)
        )
    );
    for t in tasks {
        t.abort();
    }
    // Rows by code; bad requests.
    let r = get_json(svc.admin, "/admin/instruments/rows?symbol=688777").await;
    assert_eq!(
        (
            r["trading_day"].as_u64(),
            r["row"]["limit_up_m"].as_i64(),
            r["row"]["label"].as_str()
        ),
        (Some(u64::from(DAY)), Some(8705), Some("中控技术 (688777)"))
    );
    assert_eq!(r["row"]["flag_names"], serde_json::json!(["ex_dividend"]));
    let page = get_json(svc.admin, "/admin/instruments/rows?after=600000&limit=3").await;
    assert_eq!(page["rows"].as_array().map(Vec::len), Some(3));
    assert_eq!(get(svc.admin, "/admin/instruments/rows?symbol=999999").await.0, 404);
    assert_eq!(get(svc.admin, "/admin/instruments/rows?day=2026-11-12").await.0, 400);
    assert_eq!(post(svc.admin, "/admin/instruments/fetch?phase=noon").await.0, 400);
    assert_eq!(post(svc.admin, "/admin/instruments/fetch?market=fx").await.0, 400);
    // The gauges.
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for line in [
        "kunlun_quote_instrument_enabled 1",
        "kunlun_quote_instrument_day_status 2",
        "kunlun_quote_instrument_rows{board=\"star\"} 4",
        "kunlun_quote_instrument_fetch_total{source=\"file\",result=\"published\"} 2",
        "kunlun_quote_instrument_industries_total{source=\"file\",result=\"read\"} 1",
    ] {
        assert!(metrics.contains(line), "{line}\n{metrics}");
    }
    svc.stop().await;
}

/// Without `[markets.cna.instruments] enabled` the service fetches nothing and says so.
#[tokio::test]
async fn a_disabled_master_fetches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let qc = config(dir.path());
    let svc = start(
        qc,
        Clock::starting_at(sh(2026, 11, 12, 8, 30, 0)),
        Arc::new(ScriptedBars::empty(Clock::system())),
    )
    .await;
    let v = get_json(svc.admin, "/admin/instruments").await;
    assert_eq!(
        (v["enabled"].as_bool(), v["days"].as_array().map(Vec::len)),
        (Some(false), Some(0))
    );
    assert_eq!(post(svc.admin, "/admin/instruments/fetch").await.0, 409);
    let (_, metrics) = get(svc.admin, "/metrics").await;
    assert!(!metrics.contains("kunlun_quote_instrument_enabled"));
    svc.stop().await;
}
