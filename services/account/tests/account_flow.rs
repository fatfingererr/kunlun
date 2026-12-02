//! Account end-to-end tests use mock dispatch (K4), order (K5), and system (K7) endpoints to
//! verify orders, reports, trading halts, recovery after restart, and the off-hours queue switch.
//! The off-hours queue itself is covered by `offhours_queue.rs`.

mod support;

use std::time::Duration;

use kunlun_common::clordid::{decode, kind_of, ClOrdIdKind};
use kunlun_common::engine::ExecType;
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::OrdStatus;
use kunlun_common::wire::client::{MsgType, NotificationKind, QueryBody, QueryKind};
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::link::{DownBody, Hello, LinkDown, LinkUp, Target, UpBody, LINK_PROTOCOL_VERSION};
use kunlun_common::wire::order::OrderRequest;
use serde_json::json;

use support::*;

/// The `OrderStatus` answering the request with `client_ref`.
fn order_status(d: &LinkDown, client_ref: u32) -> Option<kunlun_common::wire::client::OrderStatus> {
    match &d.body {
        DownBody::OrderStatus(s) if s.client_ref == client_ref => Some(s.clone()),
        _ => None,
    }
}

/// The `Reject` answering the request with `client_ref`.
fn reject(d: &LinkDown, client_ref: u32) -> Option<kunlun_common::wire::client::Reject> {
    match &d.body {
        DownBody::Reject(r) if r.client_ref == client_ref => Some(r.clone()),
        _ => None,
    }
}

/// Assert that `cl` is a ClOrdID of `kind` for `id` on `day` under the test key.
fn assert_clordid(cl: &str, kind: ClOrdIdKind, id: u64, day: u32) {
    assert_eq!(cl.len(), 12, "{cl}");
    assert_eq!(kind_of(cl), Some(kind), "{cl}");
    assert_eq!(decode(&test_clordid_key(), cl, day), Some((kind, id)), "{cl}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_order_is_forwarded_and_order_reject_is_notified() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(1_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let day = acct.service_day().await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    // New order: order receives OrderNew with the first ID in the range and the ClOrdID account
    // assigned; dispatch receives a New acknowledgment for the session echoing client_ref.
    let seq = dispatch
        .new_order(7, limit_order(fa(1), 11, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n.order_id, 1_000);
    assert_eq!(n.full_account, fa(1));
    assert_clordid(&n.client_order_id, ClOrdIdKind::New, 1_000, day);
    assert_eq!(n.symbol, "EURUSD");
    assert_eq!(n.qty, 10_000);
    assert_eq!(n.market, None);
    let ack = dispatch.expect(|d| order_status(d, 11).is_some()).await;
    assert_eq!(ack.target, Target::Session(7));
    let st = order_status(&ack, 11).unwrap();
    assert_eq!((st.order_id, st.ord_status, st.reject_code), (1_000, OrdStatus::New, 0));
    assert_eq!(st.client_order_id, n.client_order_id);
    dispatch.wait_acked(seq).await;

    // When order returns an envelope Reject, dispatch receives OrderStatus Rejected and the cache closes the order.
    order.reject_symbol("GBPUSD");
    dispatch
        .new_order(7, limit_order(fa(1), 12, "GBPUSD", 10_000, 127_000, 5))
        .await;
    let OrderRequest::New(n2) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n2.order_id, 1_001);
    assert_clordid(&n2.client_order_id, ClOrdIdKind::New, 1_001, day);
    let rej = dispatch
        .expect(|d| order_status(d, 12).is_some_and(|s| s.ord_status == OrdStatus::Rejected))
        .await;
    assert_eq!(rej.target, Target::Session(7));
    let st = order_status(&rej, 12).unwrap();
    assert_eq!(
        (st.order_id, st.client_order_id.as_str()),
        (1_001, n2.client_order_id.as_str())
    );
    assert_eq!(st.reject_code, RejectCode::UnknownSymbol.as_u16());
    let orders = acct.orders(fa(1)).await;
    let rec = orders["orders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["order_id"] == 1_001)
        .unwrap()
        .clone();
    assert_eq!(rec["ord_status"], json!("Rejected"));
    assert_eq!(rec["client_order_id"], json!(n2.client_order_id));
    assert_eq!(acct.counter("downstream_rejects").await, 1);

    // Gate rejection: trading is suspended for the account, so neither an ID nor a ClOrdID has been assigned.
    dispatch
        .new_order(9, limit_order(fa(5), 13, "EURUSD", 10_000, 108_345, 5))
        .await;
    let gate = dispatch.expect(|d| order_status(d, 13).is_some()).await;
    let st = order_status(&gate, 13).unwrap();
    assert_eq!(
        (st.order_id, st.ord_status, st.reject_code),
        (0, OrdStatus::Rejected, RejectCode::AccountDisabled.as_u16())
    );
    assert_eq!(st.client_order_id, "");
    assert!(order.try_next().is_none());
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_and_replace_target_the_order_id_and_get_their_own_clordids() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(40_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let day = acct.service_day().await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    dispatch
        .new_order(5, limit_order(fa(1), 1, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    dispatch.expect(|d| order_status(d, 1).is_some()).await;

    // Replace by order_id: the request gets its own ID and an R ClOrdID; tag 41 is the new order's ClOrdID.
    dispatch
        .replace(5, fa(1), 2, n.order_id, ReplaceChange::Qty(20_000))
        .await;
    let OrderRequest::Replace(r) = order.next().await else {
        panic!("expected a replace")
    };
    assert_eq!((r.order_id, r.orig_order_id), (40_001, 40_000));
    assert_clordid(&r.client_order_id, ClOrdIdKind::Replace, 40_001, day);
    assert_eq!(r.orig_client_order_id, n.client_order_id);
    assert_eq!(r.change, ReplaceChange::Qty(20_000));

    // Cancel by order_id: a C ClOrdID for the cancel request, tag 41 still the new order's ClOrdID.
    dispatch.cancel(5, fa(1), 3, n.order_id).await;
    let OrderRequest::Cancel(c) = order.next().await else {
        panic!("expected a cancel")
    };
    assert_eq!((c.order_id, c.orig_order_id), (40_002, 40_000));
    assert_clordid(&c.client_order_id, ClOrdIdKind::Cancel, 40_002, day);
    assert_eq!(c.orig_client_order_id, n.client_order_id);

    // Unknown order and another account's order: Reject echoing client_ref, nothing reaches order.
    dispatch.cancel(5, fa(1), 4, 99_999).await;
    let rej = dispatch.expect(|d| reject(d, 4).is_some()).await;
    assert_eq!(rej.target, Target::Session(5));
    let r = reject(&rej, 4).unwrap();
    assert_eq!(
        (r.code, r.ref_msg_type),
        (RejectCode::OrderNotFound.as_u16(), MsgType::Cancel.as_u8())
    );
    dispatch
        .replace(6, fa(2), 5, n.order_id, ReplaceChange::Qty(30_000))
        .await;
    let r = reject(&dispatch.expect(|d| reject(d, 5).is_some()).await, 5).unwrap();
    assert_eq!(
        (r.code, r.ref_msg_type),
        (RejectCode::OrderNotFound.as_u16(), MsgType::Replace.as_u8())
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(order.try_next().is_none());
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reply_forward_is_acked_after_apply_and_deduplicated() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(5_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    dispatch
        .new_order(3, limit_order(fa(2), 21, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n.order_id, 5_000);
    dispatch.expect(|d| order_status(d, 21).is_some()).await;
    let cl = n.client_order_id.as_str();

    let new_ack = fx_report(
        fa(2),
        5_000,
        cl,
        ExecType::New,
        OrdStatus::New,
        10_000,
        0,
        10_000,
        0,
        1,
        900_001,
        false,
    );
    let fill = fx_report(
        fa(2),
        5_000,
        cl,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        10_000,
        4_000,
        6_000,
        4_000,
        2,
        900_002,
        false,
    );
    dispatch.reply_forward(new_ack, fa(2)).await;
    let seq = dispatch.reply_forward(fill.clone(), fa(2)).await;
    dispatch.wait_acked(seq).await;
    // Before the acknowledgment arrives, both order state and report cache have been updated.
    let orders = acct.orders(fa(2)).await;
    let rec = &orders["orders"][0];
    assert_eq!(rec["ord_status"], json!("PartiallyFilled"));
    assert_eq!(rec["cum_qty"], json!(4_000));
    let replies = acct.replies(fa(2)).await;
    assert_eq!(replies["count"], json!(2));
    assert_eq!(replies["replies"][1]["reply_seq"], json!(900_002));

    // Exact replay and 43=Y resend are acknowledged without applying the report twice.
    let resend = fx_report(
        fa(2),
        5_000,
        cl,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        10_000,
        4_000,
        6_000,
        4_000,
        2,
        900_003,
        true,
    );
    dispatch.reply_forward(fill, fa(2)).await;
    let seq = dispatch.reply_forward(resend, fa(2)).await;
    dispatch.wait_acked(seq).await;
    assert_eq!(acct.counter("replies_duplicate").await, 2);
    assert_eq!(acct.replies(fa(2)).await["count"], json!(2));
    assert_eq!(acct.orders(fa(2)).await["orders"][0]["cum_qty"], json!(4_000));

    // Client gap-fill query by reply_seq.
    dispatch.query(3, fa(2), 77, QueryKind::RepliesSinceSeq(900_001)).await;
    let resp = dispatch
        .expect(|d| matches!(&d.body, DownBody::QueryResponse(r) if r.request_id == 77))
        .await;
    assert_eq!(resp.target, Target::Session(3));
    let DownBody::QueryResponse(r) = resp.body else {
        unreachable!()
    };
    assert!(r.is_last);
    match r.body {
        QueryBody::Replies(v) => assert_eq!(v.iter().map(|x| x.reply_seq).collect::<Vec<_>>(), vec![900_002]),
        other => panic!("unexpected {other:?}"),
    }
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_sending_fx_blocks_only_fx() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(20_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    system
        .push(json!({ "action": "stop_sending", "market": "fx", "reason": "test" }))
        .await;
    assert_eq!(system.next_ready().await, json!({ "action": "ready", "market": "fx" }));
    let note = dispatch
        .expect(|d| matches!(&d.body, DownBody::Notification(n) if n.kind == NotificationKind::MarketHalted as u16))
        .await;
    let DownBody::Notification(n) = note.body else {
        unreachable!()
    };
    assert_eq!(n.market, Some(Market::Fx));
    assert_eq!(acct.summary().await["halted"]["fx"], json!(true));

    dispatch
        .new_order(1, limit_order(fa(1), 31, "EURUSD", 10_000, 108_345, 5))
        .await;
    let st = dispatch.expect(|d| order_status(d, 31).is_some()).await;
    assert_eq!(
        order_status(&st, 31).unwrap().reject_code,
        RejectCode::MarketHalted.as_u16()
    );

    dispatch
        .new_order(1, limit_order(fa(1), 32, "600519", 100, 168_800, 2))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n.symbol, "600519");
    let st = dispatch.expect(|d| order_status(d, 32).is_some()).await;
    assert_eq!(order_status(&st, 32).unwrap().ord_status, OrdStatus::New);

    system.push(json!({ "action": "resume_sending", "market": "fx" })).await;
    dispatch
        .expect(|d| matches!(&d.body, DownBody::Notification(n) if n.kind == NotificationKind::MarketResumed as u16))
        .await;
    dispatch
        .new_order(1, limit_order(fa(1), 33, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n.symbol, "EURUSD");
    let st = dispatch.expect(|d| order_status(d, 33).is_some()).await;
    assert_eq!(order_status(&st, 33).unwrap().ord_status, OrdStatus::New);
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_restores_orders_and_replies_from_wal() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(30_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    dispatch
        .new_order(4, limit_order(fa(3), 41, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n.order_id, 30_000);
    dispatch.expect(|d| order_status(d, 41).is_some()).await;
    let fill = fx_report(
        fa(3),
        30_000,
        &n.client_order_id,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        10_000,
        2_500,
        7_500,
        2_500,
        1,
        700_001,
        false,
    );
    let seq = dispatch.reply_forward(fill.clone(), fa(3)).await;
    dispatch.wait_acked(seq).await;
    drop(dispatch);
    acct.kill().await;

    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let orders = acct.orders(fa(3)).await;
    assert_eq!(orders["count"], json!(1));
    assert_eq!(orders["orders"][0]["order_id"], json!(30_000));
    assert_eq!(
        orders["orders"][0]["client_order_id"],
        json!(n.client_order_id),
        "the ClOrdID comes back from the WAL"
    );
    assert_eq!(orders["orders"][0]["ord_status"], json!("PartiallyFilled"));
    assert_eq!(orders["orders"][0]["cum_qty"], json!(2_500));
    assert_eq!(
        orders["orders"][0]["avg_px"],
        json!({ "mantissa": 108_340, "scale": 5 }),
        "the replayed fill rebuilds the average price"
    );
    let replies = acct.replies(fa(3)).await;
    assert_eq!(replies["count"], json!(1));
    assert_eq!(replies["replies"][0]["reply_seq"], json!(700_001));

    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    // The WAL rebuilds the deduplication set, so a resent report is not applied again.
    let seq = dispatch.reply_forward(fill, fa(3)).await;
    dispatch.wait_acked(seq).await;
    assert_eq!(acct.counter("replies_duplicate").await, 1);
    assert_eq!(acct.replies(fa(3)).await["count"], json!(1));

    // Client order query still finds the order, with its ClOrdID, after restart.
    dispatch.query(4, fa(3), 5, QueryKind::Orders).await;
    let resp = dispatch
        .expect(|d| matches!(&d.body, DownBody::QueryResponse(r) if r.request_id == 5))
        .await;
    let DownBody::QueryResponse(r) = resp.body else {
        unreachable!()
    };
    match r.body {
        QueryBody::Orders(v) => {
            assert_eq!(v.len(), 1);
            assert_eq!(
                (v[0].order_id, v[0].cum_qty, v[0].ord_status),
                (30_000, 2_500, OrdStatus::PartiallyFilled)
            );
            assert_eq!(v[0].avg_px, Some(Price::new(108_340, 5).unwrap()));
            assert_eq!(v[0].client_order_id, n.client_order_id);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Order IDs continue within the range without reissuing allocated IDs, so ClOrdIDs never
    // repeat; client_ref is only echoed, so reusing one is accepted.
    dispatch
        .new_order(4, limit_order(fa(3), 42, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n2) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n2.order_id, 30_001);
    dispatch
        .new_order(4, limit_order(fa(3), 42, "EURUSD", 10_000, 108_345, 5))
        .await;
    let OrderRequest::New(n3) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!(n3.order_id, 30_002);
    let day = acct.service_day().await;
    assert_clordid(&n2.client_order_id, ClOrdIdKind::New, 30_001, day);
    assert_clordid(&n3.client_order_id, ClOrdIdKind::New, 30_002, day);
    assert_ne!(n2.client_order_id, n.client_order_id);
    assert_ne!(n3.client_order_id, n2.client_order_id);
    assert_eq!(system.ranges_granted.load(std::sync::atomic::Ordering::SeqCst), 1);
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hello_of_another_protocol_version_is_not_answered() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(50_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let dispatch = FakeDispatch::connect_raw(acct.k4_port).await;
    let hello = |v: u16| LinkUp {
        session_id: 0,
        full_account: None,
        body: UpBody::Hello(Hello {
            boot_id: 9,
            protocol_version: v,
        }),
    };
    dispatch.send(hello(LINK_PROTOCOL_VERSION - 1)).await;
    let early = dispatch.recv_within(Duration::from_millis(500)).await;
    assert!(
        !early.is_some_and(|m| matches!(m.body, DownBody::HelloAck(_))),
        "a mismatched Hello must not be acknowledged"
    );
    dispatch.send(hello(LINK_PROTOCOL_VERSION)).await;
    let ack = dispatch.expect(|m| matches!(m.body, DownBody::HelloAck(_))).await;
    let DownBody::HelloAck(h) = ack.body else {
        unreachable!()
    };
    assert_eq!(h.protocol_version, LINK_PROTOCOL_VERSION);
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_or_invalid_clordid_key_exits_with_code_2() {
    // The variable is unset: the config file cannot be expanded.
    let tmp = tempfile::tempdir().unwrap();
    let (status, out) = run_with_config(tmp.path(), |t| t, "# no key\n").await;
    assert_eq!(status.code(), Some(2), "{out}");
    assert!(out.contains(CLORDID_KEY_VAR), "{out}");

    // Wrong length and non-hex values are refused without echoing them.
    for (value, expected) in [
        ("0123abcd", "64 hex characters"),
        (&"zz".repeat(32)[..], "only hex characters"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (status, out) = run_with_config(tmp.path(), |t| t, &format!("{CLORDID_KEY_VAR}={value}\n")).await;
        assert_eq!(status.code(), Some(2), "{out}");
        assert!(out.contains(CLORDID_KEY_VAR) && out.contains(expected), "{out}");
        assert!(!out.contains(value), "the key must not be echoed: {out}");
    }

    // No [clordid] section at all.
    let tmp = tempfile::tempdir().unwrap();
    let (status, out) = run_with_config(
        tmp.path(),
        |t| t.replace("[clordid]\nkey = \"${KUNLUN_CLORDID_KEY}\"\n", ""),
        &format!("{CLORDID_KEY_VAR}={TEST_CLORDID_KEY}\n"),
    )
    .await;
    assert_eq!(status.code(), Some(2), "{out}");
    assert!(out.contains(CLORDID_KEY_VAR) && out.contains("is empty"), "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_queue_holiday_file_exits_with_code_2() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("holidays.txt"), "2026-10-01\n2026/10/02\n").unwrap();
    let edit = |t: String| format!("{t}\n[offhours_queue.markets.cna]\nholidays_file = \"holidays.txt\"\n");
    let (status, out) = run_with_config(tmp.path(), edit, &format!("{CLORDID_KEY_VAR}={TEST_CLORDID_KEY}\n")).await;
    assert_eq!(status.code(), Some(2), "{out}");
    assert!(
        out.contains("[offhours_queue.markets.cna] holidays_file") && out.contains("line 2"),
        "{out}"
    );
}

/// `[offhours_queue]` with the default A-share schedule, appended to the generated `account.toml`.
fn with_queue(enabled: bool) -> impl FnOnce(String) -> String {
    move |t| format!("{t}\n[offhours_queue]\nenabled = {enabled}\n\n[offhours_queue.markets.cna]\nenabled = true\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_queue_store_follows_the_switch_and_direct_intervals_stay_direct() {
    // Off: no store, while the summary shows the A-share schedule.
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(60_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start_with(tmp.path(), system.port, order.port, with_queue(false)).await;
    let q = acct.summary().await["offhours_queue"].clone();
    assert_eq!(q["enabled"], false);
    assert_eq!(q["markets"]["cna"]["state"], "disabled");
    assert!(
        q["markets"]["cna"]["next_release"]
            .as_str()
            .unwrap()
            .ends_with("T09:29:00+08:00"),
        "{q}"
    );
    assert!(!tmp.path().join("data").join("queue").exists());
    acct.kill().await;

    // On, inside the A-share direct interval of a Thursday: only the empty store appears, and
    // orders go straight to order.
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(61_000, 1_000).await;
    let order = FakeOrder::start().await;
    let clock = QueueClock::new(tmp.path(), "2026-11-05T10:00:00+08:00");
    let acct = AccountProc::start_with_clock(tmp.path(), system.port, order.port, with_queue(true), &clock).await;
    let q = acct.summary().await["offhours_queue"].clone();
    assert_eq!((q["enabled"].as_bool(), q["depth"].as_u64()), (Some(true), Some(0)));
    assert_eq!(q["markets"]["cna"]["state"], "direct");
    let queue_dir = tmp.path().join("data").join("queue");
    let files: Vec<String> = std::fs::read_dir(&queue_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["offhours.wal"]);
    assert_eq!(
        std::fs::metadata(queue_dir.join("offhours.wal")).unwrap().len(),
        18,
        "the header and no record"
    );
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    dispatch
        .new_order(7, limit_order(fa(1), 21, "600519", 100, 170_000, 2))
        .await;
    let OrderRequest::New(n) = order.next().await else {
        panic!("expected a new order")
    };
    assert_eq!((n.order_id, n.symbol.as_str()), (61_000, "600519"));
    let ack = dispatch.expect(|d| order_status(d, 21).is_some()).await;
    assert_eq!(order_status(&ack, 21).unwrap().ord_status, OrdStatus::New);
    assert_eq!(acct.summary().await["offhours_queue"]["depth"], 0);
    acct.kill().await;
}
