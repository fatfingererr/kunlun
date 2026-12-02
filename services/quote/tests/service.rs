//! The quote service over its listener: subscriptions, fetches and pushes, catch-up, refusals,
//! queries and the administration interface. The source is scripted (synthetic answers of the
//! K-line endpoint); the clock starts at a chosen Shanghai time and runs in real time.

mod common;

use std::sync::Arc;

use common::*;
use kunlun_common::quote::client::SubscriptionEvent;
use kunlun_common::quote::sub::{ControlOp, MarketEvent, QuoteRefusal};
use kunlun_common::quote::QuoteStatus;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;

fn source(clock: &Clock) -> Arc<ScriptedBars> {
    Arc::new(ScriptedBars::new(clock.clone(), synthetic))
}

/// Subscribe, the first fetch at once, its bars pushed; a second subscriber of the same symbol
/// gets the current bar from the answer and causes no fetch.
#[tokio::test]
async fn subscribe_fetch_and_push() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(config(dir.path()), clock.clone(), source(&clock)).await;
    let (client, mut rx, tasks) = subscriber("order-cna", svc.listener);
    client.set_desired(desired(&[("600519", None)]));
    let ack = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Ack(a) => Some(a.clone()),
        _ => None,
    })
    .await;
    assert_eq!((ack.op, ack.active.clone()), (ControlOp::Sync, vec![sym("600519")]));
    assert_eq!(ack.schedules.len(), 1);
    assert_eq!(ack.schedules[0].cycle_s, 300);
    // The first fetch asks for a day of bars and pushes them.
    let events = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Events(ev) if !bar_keys(ev).is_empty() => Some(ev.clone()),
        _ => None,
    })
    .await;
    let keys = bar_keys(&events);
    assert_eq!(keys.len(), 48, "initial_bars");
    let last = keys.last().unwrap();
    assert_eq!(
        (last.1, last.2, last.3),
        (sh(2026, 11, 2, 10, 5, 0), 1, false),
        "the bar in progress"
    );
    let done = &keys[keys.len() - 2];
    assert_eq!(
        (done.1, done.3),
        (sh(2026, 11, 2, 10, 0, 0), true),
        "complete 30 s after its end"
    );
    let calls = svc.source.calls_for("600519");
    assert_eq!((calls.len(), calls[0].req.datalen), (1, 48));
    // The snapshot of the query path.
    let v = get_json(svc.admin, "/admin/snapshot?symbol=600519").await;
    let q = &v["quotes"][0];
    assert_eq!(q["last"], close_of(sh(2026, 11, 2, 10, 5, 0)));
    assert_eq!(
        q["prev_close"],
        close_of(sh(2026, 10, 30, 15, 0, 0)),
        "the previous trading day's 15:00 bar"
    );
    assert_eq!(q["status"], "normal");
    assert_eq!(q["bar_final"], false);
    assert!(q["fresh_until_us"].as_i64().unwrap() > clock.now_us());
    // A second subscriber: the answer carries the newest bar; nothing is fetched for it.
    let (c2, mut rx2, t2) = subscriber("position", svc.listener);
    c2.set_desired(desired(&[("600519", None)]));
    let catch_up = next_matching(&mut rx2, |e| match e {
        SubscriptionEvent::Events(ev) if !bar_keys(ev).is_empty() => Some(ev.clone()),
        _ => None,
    })
    .await;
    assert_eq!(bar_keys(&catch_up).len(), 1, "without since_us only the newest bar");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(svc.source.calls_for("600519").len(), 1);
    let subs = get_json(svc.admin, "/admin/subscriptions").await;
    let entry = subs["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["symbol"] == "600519")
        .unwrap()
        .clone();
    assert_eq!(entry["subscribers"], serde_json::json!(["order-cna", "position"]));
    for t in tasks.into_iter().chain(t2) {
        t.abort();
    }
    svc.stop().await;
}

/// A subscriber that disconnects keeps its subscriptions and they are still fetched; its next
/// start declares a smaller set and the rest is removed.
#[tokio::test]
async fn subscriptions_survive_a_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::starting_at(sh(2026, 11, 2, 9, 35, 20));
    let svc = start(config(dir.path()), clock.clone(), source(&clock)).await;
    let mut sub = Detached::start("order-cna", svc.listener);
    sub.client.set_desired(desired(&[("600519", None), ("000001", None)]));
    let first = next_matching(&mut sub.rx, |e| match e {
        SubscriptionEvent::Ack(a) => Some(a.clone()),
        _ => None,
    })
    .await;
    let epoch = first.server_epoch;
    eventually("both first fetches", || async { svc.source.calls().len() >= 2 }).await;
    // The subscriber goes away without unsubscribing (its process dies).
    sub.kill();
    let admin = svc.admin;
    eventually("the subscriber to show offline", || async move {
        let v = get_json(admin, "/admin/subscriptions").await;
        v["subscribers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "order-cna" && s["online"] == false)
    })
    .await;
    let v = get_json(svc.admin, "/admin/subscriptions").await;
    let me = v["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "order-cna")
        .unwrap()
        .clone();
    assert_eq!(me["count"], 2, "a disconnect is not a removal");
    assert!(
        clock.now_us() < sh(2026, 11, 2, 9, 35, 30),
        "the round has not started yet"
    );
    assert_eq!(svc.source.calls_for("000001").len(), 1);
    // The 09:35:30 round still fetches them.
    let src = svc.source.clone();
    eventually("the round after the disconnect", || {
        let src = src.clone();
        async move { src.calls_for("000001").len() >= 2 }
    })
    .await;
    // The subscriber starts again and declares only 600519.
    let (client, mut rx, tasks) = subscriber("order-cna", svc.listener);
    client.set_desired(desired(&[("600519", None)]));
    let ack = next_matching(&mut rx, |e| match e {
        SubscriptionEvent::Ack(a) => Some(a.clone()),
        _ => None,
    })
    .await;
    assert_eq!(ack.server_epoch, epoch);
    assert_eq!(ack.removed, vec![sym("000001")]);
    assert_eq!(ack.active, vec![sym("600519")]);
    let sched = get_json(svc.admin, "/admin/schedule").await;
    let s1 = sched["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["symbol"] == "000001")
        .unwrap()
        .clone();
    assert_eq!(
        s1["active"], false,
        "nobody needs it any more: not fetched from the next round on"
    );
    assert_eq!(sched["active"], 1);
    for t in tasks {
        t.abort();
    }
    svc.stop().await;
}

/// Refusals, item verdicts, `list`, idempotent `add`, and queries that never subscribe.
#[tokio::test]
async fn refusals_list_and_queries() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(config(dir.path()), clock.clone(), source(&clock)).await;
    let mut raw = Raw::connect(svc.listener);
    // A name off the allowlist changes nothing.
    let ack = raw
        .control("ordre", 1, ControlOp::Sync, vec![item("600519", None)])
        .await;
    assert_eq!(ack.refusal(), Some(QuoteRefusal::SubscriberNotAllowed));
    assert!(ack.active.is_empty());
    let subs = get_json(svc.admin, "/admin/subscriptions").await;
    assert!(subs["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["name"] != "ordre"));
    // Item verdicts.
    let fx = kunlun_common::quote::sub::SubItem {
        market: 1,
        symbol: "EURUSD".into(),
        since_us: None,
    };
    let ack = raw
        .control(
            "gateway",
            1,
            ControlOp::Add,
            vec![item("600519", None), item("699999", None), fx, item("60051", None)],
        )
        .await;
    assert_eq!(ack.active, vec![sym("600519")]);
    assert_eq!(ack.unknown, vec![sym("699999")]);
    let codes: Vec<u32> = ack.rejected.iter().map(|r| r.code).collect();
    assert_eq!(codes, vec![4007, 4006]);
    assert_eq!(ack.next_push_seq, 1);
    // The first fetch is pushed.
    let batch = raw.next_push().await;
    assert_eq!(batch.push_seq, 1);
    assert!(matches!(&batch.events[0], MarketEvent::Cna(u) if u.symbol == "600519" && u.source == "scripted"));
    // list changes nothing; add is idempotent.
    let ack = raw.control("gateway", 1, ControlOp::List, vec![]).await;
    assert_eq!(ack.active, vec![sym("600519")]);
    let ack = raw
        .control("gateway", 1, ControlOp::Add, vec![item("600519", None)])
        .await;
    assert_eq!(ack.active, vec![sym("600519")]);
    assert_eq!(ack.next_push_seq, 2);
    // Queries: data, nothing, unknown; never a subscription.
    let resp = raw.query(&[sym("600519"), sym("000001"), sym("699999")]).await;
    assert_eq!(resp.quotes.len(), 1);
    assert_eq!(resp.quotes[0].status, QuoteStatus::Normal);
    assert!(resp.quotes[0].fresh_until_us.is_some());
    assert_eq!(resp.not_subscribed, vec![sym("000001")]);
    assert_eq!(resp.unknown, vec![sym("699999")]);
    let sched = get_json(svc.admin, "/admin/schedule").await;
    assert!(
        sched["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["symbol"] != "000001"),
        "a query never subscribes"
    );
    // Without subscribers the last known value is stale and not vouched for.
    let ack = raw
        .control("gateway", 1, ControlOp::Remove, vec![item("600519", None)])
        .await;
    assert!(ack.active.is_empty());
    let resp = raw.query(&[sym("600519")]).await;
    assert_eq!(resp.quotes[0].status, QuoteStatus::Stale);
    assert_eq!(resp.quotes[0].fresh_until_us, None);
    // A malformed control request is answered with 4006.
    let reply = raw
        .request(b"\x15{\"request_id\":77,\"subscriber\":\"gateway\"".to_vec())
        .await
        .unwrap();
    let ack = kunlun_common::quote::sub::QuoteControlAck::decode(&reply).unwrap();
    assert_eq!((ack.request_id, ack.refusal()), (0, Some(QuoteRefusal::InvalidControl)));
    let reply = raw
        .request(b"\x15{\"request_id\":78,\"subscriber\":\"\",\"instance\":1,\"op\":\"add\"}".to_vec())
        .await
        .unwrap();
    let ack = kunlun_common::quote::sub::QuoteControlAck::decode(&reply).unwrap();
    assert_eq!(
        (ack.request_id, ack.refusal()),
        (78, Some(QuoteRefusal::InvalidControl))
    );
    // Another payload kind is refused at the envelope level.
    assert!(raw.request(b"\x10hello".to_vec()).await.is_err());
    svc.stop().await;
}

/// A lost push is repaired by the catch-up of the next sync; numbering continues; a catch-up
/// over the limit is truncated.
#[tokio::test]
async fn a_gap_is_filled_by_catch_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.hub.max_catch_up_bars = 10;
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(cfg, clock.clone(), source(&clock)).await;
    let mut raw = Raw::connect(svc.listener);
    let ack = raw
        .control("position", 7, ControlOp::Sync, vec![item("600519", None)])
        .await;
    assert_eq!(ack.next_push_seq, 1);
    // The first fetch's push is "lost": its bars are only known here.
    let lost = raw.next_push().await;
    assert_eq!(lost.push_seq, 1);
    let lost_keys = bar_keys(&lost.events);
    // The subscriber syncs from the last bar it had (09:55).
    let since = sh(2026, 11, 2, 9, 55, 0);
    let ack = raw
        .control("position", 7, ControlOp::Sync, vec![item("600519", Some(since))])
        .await;
    assert_eq!(ack.next_push_seq, 2, "numbering continues after the lost batch");
    let want: Vec<_> = lost_keys.iter().filter(|k| k.1 > since).cloned().collect();
    assert_eq!(bar_keys(&ack.catch_up), want);
    assert_eq!(want.len(), 2, "10:00 and the forming 10:05");
    assert!(!ack.truncated);
    assert_eq!(ack.snapshots.len(), 1);
    // Over the limit: the oldest bars, truncated.
    let ack = raw
        .control("position", 7, ControlOp::Sync, vec![item("600519", Some(0))])
        .await;
    let keys = bar_keys(&ack.catch_up);
    assert!(ack.truncated);
    assert_eq!(keys.len(), 10);
    assert_eq!(keys, lost_keys[..10].to_vec());
    svc.stop().await;
}

/// The administration interface.
#[tokio::test]
async fn admin_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(config(dir.path()), clock.clone(), source(&clock)).await;
    let a = svc.admin;
    assert_eq!(get(a, "/health").await, (200, "ok\n".to_string()));
    let ready = get_json(a, "/ready").await;
    assert_eq!(ready["ready"], true);
    let mut raw = Raw::connect(svc.listener);
    raw.control("order-cna", 3, ControlOp::Sync, vec![item("600519", None)])
        .await;
    raw.next_push().await;
    eventually("the push to be counted", || async move {
        get(a, "/metrics")
            .await
            .1
            .contains("kunlun_quote_push_total{subscriber=\"order-cna\"} 1")
    })
    .await;
    let (status, metrics) = get(a, "/metrics").await;
    assert_eq!(status, 200);
    for needle in [
        "kunlun_quote_ready 1",
        "kunlun_quote_server_epoch 1",
        "kunlun_quote_fetch_total{market=\"cna\",outcome=\"ok\"} 1",
        "kunlun_quote_subscriptions{subscriber=\"order-cna\"} 1",
        "kunlun_quote_subscriber_online{subscriber=\"order-cna\"} 1",
        "kunlun_quote_orphan_subscriptions{subscriber=\"order-cna\"} 0",
        "kunlun_quote_active_symbols{market=\"cna\"} 1",
        "kunlun_quote_effective_cycle_s{market=\"cna\"} 300",
        "kunlun_quote_breaker_open{market=\"cna\"} 0",
        "kunlun_quote_push_total{subscriber=\"order-cna\"} 1",
        "kunlun_quote_bars_new_total 48",
        "kunlun_quote_controls_total{op=\"sync\"} 1",
    ] {
        assert!(metrics.contains(needle), "{needle}\n{metrics}");
    }
    let subs = get_json(a, "/admin/subscriptions").await;
    let me = subs["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "order-cna")
        .unwrap()
        .clone();
    assert_eq!(
        (me["online"].clone(), me["count"].clone(), me["next_push_seq"].clone()),
        (serde_json::json!(true), serde_json::json!(1), serde_json::json!(2))
    );
    assert_eq!(me["symbols"][0]["symbol"], "600519");
    assert_eq!(subs["server_epoch"], 1);
    let orphans = get_json(a, "/admin/subscriptions?orphans=1").await;
    assert_eq!(orphans["subscribers"], serde_json::json!([]));
    let sched = get_json(a, "/admin/schedule").await;
    assert_eq!(
        (sched["market"].clone(), sched["state"].clone(), sched["active"].clone()),
        (
            serde_json::json!("cna"),
            serde_json::json!("open"),
            serde_json::json!(1)
        )
    );
    assert_eq!(sched["next_round"]["at"], "10:05:30");
    assert_eq!(sched["symbols"][0]["fetches"], 1);
    let src = get_json(a, "/admin/source").await;
    let only = &src["sources"][0];
    assert_eq!(
        (
            only["name"].clone(),
            only["breaker"]["state"].clone(),
            src["active"].clone()
        ),
        (
            serde_json::json!("scripted"),
            serde_json::json!("closed"),
            serde_json::json!("scripted")
        )
    );
    assert_eq!(src["sources"].as_array().unwrap().len(), 1, "no fallback configured");
    assert!(
        only["clock_skew_ms"].as_i64().unwrap().abs() < 1_000,
        "the scripted source answers with the service's clock"
    );
    let bars = get_json(a, "/admin/bars?symbol=600519&day=20261102").await;
    assert_eq!(bars["bars"].as_array().unwrap().len(), 7, "09:35 to the forming 10:05");
    assert_eq!(bars["bars"][0]["local"], "2026-11-02 09:35:00");
    assert_eq!(bars["bars"][0]["rev"], 1);
    assert_eq!(get(a, "/admin/bars?symbol=000001").await.0, 404);
    assert_eq!(get(a, "/admin/bars").await.0, 400);
    assert_eq!(get(a, "/admin/bars?symbol=600519&day=2026").await.0, 400);
    assert_eq!(get(a, "/admin/schedule?market=fx").await.0, 404);
    assert_eq!(get(a, "/admin/schedule?market=nyse").await.0, 400);
    assert_eq!(get(a, "/admin/snapshot").await.0, 400);
    let snap = get_json(a, "/admin/snapshot?symbol=600519").await;
    assert_eq!(snap["quotes"][0]["symbol"], "600519");
    assert_eq!(get(a, "/nope").await.0, 404);
    assert_eq!(post(a, "/admin/schedule").await.0, 404);
    // An operator removes the subscription.
    let (status, body) = post(a, "/admin/subscriptions/remove?subscriber=order-cna&symbol=600519").await;
    assert_eq!(status, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["removed"][0]["symbol"], "600519");
    assert_eq!(v["inactive"][0]["symbol"], "600519");
    assert_eq!(post(a, "/admin/subscriptions/remove?subscriber=nobody").await.0, 404);
    assert_eq!(post(a, "/admin/subscriptions/remove").await.0, 400);
    let sched = get_json(a, "/admin/schedule").await;
    assert_eq!(sched["active"], 0);
    let (_, metrics) = get(a, "/metrics").await;
    assert!(metrics.contains("kunlun_quote_admin_removed_total 1"), "{metrics}");
    let report = svc.stop().await;
    assert!(report.admin_stopped);
    assert_eq!(report.tasks_stopped, 1);
}

/// A planned stop announces itself to every session after what was already queued.
#[tokio::test]
async fn a_planned_stop_is_announced() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start(config(dir.path()), clock.clone(), source(&clock)).await;
    let mut raw = Raw::connect(svc.listener);
    raw.control("gateway", 1, ControlOp::Sync, vec![item("600519", None)])
        .await;
    raw.next_push().await;
    let stopping = tokio::spawn(svc.stop());
    let last = raw.next_push().await;
    assert_eq!(
        last.events,
        vec![MarketEvent::notice(kunlun_common::quote::sub::Notice::ShuttingDown)]
    );
    assert_eq!(last.push_seq, 2);
    stopping.await.unwrap();
}
