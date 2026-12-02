//! The A-share worked example, step by step: CNY baseline cash 1,200,000.00 with a 50 % limit
//! (600,000.00); 600519 held at 2,000 shares (levels [1,000, 3,000]); 000002 not held and not set.

use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::Ccy;
use kunlun_common::risk::{LevelBound, RiskMode, SettingSource};

use super::*;
use crate::engine::BaselineOutcome;

fn started(dir: &std::path::Path) -> Engine {
    let mut e = open(dir, &config(&[(Market::CnA, RiskMode::Enforce)]));
    let d = day("2026-11-10");
    assert!(!e.ready(Market::CnA));
    assert!(e.expect_day(d));
    // The manager's 50 % arrives before the baseline: it is kept and converted with it.
    assert!(e
        .on_settings(&acct(), Some(&with_limit(settings(1, d), Ccy::CNY, 5000)))
        .unwrap());
    let b = baseline(
        d,
        &[Market::CnA],
        vec![account_row(
            vec![cash(Ccy::CNY, "1200000.00", "0")],
            vec![pos(Market::CnA, "600519", 2000, 2000)],
        )],
    );
    assert_eq!(
        e.on_baseline(&b).unwrap(),
        BaselineOutcome::Started {
            day: d,
            markets: vec![Market::CnA]
        }
    );
    assert!(e.ready(Market::CnA));
    e
}

#[test]
fn a_share_example_step_by_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path());
    let d = day("2026-11-10");
    assert_eq!(
        (pool(&e, Ccy::CNY).limit, pool(&e, Ccy::CNY).source),
        (amt("600000"), SettingSource::Manager)
    );
    let s = sym(&e, Market::CnA, "600519");
    assert_eq!((s.lower, s.upper, s.sellable_base), (1000, 3000, Some(2000)));

    // 1. Buy 600519 500 @1,700.00: 0 + 850,000 > 600,000.
    let r = e.check_new_order(
        &acct(),
        &limit_order(1, Market::CnA, "600519", Side::Buy, "1700.00", 500),
    );
    assert_reject(
        &r,
        5015,
        "risk: day_limit ccy=CNY market=cna used=0.00 limit=600000.00 order=850000.00",
    );
    assert!(r.wrote_wal);
    assert_eq!(pool(&e, Ccy::CNY).used, amt("0"));

    // 2. Buy 300 @1,700.00: 510,000 ≤ 600,000; 2,000 + 0 + 300 ≤ 3,000.
    let r = e.check_new_order(
        &acct(),
        &limit_order(2, Market::CnA, "600519", Side::Buy, "1700.00", 300),
    );
    assert_pass(&r);
    assert!(r.wrote_wal && r.shadow_would_reject.is_none());
    assert_eq!(pool(&e, Ccy::CNY).used, amt("510000"));
    assert_eq!(
        (
            sym(&e, Market::CnA, "600519").qty_now(),
            sym(&e, Market::CnA, "600519").wb
        ),
        (2000, 300)
    );

    // 3. Fill 300 @1,690.00: adj = (1,690 − 1,700) × 300 = −3,000.
    assert!(e
        .apply_report(&acct(), &trade(2, "600519", Side::Buy, 300, "1690.00", 1))
        .unwrap());
    assert_eq!(pool(&e, Ccy::CNY).used, amt("507000"));
    let s = sym(&e, Market::CnA, "600519");
    assert_eq!((s.qty_now(), s.wb, s.ws), (2300, 0, 0));
    assert!(e.store().account(&fa()).unwrap().finished.contains(&2));

    // 4. Sell 1,500: 2,300 − 0 − 1,500 = 800 < 1,000.
    let r = e.check_new_order(
        &acct(),
        &limit_order(4, Market::CnA, "600519", Side::Sell, "1700.00", 1500),
    );
    assert_reject(
        &r,
        5017,
        "risk: below_lower market=cna symbol=600519 qty=2300 working=0 order=1500 lower=1000",
    );

    // 5. Sell 1,200: 1,100 ≥ 1,000; T+1: 2,000 − 0 − 0 ≥ 1,200.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(5, Market::CnA, "600519", Side::Sell, "1700.00", 1200),
    ));
    assert_eq!(pool(&e, Ccy::CNY).used, amt("507000"));
    assert_eq!(sym(&e, Market::CnA, "600519").ws, 1200);

    // 6. Sell 900 more: 2,300 − 1,200 − 900 = 200 < 1,000.
    let r = e.check_new_order(
        &acct(),
        &limit_order(6, Market::CnA, "600519", Side::Sell, "1700.00", 900),
    );
    assert_reject(
        &r,
        5017,
        "risk: below_lower market=cna symbol=600519 qty=2300 working=1200 order=900 lower=1000",
    );

    // 7. Buy 000002 100 @8.50: not held and not set, so its upper level is 0.
    let r = e.check_new_order(&acct(), &limit_order(7, Market::CnA, "000002", Side::Buy, "8.50", 100));
    assert_reject(
        &r,
        5016,
        "risk: above_upper market=cna symbol=000002 qty=0 working=0 order=100 upper=0",
    );

    // 8. The manager sets 000002's upper level to 5,000 shares (lower 0).
    let s8 = with_level(
        with_limit(settings(2, d), Ccy::CNY, 5000),
        Market::CnA,
        "000002",
        Some(0),
        Some(5000),
    );
    assert!(e.on_settings(&acct(), Some(&s8)).unwrap());
    let s = sym(&e, Market::CnA, "000002");
    assert_eq!(
        (s.lower, s.upper, s.source, s.upper_input),
        (0, 5000, SettingSource::Manager, LevelBound::Qty { qty: 5000 })
    );
    assert_eq!(e.take_changes().notify, vec![acct()]);

    // 9. Buy 000002 100 @8.50 again: 507,850 ≤ 600,000; 100 ≤ 5,000.
    assert_pass(&e.check_new_order(&acct(), &limit_order(9, Market::CnA, "000002", Side::Buy, "8.50", 100)));
    assert_eq!(pool(&e, Ccy::CNY).used, amt("507850"));

    // 10. Market buy 000001 100.
    let r = e.check_new_order(&acct(), &market_order(10, Market::CnA, "000001", Side::Buy, 100));
    assert_reject(&r, 5019, "risk: market_order market=cna side=buy");

    // 11. The limit drops to 40 % (480,000): remaining −27,850; buys are refused, sells are not;
    // working orders stay.
    let s11 = with_level(
        with_limit(settings(3, d), Ccy::CNY, 4000),
        Market::CnA,
        "000002",
        Some(0),
        Some(5000),
    );
    assert!(e.on_settings(&acct(), Some(&s11)).unwrap());
    let p = pool(&e, Ccy::CNY);
    assert_eq!(
        (p.limit, p.used, p.remaining()),
        (amt("480000"), amt("507850"), amt("-27850"))
    );
    let r = e.check_new_order(&acct(), &limit_order(12, Market::CnA, "000002", Side::Buy, "8.50", 100));
    assert_reject(
        &r,
        5015,
        "risk: day_limit ccy=CNY market=cna used=507850.00 limit=480000.00 order=850.00",
    );
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(13, Market::CnA, "600519", Side::Sell, "1700.00", 100),
    ));
    assert_eq!(sym(&e, Market::CnA, "000002").wb, 100);

    // The plan the trading client reads.
    let plan = e.plan(&acct()).unwrap();
    assert!(plan.header.ready);
    assert_eq!((plan.header.day, plan.header.version), (Some(d), 3));
    assert_eq!(
        plan.markets,
        [kunlun_common::risk::RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Enforce,
            ready: true
        }]
    );
    assert_eq!(
        e.risk_changed(&acct()).unwrap().text(),
        "risk plan changed day=2026-11-10 version=3"
    );
    let p = plan.pool(Ccy::CNY).unwrap();
    assert_eq!(
        (p.limit, p.used, p.remaining, p.markets.clone()),
        (amt("480000"), amt("507850"), amt("-27850"), vec![Market::CnA])
    );
    let row = plan.symbol(Market::CnA, "600519").unwrap();
    assert_eq!(
        (row.qty_now, row.working_sell, row.sellable, row.lower, row.upper),
        (2300, 1300, Some(700), 1000, 3000)
    );
    assert_eq!(row.can_sell(), 0);
    let row = plan.symbol(Market::CnA, "000002").unwrap();
    assert_eq!(
        (row.qty_now, row.working_buy, row.buyable(), row.sellable),
        (0, 100, 4900, Some(0))
    );
}

#[test]
fn a_share_sells_are_checked_against_t_plus_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path());
    // A lower level of zero lets the whole position go, but today's buys are not sellable.
    let d = day("2026-11-10");
    assert!(e
        .on_settings(
            &acct(),
            Some(&with_level(settings(2, d), Market::CnA, "600519", Some(0), Some(5000)))
        )
        .unwrap());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::CnA, "600519", Side::Buy, "1700.00", 300),
    ));
    e.apply_report(&acct(), &trade(1, "600519", Side::Buy, 300, "1700.00", 1))
        .unwrap();
    let r = e.check_new_order(
        &acct(),
        &limit_order(2, Market::CnA, "600519", Side::Sell, "1700.00", 2300),
    );
    assert_reject(
        &r,
        5018,
        "risk: not_sellable market=cna symbol=600519 sellable=2000 order=2300",
    );
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(3, Market::CnA, "600519", Side::Sell, "1700.00", 2000),
    ));
    // A market sell is checked for its quantity only.
    let r = e.check_new_order(&acct(), &market_order(4, Market::CnA, "600519", Side::Sell, 1));
    assert_reject(
        &r,
        5018,
        "risk: not_sellable market=cna symbol=600519 sellable=0 order=1",
    );
    // A sell fill frees nothing (gross daily limit).
    let used = pool(&e, Ccy::CNY).used;
    e.apply_report(&acct(), &trade(3, "600519", Side::Sell, 2000, "1800.00", 2))
        .unwrap();
    assert_eq!(pool(&e, Ccy::CNY).used, used);
    assert_eq!(sym(&e, Market::CnA, "600519").qty_now(), 300);
}

#[test]
fn a_share_boundaries_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path());
    // Exactly the limit passes; one share more of the same price does not.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::CnA, "600519", Side::Buy, "600.00", 1000),
    ));
    assert_eq!(pool(&e, Ccy::CNY).remaining(), amt("0"));
    assert_reject(
        &e.check_new_order(&acct(), &limit_order(2, Market::CnA, "600519", Side::Buy, "0.01", 1)),
        5015,
        "risk: day_limit ccy=CNY market=cna used=600000.00 limit=600000.00 order=0.01",
    );
    // The upper level: 2,000 + 1,000 working = 3,000.
    assert!(e
        .apply_report(&acct(), &cancel(1, "600519", Side::Buy, 1000, 400))
        .unwrap());
    let s = sym(&e, Market::CnA, "600519");
    assert_eq!((s.wb, pool(&e, Ccy::CNY).used), (400, amt("240000")));
    // The order stays (closed) while the 400 in flight may still fill.
    let o = e.store().account(&fa()).unwrap().orders.get(&1).cloned().unwrap();
    assert!(o.closed && o.leaves == 400);
    // A repeated cancel report changes nothing.
    assert!(!e
        .apply_report(&acct(), &cancel(1, "600519", Side::Buy, 1000, 400))
        .unwrap());
    e.apply_report(&acct(), &trade(1, "600519", Side::Buy, 400, "590.00", 5))
        .unwrap();
    assert_eq!(pool(&e, Ccy::CNY).used, amt("236000"));
    assert!(e.store().account(&fa()).unwrap().finished.contains(&1));
    assert_eq!(sym(&e, Market::CnA, "600519").qty_now(), 2400);
}

#[test]
fn a_share_orders_are_dropped_on_a_new_day() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path());
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::CnA, "600519", Side::Buy, "1700.00", 100),
    ));
    e.apply_report(&acct(), &trade(1, "600519", Side::Buy, 50, "1700.00", 1))
        .unwrap();
    let d2 = day("2026-11-11");
    e.expect_day(d2);
    assert!(!e.ready(Market::CnA));
    assert_reject(
        &e.check_new_order(&acct(), &limit_order(2, Market::CnA, "600519", Side::Buy, "1.00", 1)),
        6000,
        "risk engine not ready: baseline pending",
    );
    let b = baseline(
        d2,
        &[Market::CnA],
        vec![account_row(
            vec![cash(Ccy::CNY, "1000000", "0")],
            vec![pos(Market::CnA, "600519", 2050, 2050)],
        )],
    );
    e.on_baseline(&b).unwrap();
    let st = e.store().account(&fa()).unwrap();
    assert!(st.orders.is_empty() && st.finished.is_empty());
    // Back to the defaults: 100 % and ±50 %.
    let p = pool(&e, Ccy::CNY);
    assert_eq!(
        (p.limit, p.used, p.source),
        (amt("1000000"), amt("0"), SettingSource::Default)
    );
    let s = sym(&e, Market::CnA, "600519");
    assert_eq!((s.base_qty, s.lower, s.upper, s.wb, s.bought), (2050, 1025, 3075, 0, 0));
    // A negative baseline position counts as zero.
    let d3 = day("2026-11-12");
    e.expect_day(d3);
    e.on_baseline(&baseline(
        d3,
        &[Market::CnA],
        vec![account_row(vec![], vec![pos(Market::CnA, "600519", -5, -5)])],
    ))
    .unwrap();
    assert_eq!(e.store().account(&fa()).unwrap().symbol(Market::CnA, "600519"), None);
    assert_eq!(pool(&e, Ccy::CNY).limit, amt("0"));
}

#[test]
fn a_share_levels_given_as_zero_refuse_nothing_on_their_side_and_carry_into_the_next_day() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = started(dir.path());
    let d = day("2026-11-10");
    // No lower and no upper level on 600519, the 50 % limit kept.
    let s = with_level(
        with_limit(settings(2, d), Ccy::CNY, 5000),
        Market::CnA,
        "600519",
        Some(0),
        Some(0),
    );
    assert!(e.on_settings(&acct(), Some(&s)).unwrap());
    let st = sym(&e, Market::CnA, "600519");
    assert_eq!(
        (st.lower, st.upper, st.lower_input, st.source),
        (0, i64::MAX, LevelBound::NONE, SettingSource::Manager)
    );
    // A buy far beyond the old upper level of 3,000 passes the level.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(1, Market::CnA, "600519", Side::Buy, "10.00", 5000),
    ));
    // Selling everything held passes: without a lower level an A-share position may go to zero.
    assert_pass(&e.check_new_order(
        &acct(),
        &limit_order(2, Market::CnA, "600519", Side::Sell, "1700.00", 2000),
    ));
    // The settings published again for the next day, stamped with it, apply when it starts.
    let d2 = day("2026-11-11");
    e.expect_day(d2);
    let carried = RiskSettings { day: d2, ..s.clone() };
    assert!(e.on_settings(&acct(), Some(&carried)).unwrap());
    let b = baseline(
        d2,
        &[Market::CnA],
        vec![account_row(
            vec![cash(Ccy::CNY, "1000000", "0")],
            vec![pos(Market::CnA, "600519", 2000, 2000)],
        )],
    );
    e.on_baseline(&b).unwrap();
    let st = sym(&e, Market::CnA, "600519");
    assert_eq!((st.lower, st.upper, st.source), (0, i64::MAX, SettingSource::Manager));
    let p = pool(&e, Ccy::CNY);
    assert_eq!((p.limit, p.source), (amt("500000"), SettingSource::Manager));
}
