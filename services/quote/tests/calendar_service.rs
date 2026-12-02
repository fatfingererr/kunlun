//! The trading calendar on the listener: the control answers of the subscribers that declare
//! the `calendar` feature, the pushes of its changes to those subscribers alone, the shared
//! client before and after a restart of the service, the `0x14` queries asking for it, and the
//! `0x1A` admin queries of kunlun-system (the status, every refusal, nothing fetched). The
//! services run in this process on loopback ports; none of them crawls a real site.

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use common::*;
use kunlun_common::market::trading_calendar::validate::Diff;
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::quote::admin::{
    QuoteAdminQuery, YearState, ERROR_DISABLED, ERROR_INVALID, ERROR_NOT_ALLOWED, ERROR_UNKNOWN_KIND,
};
use kunlun_common::quote::client::{DesiredSet, SubscriptionEvent};
use kunlun_common::quote::sub::{ControlOp, MarketEvent, Notice, QuoteEventBatch, QuoteRefusal, FEATURE_CALENDAR};
use kunlun_common::PayloadKind;
use kunlun_quote::config::QuoteConfig;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::rows::CalendarRevisionRow;
use kunlun_quote::store::Store;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The holiday file of the development configuration: the 19 weekday holidays of 2026.
const FILE_2026: &str = include_str!("../../../configs/dev/quote/cna_holidays.txt");
/// The 17 weekday holidays of the fictional 2027 notice.
const FILE_2027: &str = "2027-01-01\n2027-02-08\n2027-02-09\n2027-02-10\n2027-02-11\n2027-02-12\n2027-04-05\n2027-05-03\n2027-05-04\n2027-05-05\n2027-06-14\n2027-09-15\n2027-10-01\n2027-10-04\n2027-10-05\n2027-10-06\n2027-10-07\n";

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// Monday 2026-11-09, 10:00 in Shanghai: a trading day, in the session.
fn morning() -> i64 {
    sh(2026, 11, 9, 10, 0, 0)
}

/// A service configuration with the trading calendar on (never crawling) and admin queries on,
/// and the holiday file `file` next to it.
fn calendar_config(dir: &Path, file: &str) -> QuoteConfig {
    let mut cfg = config(dir);
    std::fs::write(dir.join("cna_holidays.txt"), file).unwrap();
    cfg.markets.cna.holidays_file = "cna_holidays.txt".into();
    cfg.calendar.enabled = true;
    cfg.calendar.crawl = false;
    cfg.admin_query.enabled = true;
    cfg
}

/// The service of `cfg` on a clock starting at `at_us`.
async fn service(cfg: QuoteConfig, at_us: i64) -> Running {
    let clock = Clock::starting_at(at_us);
    start(
        cfg,
        clock.clone(),
        Arc::new(ScriptedBars::new(clock.clone(), synthetic)),
    )
    .await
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

/// Close `date` for good through the admin interface; returns the calendar version after it.
async fn close_day(admin: SocketAddr, date: &str) -> u64 {
    let (status, body) = post_json(
        admin,
        "/admin/calendar/override",
        &json!({ "date": date, "closed": true, "reason": "typhoon", "actor": "ops" }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["calendar_version"]
        .as_u64()
        .unwrap()
}

fn calendar_of(batch: &QuoteEventBatch) -> Option<CalendarSnapshot> {
    batch.events.iter().find_map(|e| match e {
        MarketEvent::Calendar { calendar } => Some(calendar.clone()),
        _ => None,
    })
}

fn closes_today(batch: &QuoteEventBatch) -> bool {
    batch.events.iter().any(|e| {
        matches!(
            e,
            MarketEvent::Notice {
                notice: Notice::NonTradingDay {
                    trading_day: 20261109,
                    ..
                }
            }
        )
    })
}

/// The pushes of `raw` up to the first one carrying a calendar: their numbers, whether one of
/// them announced today's closure, and the calendar.
async fn until_calendar(raw: &mut Raw) -> (Vec<u64>, bool, CalendarSnapshot) {
    let mut seqs = Vec::new();
    let mut notified = false;
    loop {
        let batch = raw.next_push().await;
        seqs.push(batch.push_seq);
        notified |= closes_today(&batch);
        if let Some(c) = calendar_of(&batch) {
            return (seqs, notified, c);
        }
    }
}

/// Pushes of `raw` received so far carry no calendar.
fn no_calendar_so_far(name: &str, raw: &mut Raw) {
    while let Ok(batch) = raw.pushes.try_recv() {
        assert_eq!(calendar_of(&batch), None, "{name}: {batch:?}");
    }
}

/// A subscriber declaring `calendar` gets the calendar in every answer; one that does not, a
/// subscriber off the allowlist, and every subscriber of a service without the calendar get none.
#[tokio::test]
async fn a_declaring_subscriber_gets_the_calendar_in_every_answer() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(calendar_config(dir.path(), FILE_2026), morning()).await;
    let raw = Raw::connect(svc.listener);
    let ack = raw
        .control_with("account", 1, ControlOp::Sync, vec![], &[FEATURE_CALENDAR])
        .await;
    assert_eq!(ack.error, None);
    let calendar = ack.calendar.clone().expect("the calendar in the sync answer");
    calendar.validate().unwrap();
    assert_eq!(
        (
            calendar.version,
            calendar.years.clone(),
            calendar.holidays.len(),
            calendar.provisional.clone()
        ),
        (1, vec![2026], 19, vec![d(2027, 1, 1)])
    );
    assert!(
        ack.active.is_empty() && ack.catch_up.is_empty(),
        "K30 subscribes no symbol"
    );
    assert_eq!(
        get_json(svc.admin, "/admin/calendar").await["sha256"],
        json!(calendar.sha256)
    );
    let subs = get_json(svc.admin, "/admin/subscriptions").await;
    let account = subs["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "account")
        .unwrap()
        .clone();
    assert_eq!(account["features"], json!(["calendar"]));
    // Every answer of a declaring subscriber carries it.
    for op in [ControlOp::List, ControlOp::Sync] {
        let ack = raw.control_with("account", 1, op, vec![], &[FEATURE_CALENDAR]).await;
        assert_eq!(ack.calendar.as_ref(), Some(&calendar), "{op:?}");
    }
    // Without the feature, for another subscriber, or off the allowlist: no calendar.
    assert_eq!(raw.control("account", 1, ControlOp::Sync, vec![]).await.calendar, None);
    let gateway = raw
        .control("gateway", 2, ControlOp::Sync, vec![item("600519", None)])
        .await;
    assert_eq!((gateway.calendar, gateway.active.len()), (None, 1));
    let refused = raw
        .control_with("intruder", 3, ControlOp::Sync, vec![], &[FEATURE_CALENDAR])
        .await;
    assert_eq!(
        (refused.error.map(|e| e.code), refused.calendar),
        (Some(QuoteRefusal::SubscriberNotAllowed.code()), None)
    );
    svc.stop().await;

    // The calendar off: nothing to declare.
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = calendar_config(dir.path(), FILE_2026);
    cfg.calendar.enabled = false;
    let svc = service(cfg, morning()).await;
    let raw = Raw::connect(svc.listener);
    assert_eq!(
        raw.control_with("account", 1, ControlOp::Sync, vec![], &[FEATURE_CALENDAR])
            .await
            .calendar,
        None
    );
    svc.stop().await;
}

/// A change of the calendar (here an emergency closure of today) is pushed to `account`, which
/// declared the feature, and to nobody else; the module's `non_trading_day` notice goes to every
/// session. The numbering of each session has no gap.
#[tokio::test]
async fn a_change_is_pushed_to_the_declaring_subscribers_alone() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(calendar_config(dir.path(), FILE_2026), morning()).await;
    let mut account = Raw::connect(svc.listener);
    let mut gateway = Raw::connect(svc.listener);
    let mut order = Raw::connect(svc.listener);
    let answer = account
        .control_with("account", 1, ControlOp::Sync, vec![], &[FEATURE_CALENDAR])
        .await;
    let first = answer.calendar.unwrap();
    gateway.control("gateway", 1, ControlOp::Sync, vec![]).await;
    order.control("order-cna", 1, ControlOp::Sync, vec![]).await;

    assert_eq!(close_day(svc.admin, "2026-11-09").await, 2);
    let (seqs, notified, pushed) = until_calendar(&mut account).await;
    let expected: Vec<u64> = (answer.next_push_seq..).take(seqs.len()).collect();
    assert_eq!(seqs, expected, "numbered from the answer's next_push_seq without a gap");
    assert!(notified, "the notice comes before the calendar");
    pushed.validate().unwrap();
    assert_eq!((pushed.version, pushed.overrides.len()), (2, 1));
    assert!(pushed.holidays.contains(&d(2026, 11, 9)) && !first.holidays.contains(&d(2026, 11, 9)));
    for (name, raw) in [("gateway", &mut gateway), ("order-cna", &mut order)] {
        loop {
            let batch = raw.next_push().await;
            assert_eq!(calendar_of(&batch), None, "{name}");
            if closes_today(&batch) {
                break;
            }
        }
    }

    // Reopened: the next calendar, again to account alone, the numbering going on.
    let id = get_json(svc.admin, "/admin/calendar").await["overrides"][0]["id"]
        .as_i64()
        .unwrap();
    let (status, body) = common::post(
        svc.admin,
        &format!("/admin/calendar/override/revoke?id={id}&actor=ops&reason=cleared"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (more, _, third) = until_calendar(&mut account).await;
    let expected: Vec<u64> = (seqs[seqs.len() - 1] + 1..).take(more.len()).collect();
    assert_eq!(more, expected);
    assert_eq!(
        (third.version, third.overrides.len(), third.sha256 == first.sha256),
        (3, 0, true)
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    no_calendar_so_far("gateway", &mut gateway);
    no_calendar_so_far("order-cna", &mut order);
    svc.stop().await;
}

/// The shared client declaring `calendar` delivers the answer's calendar right after the `Ack`.
/// The service restarts (a new start counter) with 2027 added to its holiday file: the client's
/// next `sync` delivers the new calendar.
#[tokio::test]
async fn the_shared_client_receives_the_calendar_and_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = calendar_config(dir.path(), FILE_2026);
    let first = service(cfg.clone(), morning()).await;
    // The restarted service listens on the same address.
    cfg.listener.bind = first.listener.to_string();
    let (client, mut rx, _tasks) = subscriber_with_features("account", first.listener, &[FEATURE_CALENDAR]);
    client.set_desired(DesiredSet::new());
    let ack = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Ack(a) => Some(a.clone()),
        _ => None,
    })
    .await;
    assert_eq!((ack.op, ack.active.len()), (ControlOp::Sync, 0));
    let next = tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap();
    let SubscriptionEvent::Events(events) = next else {
        panic!("the calendar follows the Ack: {next:?}");
    };
    let MarketEvent::Calendar { calendar: one } = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!((one.version, one.years.clone()), (1, vec![2026]));
    first.stop().await;

    std::fs::write(dir.path().join("cna_holidays.txt"), format!("{FILE_2026}{FILE_2027}")).unwrap();
    let second = service(cfg, morning()).await;
    let ack = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Ack(a) if a.epoch_changed => Some(a.clone()),
        _ => None,
    })
    .await;
    assert_eq!(ack.server_epoch, 2);
    let two = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Events(evs) => evs.iter().find_map(|ev| match ev {
            MarketEvent::Calendar { calendar } => Some(calendar.clone()),
            _ => None,
        }),
        _ => None,
    })
    .await;
    assert_eq!(
        (two.version, two.years.clone(), two.provisional.clone()),
        (2, vec![2026, 2027], vec![])
    );
    second.stop().await;
}

/// `0x14` asks for the calendar with `calendar: true`, with or without symbols.
#[tokio::test]
async fn a_query_asks_for_the_calendar() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(calendar_config(dir.path(), FILE_2026), morning()).await;
    let raw = Raw::connect(svc.listener);
    let alone = raw.query_with(&[], true).await;
    let calendar = alone.calendar.expect("the calendar alone");
    calendar.validate().unwrap();
    assert_eq!((calendar.version, calendar.years.clone()), (1, vec![2026]));
    assert!(alone.quotes.is_empty() && alone.unknown.is_empty() && alone.not_subscribed.is_empty());
    let both = raw.query_with(&[sym("600519")], true).await;
    assert_eq!(
        (both.calendar.as_ref(), both.not_subscribed.clone()),
        (Some(&calendar), vec![sym("600519")])
    );
    assert_eq!(
        raw.query_with(&[sym("600519")], false).await.calendar,
        None,
        "not asked for"
    );
    svc.stop().await;

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = calendar_config(dir.path(), FILE_2026);
    cfg.calendar.enabled = false;
    let svc = service(cfg, morning()).await;
    let raw = Raw::connect(svc.listener);
    assert_eq!(
        raw.query_with(&[], true).await.calendar,
        None,
        "a service without the calendar"
    );
    svc.stop().await;
}

/// A local HTTP server answering 404 to everything and counting the connections it gets.
async fn counting_site() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::Relaxed);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            });
        }
    });
    (addr, hits)
}

/// A pending version of `year`.
fn pending(year: i32, reason: &str, cross_check: &str, dates: Vec<NaiveDate>, at: i64) -> CalendarRevisionRow {
    CalendarRevisionRow {
        market: "cna".into(),
        year,
        revision: 1,
        status: "pending".into(),
        source: "sse".into(),
        source_url: format!("https://example.invalid/disclosure/announcement/general/c/c_{year}.shtml"),
        notice_title: format!("关于上海证券交易所{year}年部分节假日休市安排的通知"),
        notice_date: 0,
        content_sha256: "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
        weekend_closures: vec![],
        cross_check: cross_check.into(),
        diff: Diff {
            added: dates.clone(),
            removed: vec![],
        },
        replaced_source: String::new(),
        reason: reason.into(),
        decided_by: String::new(),
        calendar_version: 0,
        created_us: at,
        decided_us: at,
        holidays: dates,
    }
}

fn query(request_id: u64, client: &str, kind: &str, market: &str) -> Vec<u8> {
    QuoteAdminQuery {
        request_id,
        client: client.into(),
        kind: kind.into(),
        market: market.into(),
    }
    .encode()
    .unwrap()
}

/// `0x1A` from `system`: the status of last year, this year, next year and the years with a
/// pending version, covering the four year states, the pending versions with their dates, the
/// alerts, the emergency changes and the upcoming closures; nothing is fetched. Every refusal is an
/// answer with an error code.
#[tokio::test]
async fn admin_queries_answer_the_calendar_status() {
    let dir = tempfile::tempdir().unwrap();
    let (site, hits) = counting_site().await;
    let mut cfg = calendar_config(dir.path(), FILE_2026);
    // Crawling is on, pointed at the counting server, with the startup run a day away.
    cfg.calendar.crawl = true;
    cfg.calendar.sse_list_url = format!("http://{site}/list/");
    cfg.calendar.sse_base_url = format!("http://{site}");
    cfg.calendar.szse_month_url = format!("http://{site}/szse?month={{month}}");
    cfg.calendar.startup_delay_s = 86_400;
    // 2027 waits for SZSE; 2028 waits for an administrator (SZSE differs).
    std::fs::create_dir_all(&cfg.quote.data_dir).unwrap();
    let (store, rt) = Store::open(&cfg.database, Arc::new(QuoteMetrics::default()), None)
        .await
        .unwrap();
    let y2027: Vec<NaiveDate> = FILE_2027.lines().map(|l| l.parse().unwrap()).collect();
    store.calendar_revision(pending(
        2027,
        "waiting_szse",
        "szse_unpublished",
        y2027,
        morning() - 3_600_000_000,
    ));
    store.calendar_revision(pending(
        2028,
        "szse_mismatch",
        "szse_mismatch",
        vec![d(2028, 1, 3)],
        morning() - 1_800_000_000,
    ));
    assert!(store.flush(WAIT).await);
    assert!(rt.close(&store, WAIT).await);

    let svc = service(cfg, morning()).await;
    assert_eq!(close_day(svc.admin, "2026-11-20").await, 2);
    let raw = Raw::connect(svc.listener);
    let answer = raw.admin(query(41, "system", "calendar_status", "cna")).await;
    assert_eq!((answer.request_id, answer.error.clone()), (41, None));
    let s = answer.result.unwrap();
    assert_eq!((s.market.as_str(), s.enabled, s.calendar_version), ("cna", true, 2));
    let years: Vec<(i32, YearState)> = s.years.iter().map(|y| (y.year, y.state)).collect();
    assert_eq!(
        years,
        [
            (2025, YearState::Missing),
            (2026, YearState::Applied),
            (2027, YearState::WaitingSzse),
            (2028, YearState::PendingAdmin)
        ]
    );
    let y2026 = &s.years[1];
    assert_eq!(
        (y2026.source.as_deref(), y2026.holiday_count, y2026.revision),
        (Some("file"), Some(19), Some(1))
    );
    assert_eq!(s.years[2].provisional, vec![d(2027, 1, 1)]);
    let p: Vec<(i32, &str, &str, usize)> = s
        .pending
        .iter()
        .map(|p| (p.year, p.reason.as_str(), p.cross_check.as_str(), p.added.len()))
        .collect();
    assert_eq!(
        p,
        [
            (2027, "waiting_szse", "szse_unpublished", 17),
            (2028, "szse_mismatch", "szse_mismatch", 1)
        ]
    );
    assert_eq!(s.pending[1].added, vec![d(2028, 1, 3)]);
    let alerts: Vec<(&str, &str)> = s.alerts.iter().map(|a| (a.event.as_str(), a.level.as_str())).collect();
    for a in [("calendar.mismatch", "error"), ("calendar.pending", "warn")] {
        assert!(alerts.contains(&a), "{a:?} in {alerts:?}");
    }
    assert_eq!(s.overrides.len(), 1);
    assert_eq!(
        (
            s.overrides[0].date,
            s.overrides[0].closed,
            s.overrides[0].actor.as_str()
        ),
        (d(2026, 11, 20), true, "ops")
    );
    assert_eq!(s.upcoming_holidays[..2], [d(2026, 11, 20), d(2027, 1, 1)]);
    assert_eq!(s.last_run, None);
    assert!(s.next_run_us.is_some(), "crawling is on");
    // The admin interface agrees (it lists every year; here the same ones).
    let v = get_json(svc.admin, "/admin/calendar").await;
    assert_eq!(
        (v["calendar_version"].clone(), v["years"].clone(), v["pending"].clone()),
        (json!(2), json!(s.years), json!(s.pending))
    );

    // Refusals, each an answer with the query's request_id.
    let kind = [PayloadKind::QuoteAdminQuery.as_u8()];
    for (payload, code, request_id) in [
        (query(42, "intruder", "calendar_status", "cna"), ERROR_NOT_ALLOWED, 42),
        (query(43, "system", "position_status", "cna"), ERROR_UNKNOWN_KIND, 43),
        (query(44, "system", "calendar_status", "fx"), ERROR_INVALID, 44),
        (query(45, "sys tem", "calendar_status", "cna"), ERROR_INVALID, 45),
        (
            [&kind[..], &br#"{"request_id":46,"client":"system"}"#[..]].concat(),
            ERROR_INVALID,
            46,
        ),
        ([&kind[..], &b"not json"[..]].concat(), ERROR_INVALID, 0),
    ] {
        let a = raw.admin(payload).await;
        assert_eq!(
            (a.request_id, a.result.is_none(), a.error.map(|e| e.code)),
            (request_id, true, Some(code.to_string()))
        );
    }
    // A kind byte the service does not know is still an envelope error.
    let err = raw.request(vec![0x1B, b'{', b'}']).await.unwrap_err();
    assert!(err.to_string().contains("server ERR"), "{err}");
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for line in [
        "kunlun_quote_admin_queries_total{outcome=\"ok\"} 1",
        "kunlun_quote_admin_queries_total{outcome=\"not_allowed\"} 1",
        "kunlun_quote_admin_queries_total{outcome=\"unknown_kind\"} 1",
        "kunlun_quote_admin_queries_total{outcome=\"invalid\"} 4",
    ] {
        assert!(metrics.contains(line), "{line}\n{metrics}");
    }
    // Read only: nothing was fetched and no run started.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hits.load(Ordering::Relaxed), 0, "no request to the sites");
    assert_eq!(get_json(svc.admin, "/admin/calendar").await["last_run"], Value::Null);
    svc.stop().await;

    // Admin queries off, then the calendar off: `disabled`.
    for (admin_query, calendar) in [(false, true), (true, false)] {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = calendar_config(dir.path(), FILE_2026);
        cfg.admin_query.enabled = admin_query;
        cfg.calendar.enabled = calendar;
        let svc = service(cfg, morning()).await;
        let raw = Raw::connect(svc.listener);
        let a = raw.admin(query(7, "system", "calendar_status", "cna")).await;
        assert_eq!(
            (a.request_id, a.error.map(|e| e.code)),
            (7, Some(ERROR_DISABLED.to_string())),
            "admin_query={admin_query} calendar={calendar}"
        );
        svc.stop().await;
    }
}
