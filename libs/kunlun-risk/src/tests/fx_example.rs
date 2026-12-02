//! The FX worked example, step by step (USD cash 100,000.00 with an unrealized loss of 5,000.00,
//! so a 95,000.00 baseline; 5 % margin; EURUSD long 200,000 with levels [100,000, 300,000];
//! GBPUSD not held; no JPY cash), and the FX cases beyond it: replace requests, short positions,
//! orders crossing into the next risk day, and fills racing the baseline.

use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::Ccy;
use kunlun_common::risk::RiskMode;
use kunlun_common::risk_management::{LeavesChange, ReplyKind};
use kunlun_common::wire::codec::ReplaceChange;

use super::*;
use crate::config::MarketConfig;

const D: &str = "2026-11-10";

fn fx_config() -> RiskConfig {
    config(&[(Market::Fx, RiskMode::Enforce)])
}

fn row(hwm: Option<u64>) -> BaselineAccount {
    let mut r = account_row(
        vec![cash(Ccy::USD, "100000.00", "5000.00")],
        vec![pos(Market::Fx, "EURUSD", 200_000, 150_000)],
    );
    r.reply_seq_hwm = hwm;
    r
}

fn started(dir: &std::path::Path, cfg: &RiskConfig) -> Engine {
    let mut e = open(dir, cfg);
    e.expect_day(day(D));
    e.on_baseline(&baseline(day(D), &[Market::Fx], vec![row(None)]))
        .unwrap();
    e
}

fn replace_success(id: u64, new_price: Option<&str>, new_qty: u64, before: u64, after: u64, seq: u64) -> ReplyKind {
    ReplyKind::ReplaceSuccess {
        account: acct(),
        order_id: id,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        original_price: None,
        original_quantity: before,
        new_price: new_price.map(px),
        new_quantity: new_qty,
        filled_quantity: 0,
        leaves_change: Some(LeavesChange { before, after }),
        reply_seq: Some(seq),
    }
}

#[test]
fn fx_example_step_by_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path(), &fx_config());
    let p = pool(&e, Ccy::USD);
    assert_eq!(
        (p.base_cash, p.adj_margin, p.effective_base(), p.limit),
        (amt("100000"), amt("5000"), amt("95000"), amt("95000"))
    );
    let s = sym(&e, Market::Fx, "EURUSD");
    assert_eq!(
        (s.base_qty, s.lower, s.upper, s.sellable_base),
        (200_000, 100_000, 300_000, None)
    );

    // 1. Buy EURUSD 100,000 @1.08500: nothing to cover, all opens; 5,425.00 of margin.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000),
    ));
    assert_eq!(pool(&e, Ccy::USD).used, amt("5425.00"));
    let o = e.store().account(&fx_fa()).unwrap().orders.get(&1).cloned().unwrap();
    assert_eq!((o.open_left, o.close_left, o.held), (100_000, 0, amt("5425")));

    // 2. Filled 100,000 @1.08480: a refund of 1.00.
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 100_000, "1.08480", 11))
        .unwrap();
    assert_eq!(pool(&e, Ccy::USD).used, amt("5424.00"));
    let s = sym(&e, Market::Fx, "EURUSD");
    assert_eq!((s.qty_now(), s.wb, s.ws), (300_000, 0, 0));

    // 3. Sell 250,000: 300,000 − 0 − 250,000 = 50,000 < 100,000.
    let r = e.check_new_order(
        &acct(),
        &limit_order(3, Market::Fx, "EURUSD", Side::Sell, "1.08600", 250_000),
    );
    assert_reject(
        &r,
        5017,
        "risk: below_lower market=fx symbol=EURUSD qty=300000 working=0 order=250000 lower=100000",
    );

    // 4. Sell 150,000 @1.08600: closes the long position, no margin.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(4, Market::Fx, "EURUSD", Side::Sell, "1.08600", 150_000),
    ));
    let o = e.store().account(&fx_fa()).unwrap().orders.get(&4).cloned().unwrap();
    assert_eq!((o.open_left, o.close_left, o.held), (0, 150_000, amt("0")));
    assert_eq!(
        (pool(&e, Ccy::USD).used, sym(&e, Market::Fx, "EURUSD").ws),
        (amt("5424.00"), 150_000)
    );

    // 5. Sell GBPUSD 10,000 @1.27000: not held, not set: [0, 0].
    let r = e.check_new_order(
        &acct(),
        &limit_order(5, Market::Fx, "GBPUSD", Side::Sell, "1.27000", 10_000),
    );
    assert_reject(
        &r,
        5017,
        "risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0",
    );

    // 6. The manager allows GBPUSD short to 50,000; the upper level keeps its default, 0 for a
    //    symbol not held (an upper level given as 0 would set none).
    assert!(e
        .on_settings(
            &acct(),
            Some(&with_level(
                settings(1, day(D)),
                Market::Fx,
                "GBPUSD",
                Some(-50_000),
                None
            ))
        )
        .unwrap());
    assert_eq!(
        (sym(&e, Market::Fx, "GBPUSD").lower, sym(&e, Market::Fx, "GBPUSD").upper),
        (-50_000, 0)
    );

    // 7. Sell GBPUSD 50,000 @1.27000: opens a short position; 3,175.00 of margin.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(7, Market::Fx, "GBPUSD", Side::Sell, "1.27000", 50_000),
    ));
    assert_eq!(pool(&e, Ccy::USD).used, amt("8599.00"));

    // 8. Filled 50,000 @1.27100: a sell filled higher pays 2.50 more.
    e.apply_report(&acct(), &trade(7, "GBPUSD", Side::Sell, 50_000, "1.27100", 12))
        .unwrap();
    assert_eq!(pool(&e, Ccy::USD).used, amt("8601.50"));
    assert_eq!(sym(&e, Market::Fx, "GBPUSD").qty_now(), -50_000);

    // 9. Market buy EURUSD 10,000.
    assert_reject(
        &e.check_new_order(&acct(), &market_order(9, Market::Fx, "EURUSD", Side::Buy, 10_000)),
        5019,
        "risk: market_order market=fx side=buy",
    );

    // 10. Buy USDJPY 10,000 @150.250: the JPY pool has no cash.
    let r = e.check_new_order(
        &acct(),
        &limit_order(10, Market::Fx, "USDJPY", Side::Buy, "150.250", 10_000),
    );
    assert_reject(&r, 5015, "risk: day_limit ccy=JPY market=fx used=0 limit=0 order=75125");

    // Buying back the short position closes it: no margin.
    assert!(e
        .on_settings(
            &acct(),
            Some(&with_level(
                settings(2, day(D)),
                Market::Fx,
                "GBPUSD",
                Some(-50_000),
                None
            ))
        )
        .unwrap());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(11, Market::Fx, "GBPUSD", Side::Buy, "1.30000", 50_000),
    ));
    assert_eq!(pool(&e, Ccy::USD).used, amt("8601.50"));
    assert_reject(
        &e.check_new_order(&acct(), &limit_order(12, Market::Fx, "GBPUSD", Side::Buy, "1.30000", 1)),
        5016,
        "risk: above_upper market=fx symbol=GBPUSD qty=-50000 working=50000 order=1 upper=0",
    );

    let plan = e.plan(&acct()).unwrap();
    assert_eq!(
        plan.market(Market::Fx).map(|m| (m.mode, m.ready)),
        Some((RiskMode::Enforce, true))
    );
    let p = plan.pool(Ccy::USD).unwrap();
    assert_eq!(
        (p.base_cash, p.adj_margin, p.effective_base(), p.used, p.markets.clone()),
        (
            amt("100000"),
            amt("5000"),
            amt("95000"),
            amt("8601.50"),
            vec![Market::Fx]
        )
    );
    assert_eq!(plan.symbol(Market::Fx, "GBPUSD").unwrap().sellable, None);
}

fn fx_fa() -> kunlun_common::account_id::FullAccount {
    fa()
}

#[test]
fn unrealized_loss_deduction_can_be_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let mc = MarketConfig {
        deduct_unrealized_loss: Some(false),
        ..MarketConfig::with_mode(RiskMode::Enforce)
    };
    let e = started(dir.path(), &config_with(Market::Fx, mc));
    let p = pool(&e, Ccy::USD);
    assert_eq!((p.adj_margin, p.limit), (amt("0"), amt("100000")));
}

#[test]
fn replace_price_up_takes_margin_and_never_falls() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path(), &fx_config());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000),
    ));
    // Up to 1.08600: 5,430.00 instead of 5,425.00.
    let r = e.check_replace(&acct(), &replace(2, 1, ReplaceChange::Price(px("1.08600"))));
    assert_pass(&r);
    assert!(r.wrote_wal);
    assert_eq!(pool(&e, Ccy::USD).used, amt("5430.00"));
    // Down to 1.08000: the reserved price stays, nothing changes.
    assert_pass(&e.check_replace(&acct(), &replace(3, 1, ReplaceChange::Price(px("1.08000")))));
    assert_eq!(pool(&e, Ccy::USD).used, amt("5430.00"));
    // The same request again passes without a record.
    assert!(
        !e.check_replace(&acct(), &replace(3, 1, ReplaceChange::Price(px("1.08000"))))
            .wrote_wal
    );
    let o = e.store().account(&fa()).unwrap().orders.get(&1).cloned().unwrap();
    assert_eq!((o.reserved_px, o.pending_replaces.len()), (px("1.08600"), 2));
    // The success of the lower price matches request 3; request 2 is still pending.
    assert!(e
        .apply_report(
            &acct(),
            &replace_success(1, Some("1.08000"), 100_000, 100_000, 100_000, 21)
        )
        .unwrap());
    let o = e.store().account(&fa()).unwrap().orders.get(&1).cloned().unwrap();
    assert_eq!(
        o.pending_replaces.iter().map(|p| p.request_id).collect::<Vec<_>>(),
        vec![2]
    );
    // Request 2 is rejected: back to 1.08500 and 5,425.00.
    assert!(e
        .apply_report(
            &acct(),
            &ReplyKind::ReplaceReject {
                account: acct(),
                order_id: 1,
                reason: "late".into()
            }
        )
        .unwrap());
    assert_eq!(pool(&e, Ccy::USD).used, amt("5425.00"));
    assert_eq!(e.store().account(&fa()).unwrap().orders[&1].reserved_px, px("1.08500"));
    // A fill now settles at the fill price.
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 100_000, "1.08400", 22))
        .unwrap();
    assert_eq!(pool(&e, Ccy::USD).used, amt("5420.00"));
}

#[test]
fn replace_quantity_up_is_checked_down_is_given_back_on_success() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path(), &fx_config());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 50_000),
    ));
    assert_eq!(pool(&e, Ccy::USD).used, amt("2712.50"));
    // Up to 80,000: 200,000 + 50,000 + 30,000 ≤ 300,000; 30,000 more opens.
    assert_pass(&e.check_replace(&acct(), &replace(2, 1, ReplaceChange::Qty(80_000))));
    assert_eq!(
        (pool(&e, Ccy::USD).used, sym(&e, Market::Fx, "EURUSD").wb),
        (amt("4340.00"), 80_000)
    );
    // Up to 120,000 would pass the upper level.
    let r = e.check_replace(&acct(), &replace(3, 1, ReplaceChange::Qty(120_000)));
    assert_reject(
        &r,
        5016,
        "risk: above_upper market=fx symbol=EURUSD qty=200000 working=80000 order=40000 upper=300000",
    );
    assert!(r.wrote_wal);
    // Down to 60,000: nothing at the request, 20,000 back on success.
    assert_pass(&e.check_replace(&acct(), &replace(4, 1, ReplaceChange::Qty(60_000))));
    assert_eq!(pool(&e, Ccy::USD).used, amt("4340.00"));
    e.apply_report(&acct(), &replace_success(1, None, 80_000, 50_000, 80_000, 31))
        .unwrap();
    e.apply_report(&acct(), &replace_success(1, None, 60_000, 80_000, 60_000, 32))
        .unwrap();
    assert_eq!(
        (pool(&e, Ccy::USD).used, sym(&e, Market::Fx, "EURUSD").wb),
        (amt("3255.00"), 60_000)
    );
    let o = e.store().account(&fa()).unwrap().orders[&1].clone();
    assert_eq!(
        (o.qty, o.leaves, o.open_left, o.held, o.pending_replaces.len()),
        (60_000, 60_000, 60_000, amt("3255"), 0)
    );
    // A replace that never left the account service is reversed (the newest one).
    assert_pass(&e.check_replace(&acct(), &replace(5, 1, ReplaceChange::Qty(70_000))));
    assert_eq!(pool(&e, Ccy::USD).used, amt("3797.50"));
    assert!(e.restore_replace(&acct(), 1, "forward_failed").unwrap());
    assert_eq!(
        (pool(&e, Ccy::USD).used, sym(&e, Market::Fx, "EURUSD").wb),
        (amt("3255.00"), 60_000)
    );
    assert!(!e.restore_replace(&acct(), 1, "forward_failed").unwrap());
    // Cancel: the rest goes back.
    e.apply_report(&acct(), &cancel(1, "EURUSD", Side::Buy, 60_000, 0))
        .unwrap();
    assert_eq!(
        (pool(&e, Ccy::USD).used, sym(&e, Market::Fx, "EURUSD").wb),
        (amt("0"), 0)
    );
    assert!(e.store().account(&fa()).unwrap().orders.is_empty());
}

#[test]
fn fills_take_the_closing_part_first_and_releases_the_opening_part_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path(), &fx_config());
    assert!(e
        .on_settings(
            &acct(),
            Some(&with_level(
                settings(1, day(D)),
                Market::Fx,
                "EURUSD",
                Some(-100_000),
                Some(300_000)
            ))
        )
        .unwrap());
    // Sell 250,000 against a long 200,000: 200,000 closes, 50,000 opens short (2,712.50).
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Sell, "1.08500", 250_000),
    ));
    let o = e.store().account(&fa()).unwrap().orders[&1].clone();
    assert_eq!((o.close_left, o.open_left, o.held), (200_000, 50_000, amt("2712.50")));
    // A fill of 210,000 @1.08600: 200,000 closing, 10,000 opening (542.50 + 0.50 at the higher price).
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Sell, 210_000, "1.08600", 1))
        .unwrap();
    let o = e.store().account(&fa()).unwrap().orders[&1].clone();
    assert_eq!((o.close_left, o.open_left, o.held), (0, 40_000, amt("2170.00")));
    assert_eq!(pool(&e, Ccy::USD).used, amt("2713.00"));
    // Cancel the rest: the opening 40,000 gives back 2,170.00.
    e.apply_report(&acct(), &cancel(1, "EURUSD", Side::Sell, 40_000, 0))
        .unwrap();
    assert_eq!(pool(&e, Ccy::USD).used, amt("543.00"));
    assert_eq!(sym(&e, Market::Fx, "EURUSD").qty_now(), -10_000);
}

#[test]
fn working_orders_cross_into_the_next_day() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path(), &fx_config());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000),
    ));
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 40_000, "1.08500", 1))
        .unwrap();
    assert_eq!(pool(&e, Ccy::USD).used, amt("5425.00"));
    let d2 = day("2026-11-11");
    e.expect_day(d2);
    let mut r2 = account_row(
        vec![cash(Ccy::USD, "100000", "0")],
        vec![pos(Market::Fx, "EURUSD", 240_000, 0)],
    );
    r2.reply_seq_hwm = None;
    e.on_baseline(&baseline(d2, &[Market::Fx], vec![r2])).unwrap();
    // The unfilled 60,000 opening part (3,255.00) counts on the new day.
    let p = pool(&e, Ccy::USD);
    assert_eq!((p.used, p.limit), (amt("3255.00"), amt("100000")));
    let s = sym(&e, Market::Fx, "EURUSD");
    assert_eq!(
        (s.base_qty, s.wb, s.bought, s.lower, s.upper),
        (240_000, 60_000, 0, 120_000, 360_000)
    );
    let o = e.store().account(&fa()).unwrap().orders[&1].clone();
    assert_eq!((o.leaves, o.day), (60_000, Some(day(D))));
    // It settles normally afterwards; a repeated fill of the previous day is still recognized.
    assert!(!e
        .apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 40_000, "1.08500", 1))
        .unwrap());
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 60_000, "1.08300", 2))
        .unwrap();
    assert_eq!(pool(&e, Ccy::USD).used, amt("3249.00"));
    assert_eq!(sym(&e, Market::Fx, "EURUSD").qty_now(), 300_000);
}

#[test]
fn fills_around_the_baseline_are_matched_by_report_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path(), &fx_config());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000),
    ));
    // Before the next baseline the engine applies fills 5 and 6; the position service had booked
    // up to 5 when it was read (200,000 + 10,000).
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 10_000, "1.08500", 5))
        .unwrap();
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 20_000, "1.08500", 6))
        .unwrap();
    let d2 = day("2026-11-11");
    e.expect_day(d2);
    let mut r2 = account_row(
        vec![cash(Ccy::USD, "100000", "0")],
        vec![pos(Market::Fx, "EURUSD", 210_000, 0)],
    );
    r2.reply_seq_hwm = Some(5);
    e.on_baseline(&baseline(d2, &[Market::Fx], vec![r2])).unwrap();
    // Fill 6 is above the watermark: added to the baseline.
    assert_eq!(sym(&e, Market::Fx, "EURUSD").base_qty, 230_000);
    // Next day the position service books fill 7 before the engine sees it.
    let d3 = day("2026-11-12");
    e.expect_day(d3);
    let mut r3 = account_row(
        vec![cash(Ccy::USD, "100000", "0")],
        vec![pos(Market::Fx, "EURUSD", 260_000, 0)],
    );
    r3.reply_seq_hwm = Some(7);
    e.on_baseline(&baseline(d3, &[Market::Fx], vec![r3])).unwrap();
    assert_eq!(sym(&e, Market::Fx, "EURUSD").base_qty, 260_000);
    // Fill 7 of the order from an earlier day arrives: already in the baseline, the position stays.
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 30_000, "1.08500", 7))
        .unwrap();
    let s = sym(&e, Market::Fx, "EURUSD");
    assert_eq!((s.qty_now(), s.wb), (260_000, 40_000));
    // Fill 8 is above the watermark: it moves the position.
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 40_000, "1.08500", 8))
        .unwrap();
    assert_eq!(sym(&e, Market::Fx, "EURUSD").qty_now(), 300_000);
    assert!(e.store().account(&fa()).unwrap().past_hwm);
}

#[test]
fn a_new_days_order_always_moves_the_position() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(dir.path(), &fx_config());
    e.expect_day(day(D));
    e.on_baseline(&baseline(day(D), &[Market::Fx], vec![row(Some(50))]))
        .unwrap();
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 10_000),
    ));
    // A sequence at or below the watermark on an order of the new day is not in the baseline.
    e.apply_report(&acct(), &trade(1, "EURUSD", Side::Buy, 10_000, "1.08500", 3))
        .unwrap();
    assert_eq!(sym(&e, Market::Fx, "EURUSD").qty_now(), 210_000);
}
