//! The core with fake market rules (the core knows nothing of a market), and the core features
//! the examples do not cover: modes, a pool shared by markets, the order table and duplicates,
//! settings versions, the off-hours queue pre-check, group commit, checkpoint triggers,
//! reconciliation and late market baselines.

use std::time::{Duration, Instant};

use kunlun_common::error::RejectCode;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{
    BaselineCash, BaselinePosition, FundingAdj, LimitInput, LimitSetting, RiskMode, SettingSource,
};
use kunlun_common::risk_management::QueuedExposure as Queued;
use kunlun_common::risk_management::{QueuedExposure, ReleaseReason, ReplyKind};
use kunlun_common::wire::codec::ReplaceChange;

use super::*;
use crate::config::{MarketConfig, UnlistedSymbol};
use crate::engine::BaselineOutcome;
use crate::reconcile::{MismatchKind, OrderSummary};
use crate::reject;
use crate::rules::*;
use crate::types::{OpenOrder, PendingReplace, ReplaceSpec};

/// Rules that know nothing of a market: every order uses the CNY pool at its full notional on
/// buys, sells close, short positions are allowed.
#[derive(Debug)]
struct FakeRules {
    market: Market,
}

impl MarketRules for FakeRules {
    fn market(&self) -> Market {
        self.market
    }

    fn version(&self) -> u32 {
        9
    }

    fn pool_ccy(&self, _symbol: &str) -> Option<Ccy> {
        Some(Ccy::CNY)
    }

    fn serves_pool(&self, ccy: Ccy) -> bool {
        ccy == Ccy::CNY
    }

    fn assess(&self, order: &OrderInput<'_>, _sym: &SymbolView) -> Result<Assessment, String> {
        let refusal = order
            .market_order
            .then(|| reject::market_order(self.market, order.side));
        let (open, close, usage) = match order.side {
            Side::Buy => (order.qty, 0, cost_ceil(&order.price, order.qty, 10_000, Ccy::CNY)?),
            Side::Sell => (0, order.qty, Amount::ZERO),
        };
        Ok(Assessment {
            pool: Ccy::CNY,
            reserved_px: order.price,
            open,
            close,
            usage,
            refusal,
            sellable: None,
        })
    }

    fn on_fill(&self, order: &OpenOrder, qty: i64, px: &Price) -> Result<FillEffect, String> {
        fill_at_rate(order, qty, px, 10_000)
    }

    fn on_release(&self, order: &OpenOrder, qty: i64) -> Result<ReleaseEffect, String> {
        release_at_rate(order, qty, 10_000)
    }

    fn on_replace(
        &self,
        _order: &OpenOrder,
        _change: ReplaceSpec,
        _sym: &SymbolView,
    ) -> Result<ReplaceOutcome, String> {
        Ok(ReplaceOutcome::Unsupported)
    }

    fn revert_replace(&self, order: &OpenOrder, pending: &PendingReplace) -> Result<RevertEffect, String> {
        revert_at_rate(order, pending, 10_000)
    }

    fn allows_short(&self) -> bool {
        true
    }

    fn carry_over(&self, _order: &OpenOrder) -> bool {
        false
    }

    fn baseline_position(&self, pos: &BaselinePosition) -> BasePosition {
        BasePosition {
            base_qty: pos.qty,
            sellable_base: None,
        }
    }

    fn margin_deduction(&self, _cash: &BaselineCash) -> Amount {
        Amount::ZERO
    }

    fn live_baseline(&self) -> bool {
        false
    }

    fn validate_levels(&self, _lower: i64, _upper: i64) -> Result<(), String> {
        Ok(())
    }

    fn queued_usage(&self, _side: Side, _exposure: &QueuedExposure) -> Amount {
        Amount::ZERO
    }
}

fn fake_rules() -> Rulebook {
    Rulebook::from_rules(vec![
        Box::new(FakeRules { market: Market::CnA }),
        Box::new(FakeRules { market: Market::Fx }),
    ])
}

fn allow(mode: RiskMode) -> MarketConfig {
    MarketConfig {
        unlisted_symbol: UnlistedSymbol::Allow,
        ..MarketConfig::with_mode(mode)
    }
}

fn fake_engine(dir: &std::path::Path, cna: MarketConfig, fx: MarketConfig) -> Engine {
    let mut cfg = config(&[]);
    cfg.markets.insert(Market::CnA, cna);
    cfg.markets.insert(Market::Fx, fx);
    Engine::open_with(dir, &cfg, fake_rules()).unwrap()
}

fn start(e: &mut Engine, markets: &[Market], cash_cny: &str) {
    let d = day("2026-11-10");
    e.expect_day(d);
    e.on_baseline(&baseline(
        d,
        markets,
        vec![account_row(vec![cash(Ccy::CNY, cash_cny, "0")], vec![])],
    ))
    .unwrap();
}

#[test]
fn modes_off_shadow_enforce() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(
        dir.path(),
        MarketConfig::with_mode(RiskMode::Off),
        allow(RiskMode::Shadow),
    );
    start(&mut e, &[Market::Fx], "1000");
    assert!(e.ready(Market::CnA), "an untracked market is always ready");
    // Off: passes without a record or state.
    let d = e.check_new_order(&acct(), &limit_order(1, Market::CnA, "S1", Side::Buy, "100", 1000));
    assert_eq!(d, Decision::untracked());
    assert!(e.store().account(&fa()).unwrap().symbol(Market::CnA, "S1").is_none());
    // Shadow: measured, recorded and holding the pool, but passed.
    let lsn = e.last_lsn();
    let d = e.check_new_order(&acct(), &limit_order(2, Market::Fx, "S2", Side::Buy, "200", 10));
    assert_pass(&d);
    assert!(d.wrote_wal);
    let would = d.shadow_would_reject.unwrap();
    assert_eq!(
        (would.code, would.text.as_str()),
        (
            RejectCode::RiskDayLimit,
            "risk: day_limit ccy=CNY market=fx used=0.00 limit=1000.00 order=2000.00"
        )
    );
    assert_eq!((e.last_lsn(), pool(&e, Ccy::CNY).used), (lsn + 1, amt("2000")));
    assert!(e.store().account(&fa()).unwrap().orders[&2].shadow);

    let dir2 = tempfile::tempdir().unwrap();
    let mut e2 = fake_engine(
        dir2.path(),
        MarketConfig::with_mode(RiskMode::Off),
        allow(RiskMode::Enforce),
    );
    start(&mut e2, &[Market::Fx], "1000");
    let d = e2.check_new_order(&acct(), &limit_order(2, Market::Fx, "S2", Side::Buy, "200", 10));
    assert_reject(
        &d,
        5015,
        "risk: day_limit ccy=CNY market=fx used=0.00 limit=1000.00 order=2000.00",
    );
    assert!(d.wrote_wal);
    assert_eq!(pool(&e2, Ccy::CNY).used, amt("0"));
}

#[test]
fn one_pool_is_shared_by_markets() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Enforce), allow(RiskMode::Enforce));
    start(&mut e, &[Market::CnA, Market::Fx], "1000");
    assert_pass(&e.check_new_order(&acct(), &limit_order(1, Market::CnA, "S1", Side::Buy, "100", 6)));
    assert_pass(&e.check_new_order(&acct(), &limit_order(2, Market::Fx, "S2", Side::Buy, "100", 3)));
    assert_eq!(pool(&e, Ccy::CNY).used, amt("900"));
    let d = e.check_new_order(&acct(), &limit_order(3, Market::Fx, "S2", Side::Buy, "100", 2));
    assert_reject(
        &d,
        5015,
        "risk: day_limit ccy=CNY market=fx used=900.00 limit=1000.00 order=200.00",
    );
    // A sell uses nothing, so an exhausted pool does not stop it.
    assert_pass(&e.check_new_order(&acct(), &limit_order(4, Market::CnA, "S1", Side::Sell, "100", 50)));
    let plan = e.plan(&acct()).unwrap();
    assert_eq!(plan.pool(Ccy::CNY).unwrap().markets, vec![Market::Fx, Market::CnA]);
}

#[test]
fn plans_name_every_listed_market_and_pools_only_tracked_ones() {
    use kunlun_common::risk::RiskPlanMarket;
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Enforce), allow(RiskMode::Shadow));
    let item = |market, mode, ready| RiskPlanMarket { market, mode, ready };
    // Before the day's baseline both tracked markets wait.
    assert_eq!(
        e.plan_markets(),
        [
            item(Market::Fx, RiskMode::Shadow, false),
            item(Market::CnA, RiskMode::Enforce, false)
        ]
    );
    let empty = e.plan(&acct()).unwrap();
    assert_eq!(
        (empty.header.ready, empty.markets.len(), empty.pools.len()),
        (false, 2, 0)
    );
    // A-shares only: FX still waits for its positions.
    start(&mut e, &[Market::CnA], "1000");
    assert_eq!(
        e.plan(&acct()).unwrap().markets,
        [
            item(Market::Fx, RiskMode::Shadow, false),
            item(Market::CnA, RiskMode::Enforce, true)
        ]
    );
    // Both markets use the CNY pool; an order of each holds it.
    assert_pass(&e.check_new_order(&acct(), &limit_order(1, Market::CnA, "S1", Side::Buy, "10", 1)));
    let _ = e.check_new_order(&acct(), &limit_order(2, Market::Fx, "S2", Side::Buy, "10", 1));
    e.on_baseline(&baseline(
        day("2026-11-10"),
        &[Market::Fx],
        vec![account_row(vec![cash(Ccy::CNY, "1000", "0")], vec![])],
    ))
    .unwrap();
    assert_pass(&e.check_new_order(&acct(), &limit_order(3, Market::Fx, "S2", Side::Buy, "10", 1)));
    let plan = e.plan(&acct()).unwrap();
    assert_eq!(
        plan.markets,
        [
            item(Market::Fx, RiskMode::Shadow, true),
            item(Market::CnA, RiskMode::Enforce, true)
        ]
    );
    assert_eq!(plan.pool(Ccy::CNY).unwrap().markets, [Market::Fx, Market::CnA]);
    // Reopened with FX off: its item says so (always ready, its orders pass untracked) and the pool
    // no longer names it, although its order still holds the pool.
    drop(e);
    let mut cfg = config(&[]);
    cfg.markets.insert(Market::CnA, allow(RiskMode::Enforce));
    cfg.markets.insert(Market::Fx, MarketConfig::with_mode(RiskMode::Off));
    let e = Engine::open_with(dir.path(), &cfg, fake_rules()).unwrap();
    assert!(e
        .store()
        .account(&fa())
        .unwrap()
        .orders
        .values()
        .any(|o| o.market == Market::Fx && o.pool == Ccy::CNY));
    let plan = e.plan(&acct()).unwrap();
    assert_eq!(
        plan.markets,
        [
            item(Market::Fx, RiskMode::Off, true),
            item(Market::CnA, RiskMode::Enforce, true)
        ]
    );
    assert_eq!(plan.pool(Ccy::CNY).unwrap().markets, [Market::CnA]);
    assert!(
        plan.symbols.iter().all(|s| s.market == Market::CnA),
        "an off market has no rows"
    );
    // A market the configuration does not list has no item.
    let dir2 = tempfile::tempdir().unwrap();
    let mut cfg = config(&[]);
    cfg.markets.insert(Market::CnA, allow(RiskMode::Shadow));
    let e = Engine::open_with(dir2.path(), &cfg, fake_rules()).unwrap();
    assert_eq!(
        e.plan(&acct()).unwrap().markets,
        [item(Market::CnA, RiskMode::Shadow, false)]
    );
}

#[test]
fn infrastructure_errors_refuse_even_in_shadow() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Shadow), allow(RiskMode::Shadow));
    let o = limit_order(1, Market::CnA, "S1", Side::Buy, "1", 1);
    assert_reject(
        &e.check_new_order(&acct(), &o),
        6000,
        "risk engine not ready: baseline pending",
    );
    assert_eq!(e.needs_baseline(), None, "the day is not known yet");
    e.expect_day(day("2026-11-10"));
    assert_eq!(e.needs_baseline().unwrap().markets, vec![Market::Fx, Market::CnA]);
    start(&mut e, &[Market::CnA], "1000");
    assert_reject(
        &e.check_new_order(&acct(), &limit_order(2, Market::Fx, "S2", Side::Buy, "1", 1)),
        6000,
        "risk engine not ready: market fx",
    );
    assert_eq!(e.needs_baseline().unwrap().markets, vec![Market::Fx]);
    // A write that fails changes nothing and latches the engine.
    let (lsn, before) = (e.last_lsn(), e.store().clone());
    e.inject_write_failure();
    let d = e.check_new_order(&acct(), &o);
    assert_reject(&d, 6000, "risk engine error: injected write failure");
    assert!(!d.wrote_wal);
    assert_eq!((e.last_lsn(), e.store()), (lsn, &before));
    assert!(!e.ready(Market::CnA));
    assert!(
        e.plan_markets().iter().all(|m| !m.ready),
        "a failed engine accepts nothing"
    );
    assert_reject(
        &e.check_new_order(&acct(), &limit_order(3, Market::CnA, "S1", Side::Buy, "1", 1)),
        6000,
        "risk engine error: injected write failure",
    );
    assert!(
        e.apply_report(&acct(), &trade(1, "S1", Side::Buy, 1, "1", 1)).is_err()
            || e.store().account(&fa()).unwrap().orders.is_empty()
    );
    assert!(e.checkpoint().is_err());
    // Reopening replays the log and recovers.
    drop(e);
    let cfg = {
        let mut c = config(&[]);
        c.markets.insert(Market::CnA, allow(RiskMode::Shadow));
        c.markets.insert(Market::Fx, allow(RiskMode::Shadow));
        c
    };
    let mut e = Engine::open_with(dir.path(), &cfg, fake_rules()).unwrap();
    assert_eq!(e.store(), &before);
    assert_pass(&e.check_new_order(&acct(), &o));
}

#[test]
fn order_ids_and_reports_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Enforce), allow(RiskMode::Off));
    start(&mut e, &[Market::CnA], "100000");
    let o = limit_order(1, Market::CnA, "S1", Side::Buy, "10", 100);
    assert!(e.check_new_order(&acct(), &o).wrote_wal);
    // The off-hours queue's release may send the same order again: it passes without a record.
    let again = e.check_new_order(&acct(), &o);
    assert_pass(&again);
    assert!(!again.wrote_wal);
    assert_eq!(pool(&e, Ccy::CNY).used, amt("1000"));
    assert!(e
        .apply_report(&acct(), &trade(1, "S1", Side::Buy, 30, "9", 77))
        .unwrap());
    assert!(!e
        .apply_report(&acct(), &trade(1, "S1", Side::Buy, 30, "9", 77))
        .unwrap());
    assert_eq!(
        (pool(&e, Ccy::CNY).used, sym(&e, Market::CnA, "S1").bought),
        (amt("970"), 30)
    );
    assert!(e.apply_report(&acct(), &cancel(1, "S1", Side::Buy, 70, 0)).unwrap());
    assert!(!e.apply_report(&acct(), &cancel(1, "S1", Side::Buy, 70, 0)).unwrap());
    assert!(!e.release(&acct(), 1, ReleaseReason::PeerReject).unwrap());
    assert_eq!(pool(&e, Ccy::CNY).used, amt("270"));
    // Finished orders stay known for the day.
    assert!(!e.check_new_order(&acct(), &o).wrote_wal);
    assert!(!e
        .apply_report(
            &acct(),
            &ReplyKind::NewAck {
                account: acct(),
                order_id: 5
            }
        )
        .unwrap());
    // A failed forwarding gives everything back.
    assert_pass(&e.check_new_order(&acct(), &limit_order(2, Market::CnA, "S1", Side::Buy, "10", 10)));
    assert!(e.release(&acct(), 2, ReleaseReason::ForwardFailed).unwrap());
    assert_eq!(
        (pool(&e, Ccy::CNY).used, sym(&e, Market::CnA, "S1").wb),
        (amt("270"), 0)
    );
    // A downstream rejection after the release is a duplicate.
    let nr = ReplyKind::NewReject {
        account: acct(),
        order_id: 2,
        reason: "x".into(),
        symbol: None,
        side: None,
        price: None,
        quantity: Some(10),
        filled_quantity: Some(0),
    };
    assert!(!e.apply_report(&acct(), &nr).unwrap());
    // A fill of an order the engine does not hold still moves a tracked market's position.
    assert!(e
        .apply_report(&acct(), &trade(99, "600000", Side::Sell, 5, "1", 1))
        .unwrap());
    assert_eq!(sym(&e, Market::CnA, "600000").sold, 5);
    assert!(
        !e.apply_report(&acct(), &trade(98, "EURUSD", Side::Sell, 5, "1", 1))
            .unwrap(),
        "FX is off"
    );
    // Cancels and unsupported replaces pass untracked.
    let c = kunlun_common::wire::order::OrderCancel {
        order_id: 3,
        orig_order_id: 1,
        full_account: fa(),
        client_order_id: "C3".into(),
        orig_client_order_id: "N1".into(),
    };
    assert_eq!(e.check_cancel(&acct(), &c), Decision::untracked());
    assert_pass(&e.check_new_order(&acct(), &limit_order(4, Market::CnA, "S1", Side::Buy, "10", 10)));
    assert_eq!(
        e.check_replace(&acct(), &replace(5, 4, ReplaceChange::Qty(20))),
        Decision::untracked()
    );
}

#[test]
fn settings_versions_days_and_clearing() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Enforce), allow(RiskMode::Off));
    let d = day("2026-11-10");
    let s1 = with_level(
        with_limit(settings(1, d), Ccy::CNY, 5000),
        Market::CnA,
        "000001",
        Some(-5),
        Some(50),
    );
    // Before any baseline the settings are only kept.
    assert!(e.on_settings(&acct(), Some(&s1)).unwrap());
    assert!(!e.on_settings(&acct(), Some(&s1)).unwrap());
    start(&mut e, &[Market::CnA], "1000");
    assert_eq!(
        (pool(&e, Ccy::CNY).limit, sym(&e, Market::CnA, "000001").lower),
        (amt("500"), -5)
    );
    assert!(!e.on_settings(&acct(), Some(&settings(0, d))).unwrap());
    assert!(!e
        .on_settings(&acct(), Some(&with_limit(settings(9, day("2026-11-09")), Ccy::CNY, 1)))
        .unwrap());
    // A later version replaces everything; levels it leaves out fall back to the defaults.
    assert!(e
        .on_settings(&acct(), Some(&with_limit(settings(2, d), Ccy::CNY, 2500)))
        .unwrap());
    assert_eq!(
        (
            pool(&e, Ccy::CNY).limit,
            sym(&e, Market::CnA, "000001").upper,
            sym(&e, Market::CnA, "000001").source
        ),
        (amt("250"), 0, SettingSource::Default)
    );
    // Settings of a later day are kept until that day starts.
    assert!(e
        .on_settings(
            &acct(),
            Some(&with_limit(settings(1, day("2026-11-11")), Ccy::CNY, 1000))
        )
        .unwrap());
    assert_eq!(pool(&e, Ccy::CNY).limit, amt("250"));
    e.expect_day(day("2026-11-11"));
    e.on_baseline(&baseline(
        day("2026-11-11"),
        &[Market::CnA],
        vec![account_row(vec![cash(Ccy::CNY, "2000", "0")], vec![])],
    ))
    .unwrap();
    assert_eq!(pool(&e, Ccy::CNY).limit, amt("200"));
    // An account published without settings is cleared back to the defaults, once.
    assert!(e.on_settings(&acct(), None).unwrap());
    assert_eq!(
        (pool(&e, Ccy::CNY).limit, pool(&e, Ccy::CNY).source),
        (amt("2000"), SettingSource::Default)
    );
    assert!(!e.on_settings(&acct(), None).unwrap());
    // Settings that break their own rules are ignored.
    let mut bad = with_limit(settings(5, day("2026-11-11")), Ccy::CNY, 1000);
    bad.limits.push(LimitSetting {
        ccy: Ccy::CNY,
        input: LimitInput::Pct { bp: 10 },
        set_us: None,
    });
    assert!(!e.on_settings(&acct(), Some(&bad)).unwrap());
    // Funding: an amount limit above the moved baseline is cut and marked.
    let mut f = settings(6, day("2026-11-11"));
    f.limits.push(LimitSetting {
        ccy: Ccy::CNY,
        input: LimitInput::Amount { amount: amt("1500") },
        set_us: None,
    });
    f.funding_adj.push(FundingAdj {
        ccy: Ccy::CNY,
        amount: amt("-800"),
        generation: 9,
    });
    assert!(e.on_settings(&acct(), Some(&f)).unwrap());
    let p = pool(&e, Ccy::CNY);
    assert_eq!(
        (p.effective_base(), p.limit, p.clamped, p.adj_funding),
        (amt("1200"), amt("1200"), true, amt("-800"))
    );
    // The directory view applies only the shard's accounts.
    let entry = kunlun_common::directory::TradingEntry {
        full_account: fa(),
        status: kunlun_common::customer::AccountStatus::Active,
        markets: vec![Market::CnA],
        name: None,
        risk: None,
        tasks: Vec::new(),
    };
    assert_eq!(e.on_directory(std::slice::from_ref(&entry), &|_| false).unwrap(), 0);
    assert_eq!(e.on_directory(std::slice::from_ref(&entry), &|_| true).unwrap(), 1);
}

#[test]
fn changes_and_group_commit() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Enforce), allow(RiskMode::Off));
    start(&mut e, &[Market::CnA], "1000");
    let c = e.take_changes();
    assert_eq!((c.accounts, c.notify), (vec![acct()], vec![acct()]));
    assert!(!e.needs_fsync(), "a new day is checkpointed at once");
    let d = e.check_new_order(&acct(), &limit_order(1, Market::CnA, "S1", Side::Buy, "1", 1));
    assert!(d.wrote_wal && e.needs_fsync());
    e.fsync().unwrap();
    assert!(!e.needs_fsync());
    let c = e.take_changes();
    assert_eq!((c.accounts, c.notify), (vec![acct()], vec![]));
    assert_eq!(e.take_changes(), Default::default());
}

#[test]
fn checkpoints_by_record_count_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(&[]);
    cfg.markets.insert(Market::CnA, allow(RiskMode::Enforce));
    cfg.snapshot_every_records = 3;
    cfg.snapshot_interval_ms = 60_000;
    let mut e = Engine::open_with(dir.path(), &cfg, fake_rules()).unwrap();
    start(&mut e, &[Market::CnA], "1000");
    let gen = e.generation();
    assert!(
        !e.maybe_checkpoint(Instant::now() + Duration::from_secs(120)).unwrap(),
        "nothing written"
    );
    for i in 0..2 {
        e.check_new_order(&acct(), &limit_order(i, Market::CnA, "S1", Side::Buy, "1", 1));
    }
    assert!(!e.maybe_checkpoint(Instant::now()).unwrap());
    assert!(e.maybe_checkpoint(Instant::now() + Duration::from_secs(61)).unwrap());
    assert_eq!(e.generation(), gen + 1);
    for i in 10..13 {
        e.check_new_order(&acct(), &limit_order(i, Market::CnA, "S1", Side::Buy, "1", 1));
    }
    assert!(e.maybe_checkpoint(Instant::now()).unwrap());
    assert_eq!(e.generation(), gen + 2);
    assert!(crate::wal::archive_dir(dir.path())
        .join(crate::wal::wal_file_name(gen))
        .exists());
}

#[test]
fn queued_orders_are_pre_checked_without_holding() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(dir.path(), &config(&[(Market::CnA, RiskMode::Enforce)]));
    let o = limit_order(1, Market::CnA, "600519", Side::Buy, "100.00", 100);
    assert_eq!(
        e.check_queued(&acct(), &o, &Queued::default()),
        Decision::untracked(),
        "no state yet"
    );
    let d = day("2026-11-10");
    e.expect_day(d);
    e.on_baseline(&baseline(
        d,
        &[Market::CnA],
        vec![account_row(
            vec![cash(Ccy::CNY, "20000", "0")],
            vec![pos(Market::CnA, "600519", 1000, 1000)],
        )],
    ))
    .unwrap();
    assert_eq!(e.check_queued(&acct(), &o, &Queued::default()), Decision::untracked());
    let mut q = Queued::default();
    q.add(Side::Buy, &px("100.00"), 150);
    let r = e.check_queued(&acct(), &o, &q);
    assert_reject(
        &r,
        5015,
        "risk: day_limit ccy=CNY market=cna used=15000.00 limit=20000.00 order=10000.00",
    );
    assert!(r.wrote_wal);
    assert_eq!(pool(&e, Ccy::CNY).used, amt("0"), "nothing is held");
    // The old day's state still answers while the next baseline is pending.
    e.expect_day(day("2026-11-11"));
    assert!(!e.ready(Market::CnA));
    assert_pass(&e.check_queued(&acct(), &o, &Queued::default()));

    let dir2 = tempfile::tempdir().unwrap();
    let mut s = open(dir2.path(), &config(&[(Market::CnA, RiskMode::Shadow)]));
    s.expect_day(d);
    s.on_baseline(&baseline(
        d,
        &[Market::CnA],
        vec![account_row(vec![cash(Ccy::CNY, "20000", "0")], vec![])],
    ))
    .unwrap();
    let r = s.check_queued(&acct(), &o, &q);
    assert_pass(&r);
    assert_eq!(r.shadow_would_reject.map(|x| x.code), Some(RejectCode::RiskDayLimit));
}

#[test]
fn reconcile_reports_differences() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = fake_engine(dir.path(), allow(RiskMode::Enforce), allow(RiskMode::Off));
    start(&mut e, &[Market::CnA], "100000");
    assert_pass(&e.check_new_order(&acct(), &limit_order(1, Market::CnA, "S1", Side::Buy, "1", 100)));
    assert_pass(&e.check_new_order(&acct(), &limit_order(2, Market::CnA, "S1", Side::Buy, "1", 50)));
    e.apply_report(&acct(), &trade(1, "S1", Side::Buy, 10, "1", 1)).unwrap();
    let summary = |id, qty, cum, leaves| OrderSummary {
        full_account: fa(),
        order_id: id,
        market: Some(Market::CnA),
        symbol: "S1".into(),
        side: Side::Buy,
        qty,
        cum_qty: cum,
        leaves_qty: leaves,
    };
    assert!(e
        .reconcile(&[summary(1, 100, 10, 90), summary(2, 50, 0, 50)])
        .is_empty());
    let found = e.reconcile(&[summary(1, 100, 20, 80), summary(3, 5, 0, 5)]);
    let kinds: Vec<(Option<u64>, MismatchKind)> = found.iter().map(|m| (m.order_id, m.kind)).collect();
    assert_eq!(
        kinds,
        vec![
            (Some(1), MismatchKind::Leaves),
            (Some(1), MismatchKind::Filled),
            (Some(3), MismatchKind::MissingInEngine),
            (Some(2), MismatchKind::MissingInCache)
        ]
    );
    assert!(found[0].to_string().contains("kind=leaves engine=90 cache=80"));
}

#[test]
fn a_market_baseline_can_arrive_later_in_the_day() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(
        dir.path(),
        &config(&[(Market::CnA, RiskMode::Enforce), (Market::Fx, RiskMode::Shadow)]),
    );
    let d = day("2026-11-10");
    e.expect_day(d);
    let row = account_row(
        vec![cash(Ccy::CNY, "1000", "0"), cash(Ccy::USD, "500", "0")],
        vec![pos(Market::CnA, "600519", 100, 100)],
    );
    e.on_baseline(&baseline(d, &[Market::CnA], vec![row.clone()])).unwrap();
    assert!(e.ready(Market::CnA) && !e.ready(Market::Fx));
    let mut later = row;
    later.positions.push(pos(Market::Fx, "EURUSD", -1000, 0));
    let out = e
        .on_baseline(&baseline(d, &[Market::CnA, Market::Fx], vec![later]))
        .unwrap();
    assert_eq!(out, BaselineOutcome::MarketsAdded(vec![Market::Fx]));
    assert!(e.ready(Market::Fx));
    let s = sym(&e, Market::Fx, "EURUSD");
    assert_eq!((s.base_qty, s.lower, s.upper), (-1000, -1500, -500));
    assert_eq!(e.needs_baseline(), None);
    // Repeating it changes nothing; an earlier day is ignored.
    assert_eq!(
        e.on_baseline(&baseline(d, &[Market::CnA, Market::Fx], vec![])).unwrap(),
        BaselineOutcome::Ignored
    );
    assert_eq!(
        e.on_baseline(&baseline(day("2026-11-09"), &[Market::CnA], vec![]))
            .unwrap(),
        BaselineOutcome::Ignored
    );
    assert_eq!(sym(&e, Market::CnA, "600519").base_qty, 100);
}

#[test]
fn the_engine_moves_to_its_shard_thread() {
    fn send<T: Send + 'static>() {}
    send::<Engine>();
    send::<crate::validate::Validator>();
}

#[test]
fn nothing_tracked_means_no_plan() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(dir.path(), &config(&[]));
    assert!(e.plan(&acct()).is_none() && !e.any_tracked());
    assert_eq!(
        e.check_new_order(&acct(), &limit_order(1, Market::CnA, "600519", Side::Buy, "1", 1)),
        Decision::untracked()
    );
    assert!(e.ready(Market::Fx) && e.ready(Market::CnA));
    let _ = BaselineCash {
        ccy: Ccy::CNY,
        cash: Amount::ZERO,
        margin: Amount::ZERO,
    };
}
