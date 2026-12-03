//! K30 end to end: the account executable with mock dispatch (K4), order (K5), system (K7), and
//! kunlun-quote (K30) endpoints, its queue clock moved with a clock file, and `[calendar] source =
//! "quote"`.
//!
//! Covers: the subscription (`account`, no symbol, `features: ["calendar"]`); kunlun-quote without
//! a calendar leaves the holiday file in force; a pushed calendar closing New Year's Day 2027
//! moves the order queued for its 09:29 release to 2027-01-04 with `'A'`, nothing is released on
//! New Year's Day, and the calendar is cached; a restart while kunlun-quote is down starts from
//! the cache; a refusal (E2207) keeps the cache; kunlun-quote's calendar then wins even with a
//! lower version.

mod support;

use std::path::Path;
use std::time::Duration;

use chrono::NaiveDate;
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::trading_calendar::{sha256_of, CalendarSnapshot};
use kunlun_common::order_types::OrdStatus;
use kunlun_common::quote::sub::{ControlOp, FEATURE_CALENDAR};
use kunlun_common::wire::client::OrderStatus;
use kunlun_common::wire::link::{DownBody, LinkDown, Target};
use kunlun_common::wire::order::{OrderNew, OrderRequest};
use serde_json::{json, Value};

use support::*;

/// New Year's Eve 2026 (a Thursday), 20:00 in Shanghai.
const NEW_YEARS_EVE: &str = "2026-12-31T20:00:00+08:00";

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// A calendar of kunlun-quote covering 2026 with the National Day week, plus `provisional`.
fn calendar(version: u64, provisional: Vec<NaiveDate>) -> CalendarSnapshot {
    let holidays = vec![
        d(2026, 10, 1),
        d(2026, 10, 2),
        d(2026, 10, 5),
        d(2026, 10, 6),
        d(2026, 10, 7),
    ];
    CalendarSnapshot {
        market: "cna".into(),
        version,
        sha256: sha256_of(&holidays, &provisional),
        years: vec![2026],
        holidays,
        provisional,
        overrides: vec![],
        as_of_us: 1_793_930_112_000_000,
    }
}

/// The queue with the A-share schedule and the holiday file `holidays.txt` next to the config,
/// following the calendar of kunlun-quote at `quote_port`.
fn with_calendar(quote_port: u16) -> impl FnOnce(String) -> String {
    move |t| {
        format!(
            "{t}\n[offhours_queue]\nenabled = true\ntick_ms = 100\n\n[offhours_queue.markets.cna]\nenabled = true\nholidays_file = \"holidays.txt\"\n\n[calendar]\nsource = \"quote\"\nquote_addr = \"127.0.0.1:{quote_port}\"\nresync_ms = 500\nrequest_timeout_ms = 1000\n\n[redundant_channel.overrides.account_quote]\nslot_count = 1\n"
        )
    }
}

/// The holiday file: 2026's National Day week and one 2027 date the calendars here do not cover.
fn write_holidays(dir: &Path) {
    std::fs::write(
        dir.join("holidays.txt"),
        "2026-10-01\n2026-10-02\n2026-10-05\n2026-10-06\n2026-10-07\n2027-02-08\n",
    )
    .unwrap();
}

fn cache(dir: &Path) -> CalendarCache {
    CalendarCache::new(dir.join("data").join("calendar"))
}

fn cna(summary: &Value) -> Value {
    summary["offhours_queue"]["markets"]["cna"].clone()
}

fn status_of(d: &LinkDown, pred: impl Fn(&OrderStatus) -> bool) -> Option<OrderStatus> {
    match &d.body {
        DownBody::OrderStatus(s) if pred(s) => Some(s.clone()),
        _ => None,
    }
}

/// Queue a day limit order and return its queued status.
async fn queue(dispatch: &FakeDispatch, client_ref: u32) -> OrderStatus {
    dispatch
        .new_order(7, limit_order(fa(1), client_ref, "600519", 100, 168_800, 2))
        .await;
    let m = dispatch
        .expect(|d| status_of(d, |s| s.client_ref == client_ref).is_some())
        .await;
    let s = status_of(&m, |_| true).unwrap();
    assert_eq!(
        (m.target, s.ord_status, s.reject_code),
        (Target::Session(7), OrdStatus::PendingNew, 0),
        "{}",
        s.text
    );
    s
}

async fn next_new(order: &FakeOrder) -> OrderNew {
    match order.next().await {
        OrderRequest::New(n) => n,
        other => panic!("expected a new order, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_calendar_from_quote_moves_queued_orders_off_a_closed_day_and_is_cached() {
    let tmp = tempfile::tempdir().unwrap();
    write_holidays(tmp.path());
    let clock = QueueClock::new(tmp.path(), NEW_YEARS_EVE);
    let system = FakeSystem::start(80_000, 1_000).await;
    let order = FakeOrder::start().await;
    // kunlun-quote has no calendar yet (version 0): its answers carry none.
    let quote = FakeQuote::start(None).await;
    let acct =
        AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_calendar(quote.port), &clock).await;

    // K30: subscriber account, no symbol, the calendar feature.
    let first = quote.wait_controls(1).await.remove(0);
    assert_eq!(
        (first.subscriber.as_str(), first.op, first.items.len()),
        ("account", ControlOp::Sync, 0)
    );
    assert_eq!(first.features, [FEATURE_CALENDAR]);
    let s = acct
        .wait_summary("the K30 link up", |s| cna(s)["holidays"]["calendar"]["link_up"] == true)
        .await;
    assert_eq!(
        cna(&s)["holidays"]["calendar"],
        json!({ "version": null, "sha256": null, "years": [], "origin": "file", "link_up": true, "as_of_us": null })
    );
    assert_eq!(
        (
            cna(&s)["holidays"]["source"].as_str(),
            cna(&s)["holidays"]["count"].as_u64()
        ),
        (Some("loaded"), Some(6))
    );
    assert_eq!(
        (
            s["counters"]["calendar_version"].as_u64(),
            s["counters"]["calendar_link_up"].as_u64()
        ),
        (Some(0), Some(1))
    );
    assert!(acct.log().contains("account.calendar: waiting"), "{}", acct.log());

    // The holiday file knows nothing of New Year's Day 2027: the order waits for its 09:29.
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    let x = queue(&dispatch, 1).await;
    assert_eq!(x.text, "queued release_at=2027-01-01T09:29:00+08:00 day=20270101");

    // kunlun-quote's calendar arrives, New Year's Day provisionally closed: the order moves to
    // Monday, told to every session of the account.
    let v3 = calendar(3, vec![d(2027, 1, 1)]);
    quote.push_calendar(v3.clone()).await;
    let m = dispatch
        .expect(|d| status_of(d, |s| s.order_id == x.order_id && s.client_ref == 0).is_some())
        .await;
    let moved = status_of(&m, |_| true).unwrap();
    assert_eq!(
        (m.target, moved.ord_status),
        (Target::Account(fa(1)), OrdStatus::PendingNew)
    );
    assert_eq!(moved.text, "queued release_at=2027-01-04T09:29:00+08:00 day=20270104");
    let s = acct
        .wait_summary("calendar version 3", |s| s["counters"]["calendar_version"] == 3)
        .await;
    let h = cna(&s)["holidays"].clone();
    assert_eq!(
        (h["source"].as_str(), h["count"].as_u64()),
        (Some("quote"), Some(7)),
        "five dates, the provisional day, and the file's 2027 date: {h}"
    );
    assert_eq!(
        h["calendar"],
        json!({ "version": 3, "sha256": v3.sha256, "years": [2026], "origin": "quote", "link_up": true, "as_of_us": v3.as_of_us })
    );
    assert_eq!(cna(&s)["next_release"], "2027-01-04T09:29:00+08:00");
    assert_eq!(
        acct.queue().await["entries"][0]["release_at"],
        "2027-01-04T09:29:00+08:00"
    );
    assert_eq!(cache(tmp.path()).read(), Ok(Some(v3)), "cached");
    assert!(cache(tmp.path()).generated_path().exists());

    // New Year's Day 09:29: nothing reaches order.
    clock.set("2027-01-01T09:29:00+08:00");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(order.try_next().is_none(), "nothing is released on New Year's Day");
    assert_eq!(acct.queue().await["count"], 1);

    // Monday 09:29: the order leaves.
    clock.set("2027-01-04T09:29:00+08:00");
    assert_eq!(next_new(&order).await.order_id, x.order_id);
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_without_quote_uses_the_cache_until_quote_answers() {
    let tmp = tempfile::tempdir().unwrap();
    write_holidays(tmp.path());
    let clock = QueueClock::new(tmp.path(), NEW_YEARS_EVE);
    let system = FakeSystem::start(81_000, 1_000).await;
    let order = FakeOrder::start().await;
    let v3 = calendar(3, vec![d(2027, 1, 1)]);
    let quote = FakeQuote::start(Some(v3.clone())).await;
    let port = quote.port;
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_calendar(port), &clock).await;
    // The calendar comes with the first answer and is cached.
    acct.wait_summary("calendar version 3", |s| s["counters"]["calendar_version"] == 3)
        .await;
    let wait = tokio::time::Instant::now() + WAIT;
    while cache(tmp.path()).read() != Ok(Some(v3.clone())) {
        assert!(tokio::time::Instant::now() < wait, "the calendar was not cached");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    acct.kill().await;
    quote.stop().await;

    // kunlun-quote is down: the cache decides from the start.
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_calendar(port), &clock).await;
    let s = acct.summary().await;
    assert_eq!(cna(&s)["holidays"]["source"], "quote");
    assert_eq!(cna(&s)["holidays"]["calendar"]["origin"], "cache");
    assert_eq!(cna(&s)["holidays"]["calendar"]["version"], 3);
    assert_eq!(cna(&s)["holidays"]["calendar"]["link_up"], false);
    assert_eq!(
        (
            s["counters"]["calendar_version"].as_u64(),
            s["counters"]["calendar_link_up"].as_u64()
        ),
        (Some(3), Some(0))
    );
    assert!(
        acct.log().contains("account.calendar: loaded origin=cache version=3"),
        "{}",
        acct.log()
    );
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    let x = queue(&dispatch, 1).await;
    assert_eq!(
        x.text, "queued release_at=2027-01-04T09:29:00+08:00 day=20270104",
        "the cached provisional day"
    );

    // kunlun-quote is back but refuses the subscriber (E2207): the cache stays in force.
    let quote = FakeQuote::start_on(port, Some(calendar(1, vec![])), true).await;
    quote.wait_controls(1).await;
    let wait = tokio::time::Instant::now() + WAIT;
    while !acct
        .log()
        .contains("account.calendar: request.refused subscriber=account code=2207")
    {
        assert!(tokio::time::Instant::now() < wait, "no refusal logged\n{}", acct.log());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = acct.summary().await;
    assert_eq!(
        (
            cna(&s)["holidays"]["calendar"]["origin"].as_str(),
            cna(&s)["holidays"]["calendar"]["link_up"].as_bool()
        ),
        (Some("cache"), Some(false))
    );
    assert_eq!(s["counters"]["calendar_link_up"], 0);

    // Allowed again, with a rebuilt calendar of a lower version and no provisional day: it wins.
    quote.answer_with(false, Some(calendar(1, vec![])));
    let s = acct
        .wait_summary("calendar version 1", |s| s["counters"]["calendar_version"] == 1)
        .await;
    assert_eq!(
        (
            cna(&s)["holidays"]["calendar"]["origin"].as_str(),
            cna(&s)["holidays"]["calendar"]["link_up"].as_bool()
        ),
        (Some("quote"), Some(true))
    );
    assert!(
        acct.log()
            .contains("account.calendar: version.regressed from=3 from.origin=cache to=1"),
        "{}",
        acct.log()
    );
    // The cache file is written after the calendar takes effect.
    let wait = tokio::time::Instant::now() + WAIT;
    while cache(tmp.path()).read() != Ok(Some(calendar(1, vec![]))) {
        assert!(tokio::time::Instant::now() < wait, "the calendar was not cached");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        cna(&s)["next_release"],
        "2027-01-01T09:29:00+08:00",
        "without the provisional day New Year's Day trades"
    );
    acct.kill().await;
}
