//! Behavior tests for the FX engine and the shared core: fills, rejects, partial fills,
//! IOC/FOK, cancel/replace, chaos mode, replay, and day rollover.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use kunlun_common::account_id::FullAccount;
use kunlun_common::engine::{
    cxl_rej_reason, CxlRejResponseTo, EngineOutput, ExecReport, ExecType, JournalEvent, OrdStatus, OrdType, Side,
    TimeInForce, TradingEngine,
};
use kunlun_common::error::RejectCode;
use kunlun_common::market::{MarketParams, Price};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace};
use kunlun_common::wire::ReplaceChange;
use tokio::sync::mpsc;

use super::*;

fn fa() -> FullAccount {
    "A0010000001".parse().unwrap()
}

/// 2026-01-07 (Wednesday) 15:00 UTC = 10:00 New York, FX trading date 2026-01-07.
fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 7, 15, 0, 0).unwrap()
}

fn test_clock(at: DateTime<Utc>) -> (Clock, Arc<AtomicI64>) {
    let cell = Arc::new(AtomicI64::new(at.timestamp_micros()));
    let c = cell.clone();
    let clock: Clock = Arc::new(move || DateTime::<Utc>::from_timestamp_micros(c.load(Ordering::SeqCst)).unwrap());
    (clock, cell)
}

fn px(m: i64, s: u8) -> Price {
    Price::new(m, s).unwrap()
}

fn order(id: u64, symbol: &str, side: Side, ord_type: OrdType, tif: TimeInForce, price: Price, qty: u64) -> OrderNew {
    OrderNew {
        order_id: id,
        full_account: fa(),
        client_order_id: format!("CL-{id}"),
        market: None,
        symbol: symbol.to_string(),
        side,
        ord_type,
        tif,
        price,
        qty,
    }
}

fn limit(id: u64, side: Side, tif: TimeInForce, price: Price, qty: u64) -> OrderNew {
    order(id, "EURUSD", side, OrdType::Limit, tif, price, qty)
}

fn cancel(id: u64, orig: u64) -> OrderCancel {
    OrderCancel {
        order_id: id,
        orig_order_id: orig,
        full_account: fa(),
        client_order_id: format!("CX-{id}"),
        orig_client_order_id: format!("CL-{orig}"),
    }
}

fn replace(id: u64, orig: u64, change: ReplaceChange) -> OrderReplace {
    OrderReplace {
        order_id: id,
        orig_order_id: orig,
        full_account: fa(),
        client_order_id: format!("RP-{id}"),
        orig_client_order_id: format!("CL-{orig}"),
        change,
    }
}

fn engine_with(cfg: SimConfig) -> (FxSimEngine, Arc<AtomicI64>) {
    let (clock, cell) = test_clock(base_time());
    let engine = SimEngine::with_clock(FxRules, MarketParams::fx_default(), cfg, clock).unwrap();
    (engine, cell)
}

fn start(engine: &mut FxSimEngine) -> mpsc::Receiver<EngineOutput> {
    let (tx, rx) = mpsc::channel(256);
    engine.start(tx).unwrap();
    rx
}

async fn next(rx: &mut mpsc::Receiver<EngineOutput>) -> EngineOutput {
    tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("timed out waiting for a report")
        .expect("report channel closed")
}

async fn next_exec(rx: &mut mpsc::Receiver<EngineOutput>) -> ExecReport {
    match next(rx).await {
        EngineOutput::Exec(er) => er,
        other => panic!("expected 35=8, got {other:?}"),
    }
}

async fn expect_quiet(rx: &mut mpsc::Receiver<EngineOutput>, ms: u64) {
    if let Ok(Some(out)) = tokio::time::timeout(Duration::from_millis(ms), rx.recv()).await {
        panic!("expected no report, got {out:?}");
    }
}

fn assert_consistent(er: &ExecReport) {
    assert!(er.exec_id.is_empty(), "ExecID is assigned downstream");
    assert!(
        er.qty_consistent(),
        "FIX 4.4 quantities do not hold (live: 38 = 14 + 151; closing: 151 = 0): {er:?}"
    );
}

#[tokio::test]
async fn limit_order_fills_at_order_price() {
    let (mut engine, _) = engine_with(SimConfig::default());
    let mut rx = start(&mut engine);
    let cmd = limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 100_000);
    engine.precheck(&cmd).unwrap();
    engine.submit(cmd).await.unwrap();

    let ack = next_exec(&mut rx).await;
    assert_eq!((ack.exec_type, ack.ord_status), (ExecType::New, OrdStatus::New));
    assert_eq!((ack.cum_qty, ack.leaves_qty), (0, 100_000));
    assert_eq!(ack.exchange, None);
    assert_consistent(&ack);

    let fill = next_exec(&mut rx).await;
    assert_eq!((fill.exec_type, fill.ord_status), (ExecType::Trade, OrdStatus::Filled));
    assert_eq!(fill.last_qty, 100_000);
    assert_eq!(fill.last_px, Some(px(108345, 5)));
    assert_eq!(fill.avg_px, Some(px(108345, 5)));
    assert_eq!((fill.cum_qty, fill.leaves_qty), (100_000, 0));
    assert_eq!(fill.transact_time_us, base_time().timestamp_micros());
    assert_consistent(&fill);
    expect_quiet(&mut rx, 50).await;
}

#[tokio::test]
async fn precheck_enforces_tick_by_currency_pair() {
    let (engine, _) = engine_with(SimConfig::default());
    // EURUSD: 5 decimal places
    assert!(engine
        .precheck(&limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 1))
        .is_ok());
    assert!(engine
        .precheck(&limit(1, Side::Buy, TimeInForce::Day, px(11, 1), 1))
        .is_ok());
    let err = engine
        .precheck(&limit(1, Side::Buy, TimeInForce::Day, px(1083451, 6), 1))
        .unwrap_err();
    assert_eq!(err.code, RejectCode::InvalidPrice);
    assert_eq!(err.ord_rej_reason, 99);
    // USDJPY: 3 decimal places
    let jpy = |p: Price| order(1, "USDJPY", Side::Sell, OrdType::Limit, TimeInForce::Day, p, 1);
    assert!(engine.precheck(&jpy(px(151234, 3))).is_ok());
    assert!(engine.precheck(&jpy(px(1512345, 4))).is_err());
    // Quantity and price
    assert_eq!(
        engine
            .precheck(&limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 0))
            .unwrap_err()
            .code,
        RejectCode::InvalidQuantity
    );
    assert_eq!(
        engine
            .precheck(&limit(1, Side::Buy, TimeInForce::Day, Price::ZERO, 1))
            .unwrap_err()
            .code,
        RejectCode::InvalidPrice
    );
}

#[tokio::test]
async fn market_order_needs_reference_price() {
    let (engine, _) = engine_with(SimConfig::default());
    let mkt = order(
        1,
        "EURUSD",
        Side::Buy,
        OrdType::Market,
        TimeInForce::Ioc,
        Price::ZERO,
        1000,
    );
    let err = engine.precheck(&mkt).unwrap_err();
    assert_eq!(err.code, RejectCode::InvalidPrice);
    assert!(err.text.contains("reference price"));

    let mut cfg = SimConfig::default();
    cfg.reference_prices.insert("EURUSD".into(), "1.08450".into());
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);
    engine.precheck(&mkt).unwrap();
    engine.submit(mkt).await.unwrap();
    let ack = next_exec(&mut rx).await;
    assert_eq!(ack.price, None, "market orders do not carry 44");
    let fill = next_exec(&mut rx).await;
    assert_eq!(fill.ord_status, OrdStatus::Filled);
    assert_eq!(fill.last_px, Some(px(108450, 5)));
}

#[tokio::test]
async fn reference_price_gates_limit_orders() {
    let mut cfg = SimConfig::default();
    cfg.reference_prices.insert("EURUSD".into(), "1.08450".into());
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);

    // Buy above the reference price: fills at the reference price
    engine
        .submit(limit(1, Side::Buy, TimeInForce::Day, px(108500, 5), 10))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let fill = next_exec(&mut rx).await;
    assert_eq!(fill.last_px, Some(px(108450, 5)));

    // DAY order with buy limit below the reference price: acknowledged only, not filled
    engine
        .submit(limit(2, Side::Buy, TimeInForce::Day, px(108000, 5), 10))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    expect_quiet(&mut rx, 50).await;

    // Replace the price to the reference price: now marketable and fills
    engine
        .replace(replace(3, 2, ReplaceChange::Price(px(108450, 5))))
        .await
        .unwrap();
    let rp = next_exec(&mut rx).await;
    assert_eq!((rp.exec_type, rp.ord_status), (ExecType::Replaced, OrdStatus::New));
    assert_eq!(rp.price, Some(px(108450, 5)));
    assert_eq!(rp.orig_client_order_id.as_deref(), Some("CL-2"));
    assert_eq!(rp.client_order_id, "RP-3");
    let fill = next_exec(&mut rx).await;
    assert_eq!((fill.exec_type, fill.ord_status), (ExecType::Trade, OrdStatus::Filled));

    // IOC below the reference price: expires immediately after acknowledgment
    engine
        .submit(limit(4, Side::Sell, TimeInForce::Ioc, px(109000, 5), 10))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let exp = next_exec(&mut rx).await;
    assert_eq!((exp.exec_type, exp.ord_status), (ExecType::Expired, OrdStatus::Expired));
    assert_eq!((exp.order_qty, exp.cum_qty, exp.leaves_qty), (10, 0, 0));
}

#[tokio::test]
async fn partial_fill_then_rest_then_cancel() {
    let cfg = SimConfig {
        partial_fill_pct: 40,
        complete_partial: false,
        ..SimConfig::default()
    };
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);
    engine
        .submit(limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 1000))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let f1 = next_exec(&mut rx).await;
    assert_eq!(
        (f1.exec_type, f1.ord_status),
        (ExecType::Trade, OrdStatus::PartiallyFilled)
    );
    assert_eq!((f1.last_qty, f1.cum_qty, f1.leaves_qty), (400, 400, 600));
    assert_consistent(&f1);
    expect_quiet(&mut rx, 50).await;

    engine.cancel(cancel(2, 1)).await.unwrap();
    let cx = next_exec(&mut rx).await;
    assert_eq!((cx.exec_type, cx.ord_status), (ExecType::Canceled, OrdStatus::Canceled));
    assert_eq!(cx.client_order_id, "CX-2");
    assert_eq!(cx.orig_client_order_id.as_deref(), Some("CL-1"));
    assert_eq!(
        (cx.order_qty, cx.cum_qty, cx.leaves_qty),
        (1000, 400, 0),
        "Tag 38 is order quantity and Tag 151 is zero"
    );
    assert_eq!(cx.closed_qty(), 600, "canceled quantity equals Tag 38 minus Tag 14");
    assert_consistent(&cx);

    // A second cancel arrives too late.
    engine.cancel(cancel(3, 1)).await.unwrap();
    match next(&mut rx).await {
        EngineOutput::CancelReject(cr) => {
            assert_eq!(cr.response_to, CxlRejResponseTo::Cancel);
            assert_eq!(cr.reason, cxl_rej_reason::TOO_LATE);
            assert_eq!(cr.ord_status, OrdStatus::Canceled);
        }
        other => panic!("expected 35=9, received {other:?}"),
    }
}

#[tokio::test]
async fn partial_fill_completes_when_configured() {
    let cfg = SimConfig {
        partial_fill_pct: 30,
        complete_partial: true,
        ..SimConfig::default()
    };
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);
    engine
        .submit(limit(1, Side::Sell, TimeInForce::Day, px(108345, 5), 1000))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let f1 = next_exec(&mut rx).await;
    assert_eq!((f1.ord_status, f1.last_qty), (OrdStatus::PartiallyFilled, 300));
    let f2 = next_exec(&mut rx).await;
    assert_eq!(
        (f2.ord_status, f2.last_qty, f2.cum_qty, f2.leaves_qty),
        (OrdStatus::Filled, 700, 1000, 0)
    );
}

#[tokio::test]
async fn ioc_remainder_expires_and_fok_never_partially_fills() {
    let cfg = SimConfig {
        partial_fill_pct: 40,
        ..SimConfig::default()
    };
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);

    engine
        .submit(limit(1, Side::Buy, TimeInForce::Ioc, px(108345, 5), 1000))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let f = next_exec(&mut rx).await;
    assert_eq!((f.ord_status, f.last_qty), (OrdStatus::PartiallyFilled, 400));
    let c = next_exec(&mut rx).await;
    assert_eq!((c.exec_type, c.ord_status), (ExecType::Expired, OrdStatus::Expired));
    assert_eq!((c.order_qty, c.cum_qty, c.leaves_qty), (1000, 400, 0));
    assert_eq!(c.closed_qty(), 600);

    engine
        .submit(limit(2, Side::Buy, TimeInForce::Fok, px(108345, 5), 1000))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let c = next_exec(&mut rx).await;
    assert_eq!(
        (c.exec_type, c.order_qty, c.cum_qty, c.leaves_qty),
        (ExecType::Expired, 1000, 0, 0)
    );
    expect_quiet(&mut rx, 50).await;

    // FOK order that can fill in full.
    let (mut engine, _) = engine_with(SimConfig::default());
    let mut rx = start(&mut engine);
    engine
        .submit(limit(3, Side::Buy, TimeInForce::Fok, px(108345, 5), 1000))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    assert_eq!(next_exec(&mut rx).await.ord_status, OrdStatus::Filled);
}

#[tokio::test]
async fn fill_delay_is_honoured() {
    let cfg = SimConfig {
        fill_delay_ms: 80,
        ..SimConfig::default()
    };
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);
    let t0 = std::time::Instant::now();
    engine
        .submit(limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 10))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    let f = next_exec(&mut rx).await;
    assert_eq!(f.exec_type, ExecType::Trade);
    assert!(
        t0.elapsed() >= Duration::from_millis(75),
        "execution occurred too early: {:?}",
        t0.elapsed()
    );
}

#[tokio::test]
async fn cancel_and_replace_rejections() {
    let cfg = SimConfig {
        chaos: ChaosConfig {
            enabled: true,
            reject_weight: 0,
            new_only_weight: 1,
            new_and_filled_weight: 0,
            ..ChaosConfig::default()
        },
        ..SimConfig::default()
    };
    let (mut engine, _) = engine_with(cfg);
    let mut rx = start(&mut engine);

    engine.cancel(cancel(9, 999)).await.unwrap();
    match next(&mut rx).await {
        EngineOutput::CancelReject(cr) => {
            assert_eq!(cr.reason, cxl_rej_reason::UNKNOWN_ORDER);
            assert_eq!(cr.order_id, 999);
            assert!(cr.text.starts_with("K5006"));
        }
        other => panic!("{other:?}"),
    }

    engine
        .submit(limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 1000))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    expect_quiet(&mut rx, 30).await;

    // Replace quantity with 1,500 before any execution.
    engine.replace(replace(2, 1, ReplaceChange::Qty(1500))).await.unwrap();
    let rp = next_exec(&mut rx).await;
    assert_eq!(
        (rp.exec_type, rp.order_qty, rp.leaves_qty),
        (ExecType::Replaced, 1500, 1500)
    );
    assert_consistent(&rp);

    // Price violates the tick size.
    engine
        .replace(replace(3, 1, ReplaceChange::Price(px(1083451, 6))))
        .await
        .unwrap();
    match next(&mut rx).await {
        EngineOutput::CancelReject(cr) => {
            assert_eq!(cr.response_to, CxlRejResponseTo::Replace);
            assert_eq!(cr.reason, cxl_rej_reason::OTHER);
            assert!(cr.text.starts_with("K5005"), "{}", cr.text);
            assert_eq!(cr.ord_status, OrdStatus::New);
        }
        other => panic!("{other:?}"),
    }

    // Account mismatch is treated as an unknown order.
    let mut other = cancel(4, 1);
    other.full_account = "B0010000002".parse().unwrap();
    engine.cancel(other).await.unwrap();
    assert!(
        matches!(next(&mut rx).await, EngineOutput::CancelReject(cr) if cr.reason == cxl_rej_reason::UNKNOWN_ORDER)
    );
}

/// Two runs with the same seed and command order must produce identical outcomes;
/// changing the seed should change them.
#[tokio::test]
async fn chaos_mode_is_reproducible() {
    async fn run(seed: u64) -> Vec<(u64, ExecType)> {
        let cfg = SimConfig {
            chaos: ChaosConfig {
                enabled: true,
                seed,
                ..ChaosConfig::default()
            },
            ..SimConfig::default()
        };
        let (mut engine, _) = engine_with(cfg);
        let mut rx = start(&mut engine);
        for id in 1..=40u64 {
            engine
                .submit(limit(id, Side::Buy, TimeInForce::Day, px(108345, 5), 10))
                .await
                .unwrap();
        }
        let mut seen = Vec::new();
        while let Ok(Some(out)) = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await {
            if let EngineOutput::Exec(er) = out {
                seen.push((er.order_id, er.exec_type));
            }
        }
        seen
    }
    let a = run(42).await;
    let b = run(42).await;
    assert_eq!(a, b);
    assert!(a.iter().any(|(_, t)| *t == ExecType::Rejected));
    assert!(a.iter().any(|(_, t)| *t == ExecType::Trade));
    let rejected: Vec<_> = a.iter().filter(|(_, t)| *t == ExecType::Rejected).collect();
    let c = run(4242).await;
    assert_ne!(a, c);
    // A rejected order produces one report.
    for (id, _) in rejected {
        assert_eq!(a.iter().filter(|(i, _)| i == id).count(), 1);
    }
}

#[tokio::test]
async fn replay_restores_book_without_emitting_and_resumes_pending() {
    let (mut engine, _) = engine_with(SimConfig::default());
    let accepted = limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 1000);
    let mut ack = ExecReport {
        exec_id: "F202601070000000001".into(),
        order_id: 1,
        full_account: fa(),
        client_order_id: "CL-1".into(),
        orig_client_order_id: None,
        market: kunlun_common::market::Market::Fx,
        exchange: None,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        exec_type: ExecType::New,
        ord_status: OrdStatus::New,
        order_qty: 1000,
        price: Some(px(108345, 5)),
        last_qty: 0,
        last_px: None,
        cum_qty: 0,
        leaves_qty: 1000,
        avg_px: None,
        text: None,
        ord_rej_reason: None,
        transact_time_us: 0,
    };
    engine.replay(&JournalEvent::Accepted(accepted));
    engine.replay(&JournalEvent::Report(EngineOutput::Exec(ack.clone())));
    // The second order was accepted without a report and must be reprocessed at startup.
    engine.replay(&JournalEvent::Accepted(limit(
        2,
        Side::Sell,
        TimeInForce::Day,
        px(108345, 5),
        5,
    )));
    // The third order was already rejected.
    engine.replay(&JournalEvent::Accepted(limit(
        3,
        Side::Sell,
        TimeInForce::Day,
        px(108345, 5),
        5,
    )));
    ack.order_id = 3;
    ack.exec_type = ExecType::Rejected;
    ack.ord_status = OrdStatus::Rejected;
    engine.replay(&JournalEvent::Report(EngineOutput::Exec(ack)));
    assert_eq!(engine.replayed_order_count(), Some(3));

    let mut rx = start(&mut engine);
    // Only the second order's acknowledgment and execution appear.
    let a = next_exec(&mut rx).await;
    assert_eq!((a.order_id, a.exec_type), (2, ExecType::New));
    let f = next_exec(&mut rx).await;
    assert_eq!((f.order_id, f.exec_type), (2, ExecType::Trade));
    expect_quiet(&mut rx, 50).await;

    // The first order is restored by replay, does not execute automatically, but can be canceled.
    engine.cancel(cancel(10, 1)).await.unwrap();
    let cx = next_exec(&mut rx).await;
    assert_eq!((cx.order_id, cx.exec_type, cx.order_qty), (1, ExecType::Canceled, 1000));
    // The third order is terminal.
    engine.cancel(cancel(11, 3)).await.unwrap();
    assert!(matches!(next(&mut rx).await, EngineOutput::CancelReject(cr) if cr.reason == cxl_rej_reason::TOO_LATE));
}

#[tokio::test]
async fn day_orders_expire_on_rollover() {
    let cfg = SimConfig {
        day_check_interval_ms: 10,
        chaos: ChaosConfig {
            enabled: true,
            reject_weight: 0,
            new_only_weight: 1,
            new_and_filled_weight: 0,
            ..ChaosConfig::default()
        },
        ..SimConfig::default()
    };
    let (mut engine, cell) = engine_with(cfg);
    let mut rx = start(&mut engine);
    engine
        .submit(limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 10))
        .await
        .unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    expect_quiet(&mut rx, 40).await;

    // New York 17:01 rolls into the next trading day.
    let after_cutoff = Utc.with_ymd_and_hms(2026, 1, 7, 22, 1, 0).unwrap();
    cell.store(after_cutoff.timestamp_micros(), Ordering::SeqCst);
    let exp = next_exec(&mut rx).await;
    assert_eq!(
        (exp.order_id, exp.exec_type, exp.ord_status),
        (1, ExecType::Expired, OrdStatus::Expired)
    );
    assert_eq!((exp.order_qty, exp.leaves_qty), (10, 0));
}

#[tokio::test]
async fn session_check_rejects_on_weekend() {
    let cfg = SimConfig {
        session_check: true,
        ..SimConfig::default()
    };
    let (engine, cell) = engine_with(cfg);
    let cmd = limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 10);
    assert!(engine.precheck(&cmd).is_ok());
    // Saturday at 12:00 UTC.
    cell.store(
        Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap().timestamp_micros(),
        Ordering::SeqCst,
    );
    assert_eq!(engine.precheck(&cmd).unwrap_err().code, RejectCode::MarketHalted);
}

#[tokio::test]
async fn engine_down_before_start_and_market_mismatch() {
    let (engine, _) = engine_with(SimConfig::default());
    assert!(engine
        .submit(limit(1, Side::Buy, TimeInForce::Day, px(108345, 5), 10))
        .await
        .is_err());
    assert!(SimEngine::new(FxRules, MarketParams::cna_default(), SimConfig::default()).is_err());
    let mut started = engine_with(SimConfig::default()).0;
    let _rx = start(&mut started);
    assert!(started.is_running());
    let (tx, _rx2) = mpsc::channel(1);
    assert!(started.start(tx).is_err(), "actor must not start twice");
}
