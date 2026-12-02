//! The trading calendar's crawler against a local stub of the exchange sites (the SSE list page
//! and notices, the SZSE month calendar) whose answers each test changes: the first run after
//! the import of the holiday file, a holiday file that differs from the notice or was extended
//! by hand, a new year waiting for SZSE, SZSE differing or unreachable, a notice breaking the
//! checks, an applied year whose notice changes, a single-holiday notice, failed requests and the
//! backoff, a changed list layout, the schedule task, and the administrator's checks, decisions,
//! emergency changes and imports through the admin interface. Nothing here reaches beyond the
//! loopback interface.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Datelike, NaiveDate};
use common::*;
use kunlun_common::market::trading_calendar::is_weekday;
use kunlun_common::market::trading_calendar::sse::parse_notice;
use kunlun_common::market::{HolidayCalendar, Market, SwappableCalendar, TradingCalendar};
use kunlun_common::quote::admin::{CalendarStatus, RunInfo, YearState, YearStatus};
use kunlun_common::quote::sub::{ControlOp, MarketEvent, Notice};
use kunlun_quote::calendar::crawler::RunRefused;
use kunlun_quote::calendar::schedule::Trigger;
use kunlun_quote::calendar::state::StatusScope;
use kunlun_quote::calendar::{CalendarParts, CalendarService};
use kunlun_quote::config::QuoteConfig;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::rows::CalendarRevisionRow;
use kunlun_quote::store::{Store, StoreRuntime};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LIST: &str = include_str!("../../../common/src/market/trading_calendar/fixtures/sse_list_20261106.html");
const NOTICE_2025: &str = include_str!("../../../common/src/market/trading_calendar/fixtures/sse_notice_2025.html");
const NOTICE_2026: &str = include_str!("../../../common/src/market/trading_calendar/fixtures/sse_notice_2026.html");
const NOTICE_2027: &str =
    include_str!("../../../common/src/market/trading_calendar/fixtures/sse_notice_2027_fictional.txt");
/// The holiday file of the development configuration: the 19 weekday holidays of 2026.
const FILE_2026: &str = include_str!("../../../configs/dev/quote/cna_holidays.txt");

const PATH_LIST: &str = "/disclosure/dealinstruc/closed/list/";
const PATH_2025: &str = "/disclosure/announcement/general/c/c_20241223_10767108.shtml";
const PATH_2026: &str = "/disclosure/announcement/general/c/c_20251222_10802507.shtml";
const PATH_2027: &str = "/disclosure/announcement/general/c/c_20261222_10900001.shtml";
const PATH_SZSE: &str = "/api/report/exchange/onepersistenthour/monthList";
const TITLE_2027: &str = "关于上海证券交易所2027年部分节假日休市安排的通知";

/// What the stub answers for a path.
#[derive(Debug, Clone)]
enum Reply {
    /// 200 with this body
    Page(String),
    /// This status
    Status(u16),
    /// No answer for 3 s, then the connection is dropped
    Slow,
}

/// What SZSE answers for the months of a year.
#[derive(Debug, Clone)]
enum Szse {
    /// Published: weekends and these weekdays closed
    Closed(BTreeSet<NaiveDate>),
    /// Not published (empty `data`)
    Unpublished,
    /// This status
    Status(u16),
}

/// The stub exchange sites.
#[derive(Debug, Default)]
struct Site {
    pages: Mutex<BTreeMap<String, Reply>>,
    szse: Mutex<BTreeMap<i32, Szse>>,
    log: Mutex<Vec<String>>,
}

impl Site {
    fn page(&self, path: &str, reply: Reply) {
        self.pages.lock().unwrap().insert(path.into(), reply);
    }

    fn szse(&self, year: i32, s: Szse) {
        self.szse.lock().unwrap().insert(year, s);
    }

    fn count(&self) -> usize {
        self.log.lock().unwrap().len()
    }

    fn answer(&self, target: &str) -> Reply {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path == PATH_SZSE {
            let month = query.strip_prefix("month=").unwrap_or_default();
            let (y, m) = month.split_once('-').unwrap();
            let (y, m): (i32, u32) = (y.parse().unwrap(), m.parse().unwrap());
            return match self.szse.lock().unwrap().get(&y).cloned().unwrap_or(Szse::Unpublished) {
                Szse::Closed(closed) => Reply::Page(month_json(y, m, &closed)),
                Szse::Unpublished => Reply::Page(r#"{"data":[],"nowdate":"2026-11-09"}"#.into()),
                Szse::Status(s) => Reply::Status(s),
            };
        }
        self.pages
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .unwrap_or(Reply::Status(404))
    }
}

/// The SZSE answer for `y`-`m`: every day, weekends and `closed` without trading.
fn month_json(y: i32, m: u32, closed: &BTreeSet<NaiveDate>) -> String {
    let data: Vec<String> = NaiveDate::from_ymd_opt(y, m, 1)
        .unwrap()
        .iter_days()
        .take_while(|d| d.month() == m)
        .map(|d| {
            let trading = is_weekday(d) && !closed.contains(&d);
            format!(
                r#"{{"zrxh":{},"jybz":"{}","jyrq":"{d}"}}"#,
                d.weekday().num_days_from_sunday() + 1,
                u8::from(trading)
            )
        })
        .collect();
    format!(r#"{{"data":[{}],"nowdate":"2026-11-09"}}"#, data.join(","))
}

/// Start the stub; returns its address.
async fn serve(site: Arc<Site>) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let site = site.clone();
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
                let target = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                site.log.lock().unwrap().push(target.clone());
                let (status, body) = match site.answer(&target) {
                    Reply::Page(b) => (200, b),
                    Reply::Status(s) => (s, format!("status {s}")),
                    Reply::Slow => {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        return;
                    }
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(body.as_bytes()).await;
            });
        }
    });
    addr
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// The weekday holidays of a notice.
fn weekdays(year: i32, text: &str) -> BTreeSet<NaiveDate> {
    parse_notice(year, text).unwrap().weekdays
}

/// A holiday file of `dates`.
fn file_of(dates: &BTreeSet<NaiveDate>) -> String {
    dates.iter().map(|x| format!("{x}\n")).collect()
}

/// The list page with `entries` (`date`, `href`, `title`) added at its top.
fn list_with(entries: &[(&str, &str, &str)]) -> String {
    let anchor = LIST.find("createPagelist_9725").unwrap();
    let at = anchor + LIST[anchor..].find("<dl>").unwrap() + "<dl>".len();
    let added: String = entries
        .iter()
        .map(|(date, href, title)| {
            format!("\n<dd><span>{date}</span><a href=\"{href}\" title=\"{title}\" target=\"_blank\">{title}</a></dd>")
        })
        .collect();
    format!("{}{added}{}", &LIST[..at], &LIST[at..])
}

/// The sites as of November 2026: the list, the 2025 and 2026 notices, SZSE agreeing for 2025
/// and 2026 and not having published 2027.
fn site() -> Arc<Site> {
    let s = Arc::new(Site::default());
    s.page(PATH_LIST, Reply::Page(LIST.into()));
    s.page(PATH_2025, Reply::Page(NOTICE_2025.into()));
    s.page(PATH_2026, Reply::Page(NOTICE_2026.into()));
    s.page(PATH_2027, Reply::Page(NOTICE_2027.into()));
    s.szse(2025, Szse::Closed(weekdays(2025, NOTICE_2025)));
    s.szse(2026, Szse::Closed(weekdays(2026, NOTICE_2026)));
    s
}

/// [`site`] once the 2027 notice is listed; SZSE as given.
fn site_2027(szse: Szse) -> Arc<Site> {
    let s = site();
    s.page(
        PATH_LIST,
        Reply::Page(list_with(&[("2026-12-22", PATH_2027, TITLE_2027)])),
    );
    s.szse(2027, szse);
    s
}

/// A calendar configuration crawling the stub at `addr`: no spacing, short timeouts, no
/// startup run during a test.
fn crawl_config(dir: &Path, addr: SocketAddr) -> QuoteConfig {
    let mut cfg = config(dir);
    cfg.calendar.enabled = true;
    cfg.calendar.crawl = true;
    cfg.calendar.sse_list_url = format!("http://{addr}{PATH_LIST}");
    cfg.calendar.sse_base_url = format!("http://{addr}");
    cfg.calendar.szse_month_url = format!("http://{addr}{PATH_SZSE}?month={{month}}");
    cfg.calendar.min_interval_ms = 0;
    cfg.calendar.request_timeout_ms = 2_000;
    cfg.calendar.startup_delay_s = 86_400;
    cfg
}

fn holidays(text: &str) -> HolidayCalendar {
    let mut c = HolidayCalendar::new();
    c.parse_into(Market::CnA, text).unwrap();
    c
}

fn pair(e: &str, l: &str) -> (String, String) {
    (e.to_string(), l.to_string())
}

/// The calendar service on a SQLite store, a clock the test sets, and the stub.
struct Bench {
    _dir: tempfile::TempDir,
    site: Arc<Site>,
    store: Store,
    rt: Option<StoreRuntime>,
    cal: Arc<CalendarService>,
    served: SwappableCalendar,
    at: Arc<AtomicI64>,
    metrics: Arc<QuoteMetrics>,
}

impl Bench {
    async fn start(site: Arc<Site>, file: &str, at_us: i64, tweak: impl FnOnce(&mut QuoteConfig)) -> Self {
        let addr = serve(site.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crawl_config(dir.path(), addr);
        tweak(&mut cfg);
        std::fs::create_dir_all(&cfg.quote.data_dir).unwrap();
        let metrics = Arc::new(QuoteMetrics::default());
        let (store, rt) = Store::open(&cfg.database, metrics.clone(), None).await.unwrap();
        let at = Arc::new(AtomicI64::new(at_us));
        let t = at.clone();
        let served = SwappableCalendar::new(holidays(file));
        let parts = CalendarParts {
            cfg: cfg.calendar.clone(),
            tz: tz(),
            store: store.clone(),
            clock: Clock::from_fn(move || t.load(Ordering::Relaxed)),
            calendar: served.clone(),
            fallback: holidays(file),
            dir: cfg.calendar_dir(),
            metrics: metrics.clone(),
        };
        let cal = CalendarService::start(parts).await;
        Self {
            _dir: dir,
            site,
            store,
            rt: Some(rt),
            cal,
            served,
            at,
            metrics,
        }
    }

    fn set(&self, us: i64) {
        self.at.store(us, Ordering::Relaxed);
    }

    async fn run(&self) -> RunInfo {
        self.cal.run_now(Trigger::Manual).await.unwrap()
    }

    async fn run_as(&self, trigger: Trigger) -> RunInfo {
        self.cal.run_now(trigger).await.unwrap()
    }

    fn status(&self) -> CalendarStatus {
        self.cal.status(StatusScope::All)
    }

    fn year(&self, y: i32) -> YearStatus {
        self.status().years.into_iter().find(|s| s.year == y).unwrap()
    }

    fn alerts(&self) -> Vec<(String, String)> {
        self.status()
            .alerts
            .iter()
            .map(|a| (a.event.clone(), a.level.clone()))
            .collect()
    }

    fn closed(&self, day: NaiveDate) -> bool {
        !self.served.is_trading_day(Market::CnA, day)
    }

    /// The stored version rows, by year, revision and decision time.
    async fn revisions(&self) -> Vec<CalendarRevisionRow> {
        assert!(self.store.flush(WAIT).await);
        self.store.calendar_rows(100).await.unwrap().revisions
    }

    fn fetches(&self, kind: &str, outcome: &str) -> u64 {
        self.metrics.calendar_fetch.get(&[("kind", kind), ("outcome", outcome)])
    }

    async fn close(mut self) {
        if let Some(rt) = self.rt.take() {
            rt.close(&self.store, WAIT).await;
        }
    }
}

fn keys(rows: &[CalendarRevisionRow], year: i32) -> Vec<(u32, String, String)> {
    rows.iter()
        .filter(|r| r.year == year)
        .map(|r| (r.revision, r.status.clone(), r.source.clone()))
        .collect()
}

fn key(revision: u32, status: &str, source: &str) -> (u32, String, String) {
    (revision, status.to_string(), source.to_string())
}

/// The first run after the import of the holiday file of 2026 (the state of a quote host
/// right after the calendar is deployed): 2025 is applied from its notice, 2026 changes its source to
/// SSE without a new calendar version, 2027 is missing with its provisional 1 January, and the
/// next run is the monthly one of December. A second run reads the list and two SZSE months.
#[tokio::test]
async fn the_first_run_replaces_the_holiday_file_and_adds_last_year() {
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    assert_eq!(b.cal.snapshot().version, 1);
    let run = b.run().await;
    assert_eq!(
        (run.trigger.as_str(), run.outcome.as_str()),
        ("manual", "ok"),
        "{run:?}"
    );
    assert_eq!(
        run.requests, 27,
        "the list, two notices, twelve SZSE months for each of 2025 and 2026"
    );
    assert!(run.requests <= 1 + 2 + 24 + 2);

    let s = b.status();
    let years: Vec<(i32, YearState)> = s.years.iter().map(|y| (y.year, y.state)).collect();
    assert_eq!(
        years,
        [
            (2025, YearState::Applied),
            (2026, YearState::Applied),
            (2027, YearState::Missing)
        ]
    );
    let y2025 = &s.years[0];
    assert_eq!(
        (
            y2025.revision,
            y2025.source.as_deref(),
            y2025.decided_by.as_deref(),
            y2025.cross_check.as_deref(),
            y2025.holiday_count
        ),
        (Some(1), Some("sse"), Some("auto"), Some("szse_match"), Some(18))
    );
    assert_eq!(
        (y2025.notice_date, y2025.notice_title.as_deref()),
        (
            Some(d(2024, 12, 23)),
            Some("关于上海证券交易所2025年部分节假日休市安排的通知")
        )
    );
    let y2026 = &s.years[1];
    assert_eq!(
        (
            y2026.revision,
            y2026.source.as_deref(),
            y2026.replaced_source.as_deref(),
            y2026.cross_check.as_deref()
        ),
        (Some(2), Some("sse"), Some("file"), Some("szse_match"))
    );
    assert_eq!(s.years[2].provisional, vec![d(2027, 1, 1)]);
    assert_eq!(
        s.calendar_version, 2,
        "2025 came in; the source upgrade of 2026 changed no date"
    );
    assert_eq!(s.next_run_us, Some(sh(2026, 12, 1, 20, 30, 0)));
    assert_eq!(s.retry, None);
    assert_eq!(s.last_run.as_ref(), Some(&run));
    assert_eq!(b.alerts(), [pair("calendar.applied", "info")]);
    s.validate().unwrap();
    let snap = b.cal.snapshot();
    assert_eq!(
        (snap.years.clone(), snap.holidays.len(), snap.provisional.clone()),
        (vec![2025, 2026], 37, vec![d(2027, 1, 1)])
    );
    assert!(b.closed(d(2025, 10, 8)) && b.closed(d(2027, 1, 1)));

    let rows = b.revisions().await;
    assert_eq!(
        keys(&rows, 2026),
        [
            key(1, "applied", "file"),
            key(1, "superseded", "file"),
            key(2, "applied", "sse")
        ]
    );
    assert_eq!(keys(&rows, 2025), [key(1, "applied", "sse")]);
    let upgrade = rows.iter().find(|r| r.year == 2026 && r.revision == 2).unwrap();
    assert_eq!(
        (
            upgrade.reason.as_str(),
            upgrade.calendar_version,
            upgrade.source_url.ends_with(PATH_2026)
        ),
        ("source_upgrade", 2, true)
    );
    assert_eq!(
        (
            b.fetches("sse_list", "ok"),
            b.fetches("sse_notice", "ok"),
            b.fetches("szse_month", "ok")
        ),
        (1, 2, 24)
    );
    assert_eq!(
        b.cal.admin_view()["fetches"].as_array().unwrap().len(),
        20,
        "the newest twenty requests"
    );

    // An ordinary run: the list and SZSE's November and December; nothing changes.
    let again = b.run().await;
    assert_eq!((again.outcome.as_str(), again.requests), ("unchanged", 3), "{again:?}");
    assert_eq!(
        (b.fetches("sse_list", "unchanged"), b.fetches("szse_month", "unchanged")),
        (1, 2)
    );
    assert_eq!(b.revisions().await.len(), rows.len());
    assert_eq!(b.cal.snapshot().version, 2);
    b.close().await;
}

/// A holiday file that closes a day the notice keeps open: an administrator decides (the file's
/// version stays in effect). A holiday file that lacks a day the notice closes is completed.
#[tokio::test]
async fn a_holiday_file_that_differs_from_the_notice() {
    let extra = format!("{FILE_2026}2026-12-31\n");
    let b = Bench::start(site(), &extra, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    b.run().await;
    let y2026 = b.year(2026);
    assert_eq!(
        (y2026.state, y2026.source.as_deref(), y2026.holiday_count),
        (YearState::Applied, Some("file"), Some(20))
    );
    let pending = b.status().pending;
    assert_eq!(pending.len(), 1);
    assert_eq!(
        (
            pending[0].year,
            pending[0].revision,
            pending[0].reason.as_str(),
            pending[0].removed.clone()
        ),
        (2026, 2, "removes_dates", vec![d(2026, 12, 31)])
    );
    assert_eq!(
        b.alerts(),
        [
            pair("calendar.mismatch", "error"),
            pair("calendar.pending", "warn"),
            pair("calendar.applied", "info")
        ]
    );
    assert!(b.closed(d(2026, 12, 31)), "the file's version stays in effect");
    b.close().await;

    let short = FILE_2026.replace("2026-10-07\n", "");
    let b = Bench::start(site(), &short, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    assert!(!b.closed(d(2026, 10, 7)));
    b.run().await;
    let y2026 = b.year(2026);
    assert_eq!(
        (
            y2026.revision,
            y2026.source.as_deref(),
            y2026.replaced_source.as_deref(),
            y2026.holiday_count
        ),
        (Some(2), Some("sse"), Some("file"), Some(19))
    );
    assert!(b.status().pending.is_empty());
    assert!(b.closed(d(2026, 10, 7)));
    assert_eq!(b.cal.snapshot().version, 2);
    b.close().await;
}

/// A holiday file with every year of the notices (2027 added by hand): each year changes its
/// source to SSE and the calendar keeps its version.
#[tokio::test]
async fn a_year_added_to_the_holiday_file_by_hand_is_upgraded() {
    let all: BTreeSet<NaiveDate> = [
        weekdays(2025, NOTICE_2025),
        weekdays(2026, NOTICE_2026),
        weekdays(2027, NOTICE_2027),
    ]
    .into_iter()
    .flatten()
    .collect();
    let b = Bench::start(
        site_2027(Szse::Closed(weekdays(2027, NOTICE_2027))),
        &file_of(&all),
        sh(2026, 12, 23, 20, 30, 0),
        |_| {},
    )
    .await;
    assert_eq!(b.cal.snapshot().years, [2025, 2026, 2027]);
    let run = b.run().await;
    assert_eq!(run.outcome, "ok");
    for y in [2025, 2026, 2027] {
        let s = b.year(y);
        assert_eq!(
            (s.revision, s.source.as_deref(), s.replaced_source.as_deref()),
            (Some(2), Some("sse"), Some("file")),
            "{y}"
        );
    }
    assert_eq!(b.cal.snapshot().version, 1, "no date changed");
    b.close().await;
}

/// The stopgap of a late deployment: only 1 January 2027 in the holiday file. The notice adds the
/// other dates: it waits while SZSE has not published 2027 and is applied once SZSE agrees.
#[tokio::test]
async fn a_new_year_day_alone_in_the_holiday_file_is_completed_by_the_notice() {
    let file = format!("{FILE_2026}2027-01-01\n");
    let b = Bench::start(site_2027(Szse::Unpublished), &file, sh(2026, 12, 23, 20, 30, 0), |_| {}).await;
    let y2027 = b.year(2027);
    assert_eq!(
        (y2027.state, y2027.source.as_deref(), y2027.holiday_count),
        (YearState::Applied, Some("file"), Some(1))
    );
    b.run().await;
    let pending = b.status().pending;
    assert_eq!(
        pending
            .iter()
            .map(|p| (p.year, p.revision, p.reason.as_str()))
            .collect::<Vec<_>>(),
        [(2027, 2, "waiting_szse")]
    );
    assert_eq!(pending[0].added.len(), 16);
    assert!(!b.closed(d(2027, 2, 8)));
    assert!(
        !b.alerts().contains(&pair("calendar.pending", "warn")),
        "waiting for SZSE needs nobody"
    );

    b.site.szse(2027, Szse::Closed(weekdays(2027, NOTICE_2027)));
    b.set(sh(2026, 12, 24, 20, 30, 0));
    let before = b.cal.snapshot().version;
    b.run().await;
    let y2027 = b.year(2027);
    assert_eq!(
        (
            y2027.revision,
            y2027.source.as_deref(),
            y2027.replaced_source.as_deref(),
            y2027.holiday_count,
            y2027.cross_check.as_deref()
        ),
        (Some(2), Some("sse"), Some("file"), Some(17), Some("szse_match"))
    );
    assert!(b.closed(d(2027, 2, 8)));
    assert_eq!(b.cal.snapshot().version, before + 1);
    assert!(b.status().pending.is_empty());
    b.close().await;

    // A holiday file closing a day the notice keeps open: an administrator decides.
    let file = format!("{FILE_2026}2027-01-01\n2027-12-31\n");
    let b = Bench::start(
        site_2027(Szse::Closed(weekdays(2027, NOTICE_2027))),
        &file,
        sh(2026, 12, 23, 20, 30, 0),
        |_| {},
    )
    .await;
    b.run().await;
    let pending = b.status().pending;
    assert_eq!(
        pending
            .iter()
            .map(|p| (p.year, p.reason.as_str(), p.removed.clone()))
            .collect::<Vec<_>>(),
        [(2027, "removes_dates", vec![d(2027, 12, 31)])]
    );
    assert!(
        b.closed(d(2027, 12, 31)) && !b.closed(d(2027, 2, 8)),
        "the file's version stays"
    );
    b.close().await;
}

/// The 2027 notice is out but SZSE has not published 2027: the year waits (no administrator is
/// needed); the next day SZSE agrees and the year is applied with a new calendar version.
#[tokio::test]
async fn a_new_year_waits_for_szse_and_is_applied_the_next_day() {
    let b = Bench::start(
        site_2027(Szse::Unpublished),
        FILE_2026,
        sh(2026, 12, 23, 20, 30, 0),
        |_| {},
    )
    .await;
    let run = b.run().await;
    assert_eq!(run.requests, 1 + 3 + 12 + 12 + 1, "{run:?}");
    let y2027 = b.year(2027);
    assert_eq!(
        (y2027.state, y2027.provisional.clone()),
        (YearState::WaitingSzse, vec![d(2027, 1, 1)])
    );
    let pending = b.status().pending;
    assert_eq!(
        (
            pending[0].revision,
            pending[0].reason.as_str(),
            pending[0].cross_check.as_str(),
            pending[0].added.len()
        ),
        (1, "waiting_szse", "szse_unpublished", 17)
    );
    assert_eq!(
        b.alerts(),
        [
            pair("calendar.next_year.missing", "warn"),
            pair("calendar.applied", "info")
        ]
    );
    let version = b.cal.snapshot().version;
    assert_eq!(version, 2);

    b.site.szse(2027, Szse::Closed(weekdays(2027, NOTICE_2027)));
    b.set(sh(2026, 12, 24, 20, 30, 0));
    let run = b.run().await;
    assert_eq!((run.outcome.as_str(), run.requests), ("ok", 1 + 1 + 12 + 1), "{run:?}");
    let y2027 = b.year(2027);
    assert_eq!(
        (
            y2027.state,
            y2027.revision,
            y2027.decided_by.as_deref(),
            y2027.holiday_count
        ),
        (YearState::Applied, Some(1), Some("auto"), Some(17))
    );
    let snap = b.cal.snapshot();
    assert_eq!(
        (snap.version, snap.years.clone(), snap.provisional.clone()),
        (version + 1, vec![2025, 2026, 2027], vec![])
    );
    assert!(b.closed(d(2027, 2, 8)) && b.closed(d(2027, 10, 7)));
    let s = b.status();
    assert_eq!(s.next_run_us, Some(sh(2027, 1, 1, 20, 30, 0)), "no more December runs");
    assert!(s.pending.is_empty());
    let applied = s.alerts.iter().find(|a| a.event == "calendar.applied").unwrap();
    assert!(
        applied.detail.contains("2027 revision 1 from sse: 17 holidays"),
        "{}",
        applied.detail
    );
    b.close().await;
}

/// SZSE unreachable: the new year waits for an administrator, the run failed and is retried;
/// once SZSE answers and agrees, the retry applies the year.
#[tokio::test]
async fn szse_unreachable_waits_and_the_retry_applies() {
    let b = Bench::start(
        site_2027(Szse::Status(503)),
        FILE_2026,
        sh(2026, 12, 23, 20, 30, 0),
        |_| {},
    )
    .await;
    let now = sh(2026, 12, 23, 20, 30, 0);
    let run = b.run().await;
    assert_eq!(run.outcome, "failed");
    assert!(run.detail.contains("HTTP 503"), "{}", run.detail);
    let s = b.status();
    assert_eq!(
        s.years.iter().find(|y| y.year == 2027).unwrap().state,
        YearState::PendingAdmin
    );
    assert_eq!(
        (s.pending[0].reason.as_str(), s.pending[0].cross_check.as_str()),
        ("szse_unavailable", "szse_unavailable")
    );
    let retry = s.retry.unwrap();
    assert_eq!(retry.attempt, 1);
    assert!(
        (now + 96_000_000..=now + 144_000_000).contains(&retry.next_us),
        "two minutes ±20 %: {retry:?}"
    );
    assert_eq!(s.next_run_us, Some(retry.next_us));
    let alerts = b.alerts();
    for a in [
        pair("calendar.next_year.missing", "warn"),
        pair("calendar.fetch.failed", "warn"),
        pair("calendar.pending", "warn"),
    ] {
        assert!(alerts.contains(&a), "{a:?} in {alerts:?}");
    }
    assert_eq!(b.fetches("szse_month", "http_error"), 1);

    b.site.szse(2027, Szse::Closed(weekdays(2027, NOTICE_2027)));
    let run = b.run_as(Trigger::Retry).await;
    assert_eq!((run.trigger.as_str(), run.outcome.as_str()), ("retry", "ok"));
    let s = b.status();
    let y2027 = s.years.iter().find(|y| y.year == 2027).unwrap();
    assert_eq!(
        (y2027.state, y2027.revision, y2027.cross_check.as_deref()),
        (YearState::Applied, Some(1), Some("szse_match")),
        "the pending version is applied"
    );
    assert_eq!(s.retry, None);
    assert!(!b
        .alerts()
        .iter()
        .any(|(e, _)| e == "calendar.fetch.failed" || e == "calendar.pending"));
    b.close().await;
}

/// SZSE differs: the year waits for an administrator (`calendar.mismatch`). One who rejects it
/// is not asked again for the same notice; one who applies it puts it in effect.
#[tokio::test]
async fn szse_differs_and_the_administrator_decides() {
    let mut other = weekdays(2027, NOTICE_2027);
    other.insert(d(2027, 7, 21));
    let b = Bench::start(
        site_2027(Szse::Closed(other.clone())),
        FILE_2026,
        sh(2026, 12, 23, 20, 30, 0),
        |_| {},
    )
    .await;
    b.run().await;
    let s = b.status();
    assert_eq!(
        s.years.iter().find(|y| y.year == 2027).unwrap().state,
        YearState::PendingAdmin
    );
    assert_eq!(
        (s.pending[0].revision, s.pending[0].reason.as_str()),
        (1, "szse_mismatch")
    );
    assert!(b.alerts().contains(&pair("calendar.mismatch", "error")));
    let e = b.cal.apply_revision(2027, 9, "ops", "x").unwrap_err();
    assert_eq!(e.status.as_u16(), 404);
    b.cal.reject_revision(2027, 1, "ops", "wait for the exchanges").unwrap();
    assert_eq!(b.year(2027).state, YearState::Missing);
    assert!(!b
        .alerts()
        .iter()
        .any(|(e, _)| e == "calendar.mismatch" || e == "calendar.pending"));
    assert_eq!(
        b.cal
            .reject_revision(2027, 1, "ops", "again")
            .unwrap_err()
            .status
            .as_u16(),
        409
    );
    let run = b.run().await;
    assert_eq!(run.outcome, "unchanged", "{run:?}");
    assert_eq!(b.year(2027).state, YearState::Missing, "not proposed again");
    let rows = b.revisions().await;
    let rejected = rows.iter().find(|r| r.year == 2027 && r.status == "rejected").unwrap();
    assert_eq!(
        (rejected.decided_by.as_str(), rejected.reason.as_str()),
        ("ops", "wait for the exchanges")
    );
    b.close().await;
}

/// The same through the admin interface of a running service: a check, the administrator's
/// application, refused requests, and the metrics.
#[tokio::test]
async fn the_administrator_applies_through_the_admin_interface() {
    let mut other = weekdays(2027, NOTICE_2027);
    other.insert(d(2027, 7, 21));
    let site = site_2027(Szse::Closed(other));
    let (svc, _dir) = service(site.clone(), FILE_2026, sh(2026, 12, 23, 20, 30, 0), true).await;
    let (status, body) = post(svc.admin, "/admin/calendar/check").await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["last_run"]["trigger"], "manual");
    assert_eq!(v["calendar_version"], 2);
    let y2027 = v["years"]
        .as_array()
        .unwrap()
        .iter()
        .find(|y| y["year"] == 2027)
        .unwrap()
        .clone();
    assert_eq!(y2027["state"], "pending_admin");
    assert_eq!(
        (v["pending"][0]["reason"].clone(), v["pending"][0]["revision"].clone()),
        (json!("szse_mismatch"), json!(1))
    );

    let (status, body) = post(
        svc.admin,
        "/admin/calendar/apply?year=2027&revision=1&actor=ops&reason=SZSE%20lags",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let y2027 = v["years"]
        .as_array()
        .unwrap()
        .iter()
        .find(|y| y["year"] == 2027)
        .unwrap()
        .clone();
    assert_eq!(
        (
            y2027["state"].clone(),
            y2027["decided_by"].clone(),
            y2027["holiday_count"].clone()
        ),
        (json!("applied"), json!("ops"), json!(17))
    );
    assert_eq!(v["calendar_version"], 3);
    for (path, code) in [
        ("/admin/calendar/apply?year=2027&revision=1", 409),
        ("/admin/calendar/reject?year=2027&revision=9", 404),
        ("/admin/calendar/apply?year=2027", 400),
        ("/admin/calendar/unknown", 404),
    ] {
        let (status, body) = post(svc.admin, path).await;
        assert_eq!(status, code, "{path}: {body}");
        assert!(body.starts_with("{\"error\":"), "{body}");
    }
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for line in [
        "kunlun_quote_calendar_fetch_total{kind=\"sse_list\",outcome=\"ok\"} 1",
        "kunlun_quote_calendar_fetch_total{kind=\"sse_notice\",outcome=\"ok\"} 3",
        "kunlun_quote_calendar_alerts{level=\"error\"} 0",
        "kunlun_quote_calendar_version 3",
    ] {
        assert!(metrics.contains(line), "{line}\n{metrics}");
    }
    svc.stop().await;
}

/// A notice that breaks the checks (a wrong weekday): its version is rejected, the calendar does
/// not change, `calendar.layout.changed` is raised, and the same notice is not recorded again.
#[tokio::test]
async fn a_notice_breaking_the_checks_is_rejected() {
    let s = site();
    s.page(
        PATH_2025,
        Reply::Page(NOTICE_2025.replace("1月1日（星期三）休市", "1月1日（星期四）休市")),
    );
    let b = Bench::start(s, FILE_2026, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    let before = b.cal.snapshot();
    let run = b.run().await;
    assert_eq!(run.outcome, "parse_failed", "{run:?}");
    assert_eq!(run.requests, 1 + 2 + 12, "no SZSE months for the rejected year");
    assert_eq!(b.year(2025).state, YearState::Missing);
    let rows = b.revisions().await;
    let rejected = rows.iter().find(|r| r.year == 2025).unwrap();
    assert_eq!(
        (rejected.status.as_str(), rejected.source.as_str()),
        ("rejected", "sse")
    );
    assert!(rejected.reason.starts_with("V2: 2025-01-01"), "{}", rejected.reason);
    assert!(b.alerts().contains(&pair("calendar.layout.changed", "error")));
    let snap = b.cal.snapshot();
    assert_eq!(
        (snap.version, snap.sha256.clone()),
        (before.version, before.sha256.clone()),
        "the calendar does not change"
    );

    let run = b.run().await;
    assert_eq!((run.outcome.as_str(), run.requests), ("parse_failed", 4), "{run:?}");
    assert_eq!(
        b.revisions().await.iter().filter(|r| r.year == 2025).count(),
        1,
        "rejected once"
    );
    assert!(b.alerts().contains(&pair("calendar.layout.changed", "error")));
    b.close().await;
}

/// An applied year whose notice is published again with another date: an administrator decides
/// (the applied version stays); a later notice that removes a date replaces that proposal (V8).
#[tokio::test]
async fn an_applied_year_whose_notice_changes_waits_for_an_administrator() {
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    b.run().await;
    let more = format!("{NOTICE_2026}\n<p>7月21日（星期二）休市，7月22日（星期三）起照常开市。</p>");
    b.site.page("/c/republished.shtml", Reply::Page(more.clone()));
    b.site
        .page(PATH_LIST, Reply::Page(LIST.replace(PATH_2026, "/c/republished.shtml")));
    let mut closed = weekdays(2026, NOTICE_2026);
    closed.insert(d(2026, 7, 21));
    b.site.szse(2026, Szse::Closed(closed));
    b.run().await;
    let s = b.status();
    assert_eq!(
        (s.years[1].year, s.years[1].state, s.years[1].revision),
        (2026, YearState::Applied, Some(2))
    );
    assert_eq!(
        s.pending
            .iter()
            .map(|p| (p.year, p.revision, p.reason.as_str(), p.added.clone()))
            .collect::<Vec<_>>(),
        [(2026, 3, "adds_dates", vec![d(2026, 7, 21)])]
    );
    assert!(!b.closed(d(2026, 7, 21)));
    let alerts = b.alerts();
    assert!(
        alerts.contains(&pair("calendar.mismatch", "error")) && alerts.contains(&pair("calendar.pending", "warn")),
        "{alerts:?}"
    );

    let fewer = NOTICE_2026.replace(
        "9月25日（星期五）至9月27日（星期日）休市",
        "9月26日（星期六）至9月27日（星期日）休市",
    );
    b.site.page("/c/fewer.shtml", Reply::Page(fewer));
    b.site
        .page(PATH_LIST, Reply::Page(LIST.replace(PATH_2026, "/c/fewer.shtml")));
    let mut closed = weekdays(2026, NOTICE_2026);
    closed.remove(&d(2026, 9, 25));
    b.site.szse(2026, Szse::Closed(closed));
    b.run().await;
    let s = b.status();
    assert_eq!(
        s.pending
            .iter()
            .map(|p| (p.revision, p.reason.as_str(), p.removed.clone()))
            .collect::<Vec<_>>(),
        [(4, "removes_dates", vec![d(2026, 9, 25)])]
    );
    assert!(
        b.closed(d(2026, 9, 25)),
        "a date is never removed without an administrator"
    );
    let rows = b.revisions().await;
    assert!(
        keys(&rows, 2026).contains(&key(3, "superseded", "sse")),
        "the earlier proposal is replaced"
    );
    b.close().await;
}

/// A single-holiday notice that closes a day the applied version keeps open waits for an
/// administrator; SZSE closing that day in the coming weeks is an alert of its own until SZSE
/// agrees again. Each single-holiday notice is read once.
#[tokio::test]
async fn a_single_holiday_notice_and_the_coming_szse_days() {
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    b.run().await;
    b.site.page(
        PATH_LIST,
        Reply::Page(list_with(&[(
            "2026-11-20",
            "/c/extra.shtml",
            "关于2026年临时休市安排的公告",
        )])),
    );
    b.site.page(
        "/c/extra.shtml",
        Reply::Page("<p>12月24日（星期四）休市，12月25日（星期五）起照常开市。</p>".into()),
    );
    let mut closed = weekdays(2026, NOTICE_2026);
    closed.insert(d(2026, 12, 24));
    b.site.szse(2026, Szse::Closed(closed));
    b.set(sh(2026, 11, 21, 20, 0, 0));
    let run = b.run().await;
    assert_eq!((run.outcome.as_str(), run.requests), ("ok", 4), "{run:?}");
    let s = b.status();
    assert_eq!(
        s.pending
            .iter()
            .map(|p| (p.year, p.revision, p.reason.as_str(), p.added.clone()))
            .collect::<Vec<_>>(),
        [(2026, 3, "adds_dates", vec![d(2026, 12, 24)])]
    );
    assert_eq!(s.pending[0].notice_title, "关于2026年临时休市安排的公告");
    let mismatch = s.alerts.iter().find(|a| a.event == "calendar.mismatch").unwrap();
    assert!(
        mismatch.detail.contains("SZSE closes [2026-12-24]"),
        "{}",
        mismatch.detail
    );
    assert!(!b.closed(d(2026, 12, 24)));

    let run = b.run().await;
    assert_eq!(
        (run.outcome.as_str(), run.requests),
        ("unchanged", 3),
        "the notice is not read again"
    );
    b.cal.reject_revision(2026, 3, "ops", "not announced").unwrap();
    assert!(
        b.alerts().contains(&pair("calendar.mismatch", "error")),
        "SZSE still closes the day"
    );
    b.site.szse(2026, Szse::Closed(weekdays(2026, NOTICE_2026)));
    b.run().await;
    assert!(!b.alerts().iter().any(|(e, _)| e == "calendar.mismatch"));
    b.close().await;
}

/// Failed requests: each failed run schedules a retry 2, 4, 8, 16 minutes later and the fourth
/// is the last; three failed runs in a row are an error. A list page without any notice is a
/// layout change, never retried.
#[tokio::test]
async fn failed_requests_back_off_and_a_changed_list_is_an_alert() {
    // Started two days earlier: the import of the holiday file is no longer announced.
    let now = sh(2026, 11, 9, 20, 0, 0);
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 7, 20, 0, 0), |c| {
        c.calendar.request_timeout_ms = 500
    })
    .await;
    b.set(now);
    b.site.page(PATH_LIST, Reply::Status(403));
    let run = b.run().await;
    assert_eq!((run.outcome.as_str(), run.requests), ("failed", 1));
    assert_eq!(b.status().retry.map(|r| r.attempt), Some(1));
    assert_eq!(b.alerts(), [pair("calendar.fetch.failed", "warn")]);
    assert_eq!(b.fetches("sse_list", "http_error"), 1);
    let fetch = b.cal.admin_view()["fetches"][0].clone();
    assert_eq!(
        (
            fetch["http_status"].clone(),
            fetch["outcome"].clone(),
            fetch["kind"].clone()
        ),
        (json!(403), json!("http_error"), json!("sse_list"))
    );

    b.run_as(Trigger::Retry).await;
    let retry = b.status().retry.unwrap();
    assert_eq!(retry.attempt, 2);
    assert!(
        (now + 192_000_000..=now + 288_000_000).contains(&retry.next_us),
        "four minutes ±20 %: {retry:?}"
    );
    assert_eq!(b.alerts(), [pair("calendar.fetch.failed", "warn")]);
    b.site.page(PATH_LIST, Reply::Slow);
    let run = b.run_as(Trigger::Retry).await;
    assert!(run.detail.contains("timeout"), "{}", run.detail);
    assert_eq!(b.status().retry.map(|r| r.attempt), Some(3));
    assert_eq!(b.alerts(), [pair("calendar.fetch.failed", "error")]);
    assert_eq!(b.fetches("sse_list", "timeout"), 1);
    b.site.page(PATH_LIST, Reply::Status(503));
    b.run_as(Trigger::Retry).await;
    assert_eq!(b.status().retry.map(|r| r.attempt), Some(4));
    b.run_as(Trigger::Retry).await;
    assert_eq!(b.status().retry, None, "after the fourth retry the next scheduled run");
    assert_eq!(b.status().next_run_us, Some(sh(2026, 12, 1, 20, 30, 0)));

    b.site.page(
        PATH_LIST,
        Reply::Page("<html><body><a href=\"/news\">新闻</a></body></html>".into()),
    );
    let run = b.run().await;
    assert_eq!(run.outcome, "layout_changed", "{run:?}");
    assert_eq!(b.status().retry, None, "a layout change is not retried");
    assert_eq!(b.alerts(), [pair("calendar.layout.changed", "error")]);
    assert_eq!(b.fetches("sse_list", "parse_failed"), 1);

    b.site.page(PATH_LIST, Reply::Page(LIST.into()));
    assert_eq!(b.run().await.outcome, "ok");
    assert!(!b
        .alerts()
        .iter()
        .any(|(e, _)| e == "calendar.layout.changed" || e == "calendar.fetch.failed"));
    b.close().await;
}

/// A list page of `entries` (`date`, `href`, `title`) that is page `page` of six.
fn short_list(entries: &[(&str, &str, &str)], page: u32) -> String {
    let items: String = entries
        .iter()
        .map(|(date, href, title)| {
            format!("<dd><span>{date}</span><a href=\"{href}\" title=\"{title}\">{title}</a></dd>\n")
        })
        .collect();
    format!("<html><body><dl>\n{items}</dl><script>createPageHTML('paging',6, {page},'s_list','shtml',84);</script></body></html>")
}

/// Further list pages are read only while a year without an applied version is older than the
/// entries reach; a further page that cannot be read does not fail the run.
#[tokio::test]
async fn older_list_pages_are_read_only_when_needed() {
    let title_2025 = "关于上海证券交易所2025年部分节假日休市安排的通知";
    let title_2026 = "关于上海证券交易所2026年部分节假日休市安排的通知";
    let s = site();
    s.page(
        PATH_LIST,
        Reply::Page(short_list(&[("2025-12-22", PATH_2026, title_2026)], 1)),
    );
    s.page(
        &format!("{PATH_LIST}s_list_2.shtml"),
        Reply::Page(short_list(&[("2024-12-23", PATH_2025, title_2025)], 2)),
    );
    let b = Bench::start(s, FILE_2026, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    let run = b.run().await;
    assert_eq!((run.outcome.as_str(), run.requests), ("ok", 1 + 1 + 2 + 24), "{run:?}");
    assert_eq!(b.year(2025).source.as_deref(), Some("sse"), "2025 found on page 2");
    assert!(b
        .site
        .log
        .lock()
        .unwrap()
        .iter()
        .any(|t| t == "/disclosure/dealinstruc/closed/list/s_list_2.shtml"));
    b.close().await;

    // Page 2 missing: the run goes on with page 1.
    let s = site();
    s.page(
        PATH_LIST,
        Reply::Page(short_list(&[("2025-12-22", PATH_2026, title_2026)], 1)),
    );
    let b = Bench::start(s, FILE_2026, sh(2026, 11, 9, 20, 0, 0), |_| {}).await;
    let run = b.run().await;
    assert_eq!(run.outcome, "ok", "{run:?}");
    assert!(run.detail.contains("page 2"), "{}", run.detail);
    assert_eq!(
        (b.year(2025).state, b.year(2026).source.as_deref()),
        (YearState::Missing, Some("sse"))
    );
    assert_eq!(b.fetches("sse_list", "http_error"), 1);
    b.close().await;

    // With every needed year listed or applied, page 1 is enough.
    let s = site();
    let b = Bench::start(s, FILE_2026, sh(2026, 11, 9, 20, 0, 0), |c| {
        c.calendar.max_list_pages = 2
    })
    .await;
    b.run().await;
    assert!(!b.site.log.lock().unwrap().iter().any(|t| t.contains("s_list_")));
    b.close().await;
}

/// The schedule task: a due startup run happens after `startup_delay_s` and the next run is the
/// monthly one; on a trading day the startup run waits until 15:30. Without crawling there is no
/// task and no run.
#[tokio::test]
async fn the_schedule_task_runs_at_startup_out_of_the_session() {
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 9, 20, 0, 0), |c| {
        c.calendar.startup_delay_s = 0
    })
    .await;
    let task = b.cal.clone().spawn_crawler().unwrap();
    let cal = b.cal.clone();
    eventually("the startup run", || {
        let done = cal.status(StatusScope::All).last_run.is_some();
        async move { done }
    })
    .await;
    let s = b.status();
    let run = s.last_run.unwrap();
    assert_eq!((run.trigger.as_str(), run.outcome.as_str()), ("startup", "ok"));
    assert_eq!(s.next_run_us, Some(sh(2026, 12, 1, 20, 30, 0)));
    task.abort();
    b.close().await;

    // 10:00 on a trading day: the startup run waits until 15:30.
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 9, 10, 0, 0), |c| {
        c.calendar.startup_delay_s = 0
    })
    .await;
    let task = b.cal.clone().spawn_crawler().unwrap();
    assert_eq!(b.status().next_run_us, Some(sh(2026, 11, 9, 15, 30, 0)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.site.count(), 0);
    task.abort();
    b.close().await;

    // No crawling: no task, no run, no request.
    let b = Bench::start(site(), FILE_2026, sh(2026, 11, 9, 20, 0, 0), |c| {
        c.calendar.crawl = false
    })
    .await;
    assert!(b.cal.clone().spawn_crawler().is_none());
    assert_eq!(
        b.cal.run_now(Trigger::Manual).await.unwrap_err(),
        RunRefused::CrawlDisabled
    );
    assert_eq!((b.status().next_run_us, b.status().last_run), (None, None));
    assert_eq!(b.site.count(), 0);
    b.close().await;
}

/// A service with the calendar crawling (or not) the stub at `site`, the holiday file `file`,
/// starting at `at_us`.
async fn service(site: Arc<Site>, file: &str, at_us: i64, crawl: bool) -> (Running, tempfile::TempDir) {
    let addr = serve(site).await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crawl_config(dir.path(), addr);
    cfg.calendar.crawl = crawl;
    std::fs::write(dir.path().join("cna_holidays.txt"), file).unwrap();
    cfg.markets.cna.holidays_file = "cna_holidays.txt".into();
    let clock = Clock::starting_at(at_us);
    let svc = start(
        cfg,
        clock.clone(),
        Arc::new(ScriptedBars::new(clock.clone(), synthetic)),
    )
    .await;
    (svc, dir)
}

async fn post_json(admin: SocketAddr, path: &str, body: &str) -> (u16, String) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let r = client
        .post(format!("http://{admin}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

/// Emergency changes on a trading day: closing today announces `non_trading_day` and raises the
/// version; revoking it raises it again. Without crawling, `check` is refused and nothing is
/// fetched.
#[tokio::test]
async fn emergency_changes_and_no_crawling() {
    let site = site();
    let (svc, _dir) = service(site.clone(), FILE_2026, sh(2026, 11, 9, 10, 0, 0), false).await;
    let mut raw = Raw::connect(svc.listener);
    raw.control("gateway", 1, ControlOp::Sync, vec![]).await;
    let (status, body) = post_json(
        svc.admin,
        "/admin/calendar/override",
        r#"{"date":"2026-11-09","closed":true,"reason":"typhoon","actor":"ops"}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["calendar_version"], 2);
    assert_eq!(
        (
            v["overrides"][0]["date"].clone(),
            v["overrides"][0]["closed"].clone(),
            v["overrides"][0]["actor"].clone()
        ),
        (json!("2026-11-09"), json!(true), json!("ops"))
    );
    let id = v["overrides"][0]["id"].as_i64().unwrap();
    loop {
        let batch = raw.next_push().await;
        if batch.events.iter().any(|e| {
            matches!(
                e,
                MarketEvent::Notice {
                    notice: Notice::NonTradingDay {
                        trading_day: 20261109,
                        ..
                    }
                }
            )
        }) {
            break;
        }
    }
    let (status, body) = post(
        svc.admin,
        &format!("/admin/calendar/override/revoke?id={id}&actor=ops&reason=cleared"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (v["calendar_version"].clone(), v["overrides"].clone()),
        (json!(3), json!([]))
    );
    for (body, code) in [
        (r#"{"date":"2026-11-14"}"#, 400),
        (r#"{"date":"2026-11-06"}"#, 400),
        (r#"{"date":"2028-01-03"}"#, 400),
        (r#"{"date":"2027-01-01","closed":true}"#, 409),
        (r#"{"date":"2026-11-10","closed":false}"#, 409),
        (r#"{"date":"11/10/2026"}"#, 400),
        ("not json", 400),
    ] {
        let (status, answer) = post_json(svc.admin, "/admin/calendar/override", body).await;
        assert_eq!(status, code, "{body}: {answer}");
    }
    assert_eq!(post(svc.admin, "/admin/calendar/override/revoke?id=1").await.0, 404);
    let (status, body) = post(svc.admin, "/admin/calendar/check").await;
    assert_eq!((status, body.contains("crawl disabled")), (409, true), "{body}");
    let v = get_json(svc.admin, "/admin/calendar").await;
    assert_eq!(
        (v["crawl"].clone(), v["next_run_us"].clone(), v["last_run"].clone()),
        (json!(false), Value::Null, Value::Null)
    );
    svc.stop().await;
    assert_eq!(site.count(), 0, "nothing fetched");
}

/// Imports: the text of a notice and a list of dates are applied as `source = import`; a list
/// breaking the checks, one removing a date (V8) and one with the applied dates (V9) are refused.
#[tokio::test]
async fn imports_through_the_admin_interface() {
    let (svc, _dir) = service(site(), FILE_2026, sh(2026, 11, 9, 20, 0, 0), false).await;
    let body =
        json!({ "year": 2027, "actor": "ops", "reason": "notice of 2026-12-22", "text": NOTICE_2027 }).to_string();
    let (status, answer) = post_json(svc.admin, "/admin/calendar/import", &body).await;
    assert_eq!(status, 200, "{answer}");
    let v: Value = serde_json::from_str(&answer).unwrap();
    let y2027 = v["years"]
        .as_array()
        .unwrap()
        .iter()
        .find(|y| y["year"] == 2027)
        .unwrap()
        .clone();
    assert_eq!(
        (
            y2027["state"].clone(),
            y2027["source"].clone(),
            y2027["holiday_count"].clone(),
            y2027["decided_by"].clone()
        ),
        (json!("applied"), json!("import"), json!(17), json!("ops"))
    );
    assert_eq!(v["calendar_version"], 2);
    assert_eq!(v["upcoming_holidays"][0], "2027-01-01");

    let (status, answer) = post_json(svc.admin, "/admin/calendar/import", &body).await;
    assert_eq!(status, 409, "{answer}");
    assert!(answer.contains("V9"), "{answer}");
    let fewer: String = weekdays(2027, NOTICE_2027)
        .into_iter()
        .filter(|x| *x != d(2027, 10, 7))
        .map(|x| format!("{x}\n"))
        .collect();
    let (status, answer) = post_json(
        svc.admin,
        "/admin/calendar/import",
        &json!({ "year": 2027, "text": fewer }).to_string(),
    )
    .await;
    assert_eq!(status, 400, "{answer}");
    assert!(answer.contains("V8"), "{answer}");

    let list = format!("# 2025\n{}", file_of(&weekdays(2025, NOTICE_2025)));
    let (status, answer) = post_json(
        svc.admin,
        "/admin/calendar/import",
        &json!({ "year": 2025, "text": list }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let v: Value = serde_json::from_str(&answer).unwrap();
    let y2025 = v["years"]
        .as_array()
        .unwrap()
        .iter()
        .find(|y| y["year"] == 2025)
        .unwrap()
        .clone();
    assert_eq!(
        (
            y2025["source"].clone(),
            y2025["holiday_count"].clone(),
            y2025["decided_by"].clone()
        ),
        (json!("import"), json!(18), json!("admin"))
    );

    let few = "2026-01-01\n2026-02-16\n2026-02-17\n2026-02-18\n2026-02-19\n2026-02-20\n2026-02-23\n2026-04-06\n2026-05-01\n2026-05-04\n";
    let (status, answer) = post_json(
        svc.admin,
        "/admin/calendar/import",
        &json!({ "year": 2026, "text": few }).to_string(),
    )
    .await;
    assert_eq!(status, 400, "{answer}");
    assert!(answer.contains("V5"), "{answer}");
    for (body, code) in [
        (json!({ "year": 2030, "text": "2030-01-01" }).to_string(), 400),
        (json!({ "year": 2027 }).to_string(), 400),
        ("[1,2]".to_string(), 400),
    ] {
        assert_eq!(
            post_json(svc.admin, "/admin/calendar/import", &body).await.0,
            code,
            "{body}"
        );
    }
    svc.stop().await;
}
