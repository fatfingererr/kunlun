//! A-share engine tests: lot size, price tick, exchange, replace rejection, sessions, price limit interface, and chaos mode.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use kunlun_common::engine::{
    cxl_rej_reason, ord_rej_reason, CxlRejResponseTo, EngineOutput, EngineReject, ExecReport, ExecType, OrdStatus,
    OrdType, Side, TimeInForce, TradingEngine,
};
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Exchange, MarketParams, Price};
use kunlun_common::wire::order::{OrderNew, OrderReplace};
use kunlun_common::wire::ReplaceChange;
use tokio::sync::mpsc;

use super::*;

/// 2026-01-07 (Wednesday) 02:00 UTC = Shanghai 10:00 (continuous trading session).
fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 7, 2, 0, 0).unwrap()
}

fn clock_at(at: DateTime<Utc>) -> (Clock, Arc<AtomicI64>) {
    let cell = Arc::new(AtomicI64::new(at.timestamp_micros()));
    let c = cell.clone();
    let clock: Clock = Arc::new(move || DateTime::<Utc>::from_timestamp_micros(c.load(Ordering::SeqCst)).unwrap());
    (clock, cell)
}

fn engine(cfg: SimConfig, rules: CnaRules) -> (CnaSimEngine, Arc<AtomicI64>) {
    let (clock, cell) = clock_at(base_time());
    (
        new_engine_with(rules, cfg, MarketParams::cna_default(), clock).unwrap(),
        cell,
    )
}

fn order(id: u64, symbol: &str, side: Side, price: Price, qty: u64) -> OrderNew {
    OrderNew {
        order_id: id,
        full_account: "A0010000001".parse().unwrap(),
        client_order_id: format!("CL-{id}"),
        market: None,
        symbol: symbol.into(),
        side,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price,
        qty,
    }
}

fn px(m: i64) -> Price {
    Price::new(m, 2).unwrap()
}

fn start(e: &mut CnaSimEngine) -> mpsc::Receiver<EngineOutput> {
    let (tx, rx) = mpsc::channel(256);
    e.start(tx).unwrap();
    rx
}

async fn next(rx: &mut mpsc::Receiver<EngineOutput>) -> EngineOutput {
    tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("timed out waiting for report")
        .expect("channel closed")
}

async fn next_exec(rx: &mut mpsc::Receiver<EngineOutput>) -> ExecReport {
    match next(rx).await {
        EngineOutput::Exec(er) => er,
        other => panic!("expected 35=8, got {other:?}"),
    }
}

#[tokio::test]
async fn buy_must_be_round_lot_and_tick_is_one_cent() {
    let (e, _) = engine(SimConfig::default(), CnaRules::default());
    let err = e.precheck(&order(1, "600519", Side::Buy, px(168800), 150)).unwrap_err();
    assert_eq!(err.code, RejectCode::InvalidQuantity);
    assert_eq!(err.ord_rej_reason, ord_rej_reason::OTHER, "103=99");
    assert!(e.precheck(&order(1, "600519", Side::Buy, px(168800), 200)).is_ok());
    assert!(
        e.precheck(&order(1, "600519", Side::Sell, px(168800), 150)).is_ok(),
        "sell orders are not subject to the round-lot restriction"
    );
    let bad_tick = order(1, "600519", Side::Buy, Price::new(1688005, 3).unwrap(), 100);
    assert_eq!(e.precheck(&bad_tick).unwrap_err().code, RejectCode::InvalidPrice);
    assert!(e
        .precheck(&order(1, "600519", Side::Buy, Price::new(1688, 0).unwrap(), 100))
        .is_ok());
}

#[tokio::test]
async fn fills_carry_exchange() {
    let (mut e, _) = engine(SimConfig::default(), CnaRules::default());
    let mut rx = start(&mut e);
    e.submit(order(1, "600519", Side::Buy, px(168800), 100)).await.unwrap();
    let ack = next_exec(&mut rx).await;
    assert_eq!(ack.exchange, Some(Exchange::Sse));
    assert_eq!(ack.market, kunlun_common::market::Market::CnA);
    let fill = next_exec(&mut rx).await;
    assert_eq!(
        (fill.exec_type, fill.ord_status, fill.exchange),
        (ExecType::Trade, OrdStatus::Filled, Some(Exchange::Sse))
    );

    e.submit(order(2, "000001", Side::Sell, px(1050), 300)).await.unwrap();
    assert_eq!(next_exec(&mut rx).await.exchange, Some(Exchange::Szse));
    assert_eq!(next_exec(&mut rx).await.last_px, Some(px(1050)));
}

#[tokio::test]
async fn replace_is_not_supported() {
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
    let (mut e, _) = engine(cfg, CnaRules::default());
    let mut rx = start(&mut e);
    e.submit(order(1, "600519", Side::Buy, px(168800), 100)).await.unwrap();
    assert_eq!(next_exec(&mut rx).await.exec_type, ExecType::New);
    e.replace(OrderReplace {
        order_id: 2,
        orig_order_id: 1,
        full_account: "A0010000001".parse().unwrap(),
        client_order_id: "RP-2".into(),
        orig_client_order_id: "CL-1".into(),
        change: ReplaceChange::Qty(200),
    })
    .await
    .unwrap();
    match next(&mut rx).await {
        EngineOutput::CancelReject(cr) => {
            assert_eq!(cr.response_to, CxlRejResponseTo::Replace);
            assert_eq!(cr.reason, cxl_rej_reason::OTHER);
            assert_eq!(cr.text, RejectCode::ReplaceNotSupported.fix_text());
            assert_eq!(cr.ord_status, OrdStatus::New);
            assert_eq!(
                (
                    cr.order_id,
                    cr.client_order_id.as_str(),
                    cr.orig_client_order_id.as_str()
                ),
                (1, "RP-2", "CL-1")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn partial_fill_rounds_to_lot() {
    let cfg = SimConfig {
        partial_fill_pct: 25,
        complete_partial: false,
        ..SimConfig::default()
    };
    let (mut e, _) = engine(cfg, CnaRules::default());
    let mut rx = start(&mut e);
    e.submit(order(1, "600519", Side::Buy, px(168800), 1000)).await.unwrap();
    next_exec(&mut rx).await;
    let f = next_exec(&mut rx).await;
    assert_eq!(
        (f.last_qty, f.leaves_qty),
        (200, 800),
        "250 rounds down to a 100-share lot"
    );
}

#[tokio::test]
async fn session_check_is_optional() {
    let (e, cell) = engine(SimConfig::default(), CnaRules::default());
    // Shanghai 12:00 lunch break: not checked by default
    cell.store(
        Utc.with_ymd_and_hms(2026, 1, 7, 4, 0, 0).unwrap().timestamp_micros(),
        Ordering::SeqCst,
    );
    assert!(e.precheck(&order(1, "600519", Side::Buy, px(168800), 100)).is_ok());

    let (e, cell) = engine(
        SimConfig {
            session_check: true,
            ..SimConfig::default()
        },
        CnaRules::default(),
    );
    assert!(
        e.precheck(&order(1, "600519", Side::Buy, px(168800), 100)).is_ok(),
        "10:00 continuous trading"
    );
    cell.store(
        Utc.with_ymd_and_hms(2026, 1, 7, 4, 0, 0).unwrap().timestamp_micros(),
        Ordering::SeqCst,
    );
    assert_eq!(
        e.precheck(&order(1, "600519", Side::Buy, px(168800), 100))
            .unwrap_err()
            .code,
        RejectCode::MarketHalted
    );
}

#[tokio::test]
async fn price_limit_rule_hook() {
    struct Cap;
    impl PriceLimitRule for Cap {
        fn check(&self, cmd: &OrderNew, exchange: Option<Exchange>) -> Result<(), EngineReject> {
            assert_eq!(exchange, Some(Exchange::Sse));
            if cmd.price.cmp_value(&Price::new(200000, 2).unwrap()).is_gt() {
                return Err(EngineReject::new(
                    RejectCode::InvalidPrice,
                    ord_rej_reason::OTHER,
                    "price above limit",
                ));
            }
            Ok(())
        }
    }
    let (e, _) = engine(SimConfig::default(), CnaRules::with_price_limit(Arc::new(Cap)));
    assert!(e.precheck(&order(1, "600519", Side::Buy, px(168800), 100)).is_ok());
    assert!(e.precheck(&order(1, "600519", Side::Buy, px(250000), 100)).is_err());
}

#[tokio::test]
async fn chaos_reproducible_for_cna() {
    async fn run(seed: u64) -> Vec<(u64, ExecType)> {
        let cfg = SimConfig {
            chaos: ChaosConfig {
                enabled: true,
                seed,
                ..ChaosConfig::default()
            },
            ..SimConfig::default()
        };
        let (mut e, _) = engine(cfg, CnaRules::default());
        let mut rx = start(&mut e);
        for id in 1..=30u64 {
            e.submit(order(id, "600519", Side::Buy, px(168800), 100)).await.unwrap();
        }
        let mut out = Vec::new();
        while let Ok(Some(EngineOutput::Exec(er))) = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await {
            out.push((er.order_id, er.exec_type));
        }
        out
    }
    assert_eq!(run(7).await, run(7).await);
}
