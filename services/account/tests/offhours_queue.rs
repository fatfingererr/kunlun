//! Off-hours queue end to end: the account executable with mock dispatch (K4), order (K5), and
//! system (K7) endpoints, its queue clock moved through the A-share schedule with a clock file
//! (`KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE`). Queue, cancel in the queue, release before the open,
//! restarts, a release waiting for the order link or a halt, and expiry.

mod support;

use std::time::Duration;

use kunlun_common::clordid::{decode, ClOrdIdKind};
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::{OrdStatus, TimeInForce};
use kunlun_common::wire::client::OrderStatus;
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::link::{DownBody, LinkDown, Target};
use kunlun_common::wire::order::{OrderNew, OrderRequest};
use serde_json::{json, Value};

use kunlun_account::queue::store::{ReleasingRecord, QUEUE_WAL_FILE};
use kunlun_account::queue::{QueueRecord, QueueStore};

use support::*;

/// A Wednesday evening in Shanghai.
const WEDNESDAY_EVENING: &str = "2026-11-04T20:00:00+08:00";
/// The release of Thursday's A-share window.
const THURSDAY_RELEASE: &str = "2026-11-05T09:29:00+08:00";
/// Service trading day of Thursday's release.
const THURSDAY: u32 = 20_261_105;

/// `[offhours_queue]` with the A-share schedule and `cna` extra keys, appended to the generated `account.toml`.
fn with_queue(cna: &'static str) -> impl FnOnce(String) -> String {
    move |t| format!("{t}\n[offhours_queue]\nenabled = true\n\n[offhours_queue.markets.cna]\nenabled = true\n{cna}\n")
}

/// The order status of `pred`.
fn status_of(d: &LinkDown, pred: impl Fn(&OrderStatus) -> bool) -> Option<OrderStatus> {
    match &d.body {
        DownBody::OrderStatus(s) if pred(s) => Some(s.clone()),
        _ => None,
    }
}

/// The status of the order with `order_id` in `status`, with its target.
async fn order_status(dispatch: &FakeDispatch, order_id: u64, status: OrdStatus) -> (Target, OrderStatus) {
    let d = dispatch
        .expect(|d| status_of(d, |s| s.order_id == order_id && s.ord_status == status).is_some())
        .await;
    let s = status_of(&d, |_| true).unwrap();
    (d.target, s)
}

/// The status answering the new-order request with `client_ref`.
async fn answer(dispatch: &FakeDispatch, client_ref: u32) -> (Target, OrderStatus) {
    let d = dispatch
        .expect(|d| status_of(d, |s| s.client_ref == client_ref).is_some())
        .await;
    let s = status_of(&d, |_| true).unwrap();
    (d.target, s)
}

/// Queue an order and return its queued status.
async fn queue(
    dispatch: &FakeDispatch,
    session: u64,
    fa: kunlun_common::account_id::FullAccount,
    client_ref: u32,
    symbol: &str,
) -> OrderStatus {
    dispatch
        .new_order(session, limit_order(fa, client_ref, symbol, 100, 168_800, 2))
        .await;
    let (target, s) = answer(dispatch, client_ref).await;
    assert_eq!(
        target,
        Target::Session(session),
        "the queued status answers the request"
    );
    assert_eq!((s.ord_status, s.reject_code), (OrdStatus::PendingNew, 0), "{}", s.text);
    s
}

async fn next_new(order: &FakeOrder) -> OrderNew {
    match order.next().await {
        OrderRequest::New(n) => n,
        other => panic!("expected a new order, got {other:?}"),
    }
}

fn assert_clordid(cl: &str, id: u64, day: u32) {
    assert_eq!(
        decode(&test_clordid_key(), cl, day),
        Some((ClOrdIdKind::New, id)),
        "{cl} on {day}"
    );
}

fn cna(summary: &Value) -> Value {
    summary["offhours_queue"]["markets"]["cna"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn off_hours_orders_wait_in_account_and_leave_at_the_release() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = QueueClock::new(tmp.path(), WEDNESDAY_EVENING);
    let system = FakeSystem::start(70_000, 1_000).await;
    let order = FakeOrder::start().await;
    order.reject_symbol("601318");
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    // Wednesday 20:00: three day limit orders wait, with ClOrdIDs of Thursday's permutation.
    let mut queued = Vec::new();
    for (r, sym) in [(1, "600519"), (2, "600519"), (3, "601318")] {
        let s = queue(&dispatch, 7, fa(1), r, sym).await;
        assert_eq!(s.text, "queued release_at=2026-11-05T09:29:00+08:00 day=20261105");
        assert_clordid(&s.client_order_id, s.order_id, THURSDAY);
        queued.push(s);
    }
    assert_eq!(
        queued.iter().map(|s| s.order_id).collect::<Vec<_>>(),
        [70_000, 70_001, 70_002]
    );
    let q = acct.queue().await;
    assert_eq!(q["count"], 3);
    assert_eq!(q["entries"][0]["state"], "queued");
    assert_eq!(q["entries"][0]["release_at"], "2026-11-05T09:29:00+08:00");
    assert_eq!(
        q["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["order_id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [70_000, 70_001, 70_002]
    );
    let orders = acct.orders(fa(1)).await;
    assert_eq!(orders["orders"][0]["ord_status"], json!("PendingNew"));
    assert_eq!(cna(&acct.summary().await)["state"], "queueing");

    // An IOC order is not queued, a replace is refused, a cancel ends the order in the queue.
    let mut ioc = limit_order(fa(1), 4, "600519", 100, 168_800, 2);
    ioc.tif = TimeInForce::Ioc;
    dispatch.new_order(7, ioc).await;
    let (_, s) = answer(&dispatch, 4).await;
    assert_eq!(
        (s.order_id, s.ord_status, s.reject_code),
        (0, OrdStatus::Rejected, RejectCode::MarketHalted.as_u16())
    );
    assert_eq!(s.text, "market closed: only day limit orders are queued");
    dispatch
        .replace(7, fa(1), 5, queued[0].order_id, ReplaceChange::Qty(200))
        .await;
    let rej = dispatch
        .expect(|d| matches!(&d.body, DownBody::Reject(r) if r.client_ref == 5))
        .await;
    let DownBody::Reject(r) = rej.body else { unreachable!() };
    assert_eq!(r.code, RejectCode::ReplaceNotSupported.as_u16());
    dispatch.cancel(7, fa(1), 6, queued[1].order_id).await;
    let (target, s) = order_status(&dispatch, queued[1].order_id, OrdStatus::Canceled).await;
    assert_eq!(
        (target, s.client_ref, s.text.as_str()),
        (Target::Account(fa(1)), 0, "canceled in queue")
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(order.try_next().is_none(), "nothing reaches order before the release");

    // Thursday 09:29: the two left go to order in arrival order, through risk.
    clock.set(THURSDAY_RELEASE);
    let day = acct.service_day().await;
    let first = next_new(&order).await;
    let second = next_new(&order).await;
    assert_eq!(
        (first.order_id, second.order_id),
        (queued[0].order_id, queued[2].order_id)
    );
    assert_clordid(&first.client_order_id, first.order_id, day);
    assert_eq!(
        (first.market, first.symbol.as_str(), first.qty),
        (Some(Market::CnA), "600519", 100)
    );
    // Every session of the account sees the acceptance; order then rejects 601318.
    let (target, s) = order_status(&dispatch, first.order_id, OrdStatus::New).await;
    assert_eq!(
        (target, s.client_ref, s.text.as_str()),
        (Target::Account(fa(1)), 0, "accepted")
    );
    assert_eq!(s.client_order_id, first.client_order_id);
    let (target, s) = order_status(&dispatch, second.order_id, OrdStatus::Rejected).await;
    assert_eq!(
        (target, s.client_ref, s.reject_code),
        (Target::Account(fa(1)), 0, RejectCode::UnknownSymbol.as_u16())
    );
    let summary = acct
        .wait_summary("the end of the release", |s| !cna(s)["last_release"].is_null())
        .await;
    // Both went to order; order's reject of 601318 usually follows the release, and may
    // overtake its acceptance.
    let last = cna(&summary)["last_release"].clone();
    assert_eq!(last["due"], THURSDAY_RELEASE);
    assert_eq!(
        last["released"].as_u64().unwrap() + last["rejected"].as_u64().unwrap(),
        2,
        "{last}"
    );
    assert_eq!(summary["offhours_queue"]["depth"], 0);
    assert_eq!(
        (
            summary["counters"]["queue_accepted"].as_u64(),
            summary["counters"]["queue_canceled"].as_u64()
        ),
        (Some(3), Some(1))
    );

    // The queue is empty inside the direct interval: the next order goes straight to order.
    clock.set("2026-11-05T09:31:00+08:00");
    dispatch
        .new_order(7, limit_order(fa(1), 8, "600519", 100, 168_800, 2))
        .await;
    let direct = next_new(&order).await;
    assert_eq!(direct.market, None);
    let (target, s) = answer(&dispatch, 8).await;
    assert_eq!(
        (target, s.ord_status, s.text.as_str()),
        (Target::Session(7), OrdStatus::New, "accepted")
    );
    assert_clordid(&s.client_order_id, direct.order_id, day);
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_orders_survive_restarts_and_a_release_cut_short_is_sent_again() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = QueueClock::new(tmp.path(), WEDNESDAY_EVENING);
    let system = FakeSystem::start(71_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    let a = queue(&dispatch, 3, fa(2), 1, "600519").await;
    let b = queue(&dispatch, 4, fa(4), 2, "300750").await;
    drop(dispatch);
    acct.kill().await;

    // A restart later in the evening keeps both orders waiting.
    clock.set("2026-11-04T23:00:00+08:00");
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let q = acct.queue().await;
    assert_eq!(q["count"], 2);
    assert_eq!(
        q["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["state"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["queued", "queued"]
    );
    let rec = acct.orders(fa(2)).await["orders"][0].clone();
    assert_eq!(
        (
            rec["ord_status"].as_str(),
            rec["account_wide"].as_bool(),
            rec["client_order_id"].as_str()
        ),
        (Some("PendingNew"), Some(true), Some(a.client_order_id.as_str()))
    );
    acct.kill().await;

    // A release cut short by a stop: the first order's RELEASING record is the last thing stored.
    let store_path = tmp.path().join("data").join("queue").join(QUEUE_WAL_FILE);
    {
        let (store, _) = QueueStore::open(&store_path, true).unwrap();
        store
            .append(&QueueRecord::Releasing(ReleasingRecord {
                order_id: a.order_id,
                at_us: 1,
                ..ReleasingRecord::default()
            }))
            .unwrap();
        store.fsync_if_dirty();
    }
    // Back inside the window: the first order is sent again with its order ID and ClOrdID, then
    // the second follows.
    clock.set("2026-11-05T09:29:20+08:00");
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let first = next_new(&order).await;
    let second = next_new(&order).await;
    assert_eq!(
        (first.order_id, first.client_order_id.as_str()),
        (a.order_id, a.client_order_id.as_str()),
        "the same order ID and ClOrdID"
    );
    assert_eq!(second.order_id, b.order_id);
    assert_clordid(&second.client_order_id, b.order_id, acct.service_day().await);
    let summary = acct
        .wait_summary("the end of the release", |s| !cna(s)["last_release"].is_null())
        .await;
    let last = cna(&summary)["last_release"].clone();
    assert_eq!(
        (last["released"].as_u64(), last["resent"].as_u64()),
        (Some(2), Some(1)),
        "{last}"
    );
    assert_eq!(acct.queue().await["count"], 0);
    for (fa, id) in [(fa(2), a.order_id), (fa(4), b.order_id)] {
        let rec = acct.orders(fa).await["orders"][0].clone();
        assert_eq!(
            (rec["order_id"].as_u64(), rec["ord_status"].as_str()),
            (Some(id), Some("New"))
        );
        assert_ne!(rec["route_endpoint"], 0);
    }
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_release_waits_for_the_order_link_and_expires_at_the_end_of_its_window() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = QueueClock::new(tmp.path(), WEDNESDAY_EVENING);
    let system = FakeSystem::start(72_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    let x = queue(&dispatch, 7, fa(1), 1, "600519").await;

    // The order link is down at the release: nothing is rejected, the release waits.
    order.pause();
    acct.wait_summary("the order link down", |s| s["order_link_up"] == false)
        .await;
    clock.set(THURSDAY_RELEASE);
    let s = acct
        .wait_summary("a blocked release", |s| cna(s)["state"] == "blocked")
        .await;
    assert_eq!(cna(&s)["blocked"], "order_link_down");
    // A new order inside the interval while one waits joins the tail.
    clock.set("2026-11-05T09:31:00+08:00");
    let y = queue(&dispatch, 7, fa(1), 2, "600519").await;
    assert_eq!(y.text, "queued release_at=2026-11-05T09:31:00+08:00 day=20261105");
    order.resume();
    let first = next_new(&order).await;
    let second = next_new(&order).await;
    assert_eq!((first.order_id, second.order_id), (x.order_id, y.order_id));
    order_status(&dispatch, y.order_id, OrdStatus::New).await;

    // Queued Thursday evening for Friday; the order link stays down through Friday's window.
    clock.set("2026-11-05T20:00:00+08:00");
    let z = queue(&dispatch, 7, fa(1), 3, "600519").await;
    assert_eq!(z.text, "queued release_at=2026-11-06T09:29:00+08:00 day=20261106");
    order.pause();
    acct.wait_summary("the order link down", |s| s["order_link_up"] == false)
        .await;
    clock.set("2026-11-06T09:29:00+08:00");
    acct.wait_summary("a blocked release", |s| cna(s)["state"] == "blocked")
        .await;
    clock.set("2026-11-06T14:55:00+08:00");
    let (target, s) = order_status(&dispatch, z.order_id, OrdStatus::Expired).await;
    assert_eq!(
        (target, s.client_ref, s.text.as_str()),
        (Target::Account(fa(1)), 0, "expired in queue: not_released_in_window")
    );
    let summary = acct
        .wait_summary("no entry left", |s| s["offhours_queue"]["depth"] == 0)
        .await;
    assert_eq!(summary["counters"]["queue_expired"], 1);
    assert!(summary["counters"]["queue_release_blocked_ms"].as_u64().unwrap() > 0);
    let rec = acct.orders(fa(1)).await["orders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["order_id"] == z.order_id)
        .cloned()
        .unwrap();
    assert_eq!(rec["ord_status"], json!("Expired"));
    order.resume();
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_operational_halt_refuses_new_orders_and_holds_the_release() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = QueueClock::new(tmp.path(), WEDNESDAY_EVENING);
    let system = FakeSystem::start(73_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    let x = queue(&dispatch, 7, fa(1), 1, "600519").await;

    system
        .push(json!({ "action": "stop_sending", "market": "cna", "reason": "order_stop" }))
        .await;
    assert_eq!(system.next_ready().await, json!({ "action": "ready", "market": "cna" }));
    dispatch
        .new_order(7, limit_order(fa(1), 2, "600519", 100, 168_800, 2))
        .await;
    let (_, s) = answer(&dispatch, 2).await;
    assert_eq!(
        (s.order_id, s.ord_status, s.reject_code, s.text.as_str()),
        (
            0,
            OrdStatus::Rejected,
            RejectCode::MarketHalted.as_u16(),
            "market cna halted"
        )
    );

    clock.set(THURSDAY_RELEASE);
    let s = acct
        .wait_summary("a blocked release", |s| cna(s)["state"] == "blocked")
        .await;
    assert_eq!(cna(&s)["blocked"], "halted");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(order.try_next().is_none());
    system
        .push(json!({ "action": "resume_sending", "market": "cna" }))
        .await;
    assert_eq!(next_new(&order).await.order_id, x.order_id);
    let (target, _) = order_status(&dispatch, x.order_id, OrdStatus::New).await;
    assert_eq!(target, Target::Account(fa(1)));
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_schedule_halt_leaves_the_queue_open_and_operators_steer_it() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = QueueClock::new(tmp.path(), WEDNESDAY_EVENING);
    let system = FakeSystem::start(74_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(""), &clock).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    // system closes the A-share market on its schedule: the queue keeps taking orders.
    system
        .push(json!({ "action": "stop_sending", "market": "cna", "reason": "schedule", "causes": ["schedule"] }))
        .await;
    assert_eq!(system.next_ready().await, json!({ "action": "ready", "market": "cna" }));
    let x = queue(&dispatch, 7, fa(1), 1, "600519").await;
    let summary = acct.summary().await;
    assert_eq!(
        (
            summary["halted"]["cna"].as_bool(),
            summary["halt_causes"]["cna"].clone()
        ),
        (Some(false), json!(["schedule"]))
    );
    assert!(acct.log().contains("schedule.halt.ignored mkt=cna"));

    // Operators: no release outside the direct interval; a bad market is a bad request.
    let (status, body) = acct.http_post("/admin/queue/release?market=cna").await;
    assert_eq!(status, 409, "{body}");
    assert!(body.to_string().contains("outside its direct interval"), "{body}");
    assert_eq!(acct.http_post("/admin/queue/release?market=xx").await.0, 400);
    let (status, body) = acct.http_post("/admin/queue/reload").await;
    assert_eq!((status, body["reloaded"].as_bool()), (200, Some(true)), "{body}");

    // order stops on top of the schedule: an operational halt refuses new orders.
    system.push(json!({ "action": "stop_sending", "market": "cna", "reason": "order_stop", "causes": ["schedule", "order_stop"] })).await;
    assert_eq!(system.next_ready().await, json!({ "action": "ready", "market": "cna" }));
    dispatch
        .new_order(7, limit_order(fa(1), 2, "600519", 100, 168_800, 2))
        .await;
    let (_, s) = answer(&dispatch, 2).await;
    assert_eq!(
        (s.ord_status, s.reject_code, s.text.as_str()),
        (
            OrdStatus::Rejected,
            RejectCode::MarketHalted.as_u16(),
            "market cna halted"
        )
    );
    // order resumes while the schedule still closes the market: the release goes ahead at 09:29.
    system
        .push(json!({ "action": "stop_sending", "market": "cna", "reason": "order_stop", "causes": ["schedule"] }))
        .await;
    assert_eq!(system.next_ready().await, json!({ "action": "ready", "market": "cna" }));
    clock.set(THURSDAY_RELEASE);
    assert_eq!(next_new(&order).await.order_id, x.order_id);
    order_status(&dispatch, x.order_id, OrdStatus::New).await;

    // An earlier system's state sync names no cause: an operational halt.
    clock.set("2026-11-05T20:00:00+08:00");
    let y = queue(&dispatch, 7, fa(1), 3, "600519").await;
    system
        .push(json!({ "action": "stop_sending", "market": "cna", "reason": "state_sync" }))
        .await;
    assert_eq!(system.next_ready().await, json!({ "action": "ready", "market": "cna" }));
    dispatch
        .new_order(7, limit_order(fa(1), 4, "600519", 100, 168_800, 2))
        .await;
    assert_eq!(
        answer(&dispatch, 4).await.1.reject_code,
        RejectCode::MarketHalted.as_u16()
    );
    system
        .push(json!({ "action": "resume_sending", "market": "cna" }))
        .await;

    // An operator expires the waiting order; it is gone afterwards.
    let (status, body) = acct
        .http_post(&format!("/admin/queue/expire?order_id={}", y.order_id))
        .await;
    assert_eq!((status, body["state"].as_str()), (200, Some("expired")), "{body}");
    let (target, s) = order_status(&dispatch, y.order_id, OrdStatus::Expired).await;
    assert_eq!(
        (target, s.client_ref, s.text.as_str()),
        (Target::Account(fa(1)), 0, "expired in queue: operator")
    );
    assert_eq!(
        acct.http_post(&format!("/admin/queue/expire?order_id={}", y.order_id))
            .await
            .0,
        404
    );
    assert_eq!(acct.http_post("/admin/queue/expire").await.0, 400);
    assert_eq!(acct.queue().await["count"], 0);
    acct.kill().await;
}
