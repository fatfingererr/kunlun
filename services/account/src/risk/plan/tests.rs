//! Tests of the bridge: a real `kunlun_risk::Engine` in a temporary directory behind
//! [`PlanEngine`], alone and in a shard worker.

use super::*;

use std::collections::BTreeMap;
use std::time::Duration;

use parking_lot::Mutex;

use kunlun_common::customer::{AccountStatus, FileClientRepository};
use kunlun_common::directory::{DirectoryView, Manifest, PublishReason, TradingEntry};
use kunlun_common::market::Price;
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::product::StaticSymbolRepository;
use kunlun_common::risk::{
    BaselineAccount, BaselineCash, BaselinePosition, LimitInput, LimitSetting, RiskMode, RiskSettings,
};
use kunlun_common::risk_management::{Change, ShardMessage};

use crate::risk::{build_shards_with, spawn_shard_workers, EngineReadiness, RiskCleared, ShardSink};

/// 2026-11-10 08:00:00 Asia/Shanghai.
const NOV10_0800: i64 = 1_794_268_800_000_000;

fn fa(n: u32) -> FullAccount {
    FullAccount::from_fund_number("A001", n).unwrap()
}

fn key(n: u32) -> AccountKey {
    AccountKey::from(&fa(n))
}

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn day() -> RiskDay {
    "2026-11-10".parse().unwrap()
}

fn manifest(generation: u64, reason: PublishReason, published_us: i64) -> Manifest {
    Manifest {
        schema: 1,
        generation,
        published_us,
        reason,
        base_generation: None,
        ledger_hwm: 0,
        effective_days: BTreeMap::new(),
        view: DirectoryView::Trading,
        count: 0,
        digest: String::new(),
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    views: Arc<RiskViews>,
    days: Arc<DayTracker>,
    metrics: Arc<Metrics>,
    config: RiskConfig,
}

impl Fixture {
    fn new(modes: &[(Market, RiskMode)], shards: usize) -> Self {
        let mut config = RiskConfig::with_modes(modes);
        config.wal_prealloc_mb = 1;
        Self {
            dir: tempfile::tempdir().unwrap(),
            views: RiskViews::new(shards, &config),
            days: DayTracker::new(None),
            metrics: Arc::new(Metrics::default()),
            config,
        }
    }

    fn factory(&self) -> PlanFactory {
        PlanFactory::new(
            self.config.clone(),
            self.dir.path().join("risk"),
            self.views.clone(),
            self.days.clone(),
            self.metrics.clone(),
        )
    }

    fn open(&self, shard: usize) -> PlanEngine {
        self.factory().open(shard).unwrap()
    }

    /// The scheduled publication of 2026-11-10, generation 41.
    fn publish_day(&self) {
        self.days.observe(&manifest(41, PublishReason::Scheduled, NOV10_0800));
    }
}

fn order(id: u64, n: u32, symbol: &str, side: Side, price: &str, qty: u64) -> OrderNew {
    OrderNew {
        order_id: id,
        full_account: fa(n),
        client_order_id: format!("N{id}"),
        market: None,
        symbol: symbol.into(),
        side,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: px(price),
        qty,
    }
}

fn row(n: u32, cny: &str, positions: &[(&str, i64)]) -> BaselineAccount {
    BaselineAccount {
        full_account: fa(n),
        fund_code: Some("A001".into()),
        cash: vec![BaselineCash {
            ccy: Ccy::CNY,
            cash: amt(cny),
            margin: Amount::ZERO,
        }],
        positions: positions
            .iter()
            .map(|(s, q)| BaselinePosition {
                market: Market::CnA,
                symbol: s.to_string(),
                qty: *q,
                q_open: *q,
                synced_us: None,
            })
            .collect(),
        reply_seq_hwm: None,
    }
}

fn baseline(rows: Vec<BaselineAccount>) -> RiskBaseline {
    RiskBaseline {
        day: day(),
        generation: 41,
        funding_generation: 41,
        synced_us: NOV10_0800 + 5_000_000,
        markets: vec![Market::CnA],
        accounts: rows,
    }
}

fn trade(n: u32, id: u64, qty: u64, price: &str, seq: u64) -> ReplyKind {
    ReplyKind::TradeReport {
        account: key(n),
        order_id: id,
        symbol: "600519".into(),
        side: Side::Buy,
        filled_qty: qty,
        filled_price: px(price),
        reply_seq: Some(seq),
    }
}

fn refused(code: RejectCode, text: &str) -> RiskVerdict {
    RiskVerdict::Reject {
        code,
        message: text.into(),
    }
}

fn code_of(v: &RiskVerdict) -> Option<u16> {
    match v {
        RiskVerdict::Reject { code, .. } => Some(code.as_u16()),
        RiskVerdict::Pass => None,
    }
}

#[test]
fn every_hook_reaches_the_engine_and_the_view_follows() {
    let f = Fixture::new(&[(Market::CnA, RiskMode::Enforce)], 1);
    f.publish_day();
    let mut e = f.open(0);
    assert_eq!(e.name(), "plan");
    // Before the day's baseline: A-shares wait for it, FX (off) passes untracked.
    assert!(!e.ready(Market::CnA) && e.ready(Market::Fx));
    let v = e.check_new_order(&key(1), &order(1, 1, "600519", Side::Buy, "1688.00", 100));
    assert_eq!(
        v,
        refused(RejectCode::ServiceNotReady, "risk engine not ready: baseline pending")
    );
    assert!(e
        .check_new_order(&key(1), &order(2, 1, "EURUSD", Side::Buy, "1.08", 1_000))
        .is_pass());
    assert!(!e.engine().needs_fsync(), "untracked and refused orders write nothing");
    e.after_batch().unwrap();
    assert_eq!(
        f.views.needs(),
        vec![NeededBaseline {
            day: day(),
            generation: 41,
            markets: vec![Market::CnA]
        }]
    );
    assert!(!f.views.plan(&fa(1)).unwrap().header.ready);

    // The baseline: the day starts, the account is told, nothing is needed any more.
    e.on_baseline(&baseline(vec![row(1, "1000000", &[("600519", 1_000)])]));
    e.after_batch().unwrap();
    assert!(e.ready(Market::CnA));
    assert_eq!(e.take_notices(), vec![(key(1), RiskChanged { day: day(), version: 0 })]);
    assert!(f.views.needs().is_empty());

    // A buy within the limit and the level holds the pool; the batch's flush makes it durable.
    assert!(e
        .check_new_order(&key(1), &order(3, 1, "600519", Side::Buy, "1688.00", 100))
        .is_pass());
    assert!(e.engine().needs_fsync());
    e.after_batch().unwrap();
    assert!(!e.engine().needs_fsync());
    let plan = f.views.plan(&fa(1)).unwrap();
    assert_eq!((plan.header.day, plan.header.ready), (Some(day()), true));
    assert_eq!(plan.pool(Ccy::CNY).unwrap().used, amt("168800"));
    let sym = plan.symbol(Market::CnA, "600519").unwrap();
    assert_eq!((sym.qty_now, sym.working_buy, sym.upper), (1_000, 100, 1_500));

    // Above the upper level: 1000 held, 100 working, 600 more against 1500.
    let v = e.check_new_order(&key(1), &order(4, 1, "600519", Side::Buy, "168.80", 600));
    assert_eq!(
        v,
        refused(
            RejectCode::RiskAboveUpper,
            "risk: above_upper market=cna symbol=600519 qty=1000 working=100 order=600 upper=1500"
        )
    );

    // The fill moves the position; a cancel request always passes.
    e.apply_report(&key(1), &trade(1, 3, 100, "1688.00", 77));
    let cancel = OrderCancel {
        order_id: 5,
        orig_order_id: 3,
        full_account: fa(1),
        client_order_id: "C5".into(),
        orig_client_order_id: "N3".into(),
    };
    assert!(e.check_cancel(&key(1), &cancel).is_pass());
    e.after_batch().unwrap();
    let sym = f
        .views
        .plan(&fa(1))
        .unwrap()
        .symbol(Market::CnA, "600519")
        .cloned()
        .unwrap();
    assert_eq!((sym.qty_now, sym.working_buy), (1_100, 0));

    // The off-hours pre-check adds the account's queued buys: 168,800 used + 506,400 queued +
    // 337,600 for this order is above 1,000,000.
    let mut queued = QueuedExposure::default();
    queued.add(Side::Buy, &px("1688.00"), 300);
    let v = e.check_queued(&key(1), &order(6, 1, "600519", Side::Buy, "1688.00", 200), &queued);
    assert_eq!(code_of(&v), Some(5015));
    assert!(e
        .check_queued(
            &key(1),
            &order(7, 1, "600519", Side::Buy, "1688.00", 200),
            &QueuedExposure::default()
        )
        .is_pass());

    // A forwarding failure gives the hold back.
    assert!(e
        .check_new_order(&key(1), &order(8, 1, "600519", Side::Buy, "1688.00", 100))
        .is_pass());
    e.release(&key(1), 8, ReleaseReason::ForwardFailed);
    e.after_batch().unwrap();
    assert_eq!(
        f.views.plan(&fa(1)).unwrap().pool(Ccy::CNY).unwrap().used,
        amt("168800")
    );

    // Settings of the day: 50 % of the cash; the account is told version 1.
    let mut s = RiskSettings::new(1, day());
    s.limits.push(LimitSetting {
        ccy: Ccy::CNY,
        input: LimitInput::Pct { bp: 5_000 },
        set_us: Some(9),
    });
    let entry = |n: u32, risk: Option<RiskSettings>| TradingEntry {
        full_account: fa(n),
        status: AccountStatus::Active,
        markets: vec![Market::CnA],
        name: None,
        risk,
        tasks: Vec::new(),
    };
    e.on_directory(&DirectoryUpdate {
        generation: 42,
        entries: vec![entry(1, Some(s)), entry(2, None)],
    });
    e.after_batch().unwrap();
    assert_eq!(e.take_notices(), vec![(key(1), RiskChanged { day: day(), version: 1 })]);
    let plan = f.views.plan(&fa(1)).unwrap();
    assert_eq!(
        (plan.header.version, plan.pool(Ccy::CNY).unwrap().limit),
        (1, amt("500000"))
    );
    assert_eq!(Metrics::get(&f.metrics.risk_engine_errors), 0);
    assert!(f.dir.path().join("risk").join("shard-1").join("snapshot.bin").exists());
}

#[test]
fn shadow_mode_lets_refusals_pass_and_counts_them() {
    let f = Fixture::new(&[(Market::CnA, RiskMode::Shadow)], 1);
    f.publish_day();
    let mut e = f.open(0);
    e.on_baseline(&baseline(vec![row(1, "100000", &[])]));
    // A symbol neither held nor set: levels [0, 0], refused in enforce mode.
    assert!(e
        .check_new_order(&key(1), &order(1, 1, "600519", Side::Buy, "16.88", 100))
        .is_pass());
    assert!(e
        .check_queued(
            &key(1),
            &order(2, 1, "600519", Side::Buy, "16.88", 100),
            &QueuedExposure::default()
        )
        .is_pass());
    assert_eq!(Metrics::get(&f.metrics.risk_shadow_would_reject), 2);
    // The order holds the pool all the same.
    e.after_batch().unwrap();
    assert_eq!(f.views.plan(&fa(1)).unwrap().pool(Ccy::CNY).unwrap().used, amt("1688"));
    // Shadow mode does not let a missing baseline pass.
    let f = Fixture::new(&[(Market::CnA, RiskMode::Shadow)], 1);
    f.publish_day();
    let mut e = f.open(0);
    assert_eq!(
        code_of(&e.check_new_order(&key(1), &order(1, 1, "600519", Side::Buy, "16.88", 100))),
        Some(6000)
    );
}

#[test]
fn without_flushing_before_forwarding_the_timer_flushes() {
    let mut f = Fixture::new(&[(Market::CnA, RiskMode::Enforce)], 1);
    f.config.fsync_before_forward = false;
    f.publish_day();
    let mut e = f.open(0);
    e.on_baseline(&baseline(vec![row(1, "1000000", &[("600519", 1_000)])]));
    e.after_batch().unwrap();
    assert!(e
        .check_new_order(&key(1), &order(1, 1, "600519", Side::Buy, "1688.00", 100))
        .is_pass());
    e.after_batch().unwrap();
    assert!(e.engine().needs_fsync());
    RiskEngine::fsync(&mut e).unwrap();
    assert!(!e.engine().needs_fsync());
}

#[test]
fn a_restart_restores_the_state_and_reconciles_with_the_order_cache() {
    let f = Fixture::new(&[(Market::CnA, RiskMode::Enforce)], 1);
    f.publish_day();
    let before = {
        let mut e = f.open(0);
        e.on_baseline(&baseline(vec![row(1, "1000000", &[("600519", 1_000)])]));
        assert!(e
            .check_new_order(&key(1), &order(1, 1, "600519", Side::Buy, "1688.00", 100))
            .is_pass());
        e.apply_report(&key(1), &trade(1, 1, 40, "1688.00", 5));
        e.after_batch().unwrap();
        f.views.plan(&fa(1)).unwrap()
    };
    // The order cache agrees on order 1 except its working quantity, and lists an order the
    // engine never held.
    let summary = |id: u64, cum: u64, leaves: u64| OrderSummary {
        full_account: fa(1),
        order_id: id,
        market: Some(Market::CnA),
        symbol: "600519".into(),
        side: Side::Buy,
        qty: 100,
        cum_qty: cum,
        leaves_qty: leaves,
    };
    let e = f
        .factory()
        .with_orders(vec![summary(1, 40, 50), summary(2, 0, 100)])
        .open(0)
        .unwrap();
    assert_eq!(Metrics::get(&f.metrics.risk_reconcile_mismatches), 2);
    assert!(e.ready(Market::CnA), "the day's baseline survives the restart");
    assert_eq!(f.views.plan(&fa(1)).unwrap(), before);
    // A cache that agrees finds nothing.
    drop(e);
    let _e = f.factory().with_orders(vec![summary(1, 40, 60)]).open(0).unwrap();
    assert_eq!(Metrics::get(&f.metrics.risk_reconcile_mismatches), 2);
}

#[test]
fn every_shard_keeps_the_accounts_it_owns() {
    let f = Fixture::new(&[(Market::CnA, RiskMode::Enforce)], 2);
    f.publish_day();
    let n_of = |shard: usize| (1..100).find(|n| f.views.shard_of(&fa(*n)) == shard).unwrap();
    let (a, b) = (n_of(0), n_of(1));
    let mut e0 = f.open(0);
    let mut e1 = f.open(1);
    let all = baseline(vec![row(a, "1000", &[]), row(b, "2000", &[])]);
    e0.on_baseline(&all);
    e1.on_baseline(&all);
    let held = |e: &PlanEngine| e.engine().store().accounts.keys().copied().collect::<Vec<_>>();
    assert_eq!((held(&e0), held(&e1)), (vec![fa(a)], vec![fa(b)]));
    e0.after_batch().unwrap();
    e1.after_batch().unwrap();
    assert_eq!(
        f.views.plan(&fa(a)).unwrap().pool(Ccy::CNY).unwrap().base_cash,
        amt("1000")
    );
    assert_eq!(
        f.views.plan(&fa(b)).unwrap().pool(Ccy::CNY).unwrap().base_cash,
        amt("2000")
    );
}

#[test]
fn an_engine_that_cannot_open_is_reported() {
    let f = Fixture::new(&[(Market::CnA, RiskMode::Enforce)], 1);
    std::fs::create_dir_all(f.dir.path().join("risk")).unwrap();
    std::fs::write(f.dir.path().join("risk").join("shard-1"), b"not a directory").unwrap();
    assert!(f.factory().open(0).is_err());
    assert!(f.views.shard(0).load().failure.is_some());
    assert_eq!(Metrics::get(&f.metrics.risk_engine_errors), 1);
}

#[derive(Default)]
struct Collect {
    cleared: Mutex<Vec<u64>>,
    rejected: Mutex<Vec<(u64, u16)>>,
    changed: Mutex<Vec<(AccountKey, RiskChanged)>>,
}

impl ShardSink for Collect {
    fn cleared(&self, c: RiskCleared) {
        self.cleared.lock().push(c.change().order_id().unwrap_or(0));
    }
    fn rejected(&self, change: Change, code: RejectCode, _m: String) {
        self.rejected
            .lock()
            .push((change.order_id().unwrap_or(0), code.as_u16()));
    }
    fn queue_checked(&self, _order_id: u64, _verdict: Result<(), (RejectCode, String)>) {}
    fn risk_changed(&self, account: &AccountKey, changed: RiskChanged) {
        self.changed.lock().push((account.clone(), changed));
    }
}

fn drain(dispatcher: &kunlun_common::risk_management::Dispatcher) {
    let (tx, rx) = crossbeam_channel::bounded(dispatcher.num_shards());
    dispatcher.broadcast(|| ShardMessage::DrainBarrier { ack_tx: tx.clone() });
    for _ in 0..dispatcher.num_shards() {
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

#[test]
fn in_a_worker_readiness_is_per_market_and_changes_are_notified() {
    let f = Fixture::new(&[(Market::CnA, RiskMode::Enforce)], 2);
    f.publish_day();
    let clients = FileClientRepository::default();
    let (dispatcher, shards) = build_shards_with(&clients, 2, 64, true);
    let sink = Arc::new(Collect::default());
    let readiness = EngineReadiness::new(2);
    let handles = spawn_shard_workers(
        shards,
        &f.factory(),
        &StaticSymbolRepository::empty(),
        &clients,
        sink.clone(),
        readiness.clone(),
        Duration::from_millis(50),
    );
    assert!(readiness.all_ready());
    assert!(!readiness.market_ready(Market::CnA), "A-shares wait for the baseline");
    assert!(readiness.market_ready(Market::Fx), "FX is off");
    let new = |id: u64, n: u32, qty: u64| Change::from_new_order(order(id, n, "600519", Side::Buy, "1688.00", qty), 9);
    dispatcher.route_single(new(1, 1, 100)).unwrap();
    drain(&dispatcher);
    assert_eq!(*sink.rejected.lock(), vec![(1, 6000)]);

    let all = Arc::new(baseline(vec![
        row(1, "1000000", &[("600519", 1_000)]),
        row(2, "1000000", &[]),
    ]));
    dispatcher.broadcast(|| ShardMessage::RiskBaseline(all.clone()));
    drain(&dispatcher);
    assert!(readiness.market_ready(Market::CnA));
    let mut told: Vec<AccountKey> = sink.changed.lock().iter().map(|(a, _)| a.clone()).collect();
    told.sort_by_key(|a| a.to_string());
    assert_eq!(told, vec![key(1), key(2)]);

    dispatcher.route_single(new(2, 1, 100)).unwrap();
    dispatcher.route_single(new(3, 2, 100)).unwrap();
    drain(&dispatcher);
    assert_eq!(*sink.cleared.lock(), vec![2]);
    assert_eq!(
        sink.rejected.lock().last(),
        Some(&(3, 5016)),
        "account 2 holds no 600519"
    );
    assert_eq!(
        f.views.plan(&fa(1)).unwrap().pool(Ccy::CNY).unwrap().used,
        amt("168800")
    );

    // A new risk day is due: A-shares wait again until its baseline.
    f.days
        .observe(&manifest(50, PublishReason::Scheduled, NOV10_0800 + 24 * 3_600_000_000));
    drain(&dispatcher);
    std::thread::sleep(Duration::from_millis(120));
    assert!(!readiness.market_ready(Market::CnA));
    assert_eq!(
        f.views
            .needs()
            .iter()
            .map(|n| (n.day.to_string(), n.generation))
            .collect::<Vec<_>>(),
        vec![("2026-11-11".to_string(), 50); 2]
    );
    dispatcher.broadcast(|| ShardMessage::ShutdownEngine);
    for h in handles {
        h.join().unwrap();
    }
}
