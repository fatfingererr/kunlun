use super::*;
use crate::account_id::FullAccount;
use crate::engine::{CancelReject, CxlRejResponseTo, ExecReport, ExecType, OrdStatus, OrdType, Side, TimeInForce};
use crate::market::{Market, Price};
use crate::risk_management::AccountKey;
use crate::wire::order::{OrderCancel, OrderNew};
use std::sync::Arc;

fn fa() -> FullAccount {
    "A0010000001".parse().unwrap()
}

fn base_report(exec_type: ExecType, ord_status: OrdStatus) -> ExecReport {
    ExecReport {
        exec_id: "F202601050000000001".into(),
        order_id: 100001,
        full_account: fa(),
        client_order_id: "CL-1".into(),
        orig_client_order_id: None,
        market: Market::Fx,
        exchange: None,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        exec_type,
        ord_status,
        order_qty: 1000,
        price: Some(Price::new(108345, 5).unwrap()),
        last_qty: 0,
        last_px: None,
        cum_qty: 0,
        leaves_qty: 1000,
        avg_px: None,
        text: None,
        ord_rej_reason: None,
        transact_time_us: 0,
    }
}

#[test]
fn exchange_reply_seq_is_stable_and_marked() {
    let a = exchange_reply_seq("KUNLUN-FX", "KUNLUN-ORD", 42);
    assert_eq!(a, exchange_reply_seq("KUNLUN-FX", "KUNLUN-ORD", 42));
    assert_ne!(a, exchange_reply_seq("KUNLUN-CNA", "KUNLUN-ORD", 42));
    assert_eq!(a >> 63, 1);
    assert_eq!(a & 0xffff_ffff, 42);
}

#[test]
fn leaves_change_quantity() {
    // Cancel: tag 38 = 1000, tag 14 = 300, tag 151 = 0; cancel 700 shares.
    let lc = LeavesChange::closing(1000, 300, 0);
    assert_eq!(lc.before, 700);
    assert_eq!(lc.after, 0);
    assert_eq!(lc.quantity(), 700);
    // Reduce order quantity from 1000 to 800 with 300 filled: leaves fall from 700 to 500.
    let rp = LeavesChange::replaced(1000, 300, 500);
    assert_eq!((rp.before, rp.after, rp.quantity()), (700, 500, 200));
}

#[test]
fn partially_filled_cancel_uses_fix44_quantities() {
    let mut cxl = base_report(ExecType::Canceled, OrdStatus::Canceled);
    cxl.cum_qty = 400;
    cxl.leaves_qty = 0;
    assert!(cxl.qty_consistent());
    match ReplyKind::from_exec_report(&cxl, None, None) {
        ReplyKind::CancelSuccess {
            original_quantity,
            filled_quantity,
            leaves_change: Some(lc),
            ..
        } => {
            assert_eq!(original_quantity, 1000);
            assert_eq!(filled_quantity, 400);
            assert_eq!(lc.quantity(), 600, "canceled quantity = tag 38 - tag 14");
        }
        other => panic!("unexpected {other:?}"),
    }
    let mut exp = base_report(ExecType::Expired, OrdStatus::Expired);
    exp.cum_qty = 250;
    exp.leaves_qty = 0;
    assert!(
        matches!(ReplyKind::from_exec_report(&exp, None, None), ReplyKind::OrderClosed { leaves_change: Some(lc), .. } if lc.quantity() == 750)
    );
}

#[test]
fn release_reason_strings() {
    for r in [
        ReleaseReason::PeerReject,
        ReleaseReason::ForwardFailed,
        ReleaseReason::OutboxRetentionExpired,
        ReleaseReason::SeqDesyncRebase,
    ] {
        assert_eq!(ReleaseReason::from_drop_reason(r.as_str()), r);
    }
    assert_eq!(ReleaseReason::from_drop_reason("whatever"), ReleaseReason::Dropped);
}

#[test]
fn trade_report_conversion() {
    let mut er = base_report(ExecType::Trade, OrdStatus::PartiallyFilled);
    er.last_qty = 300;
    er.last_px = Some(Price::new(108340, 5).unwrap());
    er.cum_qty = 300;
    er.leaves_qty = 700;
    let k = ReplyKind::from_exec_report(&er, Some(9), None);
    match k {
        ReplyKind::TradeReport {
            filled_qty,
            filled_price,
            reply_seq,
            ref account,
            ..
        } => {
            assert_eq!(filled_qty, 300);
            assert_eq!(filled_price, Price::new(108340, 5).unwrap());
            assert_eq!(reply_seq, Some(9));
            assert_eq!(account, &AccountKey::new("A001", "0000001"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn reject_cancel_and_close_conversions() {
    let mut rej = base_report(ExecType::Rejected, OrdStatus::Rejected);
    rej.text = Some("K5002 unknown_market".into());
    rej.leaves_qty = 0;
    assert!(
        matches!(ReplyKind::from_exec_report(&rej, None, None), ReplyKind::NewReject { ref reason, .. } if reason == "K5002 unknown_market")
    );

    let mut cxl = base_report(ExecType::Canceled, OrdStatus::Canceled);
    cxl.leaves_qty = 0;
    let k = ReplyKind::from_exec_report(&cxl, None, None);
    assert!(matches!(k, ReplyKind::CancelSuccess { leaves_change: Some(lc), .. } if lc.quantity() == 1000));

    let exp = base_report(ExecType::Expired, OrdStatus::Expired);
    assert!(matches!(
        ReplyKind::from_exec_report(&exp, None, None),
        ReplyKind::OrderClosed { .. }
    ));

    let new = base_report(ExecType::New, OrdStatus::New);
    assert_eq!(
        ReplyKind::from_exec_report(&new, None, None),
        ReplyKind::NewAck {
            account: AccountKey::new("A001", "0000001"),
            order_id: 100001
        }
    );
}

#[test]
fn replace_conversion_uses_cached_original() {
    let mut er = base_report(ExecType::Replaced, OrdStatus::New);
    er.order_qty = 2000;
    er.leaves_qty = 2000;
    let cached = CachedOriginal {
        price: Some(Price::new(108300, 5).unwrap()),
        quantity: 1000,
    };
    match ReplyKind::from_exec_report(&er, Some(1), Some(cached)) {
        ReplyKind::ReplaceSuccess {
            original_price,
            original_quantity,
            new_quantity,
            new_price,
            leaves_change,
            ..
        } => {
            assert_eq!(original_price, Some(Price::new(108300, 5).unwrap()));
            assert_eq!(original_quantity, 1000);
            assert_eq!(new_quantity, 2000);
            assert_eq!(new_price, er.price);
            assert_eq!(
                leaves_change,
                Some(LeavesChange {
                    before: 1000,
                    after: 2000
                })
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn cancel_reject_conversion() {
    let cr = CancelReject {
        order_id: 100001,
        full_account: fa(),
        client_order_id: "RP-1".into(),
        orig_client_order_id: "CL-1".into(),
        market: Market::CnA,
        ord_status: OrdStatus::New,
        response_to: CxlRejResponseTo::Replace,
        reason: 99,
        text: "K5008 replace_not_supported".into(),
        transact_time_us: 0,
    };
    assert!(matches!(
        ReplyKind::from_cancel_reject(&cr),
        ReplyKind::ReplaceReject { order_id: 100001, .. }
    ));
}

#[test]
fn change_helpers() {
    let order = OrderNew {
        order_id: 7,
        full_account: fa(),
        client_order_id: "CL-7".into(),
        market: Some(Market::Fx),
        symbol: "EURUSD".into(),
        side: Side::Sell,
        ord_type: OrdType::Market,
        tif: TimeInForce::Ioc,
        price: Price::ZERO,
        qty: 10,
    };
    let mut c = Change::from_new_order(order, 55);
    assert_eq!(c.account(), AccountKey::new("A001", "0000001"));
    assert_eq!(c.session_id(), Some(55));
    assert_eq!(c.order_id(), Some(7));
    c.set_forward_packet(Arc::new(vec![1, 2, 3]));
    assert_eq!(c.take_forward_packet(), Some(vec![1, 2, 3]));
    assert_eq!(c.take_forward_packet(), None);

    let cancel = Change::from_cancel(
        OrderCancel {
            order_id: 8,
            orig_order_id: 7,
            full_account: fa(),
            client_order_id: "CX-8".into(),
            orig_client_order_id: "CL-7".into(),
        },
        55,
    );
    assert_eq!(cancel.order_id(), Some(8));

    let reply = Change::from_reply(
        ReplyKind::NewAck {
            account: AccountKey::new("A001", "0000001"),
            order_id: 7,
        },
        Some("CL-7".into()),
        Some("F1".into()),
    );
    assert_eq!(reply.cl_ord_id(), Some("CL-7"));
    assert_eq!(reply.exec_id(), Some("F1"));
    assert_eq!(reply.session_id(), None);

    let reason = RejectReason::new("quota_exceeded", "");
    assert_eq!(reason.to_string(), "quota_exceeded");
    assert_eq!(RejectReason::new("a", "b").to_string(), "a: b");
}

#[test]
fn queued_exposure_sums_per_side_at_a_fixed_scale() {
    let mut e = QueuedExposure::default();
    e.add(Side::Buy, &Price::new(168_800, 2).unwrap(), 100);
    e.add(Side::Buy, &Price::new(15, 1).unwrap(), 200);
    e.add(Side::Sell, &Price::new(1_088_345_678, 9).unwrap(), 1_000);
    e.add(Side::Sell, &Price::ZERO, 300);
    assert_eq!((e.orders, e.buy_qty, e.sell_qty), (4, 300, 1_300));
    // 1688.00 × 100 + 1.5 × 200 = 169,100; 1.088345678 × 1000 = 1088.345678.
    assert_eq!(e.buy_notional, 169_100 * 100_000_000);
    assert_eq!(e.sell_notional, 108_834_567_800);
}

#[test]
fn queue_changes_name_their_account_and_order() {
    let order = OrderNew {
        order_id: 7,
        full_account: fa(),
        client_order_id: "N7".into(),
        market: Some(Market::CnA),
        symbol: "600519".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: Price::new(168_800, 2).unwrap(),
        qty: 100,
    };
    let check = Change::queue_check(order, QueuedExposure::default());
    assert_eq!(
        (check.account(), check.order_id(), check.session_id()),
        (AccountKey::from(&fa()), Some(7), None)
    );
    let gone = Change::QueueWithdrawn {
        account_key: AccountKey::from(&fa()),
        order_id: 7,
        reason: "canceled".into(),
    };
    assert_eq!((gone.account(), gone.order_id()), (AccountKey::from(&fa()), Some(7)));
}
