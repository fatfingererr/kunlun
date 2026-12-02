//! The trading calendar end to end: kunlun-quote crawls stand-in exchange sites on loopback
//! ([`kunlun_e2e::fake_exchange`]) and keeps the calendar in its store, account's off-hours queue
//! follows it over K30 on a queue clock the test moves, and order follows it over K19. Every
//! other clock is the system clock; kunlun-quote reads the annual notices of last year to next
//! year by it, so the scenario runs while the Shanghai date is in 2026 or 2027 (the years the
//! stand-in sites publish) and skips itself otherwise.
//!
//! 1. The sites publish the 2026 notice and SZSE's 2026, which agree with the holiday file
//!    kunlun-quote imported at its start: a run (the startup run or `POST /admin/calendar/check`)
//!    gives 2026 the source `sse` without a new calendar version V. 2027 is missing and, with
//!    `provisional_new_year = false`, 1 January 2027 is a trading day.
//! 2. account follows version V (years `[2026]`, origin `quote`, link up); kunlun-quote, order
//!    and account cache it. kunlun-system answers `calendar.status` from kunlun-quote over K31 with
//!    version V, for an admin and for a fund's manager alike, and `quote.fetch_status` from
//!    kunlun-quote for the admin only (E2300 for the manager).
//! 3. With the queue clock on 2026-12-31 20:00 Shanghai time, a day limit order over DMA waits
//!    for the release of 2027-01-01 09:29.
//! 4. The sites publish the fictional 2027 notice and SZSE's 2027, which agree; a check applies
//!    2027 on its own (cross-checked): version V+1.
//! 5. account takes V+1: the waiting order moves to 2027-01-04 09:29 (`'A'` with client_ref 0)
//!    and every service caches V+1; `calendar.status` shows V+1. Every request went to the
//!    stand-in sites.
//! 6. kunlun-quote stops: `calendar.status` answers E6103 `not_connected`. account restarts: it
//!    starts from its cache (V+1, origin `cache`, link down) and the order still waits for
//!    2027-01-04.
//! 7. At 2027-01-01 09:29 on the queue clock nothing is released: the queue keeps queueing for
//!    2027-01-04 09:29 and refuses a release by hand.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use kunlun_common::engine::{OrdStatus, Side};
use kunlun_common::manager::model::Secret;
use kunlun_common::manager::ops::{FirstManager, FundCreate, NoParams, Op, QuoteFetchParams};
use kunlun_common::manager::ManagerError;
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{Market, Price};
use kunlun_common::quote::admin::{CalendarStatus, YearState, YearStatus};
use kunlun_common::wire::client::{Downstream, OrderStatus};
use kunlun_e2e::cluster::quote_bar_engines;
use kunlun_e2e::fake_exchange::{notice_weekdays, FakeExchange, NOTICE_2026, NOTICE_2027_FICTIONAL, SZSE_PATH};
use kunlun_e2e::{serial, CalendarOptions, Cluster, ClusterOptions, QueueOptions, QuoteFiles, Svc, TestClient};
use kunlun_manager_client::ManagerClient;
use serde_json::Value;

const T: Duration = Duration::from_secs(30);

/// New Year's Eve, 20:00 in Shanghai: after the last direct interval of 2026.
const NEW_YEARS_EVE: &str = "2026-12-31T20:00:00+08:00";
/// The release of 1 January 2027 while it is a trading day (09:30 open, 60 s lead).
const NEW_YEARS_DAY_RELEASE: &str = "2027-01-01T09:29:00+08:00";
/// The release of Monday 2027-01-04, the first trading day of 2027 by the 2027 notice.
const MONDAY_RELEASE: &str = "2027-01-04T09:29:00+08:00";
/// `text` of the status of an order queued for the release of 1 January 2027.
const QUEUED_NEW_YEARS_DAY: &str = "queued release_at=2027-01-01T09:29:00+08:00 day=20270101";
/// `text` of the status of an order queued for the release of 4 January 2027.
const QUEUED_MONDAY: &str = "queued release_at=2027-01-04T09:29:00+08:00 day=20270104";
/// File name of the 2026 notice on the stand-in SSE site (as on the real site).
const NOTICE_2026_NAME: &str = "c_20251222_10802507";
/// File name of the fictional 2027 notice on the stand-in SSE site.
const NOTICE_2027_NAME: &str = "c_20261222_10900001";
/// The manager of fund `B001`, who reads the calendar status like an admin.
const MANAGER: &str = "calmgr";
/// Its first password and the one it changes to.
const MANAGER_PASSWORDS: [&str; 2] = ["e2e-manager-password-1", "e2e-manager-password-2"];

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("date")
}

fn px(mantissa: i64, scale: u8) -> Price {
    Price::new(mantissa, scale).expect("price")
}

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

/// The Shanghai date (UTC+8) by the wall clock.
fn shanghai_today() -> NaiveDate {
    (Utc::now() + chrono::Duration::hours(8)).date_naive()
}

/// kunlun-quote's `GET /admin/calendar`: the status, and the whole answer (with `fetches`).
async fn quote_calendar(c: &Cluster) -> Result<(CalendarStatus, Value)> {
    let v = c.quote_get("/admin/calendar").await?;
    let status = serde_json::from_value(v.clone()).with_context(|| format!("calendar status: {v}"))?;
    Ok((status, v))
}

fn year_of(s: &CalendarStatus, year: i32) -> Result<&YearStatus> {
    s.years
        .iter()
        .find(|y| y.year == year)
        .with_context(|| format!("no {year} in {:?}", s.years))
}

/// Run kunlun-quote's crawler now (`POST /admin/calendar/check`), again while a scheduled run is
/// in progress (409); the run must not fail. Returns the status after the run.
async fn check(c: &Cluster) -> Result<CalendarStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let (status, body) = c.quote_post("/admin/calendar/check").await?;
        if status == 200 {
            let s: CalendarStatus =
                serde_json::from_value(body.clone()).with_context(|| format!("check answer: {body}"))?;
            let run = s
                .last_run
                .as_ref()
                .with_context(|| format!("the check keeps its run: {body}"))?;
            ensure!(run.outcome == "ok" || run.outcome == "unchanged", "check run: {run:?}");
            return Ok(s);
        }
        ensure!(
            status == 409 && tokio::time::Instant::now() < deadline,
            "check answered {status}: {body}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Wait until kunlun-quote's calendar status satisfies `pred`; return it.
async fn wait_quote(c: &Cluster, what: &str, pred: impl Fn(&CalendarStatus) -> bool) -> Result<CalendarStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let (s, raw) = quote_calendar(c).await?;
        if pred(&s) {
            return Ok(s);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("kunlun-quote's calendar did not reach {what}: {raw}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until account's summary satisfies `pred`; return it.
async fn wait_summary(c: &Cluster, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let summary = c.account_query("type=summary").await;
        let late = tokio::time::Instant::now() >= deadline;
        match summary {
            Ok(v) if pred(&v) => {
                return Ok(v);
            }
            Ok(v) if late => bail!("account summary did not reach {what}: {}", cna(&v)),
            Err(e) if late => {
                return Err(e);
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The A-share part of the queue in account's summary.
fn cna(summary: &Value) -> &Value {
    &summary["offhours_queue"]["markets"]["cna"]
}

/// Whether account's A-share queue follows calendar `version` (`sha256`, `years`) taken from
/// `origin`, with K30 `up` or down.
fn follows(summary: &Value, version: u64, sha256: &str, years: &[i32], origin: &str, up: bool) -> bool {
    let holidays = &cna(summary)["holidays"];
    let c = &holidays["calendar"];
    let read: Option<Vec<i64>> = c["years"]
        .as_array()
        .map(|ys| ys.iter().filter_map(Value::as_i64).collect());
    holidays["source"] == "quote"
        && c["version"] == version
        && c["sha256"] == sha256
        && read == Some(years.iter().map(|y| i64::from(*y)).collect())
        && c["origin"] == origin
        && c["link_up"] == up
}

/// Wait until `svc` has cached calendar `version`; return it.
async fn wait_cached(c: &Cluster, svc: Svc, version: u64) -> Result<CalendarSnapshot> {
    let cache = CalendarCache::new(c.calendar_dir(svc));
    let deadline = tokio::time::Instant::now() + T;
    loop {
        match cache.read() {
            Ok(Some(s)) if s.version == version => {
                return Ok(s);
            }
            found if tokio::time::Instant::now() >= deadline => {
                let found = found.map(|o| o.map(|s| s.version));
                bail!(
                    "{svc:?} did not cache calendar version {version} in {}: {found:?}",
                    cache.dir().display()
                );
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until kunlun-system answers `calendar.status` (K31 to kunlun-quote) with calendar
/// `version`; return the status. An answer refused while the link connects is asked again.
async fn system_calendar(m: &ManagerClient, version: u64) -> Result<CalendarStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let r = m.call::<CalendarStatus>(Op::CalendarStatus(NoParams {})).await;
        match r {
            Ok(s) if s.calendar_version == version => {
                return Ok(s);
            }
            r if tokio::time::Instant::now() >= deadline => {
                bail!("calendar.status did not reach version {version}: {r:?}")
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until kunlun-system answers `calendar.status` with an error of `reason`; return it.
async fn system_calendar_error(m: &ManagerClient, reason: &str) -> Result<ManagerError> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let r = m.call::<CalendarStatus>(Op::CalendarStatus(NoParams {})).await;
        match r.as_ref().err().and_then(|e| e.manager_error()) {
            Some(e) if e.reason.as_deref() == Some(reason) => {
                return Ok(e.clone());
            }
            _ if tokio::time::Instant::now() >= deadline => bail!("calendar.status did not answer {reason}: {r:?}"),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Whether the status of kunlun-system (K31) shows the calendar of kunlun-quote's own view.
fn same_calendar(system: &CalendarStatus, quote: &CalendarStatus) -> bool {
    let state = |s: &CalendarStatus, y: i32| {
        year_of(s, y)
            .ok()
            .map(|y| (y.state, y.revision, y.source.clone(), y.holiday_count))
    };
    (system.calendar_version, &system.sha256, system.enabled) == (quote.calendar_version, &quote.sha256, quote.enabled)
        && [2026, 2027].iter().all(|y| state(system, *y) == state(quote, *y))
}

/// Every OrderStatus of `order_id` the client received.
fn statuses_of(client: &TestClient, order_id: u64) -> Vec<OrderStatus> {
    client
        .messages()
        .into_iter()
        .filter_map(|m| match m {
            Downstream::OrderStatus(s) if s.order_id == order_id => Some(s),
            _ => None,
        })
        .collect()
}

/// Wait for an OrderStatus of `order_id` with `text`, whichever request it answers.
async fn order_status(client: &TestClient, order_id: u64, text: &str) -> Result<OrderStatus> {
    client
        .wait_for(&format!("OrderStatus of order {order_id} with {text:?}"), T, |c| {
            statuses_of(c, order_id).into_iter().find(|s| s.text == text)
        })
        .await
}

/// The only entry of account's A-share queue.
async fn only_entry(c: &Cluster) -> Result<Value> {
    let list = c.account_query("type=queue&market=cna").await?;
    ensure!(list["count"] == 1, "one waiting order: {list}");
    Ok(list["entries"][0].clone())
}

/// Steps 1 to 7 of the module documentation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quote_applies_2027_and_account_moves_an_order_off_new_years_day() {
    let _serial = serial().await;
    let today = shanghai_today();
    if !(2026..=2027).contains(&today.year()) {
        eprintln!("calendar_flows: skipped on {today}: kunlun-quote reads the notices of last year to next year, the stand-in sites publish 2026 and 2027");
        return;
    }
    let exchange = FakeExchange::start().await.expect("fake exchange");
    let closed_2026 = notice_weekdays(2026, NOTICE_2026).expect("the 2026 notice");
    let closed_2027 = notice_weekdays(2027, NOTICE_2027_FICTIONAL).expect("the 2027 notice");
    exchange.publish_annual(2026, NOTICE_2026_NAME, d(2025, 12, 22), NOTICE_2026);
    exchange.publish_szse(2026, closed_2026);
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        order_engines: quote_bar_engines(),
        quote: Some(QuoteFiles::default()),
        offhours_queue: Some(QueueOptions::cna(NEW_YEARS_EVE)),
        calendar: Some(CalendarOptions {
            exchange_port: exchange.port(),
            provisional_new_year: false,
            order: true,
        }),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        // 1. The 2026 notice replaces the holiday file's 2026 without a new calendar version.
        check(&cluster).await?;
        let s = wait_quote(&cluster, "2026 from SSE and 2027 missing", |s| {
            year_of(s, 2026).is_ok_and(|y| y.state == YearState::Applied && y.source.as_deref() == Some("sse"))
                && year_of(s, 2027).is_ok_and(|y| y.state == YearState::Missing)
        })
        .await?;
        let y2026 = year_of(&s, 2026)?;
        ensure!(
            (
                y2026.replaced_source.as_deref(),
                y2026.cross_check.as_deref(),
                y2026.holiday_count
            ) == (Some("file"), Some("szse_match"), Some(19)),
            "2026: {y2026:?}"
        );
        ensure!(
            year_of(&s, 2027)?.provisional.is_empty() && !s.upcoming_holidays.contains(&d(2027, 1, 1)),
            "1 January 2027 is open: {s:?}"
        );
        ensure!(s.pending.is_empty(), "nothing pending: {:?}", s.pending);
        let (v, sha) = (s.calendar_version, s.sha256.clone());
        ensure!(v >= 1, "the holiday file's import is version 1 or later: {s:?}");

        // 2. account follows version V over K30; every service caches it.
        let summary = wait_summary(&cluster, &format!("calendar version {v} from kunlun-quote"), |x| {
            follows(x, v, &sha, &[2026], "quote", true)
        })
        .await?;
        let counters = &summary["counters"];
        ensure!(
            counters["calendar_version"] == v && counters["calendar_link_up"] == 1,
            "counters: {counters}"
        );
        for svc in [Svc::Quote, Svc::Order, Svc::Account] {
            let cached = wait_cached(&cluster, svc, v).await?;
            ensure!(
                cached.sha256 == sha && cached.years == [2026] && cached.provisional.is_empty(),
                "{svc:?} cache: {cached:?}"
            );
        }
        // kunlun-system reads version V from kunlun-quote (K31), for an admin and a manager alike.
        let (admin, _admin_events) = cluster.manager_client().await?;
        admin
            .fund_create(FundCreate {
                code: "B001".into(),
                name: "Calendar fund".into(),
                first_manager: Some(FirstManager::New {
                    username: MANAGER.into(),
                    display_name: String::new(),
                    password: Some(Secret::new(MANAGER_PASSWORDS[0])),
                }),
                initial_bank: Vec::new(),
            })
            .await?;
        let (mgr, _mgr_events) = cluster.manager_client_as(MANAGER, MANAGER_PASSWORDS[0]).await?;
        mgr.change_password(MANAGER_PASSWORDS[0], MANAGER_PASSWORDS[1]).await?;
        let (quote_view, _) = quote_calendar(&cluster).await?;
        for m in [&admin, &mgr] {
            let seen = system_calendar(m, v).await?;
            ensure!(
                same_calendar(&seen, &quote_view),
                "calendar.status {seen:?} against kunlun-quote's {quote_view:?}"
            );
        }
        // kunlun-system reads kunlun-quote's fetch status (K31) for an admin; a manager is refused.
        let fetch = admin.quote_fetch_status(QuoteFetchParams::default()).await?;
        ensure!(
            fetch.market == "cna" && fetch.sources.first().is_some_and(|s| s.role == "primary"),
            "quote.fetch_status {fetch:?}"
        );
        let refused = mgr
            .quote_fetch_status(QuoteFetchParams::default())
            .await
            .err()
            .and_then(|e| e.code());
        ensure!(refused == Some(2300), "quote.fetch_status of a manager: {refused:?}");

        // 3. On New Year's Eve a day limit order waits for 1 January, a trading day so far.
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let r = dma.new_limit("600519", Some(Market::CnA), Side::Buy, 100, px(168_800, 2));
        let queued = dma.wait_status(r, T, |s| s.ord_status == OrdStatus::PendingNew).await?;
        ensure!(
            queued.reject_code == 0 && queued.text == QUEUED_NEW_YEARS_DAY,
            "queued status: {queued:?}"
        );
        let a = queued.order_id;
        let summary = cluster.account_query("type=summary").await?;
        ensure!(
            cna(&summary)["state"] == "queueing" && cna(&summary)["next_release"] == NEW_YEARS_DAY_RELEASE,
            "cna queue: {}",
            cna(&summary)
        );

        // 4. The 2027 notice and SZSE's 2027 agree: 2027 is applied without an administrator.
        exchange.publish_annual(2027, NOTICE_2027_NAME, d(2026, 12, 22), NOTICE_2027_FICTIONAL);
        exchange.publish_szse(2027, closed_2027);
        check(&cluster).await?;
        let s = wait_quote(&cluster, "2027 applied", |s| {
            year_of(s, 2027).is_ok_and(|y| y.state == YearState::Applied)
        })
        .await?;
        let y2027 = year_of(&s, 2027)?;
        ensure!(
            (
                y2027.source.as_deref(),
                y2027.decided_by.as_deref(),
                y2027.cross_check.as_deref(),
                y2027.holiday_count
            ) == (Some("sse"), Some("auto"), Some("szse_match"), Some(17)),
            "2027: {y2027:?}"
        );
        ensure!(
            s.calendar_version == v + 1 && s.sha256 != sha && s.pending.is_empty(),
            "version {v} + 1: {s:?}"
        );
        let (v1, sha1) = (s.calendar_version, s.sha256.clone());

        // 5. account takes V+1 and moves the order to Monday 4 January; every service caches V+1.
        let moved = order_status(&dma, a, QUEUED_MONDAY).await?;
        ensure!(
            moved.ord_status == OrdStatus::PendingNew && moved.client_ref == 0 && moved.reject_code == 0,
            "moved: {moved:?}"
        );
        let summary = wait_summary(&cluster, &format!("calendar version {v1}"), |x| {
            follows(x, v1, &sha1, &[2026, 2027], "quote", true)
        })
        .await?;
        ensure!(
            cna(&summary)["next_release"] == MONDAY_RELEASE && summary["counters"]["calendar_version"] == v1,
            "summary: {summary}"
        );
        let entry = only_entry(&cluster).await?;
        ensure!(
            entry["order_id"] == a && entry["state"] == "queued" && entry["release_at"] == MONDAY_RELEASE,
            "queued entry: {entry}"
        );
        for svc in [Svc::Quote, Svc::Order, Svc::Account] {
            let cached = wait_cached(&cluster, svc, v1).await?;
            ensure!(
                cached.sha256 == sha1 && cached.years == [2026, 2027] && cached.holidays.contains(&d(2027, 1, 1)),
                "{svc:?} cache: {cached:?}"
            );
            let generated = std::fs::read_to_string(CalendarCache::new(cluster.calendar_dir(svc)).generated_path())?;
            ensure!(
                generated.lines().any(|l| l.starts_with("2027-01-01")),
                "{svc:?} generated holiday file:\n{generated}"
            );
        }
        ensure!(
            dma.execs().is_empty(),
            "nothing reached order: {:?}",
            dma.execs().iter().map(|e| e.fix.clone()).collect::<Vec<_>>()
        );
        let (quote_view, _) = quote_calendar(&cluster).await?;
        let seen = system_calendar(&mgr, v1).await?;
        ensure!(
            same_calendar(&seen, &quote_view) && seen.sha256 == sha1,
            "calendar.status {seen:?} against kunlun-quote's {quote_view:?}"
        );

        // Every request went to the stand-in sites and was answered; SZSE's whole 2027 was read.
        let requests = exchange.requests();
        ensure!(
            requests.iter().all(|(_, status)| *status == 200),
            "requests: {requests:?}"
        );
        ensure!(
            requests
                .iter()
                .any(|(target, _)| *target == format!("{SZSE_PATH}?month=2027-12")),
            "requests: {requests:?}"
        );
        let (_, raw) = quote_calendar(&cluster).await?;
        let site = format!("http://127.0.0.1:{}/", exchange.port());
        let fetches = raw["fetches"].as_array().cloned().unwrap_or_default();
        ensure!(
            !fetches.is_empty()
                && fetches
                    .iter()
                    .all(|f| f["url"].as_str().is_some_and(|u| u.starts_with(&site))),
            "fetches: {fetches:?}"
        );

        // 6. Without kunlun-quote, calendar.status is E6103 and a restarted account starts from its
        //    cache.
        cluster.kill(Svc::Quote);
        let down = system_calendar_error(&admin, "not_connected").await?;
        ensure!(
            (down.code, down.slug.as_str(), down.retriable, down.retry_after_ms)
                == (6103, "quote_unavailable", true, Some(500)),
            "{down:?}"
        );
        cluster.restart(Svc::Account).await?;
        wait_summary(&cluster, "the cached calendar", |x| {
            follows(x, v1, &sha1, &[2026, 2027], "cache", false)
        })
        .await?;
        let entry = only_entry(&cluster).await?;
        ensure!(
            entry["order_id"] == a && entry["state"] == "queued" && entry["release_at"] == MONDAY_RELEASE,
            "queued entry after the restart: {entry}"
        );

        // 7. 1 January 2027 09:29: nothing is released, the queue waits for Monday.
        cluster.set_queue_clock(NEW_YEARS_DAY_RELEASE)?;
        let at = DateTime::parse_from_rfc3339(NEW_YEARS_DAY_RELEASE)?;
        let summary = wait_summary(&cluster, "the queue clock on 1 January", |x| {
            x["offhours_queue"]["now"]
                .as_str()
                .and_then(|n| DateTime::parse_from_rfc3339(n).ok())
                == Some(at)
        })
        .await?;
        let q = cna(&summary);
        ensure!(
            q["state"] == "queueing" && q["next_release"] == MONDAY_RELEASE && q["next_release_day"] == 20_270_104,
            "cna queue on 1 January: {q}"
        );
        let (status, body) = cluster.account_post("/admin/queue/release?market=cna").await?;
        ensure!(status == 409, "release by hand on 1 January: {status} {body}");
        // The release task passes every 100 ms; give it a few passes.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let entry = only_entry(&cluster).await?;
        ensure!(
            entry["order_id"] == a && entry["state"] == "queued" && entry["release_at"] == MONDAY_RELEASE,
            "queued entry on 1 January: {entry}"
        );
        let summary = cluster.account_query("type=summary").await?;
        ensure!(
            summary["counters"]["queue_released"] == 0,
            "counters: {}",
            summary["counters"]
        );
        mgr.close().await;
        admin.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}
