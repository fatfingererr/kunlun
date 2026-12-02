//! Order book and report log tests with real FIX reports encoded by common's dialect.
//!
//! ClOrdIDs in the fixtures have the server's shape: `N`, `C` or `R` and 11 base-62
//! characters.

use bytes::Bytes;
use kunlun_client::common::engine::{CancelReject, CxlRejResponseTo, ExecReport};
use kunlun_client::common::fix_protocol::dialect::{decode_report, encode_cancel_reject, encode_exec_report, Header};
use kunlun_client::common::wire::client::MsgType;
use kunlun_client::{
    ExecEvent, ExecSource, ExecType, FullAccount, Market, NewOrderRequest, OrdStatus, OrdType, OrderSnapshot,
    OrderStatus, Price, Reject, RejectCode, Side, TimeInForce,
};

use super::orders::{OrderBook, OrderFilter, RejectNote};
use super::reports::{ReportFilter, ReportKind, ReportLog, PAGE_SIZE};

/// ClOrdID of order 7.
const CL_7: &str = "Nrcrr9idbTdz";

pub(super) fn fa() -> FullAccount {
    "A0010000001".parse().unwrap()
}

fn event(raw: Vec<u8>, reply_seq: u64, duplicate: bool) -> ExecEvent {
    let (meta, report) = decode_report(&raw).expect("valid fixture");
    ExecEvent {
        reply_seq,
        full_account: meta.full_account,
        poss_resend: meta.poss_dup,
        meta,
        report,
        trading_day: 20_261_029,
        duplicate,
        source: ExecSource::Live,
        raw: Bytes::from(raw),
        recv_ts_us: 1_793_275_200_000_000 + reply_seq,
    }
}

/// A report for order `order_id`; `ts` is both the MsgSeqNum and Tag 60 in milliseconds
/// (the precision of FIX timestamps), so reports with different times have different
/// dedup keys and keep their order.
#[allow(clippy::too_many_arguments)]
pub(super) fn exec(
    order_id: u64,
    cl: &str,
    orig: Option<&str>,
    exec_type: ExecType,
    status: OrdStatus,
    qty: u64,
    cum: u64,
    ts: i64,
) -> ExecEvent {
    emit(&exec_report(order_id, cl, orig, exec_type, status, qty, cum, ts))
}

/// The report [`exec`] sends, before encoding.
#[allow(clippy::too_many_arguments)]
fn exec_report(
    order_id: u64,
    cl: &str,
    orig: Option<&str>,
    exec_type: ExecType,
    status: OrdStatus,
    qty: u64,
    cum: u64,
    ts: i64,
) -> ExecReport {
    let terminal = status.is_terminal();
    ExecReport {
        exec_id: format!("F20261029{ts:010}"),
        order_id,
        full_account: fa(),
        client_order_id: cl.into(),
        orig_client_order_id: orig.map(str::to_string),
        market: Market::Fx,
        exchange: None,
        symbol: "EURUSD".into(),
        side: if ts % 2 == 0 { Side::Buy } else { Side::Sell },
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        exec_type,
        ord_status: status,
        order_qty: qty,
        price: Some(Price::new(108_345, 5).unwrap()),
        last_qty: 0,
        last_px: None,
        cum_qty: cum,
        leaves_qty: if terminal { 0 } else { qty - cum },
        avg_px: None,
        text: (exec_type == ExecType::Rejected).then(|| "invalid price".to_string()),
        ord_rej_reason: (exec_type == ExecType::Rejected).then_some(5),
        transact_time_us: ts * 1_000,
    }
}

/// Encodes `er` as [`exec`] does: MsgSeqNum is Tag 60 in milliseconds.
fn emit(er: &ExecReport) -> ExecEvent {
    let ts = er.transact_time_us / 1_000;
    event(
        encode_exec_report(
            er,
            &Header::for_market(Market::Fx, "KUNLUN-ORD", ts as u64, false, er.transact_time_us),
        ),
        ts as u64,
        false,
    )
}

pub(super) fn status(
    order_id: u64,
    cl: &str,
    client_ref: u32,
    ord_status: OrdStatus,
    reject_code: u16,
    ts_us: u64,
) -> OrderStatus {
    OrderStatus {
        full_account: fa(),
        order_id,
        client_order_id: cl.into(),
        client_ref,
        ord_status,
        reject_code,
        ts_us,
        text: String::new(),
    }
}

#[test]
fn an_order_sent_without_a_market_gets_the_one_its_symbol_implies() {
    let mut b = OrderBook::default();
    let form = |symbol: &str| NewOrderRequest {
        market: None,
        ..NewOrderRequest::limit(Market::CnA, symbol, Side::Buy, Price::new(19_212, 2).unwrap(), 400)
    };
    b.on_order_sent(1, &form("300502"), 10);
    b.on_order_sent(2, &form("EURUSD"), 10);
    b.on_order_sent(3, &form("ABCDEF"), 10);
    b.on_order_sent(4, &limit(1_000), 10);
    let market = |r: u32| b.find_by_client_ref(r).unwrap().market;
    assert_eq!(
        (market(1), market(2), market(3), market(4)),
        (Some(Market::CnA), Some(Market::Fx), None, Some(Market::Fx))
    );
}

fn limit(qty: u64) -> NewOrderRequest {
    NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Buy, Price::new(108_345, 5).unwrap(), qty)
}

#[test]
fn a_sent_order_is_pending_by_client_ref_until_its_status_names_it() {
    let mut b = OrderBook::default();
    b.on_order_sent(3, &limit(1_000), 50);
    let row = b.find_by_client_ref(3).unwrap();
    assert_eq!(
        (row.order_id, row.client_order_id.as_str(), row.status, row.qty),
        (None, "", OrdStatus::PendingNew, 1_000)
    );

    b.apply_status(&status(7, CL_7, 3, OrdStatus::New, 0, 90));
    assert_eq!(b.len(), 1);
    let row = b.find(7).unwrap();
    assert_eq!(
        (row.client_ref, row.client_order_id.as_str(), row.status),
        (Some(3), CL_7, OrdStatus::New)
    );
    assert_eq!(b.find_by_client_order_id(CL_7).unwrap().order_id, Some(7));

    // Reports are matched by order_id; a later status does not move the order back.
    b.apply_exec(&exec(
        7,
        CL_7,
        None,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        1_000,
        400,
        200,
    ));
    b.apply_status(&status(7, CL_7, 0, OrdStatus::New, 0, 150));
    let row = b.find(7).unwrap();
    assert_eq!(
        (row.status, row.cum_qty, row.leaves_qty),
        (OrdStatus::PartiallyFilled, 400, 600)
    );
    assert_eq!(b.len(), 1);
}

#[test]
fn the_order_list_shows_the_last_changed_first() {
    let mut b = OrderBook::default();
    // Three orders sent from here at 10, 20 and 30.
    for (r, at) in [(1, 10), (2, 20), (3, 30)] {
        b.on_order_sent(r, &limit(100), at);
    }
    let refs = |b: &OrderBook, closed: bool| {
        b.rows_by_time(closed)
            .iter()
            .map(|o| o.client_ref.unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(refs(&b, false), [3, 2, 1]);
    // The first is accepted at 40: it moves to the top.
    b.apply_status(&status(7, CL_7, 1, OrdStatus::New, 0, 40));
    assert_eq!(refs(&b, false), [1, 3, 2]);
    // The second fills at 50: listed only with the closed ones, at the top there.
    b.apply_status(&status(8, "Nrcrr9idbTe1", 2, OrdStatus::Filled, 0, 50));
    assert_eq!((refs(&b, false), refs(&b, true)), (vec![1, 3], vec![2, 1, 3]));
    // Two at the same time: the newest listed first, as before.
    b.on_order_sent(4, &limit(100), 50);
    assert_eq!(refs(&b, true), [4, 2, 1, 3]);
    // The insertion order is the one of `rows`.
    assert_eq!(
        b.rows(true).iter().map(|o| o.client_ref.unwrap()).collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );
}

#[test]
fn the_order_list_filters_by_side_symbol_and_market() {
    let mut b = OrderBook::default();
    let cna =
        |symbol: &str, side| NewOrderRequest::limit(Market::CnA, symbol, side, Price::new(168_800, 2).unwrap(), 200);
    b.on_order_sent(1, &cna("600519", Side::Buy), 10);
    b.on_order_sent(2, &cna("000001", Side::Sell), 20);
    b.on_order_sent(3, &limit(1_000), 30);
    // A symbol that implies no market: an order without one.
    b.on_order_sent(
        4,
        &NewOrderRequest {
            market: None,
            ..cna("ABCDEF", Side::Sell)
        },
        40,
    );
    b.on_order_sent(5, &cna("600519", Side::Sell), 50);
    let pick = |f: OrderFilter| {
        b.rows_by_time(true)
            .into_iter()
            .filter(|r| f.admits(r))
            .map(|r| r.client_ref.unwrap())
            .collect::<Vec<_>>()
    };
    let all = OrderFilter::default;
    assert_eq!(
        pick(all()),
        [5, 4, 3, 2, 1],
        "nothing chosen: every order, newest first"
    );
    assert_eq!(
        pick(OrderFilter {
            side: Some(Side::Buy),
            ..all()
        }),
        [3, 1]
    );
    assert_eq!(
        pick(OrderFilter {
            side: Some(Side::Sell),
            ..all()
        }),
        [5, 4, 2]
    );
    assert_eq!(
        pick(OrderFilter {
            symbol: Some("600519".into()),
            ..all()
        }),
        [5, 1]
    );
    assert_eq!(
        pick(OrderFilter {
            market: Some(Market::Fx),
            ..all()
        }),
        [3]
    );
    assert_eq!(
        pick(OrderFilter {
            market: Some(Market::CnA),
            ..all()
        }),
        [5, 2, 1],
        "the order without a market only under all"
    );
    assert_eq!(
        pick(OrderFilter {
            market: Some(Market::CnA),
            side: Some(Side::Sell),
            symbol: Some("600519".into()),
            ..all()
        }),
        [5]
    );
    assert_eq!(
        pick(OrderFilter {
            symbol: Some("600000".into()),
            ..all()
        }),
        Vec::<u32>::new()
    );

    // The symbol choice: the symbols listed, sorted, each once; a closed order's only when the
    // closed ones are listed.
    assert_eq!(b.symbols(true), ["000001", "600519", "ABCDEF", "EURUSD"]);
    b.apply_status(&status(8, "Nrcrr9idbTe1", 2, OrdStatus::Filled, 0, 60));
    assert_eq!(
        (b.symbols(false), b.symbols(true).len()),
        (vec!["600519", "ABCDEF", "EURUSD"], 4)
    );
}

#[test]
fn the_keyword_finds_each_of_its_words_in_any_column() {
    let f = |k: &str| OrderFilter {
        keyword: k.into(),
        ..OrderFilter::default()
    };
    let cells = [
        "委托成功",
        "贵州茅台 (600519)",
        "买入",
        "1688.00",
        "0/2",
        "—",
        "—",
        "A股",
        "Nrcrr9idbTa1",
        "2026-11-16 09:30:00.000",
    ];
    assert!(
        f("").keyword_matches(&cells) && f("   ").keyword_matches(&cells),
        "no keyword: every order"
    );
    for found in [
        "茅台",
        "600519",
        "买入",
        "1688",
        "0/2",
        "A股",
        "nrcrr9IDB",
        "09:30",
        "2026-11-16 09:30",
        " 买入  600519 ",
        "委托成功",
    ] {
        assert!(f(found).keyword_matches(&cells), "{found:?}");
    }
    for missing in ["卖出", "买入 600000", "外汇", "1689"] {
        assert!(!f(missing).keyword_matches(&cells), "{missing:?}");
    }
    assert!(f("eurusd Buy").keyword_matches(&["EURUSD", "Buy"]), "whatever the case");
    assert!(!f("x").keyword_matches(&[] as &[&str]));
}

#[test]
fn a_report_before_the_status_is_merged_into_the_pending_row() {
    let mut b = OrderBook::default();
    b.on_order_sent(3, &limit(1_000), 50);
    b.on_order_sent(4, &limit(2_000), 60);

    // The 150=0 report of the first order overtakes its status and gets a row of its own.
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 100));
    assert_eq!(b.len(), 3);
    assert_eq!(b.find(7).unwrap().client_ref, None);

    // The status names both; one row remains, in the place of the order sent first.
    b.apply_status(&status(7, CL_7, 3, OrdStatus::New, 0, 90));
    assert_eq!(b.len(), 2);
    let row = b.find(7).unwrap();
    assert_eq!(
        (row.client_ref, row.client_order_id.as_str(), row.status, row.leaves_qty),
        (Some(3), CL_7, OrdStatus::New, 1_000)
    );
    assert_eq!(b.find_by_client_ref(3).unwrap().order_id, Some(7));
    assert_eq!(b.find_by_client_order_id(CL_7).unwrap().client_ref, Some(3));
    let rows = b.rows(true);
    assert_eq!(
        (rows[0].client_ref, rows[0].order_id, rows[0].qty),
        (Some(4), None, 2_000)
    );
    assert_eq!(rows[1].order_id, Some(7));

    // The other pending order is still found after the merge and gets its own number.
    b.apply_status(&status(8, "Nrcrr9idbTe4", 4, OrdStatus::New, 0, 95));
    assert_eq!(b.len(), 2);
    assert_eq!(b.find(8).unwrap().client_ref, Some(4));
}

#[test]
fn reports_for_unknown_orders_create_rows_that_status_messages_join() {
    let mut b = OrderBook::default();
    b.apply_exec(&exec(
        8,
        "Nrcrr9idbTe4",
        None,
        ExecType::New,
        OrdStatus::New,
        500,
        0,
        100,
    ));
    b.apply_status(&status(8, "Nrcrr9idbTe4", 0, OrdStatus::New, 0, 90));
    assert_eq!(b.len(), 1);
    assert_eq!(b.rows(true)[0].symbol, "EURUSD");
    assert_eq!(b.rows(true)[0].client_order_id, "Nrcrr9idbTe4");

    // A status that names no order and answers no request has nothing to attach to.
    assert!(b
        .apply_status(&status(0, "", 0, OrdStatus::Rejected, 5005, 120))
        .is_none());
    assert!(b
        .apply_status(&status(0, "", 42, OrdStatus::Rejected, 5005, 120))
        .is_none());
    assert_eq!(b.len(), 1);
}

#[test]
fn snapshots_merge_without_moving_orders_backwards() {
    let mut b = OrderBook::default();
    b.apply_exec(&exec(
        7,
        CL_7,
        None,
        ExecType::Trade,
        OrdStatus::Filled,
        1_000,
        1_000,
        300,
    ));
    b.on_order_sent(5, &limit(300), 310);
    let snap = |order_id: u64, cl: &str, ord_status, updated_us| OrderSnapshot {
        order_id,
        client_order_id: cl.into(),
        market: Market::CnA,
        symbol: "600519".into(),
        side: Side::Sell,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: Price::new(168_800, 2).unwrap(),
        qty: 200,
        cum_qty: 0,
        leaves_qty: 200,
        ord_status,
        updated_us,
        avg_px: None,
    };
    b.apply_snapshot(&[
        snap(7, CL_7, OrdStatus::New, 200_000),
        snap(9, "Nrcrr9idbTf9", OrdStatus::New, 250_000),
        snap(10, "Nrcrr9idbTg0", OrdStatus::New, 260_000),
    ]);
    assert_eq!(b.len(), 4);
    let filled = b.find(7).unwrap();
    assert_eq!(
        (filled.status, filled.cum_qty, filled.symbol.as_str()),
        (OrdStatus::Filled, 1_000, "EURUSD")
    );
    let fresh = b.find_by_client_order_id("Nrcrr9idbTf9").unwrap();
    assert_eq!(
        (fresh.order_id, fresh.market, fresh.qty),
        (Some(9), Some(Market::CnA), 200)
    );
    assert_eq!(b.rows(false).len(), 3, "the filled order is hidden from the open list");

    // The snapshot already listed the order sent from here; its status merges the two.
    b.apply_status(&status(10, "Nrcrr9idbTg0", 5, OrdStatus::New, 0, 255_000));
    assert_eq!(b.len(), 3);
    let row = b.find(10).unwrap();
    assert_eq!(
        (row.client_ref, row.symbol.as_str(), row.status),
        (Some(5), "600519", OrdStatus::New)
    );
}

#[test]
fn snapshots_restore_the_average_price_unless_a_report_is_newer() {
    let px = |m: i64| Price::new(m, 5).unwrap();
    let filled = OrderSnapshot {
        order_id: 7,
        client_order_id: CL_7.into(),
        market: Market::Fx,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: px(108_345),
        qty: 1_000,
        cum_qty: 1_000,
        leaves_qty: 0,
        ord_status: OrdStatus::Filled,
        updated_us: 300_000,
        avg_px: Some(px(108_340)),
    };

    // After login or a reconnect the list is rebuilt from the snapshot alone.
    let mut b = OrderBook::default();
    b.apply_snapshot(std::slice::from_ref(&filled));
    let row = b.find(7).unwrap();
    assert_eq!(
        (row.status, row.cum_qty, row.avg_px),
        (OrdStatus::Filled, 1_000, Some(px(108_340)))
    );

    // A report at 400 ms filled 600 at an average of 1.08338.
    let mut b = OrderBook::default();
    let mut er = exec_report(
        7,
        CL_7,
        None,
        ExecType::Trade,
        OrdStatus::PartiallyFilled,
        1_000,
        600,
        400,
    );
    er.avg_px = Some(px(108_338));
    b.apply_exec(&emit(&er));
    assert_eq!(b.find(7).unwrap().avg_px, Some(px(108_338)), "tag 6 of the live report");

    // An older snapshot, or one with fewer fills, does not overwrite the report's average.
    let older = OrderSnapshot {
        cum_qty: 600,
        leaves_qty: 400,
        ord_status: OrdStatus::PartiallyFilled,
        updated_us: 300_000,
        avg_px: Some(px(108_345)),
        ..filled.clone()
    };
    let fewer = OrderSnapshot {
        cum_qty: 400,
        leaves_qty: 600,
        updated_us: 500_000,
        ..older.clone()
    };
    b.apply_snapshot(&[older, fewer]);
    let row = b.find(7).unwrap();
    assert_eq!(
        (row.status, row.cum_qty, row.avg_px),
        (OrdStatus::PartiallyFilled, 600, Some(px(108_338)))
    );

    // A newer snapshot with more fills brings its average; one without an average keeps it.
    b.apply_snapshot(&[OrderSnapshot {
        updated_us: 500_000,
        avg_px: Some(px(108_341)),
        ..filled.clone()
    }]);
    let row = b.find(7).unwrap();
    assert_eq!(
        (row.status, row.cum_qty, row.avg_px),
        (OrdStatus::Filled, 1_000, Some(px(108_341)))
    );
    b.apply_snapshot(&[OrderSnapshot {
        updated_us: 600_000,
        avg_px: None,
        ..filled
    }]);
    assert_eq!(b.find(7).unwrap().avg_px, Some(px(108_341)));
}

#[test]
fn closed_orders_never_reopen_and_duplicates_change_nothing() {
    let mut b = OrderBook::default();
    b.apply_exec(&exec(
        7,
        CL_7,
        None,
        ExecType::Canceled,
        OrdStatus::Canceled,
        1_000,
        0,
        300,
    ));
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 400));
    assert_eq!(b.find(7).unwrap().status, OrdStatus::Canceled);

    let mut b = OrderBook::default();
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 100));
    let mut dup = exec(7, CL_7, None, ExecType::Trade, OrdStatus::Filled, 1_000, 1_000, 200);
    dup.duplicate = true;
    assert!(b.apply_exec(&dup).is_some());
    assert_eq!(b.find(7).unwrap().status, OrdStatus::New);
}

#[test]
fn rejects_are_attributed_through_client_ref() {
    let mut b = OrderBook::default();
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 100));

    // A rejected cancel lands on the order it targeted and clears the "cancel sent" mark.
    b.on_request_sent(10, 7, true, 120);
    assert!(b.find(7).unwrap().cancel_sent_us.is_some());
    let i = b.apply_reject(&Reject::new(
        RejectCode::OrderAlreadyClosed,
        MsgType::Cancel,
        10,
        "order already closed",
    ));
    let row = b.row(i.unwrap()).unwrap();
    assert_eq!((row.order_id, row.status), (Some(7), OrdStatus::New));
    assert!(row.cancel_sent_us.is_none());
    assert_eq!(row.last_reject.as_ref().unwrap().text, "order already closed");

    // A rejected replace lands there too, and leaves a pending cancel's mark alone.
    b.on_request_sent(11, 7, false, 125);
    b.on_request_sent(12, 7, true, 126);
    let i = b.apply_reject(&Reject::new(
        RejectCode::ReplaceNotSupported,
        MsgType::Replace,
        11,
        "replace not supported",
    ));
    let row = b.row(i.unwrap()).unwrap();
    assert_eq!(
        (row.order_id, row.last_reject.as_ref().unwrap().code),
        (Some(7), Some(5008))
    );
    assert_eq!(row.cancel_sent_us, Some(126));

    // A new order refused by the gateway is its pending row, marked rejected.
    b.on_order_sent(13, &limit(10), 130);
    b.apply_reject(&Reject::new(
        RejectCode::RateLimited,
        MsgType::NewOrder,
        13,
        "rate limited",
    ));
    let row = b.find_by_client_ref(13).unwrap();
    assert_eq!((row.order_id, row.status), (None, OrdStatus::Rejected));

    // A new order rejected by the account service before it was numbered.
    b.on_order_sent(14, &limit(20), 140);
    b.apply_status(&status(0, "", 14, OrdStatus::Rejected, 5005, 145));
    let row = b.find_by_client_ref(14).unwrap();
    assert_eq!(
        (row.order_id, row.client_order_id.as_str(), row.status),
        (None, "", OrdStatus::Rejected)
    );
    assert_eq!(row.last_reject.as_ref().unwrap().code, Some(5005));

    // Unparsed frames (client_ref 0) and unknown requests attach to nothing.
    assert!(b
        .apply_reject(&Reject::new(RejectCode::InvalidField, MsgType::NewOrder, 0, "x"))
        .is_none());
    assert!(b
        .apply_reject(&Reject::new(RejectCode::RateLimited, MsgType::NewOrder, 99, "x"))
        .is_none());
    assert_eq!(b.len(), 3);
}

#[test]
fn a_message_names_its_order_by_clordid_then_order_id_then_request() {
    let mut b = OrderBook::default();
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 100));
    b.on_request_sent(10, 7, true, 120);
    b.on_order_sent(13, &limit(10), 130);
    let symbol_qty = |r: Option<&super::orders::OrderRow>| r.map(|r| (r.symbol.clone(), r.qty));
    let order_7 = Some(("EURUSD".to_string(), 1_000));

    // The ClOrdID first; a cancel's own ClOrdID names no order, the order_id does.
    assert_eq!(symbol_qty(b.find_for_message(Some(CL_7), None, None)), order_7);
    assert_eq!(
        symbol_qty(b.find_for_message(Some("Crcrr9idbTg2"), Some(7), None)),
        order_7
    );
    // A request sent from here: the cancel's target, or the pending new order itself.
    assert_eq!(symbol_qty(b.find_for_message(None, None, Some(10))), order_7);
    assert_eq!(
        symbol_qty(b.find_for_message(None, None, Some(13))),
        Some(("EURUSD".to_string(), 10))
    );
    assert_eq!(b.find_for_message(Some("Nrcrr9idbTzz"), Some(99), Some(99)), None);
    assert_eq!(b.find_for_message(None, None, None), None);

    // A row that only a status named has nothing to describe; the request still does.
    b.apply_status(&status(8, "Nrcrr9idbTe5", 0, OrdStatus::New, 0, 140));
    assert_eq!(b.find_for_message(Some("Nrcrr9idbTe5"), Some(8), None), None);
    assert_eq!(
        symbol_qty(b.find_for_message(Some("Nrcrr9idbTe5"), Some(8), Some(13))),
        Some(("EURUSD".to_string(), 10))
    );

    // The brief copies what the summary line names.
    let brief = b.find(7).unwrap().brief();
    assert_eq!(
        (brief.market, brief.symbol.as_str(), brief.qty, brief.cum_qty),
        (Some(Market::Fx), "EURUSD", 1_000, 0)
    );
    assert_eq!(brief.price, Price::new(108_345, 5));
}

#[test]
fn replaces_and_cancel_rejects_update_the_original_order() {
    let mut b = OrderBook::default();
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 100));
    b.apply_exec(&exec(
        7,
        "Rrcrr9idbTf1",
        Some(CL_7),
        ExecType::Replaced,
        OrdStatus::New,
        800,
        0,
        200,
    ));
    assert_eq!(b.len(), 1);
    let row = b.find(7).unwrap();
    assert_eq!((row.qty, row.client_order_id.as_str()), (800, CL_7));

    let cr = CancelReject {
        order_id: 7,
        full_account: fa(),
        client_order_id: "Crcrr9idbTg2".into(),
        orig_client_order_id: CL_7.into(),
        market: Market::Fx,
        ord_status: OrdStatus::New,
        response_to: CxlRejResponseTo::Cancel,
        reason: 1,
        text: "too late to cancel".into(),
        transact_time_us: 300_000,
    };
    let ev = event(
        encode_cancel_reject(&cr, &Header::for_market(Market::Fx, "KUNLUN-ORD", 300, false, 300_000)),
        3,
        false,
    );
    b.apply_exec(&ev);
    let row = b.find(7).unwrap();
    assert_eq!(row.last_reject.as_ref().unwrap().text, "too late to cancel");
    assert_eq!(row.status, OrdStatus::New);

    let mut log = ReportLog::default();
    let id = log.push(&ev);
    let r = log.get(id).unwrap();
    assert_eq!(r.kind, ReportKind::CancelReject);
    assert_eq!(r.response_to, Some(CxlRejResponseTo::Cancel));
    assert_eq!(r.text.as_deref(), Some("too late to cancel"));
    assert_eq!(
        (r.client_order_id.as_str(), r.orig_client_order_id.as_deref()),
        ("Crcrr9idbTg2", Some(CL_7))
    );
}

/// ClOrdID of the queued order 70000 on its release day.
const CL_Q: &str = "Nrcrr9idbTq1";
/// Text of the queued status of a release on Thursday 2026-11-05 at 09:29 Shanghai time.
const QUEUED: &str = "queued release_at=2026-11-05T09:29:00+08:00 day=20261105";

/// An order status with a text.
fn said(
    order_id: u64,
    cl: &str,
    client_ref: u32,
    ord_status: OrdStatus,
    reject_code: u16,
    ts_us: u64,
    text: &str,
) -> OrderStatus {
    OrderStatus {
        text: text.into(),
        ..status(order_id, cl, client_ref, ord_status, reject_code, ts_us)
    }
}

fn cna_limit(qty: u64) -> NewOrderRequest {
    NewOrderRequest::limit(Market::CnA, "600519", Side::Buy, Price::new(168_800, 2).unwrap(), qty)
}

/// A snapshot entry of a queued A-share order.
fn queued_snapshot(order_id: u64, cl: &str, qty: u64, updated_us: u64) -> OrderSnapshot {
    OrderSnapshot {
        order_id,
        client_order_id: cl.into(),
        market: Market::CnA,
        symbol: "600519".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: Price::new(168_800, 2).unwrap(),
        qty,
        cum_qty: 0,
        leaves_qty: qty,
        ord_status: OrdStatus::PendingNew,
        updated_us,
        avg_px: None,
    }
}

/// A book with the A-share order 70000 sent from here as `client_ref` 3 and queued.
fn queued_book() -> OrderBook {
    let mut b = OrderBook::default();
    b.on_order_sent(3, &cna_limit(100), 50);
    b.apply_status(&said(70_000, CL_Q, 3, OrdStatus::PendingNew, 0, 60, QUEUED));
    b
}

#[test]
fn a_queued_order_keeps_its_release_and_follows_the_account_wide_statuses() {
    let mut b = queued_book();
    let row = b.find(70_000).unwrap();
    assert_eq!(
        (row.client_ref, row.client_order_id.as_str(), row.status),
        (Some(3), CL_Q, OrdStatus::PendingNew)
    );
    assert!(row.is_queued() && row.is_open());
    let release = row.release.unwrap();
    assert_eq!(
        (release.day, release.short_time()),
        (20_261_105, "11/5 09:29".to_string())
    );
    assert!(b.take_order_queries().is_empty(), "the row already names the order");

    // The release: accepted for every session with client_ref 0 and the ClOrdID it was sent with.
    b.apply_status(&said(70_000, "Nrcrr9idbTr2", 0, OrdStatus::New, 0, 70, "accepted"));
    let row = b.find(70_000).unwrap();
    assert_eq!(
        (row.status, row.client_order_id.as_str(), row.client_ref),
        (OrdStatus::New, "Nrcrr9idbTr2", Some(3))
    );
    assert!(!row.is_queued());
    // Then the order service's reports drive it.
    b.apply_exec(&exec(
        70_000,
        "Nrcrr9idbTr2",
        None,
        ExecType::New,
        OrdStatus::New,
        100,
        0,
        100,
    ));
    b.apply_exec(&exec(
        70_000,
        "Nrcrr9idbTr2",
        None,
        ExecType::Trade,
        OrdStatus::Filled,
        100,
        100,
        200,
    ));
    assert_eq!((b.find(70_000).unwrap().status, b.len()), (OrdStatus::Filled, 1));
    assert!(b.take_order_queries().is_empty());
}

#[test]
fn a_queued_order_canceled_expired_or_rejected_in_the_queue_closes() {
    // Canceled in the queue: the "cancel sent" mark goes, no report follows.
    let mut b = queued_book();
    b.on_request_sent(4, 70_000, true, 80);
    assert!(b.find(70_000).unwrap().cancel_sent_us.is_some());
    b.apply_status(&said(70_000, CL_Q, 0, OrdStatus::Canceled, 0, 90, "canceled in queue"));
    let row = b.find(70_000).unwrap();
    assert_eq!(
        (row.status, row.cancel_sent_us, row.last_reject.is_none()),
        (OrdStatus::Canceled, None, true)
    );
    assert!(!row.is_open() && !row.is_queued());

    // Expired: not sent within its session.
    let mut b = queued_book();
    b.on_request_sent(4, 70_000, true, 80);
    b.apply_status(&said(
        70_000,
        CL_Q,
        0,
        OrdStatus::Expired,
        0,
        90,
        "expired in queue: not_released_in_window",
    ));
    let row = b.find(70_000).unwrap();
    assert_eq!((row.status, row.cancel_sent_us), (OrdStatus::Expired, None));

    // Rejected when it was sent: the rejection is kept with its code.
    let mut b = queued_book();
    b.apply_status(&said(
        70_000,
        CL_Q,
        0,
        OrdStatus::Rejected,
        5010,
        90,
        "release: 600519 not allowed",
    ));
    let row = b.find(70_000).unwrap();
    assert_eq!(row.status, OrdStatus::Rejected);
    assert_eq!(
        row.last_reject,
        Some(RejectNote {
            code: Some(5010),
            text: "release: 600519 not allowed".into()
        })
    );
    // A closed order stays closed when a late queued status comes.
    b.apply_status(&said(70_000, CL_Q, 0, OrdStatus::PendingNew, 0, 95, QUEUED));
    assert_eq!(b.find(70_000).unwrap().status, OrdStatus::Rejected);
}

#[test]
fn account_wide_statuses_never_match_by_client_ref_and_ask_for_unknown_orders() {
    let mut b = OrderBook::default();
    // Two orders sent from here, not answered yet, and a cancel of a listed order.
    b.on_order_sent(1, &cna_limit(100), 10);
    b.on_order_sent(2, &cna_limit(200), 11);
    b.apply_exec(&exec(7, CL_7, None, ExecType::New, OrdStatus::New, 1_000, 0, 100));
    b.on_request_sent(5, 7, true, 120);
    // Another terminal of the account queued order 900; its status reaches this one.
    b.apply_status(&said(900, "Nrcrr9idbTz9", 0, OrdStatus::PendingNew, 0, 130, QUEUED));
    assert_eq!(b.len(), 4, "a row of its own");
    for (r, qty) in [(1, 100), (2, 200)] {
        let row = b.find_by_client_ref(r).unwrap();
        assert_eq!(
            (row.order_id, row.qty, row.status),
            (None, qty, OrdStatus::PendingNew),
            "client_ref {r} untouched"
        );
    }
    let row = b.find(900).unwrap();
    assert!(row.is_queued() && row.symbol.is_empty());
    assert_eq!(b.find(7).unwrap().cancel_sent_us, Some(120));
    assert_eq!(b.take_order_queries(), [900], "the row asks for its order");
    // Every status before the answer asks again, once per take.
    b.apply_status(&said(900, "Nrcrr9idbTz9", 0, OrdStatus::PendingNew, 0, 131, QUEUED));
    b.apply_status(&said(900, "Nrcrr9idbTz9", 0, OrdStatus::PendingNew, 0, 132, QUEUED));
    assert_eq!(b.take_order_queries(), [900]);
    assert!(b.take_order_queries().is_empty());
    // The answer fills the row in; later statuses ask no more.
    b.apply_snapshot(&[queued_snapshot(900, "Nrcrr9idbTz9", 300, 140)]);
    let row = b.find(900).unwrap();
    assert_eq!((row.symbol.as_str(), row.qty), ("600519", 300));
    assert_eq!(row.release.unwrap().day, 20_261_105, "the snapshot keeps the release");
    b.apply_status(&said(900, "Nrcrr9idbTz9", 0, OrdStatus::New, 0, 150, "accepted"));
    assert!(b.take_order_queries().is_empty());
    assert_eq!(b.find(900).unwrap().status, OrdStatus::New);
}

#[test]
fn an_amendment_in_the_queue_asks_for_the_order_again() {
    let mut b = queued_book();
    b.on_request_sent(6, 70_000, false, 70);
    b.apply_status(&said(
        70_000,
        CL_Q,
        0,
        OrdStatus::PendingNew,
        0,
        80,
        "queued release_at=2026-11-05T09:29:00+08:00 day=20261105 replaced",
    ));
    let row = b.find(70_000).unwrap();
    assert!(row.is_queued() && row.release.unwrap().replaced);
    assert_eq!(b.take_order_queries(), [70_000]);
    b.apply_snapshot(&[queued_snapshot(70_000, CL_Q, 200, 85)]);
    assert_eq!(
        b.find(70_000).unwrap().qty,
        200,
        "the answer brings the amended quantity"
    );
    // The release moved by a holiday: the row shows the later time and asks for nothing.
    b.apply_status(&said(
        70_000,
        CL_Q,
        0,
        OrdStatus::PendingNew,
        0,
        90,
        "queued release_at=2026-11-06T09:29:00+08:00 day=20261106",
    ));
    let release = b.find(70_000).unwrap().release.unwrap();
    assert_eq!((release.day, release.replaced), (20_261_106, false));
    assert!(b.take_order_queries().is_empty());
}

#[test]
fn a_snapshot_shows_a_pending_new_order_as_queued_without_a_time() {
    let mut b = OrderBook::default();
    b.on_order_sent(1, &cna_limit(100), 10);
    assert!(
        !b.find_by_client_ref(1).unwrap().is_queued(),
        "sent from here and not answered yet"
    );
    b.apply_snapshot(&[queued_snapshot(901, "Nrcrr9idbTz8", 100, 20)]);
    let row = b.find(901).unwrap();
    assert!(row.is_queued());
    assert_eq!(row.release, None);
}

#[test]
fn report_rows_keep_flags_and_readable_fix() {
    let mut log = ReportLog::default();
    let mut ev = exec(7, CL_7, None, ExecType::Rejected, OrdStatus::Rejected, 1_000, 0, 100);
    ev.duplicate = true;
    ev.source = ExecSource::Backfill;
    let id = log.push(&ev);
    let row = log.get(id).unwrap().clone();
    assert!(row.duplicate && row.backfill && !row.poss_resend && row.flagged());
    assert!(
        row.fix.starts_with("8=FIX.4.4|") && row.fix.contains("|35=8|") && row.fix.ends_with('|'),
        "{}",
        row.fix
    );
    assert_eq!(
        (row.order_id, row.exec_type, row.ord_rej_reason),
        (7, Some(ExecType::Rejected), Some(5))
    );
    assert_eq!(row.client_order_id, CL_7);
    assert_eq!(row.text.as_deref(), Some("invalid price"));
    assert_eq!(
        row.dedup_fields,
        ("KUNLUN-FX".to_string(), "KUNLUN-ORD".to_string(), 100)
    );
}

#[test]
fn reports_filter_and_page_newest_first() {
    let mut log = ReportLog::default();
    for ts in 1..=250 {
        log.push(&exec(
            ts as u64,
            &format!("N{ts:011}"),
            None,
            ExecType::New,
            OrdStatus::New,
            100,
            0,
            ts,
        ));
    }
    let all = log.page(&ReportFilter::default(), 0);
    assert_eq!((all.matching, all.pages, all.rows.len()), (250, 3, PAGE_SIZE));
    assert_eq!(all.rows[0].client_order_id, "N00000000250");
    let last = log.page(&ReportFilter::default(), 99);
    assert_eq!((last.page, last.rows.len()), (2, 50));

    let buys = ReportFilter {
        side: Some(Side::Buy),
        ..ReportFilter::default()
    };
    assert_eq!(log.page(&buys, 0).matching, 125);
    let text = ReportFilter {
        text: "11=n00000000017|".into(),
        ..ReportFilter::default()
    };
    assert_eq!(log.page(&text, 0).matching, 1);
    let by_id = ReportFilter {
        text: "42".into(),
        ..ReportFilter::default()
    };
    assert!(log.page(&by_id, 0).rows.iter().any(|r| r.order_id == 42));
    let rejects = ReportFilter {
        kind: Some(ReportKind::CancelReject),
        ..ReportFilter::default()
    };
    assert_eq!((log.page(&rejects, 0).matching, log.page(&rejects, 0).pages), (0, 1));
    let flagged = ReportFilter {
        flagged_only: true,
        ..ReportFilter::default()
    };
    assert_eq!(log.page(&flagged, 0).matching, 0);
}
