//! The worked example of the design (fund `B001`, account `B0010000001`, symbol `600519`):
//! every write set, transaction, event, posting and lot movement of §D.4.1–§D.4.2, through the
//! same prepare functions the manager operations and the directory use.
//!
//! The two recalls of 11-03 15:30 are two operations here (two write sets). The transfers of
//! shares name the batch's own cost as their cost basis, so the allocation's bank transfer PnL is
//! 0, and the recall brings its shares back as one batch `ACQ-7-1` at that basis instead of into
//! `B-3` and `ACQ-7-2`; every other row is the same as in the example.
//!
//! The cost basis examples: a batch of 1,000 shares at 9.00 allocated at 12.00 (bank transfer
//! PnL 3,000.00) and 500 of them recalled at 14.00 (a new batch of 500 at 14.00, transfer PnL 0);
//! the batch fee and tax split over allocations; recalls applied in part or refused, allocations
//! refused or cancelled; transfers stored without a cost basis, which move at the original cost;
//! the fund's transfer PnL of a day and in all, as `pnl.fund` shows it.

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{
    DirectoryView, PublishReason, ResultLot, TxnOutcome, TxnResult, ViewData, RECALL_INSUFFICIENT_QTY,
    RECALL_OPEN_ORDERS,
};
use kunlun_common::manager::model::{Asset, CostLot, PartialPolicy, Role, TransferKind, TransferState, TxnStateRow};
use kunlun_common::manager::ops::{
    AdjustKind, BankAdjust, FirstManager, FundCreate, FundItem, TransferAllocate, TransferCancel, TransferRecall,
};
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::position::{Amount, Ccy};
use serde_json::{json, Value};

use super::model::{parse_state, parse_txn, Txn};
use super::reconcile::compare;
use super::testkit::{ack_row, caller, cost_of, fund_row, World};
use super::{Ledger, LedgerDelta, LedgerSettings};
use crate::directory::{full_prepare, results_prepare, Answered};
use crate::manager::ops::pnl::with_transfer_pnl;
use crate::manager::ops::{bank, fund};
use crate::store::model::{Account, User};
use crate::store::{Audit, Caller, Change, Prepared, State};

/// 2026-11-02 (Monday) 10:00 Asia/Shanghai.
const D1_1000: i64 = 1_793_584_800_000_000;
/// 2026-11-02 14:00.
const D1_1400: i64 = 1_793_599_200_000_000;
/// 2026-11-03 08:00.
const D2_0800: i64 = 1_793_664_000_000_000;
/// 2026-11-03 15:30.
const D2_1530: i64 = 1_793_691_000_000_000;
/// 2026-11-04 08:00.
const D3_0800: i64 = 1_793_750_400_000_000;
/// 2026-11-04 09:00.
const D3_0900: i64 = 1_793_754_000_000_000;
const MIN: i64 = 60_000_000;
const SEC: i64 = 1_000_000;

const ACCOUNT: &str = "B0010000001";
const CNY_10M: i64 = 1_000_000_000;
const CNY_2M: i64 = 200_000_000;

fn admin() -> Caller {
    caller(1, "admin", Role::Admin)
}

fn mgr01() -> Caller {
    caller(2, "mgr01", Role::Manager)
}

fn markets() -> Vec<(Market, MarketParams)> {
    Market::ALL
        .iter()
        .map(|m| (*m, MarketParams::default_for(*m)))
        .collect()
}

fn account() -> FullAccount {
    ACCOUNT.parse().unwrap()
}

fn publish(w: &mut World, now: i64) -> Value {
    w.run(
        now,
        &Caller::system(),
        None,
        full_prepare(
            PublishReason::Scheduled,
            Caller::system(),
            true,
            String::new(),
            20,
            markets(),
            LedgerSettings::default(),
        ),
    )
    .unwrap()
}

fn answer(w: &mut World, now: i64, generation: u64, results: Vec<TxnResult>) -> Value {
    let a = Answered {
        generation,
        consumer: "kunlun-position".into(),
        results,
        row: ack_row(generation, now),
    };
    w.run(
        now,
        &Caller::system(),
        None,
        results_prepare(vec![a], LedgerSettings::default()),
    )
    .unwrap()
}

fn applied(uid: &str, cash: Option<i64>, qty: Option<i64>, lots: Vec<ResultLot>) -> TxnResult {
    TxnResult {
        txn_uid: uid.into(),
        outcome: TxnOutcome::Applied,
        applied_amount_minor: cash,
        applied_qty: qty,
        cut_amount_minor: None,
        cut_qty: None,
        reason_code: None,
        lots,
    }
}

/// (holder, bucket, delta) of the postings of the newest write set, in order.
fn postings(w: &World) -> Vec<(String, String, i64)> {
    let mut v = w.last("ledger_posting");
    v.sort_by_key(|r| r["posting_seq"].as_u64());
    v.iter()
        .map(|p| {
            (
                p["holder"].as_str().unwrap().to_string(),
                p["bucket"].as_str().unwrap().to_string(),
                p["delta_minor"].as_i64().or(p["delta_qty"].as_i64()).unwrap(),
            )
        })
        .collect()
}

/// (batch, qty, px, fee, origin) of the lot movements of the newest write set, in order.
fn lots(w: &World) -> Vec<(String, i64, String, String, u32)> {
    let mut v = w.last("ledger_lot");
    v.sort_by_key(|r| r["lot_seq"].as_u64());
    v.iter()
        .map(|l| {
            (
                l["batch_id"].as_str().unwrap().to_string(),
                l["qty"].as_i64().unwrap(),
                l["px"].as_str().unwrap().to_string(),
                l["fee"].as_str().unwrap().to_string(),
                l["origin_day"].as_u64().unwrap() as u32,
            )
        })
        .collect()
}

/// (txn, kind, from, to) of the events of the newest write set, in order.
fn events(w: &World) -> Vec<(String, String, String, String)> {
    let mut v = w.last("ledger_event");
    v.sort_by_key(|r| r["event_seq"].as_u64());
    v.iter()
        .map(|e| {
            (
                e["txn_uid"].as_str().unwrap().to_string(),
                e["event_kind"].as_str().unwrap().to_string(),
                e["state_from"].as_str().unwrap().to_string(),
                e["state_to"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn ev(uid: &str, kind: &str, from: &str, to: &str) -> (String, String, String, String) {
    (uid.to_string(), kind.into(), from.into(), to.into())
}

fn p(h: &str, b: &str, d: i64) -> (String, String, i64) {
    (h.to_string(), b.to_string(), d)
}

fn uid_of(v: &Value) -> String {
    v["transfer"]["txn"]["txn_uid"].as_str().unwrap().to_string()
}

fn cost(w: &World) -> Amount {
    w.state
        .ledger()
        .all_batches()
        .map(|b| b.px.saturating_mul_qty(b.total()) + b.fee + b.tax)
        .sum()
}

fn bank_free(w: &World, ccy: Ccy) -> (i64, i64) {
    let c = w.state.ledger().cash("B001", ccy).unwrap();
    (c.free, c.reserved)
}

fn batch(w: &World, id: &str) -> (i64, i64, String, String, u32) {
    let b = w.state.ledger().batch("B001", id).unwrap();
    (b.free, b.reserved, b.px.to_string(), b.fee.to_string(), b.origin_day)
}

/// The bank transfer PnL of the events of the newest write set, in order.
fn transfer_pnls(w: &World) -> Vec<Value> {
    let mut v = w.last("ledger_event");
    v.sort_by_key(|r| r["event_seq"].as_u64());
    v.iter().map(|e| e["transfer_pnl"].clone()).collect()
}

/// The bank transfer PnL of transaction `uid` as `transfer.list` shows it.
fn txn_pnl(w: &World, uid: &str) -> Value {
    serde_json::to_value(w.state.ledger().txn(uid).unwrap().view()).unwrap()["state"]["transfer_pnl"].clone()
}

/// The bank transfer PnL (`day`, `cum`) `pnl.fund` puts on the row of `fund` of the A-share
/// market in CNY of trading day `day`; its row of another market gets none.
fn fund_pnl(w: &World, fund: &str, day: u32) -> Option<(Amount, Amount)> {
    let mut rows = vec![
        fund_row(fund, Market::Fx, Ccy::USD, day),
        fund_row(fund, Market::CnA, Ccy::CNY, day),
    ];
    with_transfer_pnl(&mut rows, w.state.ledger(), &LedgerSettings::default(), day);
    assert_eq!(rows[0].transfer_pnl, None, "only the A-share row in CNY");
    rows[1].transfer_pnl.map(|p| (p.day, p.cum))
}

/// The transactions as a restart reads them back from the rows written: `ledger_txn` and the
/// newest `ledger_txn_state` of each.
fn reloaded(w: &World) -> Vec<Txn> {
    let rows = w
        .rows("ledger_txn")
        .into_iter()
        .map(|r| parse_txn(r).unwrap())
        .collect();
    let mut states: BTreeMap<String, TxnStateRow> = BTreeMap::new();
    for ws in &w.sets {
        for r in ws.upserts.get("ledger_txn_state").into_iter().flatten() {
            let s = parse_state(r).unwrap();
            states.insert(s.txn_uid.clone(), s);
        }
    }
    Ledger::txns_of(rows, states.into_values().collect()).unwrap()
}

fn admin_user() -> User {
    User {
        id: 1,
        username: "admin".into(),
        display_name: String::new(),
        role: Role::Admin,
        status: kunlun_common::manager::model::UserStatus::Active,
        password_hash: "h".into(),
        must_change_password: false,
        failed_logins: 0,
        locked_until_us: None,
        created_us: 1,
        created_by: None,
        updated_us: 1,
        last_login_us: None,
        version: 1,
    }
}

fn client_account() -> Account {
    Account {
        full_account: account(),
        fund_code: "B001".into(),
        seq: 1,
        name: "Client one".into(),
        status: AccountStatus::Active,
        markets: vec![Market::CnA],
        password_hash: Some("h".into()),
        must_change_password: true,
        dma: None,
        risk: None,
        created_us: D1_1000 + 30 * MIN,
        created_by: Some(2),
        updated_us: D1_1000 + 30 * MIN,
        closed_us: None,
        version: 1,
    }
}

#[test]
fn the_worked_example_writes_every_row_of_the_design() {
    let mut state = State::from_parts(vec![admin_user()], vec![], vec![], vec![], vec![], 0);
    // The publications before the example's.
    state.note_publication_head(6);
    let mut w = World::new(state);
    let cny = Asset::cash(Ccy::CNY);
    let usd = Asset::cash(Ccy::USD);
    let stock = Asset::stock("600519");

    // W1 (11-02 10:00): B001, its first manager, CNY and USD 10,000,000.00 each and 600519
    // 3,000,000 shares at 1,500.00.
    let create = FundCreate {
        code: "B001".into(),
        name: "Fund one".into(),
        first_manager: Some(FirstManager::New {
            username: "mgr01".into(),
            display_name: String::new(),
            password: None,
        }),
        initial_bank: vec![
            FundItem {
                asset: cny.clone(),
                amount_minor: Some(CNY_10M),
                qty: None,
                cost: None,
            },
            FundItem {
                asset: usd.clone(),
                amount_minor: Some(CNY_10M),
                qty: None,
                cost: None,
            },
            FundItem {
                asset: stock.clone(),
                amount_minor: None,
                qty: Some(3_000_000),
                cost: Some(CostLot {
                    px: "1500.00".into(),
                    fee: "0".into(),
                    tax: "0".into(),
                    origin_day: None,
                }),
            },
        ],
    };
    let w1 = w
        .run(
            D1_1000,
            &admin(),
            Some("r-1"),
            fund::create_prepare(
                admin(),
                "r-1".into(),
                LedgerSettings::default(),
                create,
                Some("h".into()),
                None,
            ),
        )
        .unwrap();
    let txns = w.rows("ledger_txn");
    let (t1, t2, t3) = (
        txns[0]["txn_uid"].as_str().unwrap().to_string(),
        txns[1]["txn_uid"].as_str().unwrap().to_string(),
        txns[2]["txn_uid"].as_str().unwrap().to_string(),
    );
    assert_eq!(
        txns.iter()
            .map(|t| (
                t["txn_seq"].as_u64().unwrap(),
                t["kind"].as_str().unwrap(),
                t["request_id"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        [(1, "fund", "r-1#1"), (2, "fund", "r-1#2"), (3, "fund", "r-1#3")]
    );
    assert_eq!(txns[2]["cost_px"], json!("1500"));
    assert_eq!(
        events(&w),
        [
            ev(&t1, "executed", "requested", "effective"),
            ev(&t2, "executed", "requested", "effective"),
            ev(&t3, "executed", "requested", "effective")
        ]
    );
    assert_eq!(
        postings(&w),
        [
            p("EXT", "ext", -CNY_10M),
            p("B:B001", "free", CNY_10M),
            p("EXT", "ext", -CNY_10M),
            p("B:B001", "free", CNY_10M),
            p("EXT", "ext", -3_000_000),
            p("B:B001", "free", 3_000_000)
        ]
    );
    assert_eq!(
        lots(&w),
        [(
            "B-3".to_string(),
            3_000_000,
            "1500".to_string(),
            "0".to_string(),
            20261030
        )],
        "L1 under P6, acquired the trading day before"
    );
    assert_eq!(w1["funding"].as_array().map(Vec::len), Some(3));
    let ws1 = &w.sets[0];
    assert!(
        ws1.upserts.contains_key("sys_fund")
            && ws1.upserts.contains_key("sys_user")
            && ws1.upserts.contains_key("sys_user_fund"),
        "fund and first manager in the same write set"
    );
    assert_eq!(ws1.upserts["bank_cash"].len(), 2);
    assert_eq!(ws1.upserts["bank_lot"].len(), 1);
    assert_eq!(ws1.upserts["ledger_txn_state"].len(), 3);
    assert_eq!(ws1.inserts["audit_log"].len(), 1);
    assert!(
        ws1.inserts["ledger_txn"]
            .iter()
            .all(|t| t["write_set_uid"] == json!(ws1.write_set_uid)),
        "every ledger row names its write set"
    );
    assert_eq!(
        (bank_free(&w, Ccy::CNY), bank_free(&w, Ccy::USD), batch(&w, "B-3")),
        (
            (CNY_10M, 0),
            (CNY_10M, 0),
            (3_000_000, 0, "1500".into(), "0".into(), 20261030)
        )
    );
    assert_eq!(cost(&w), Amount::from_units(4_500_000_000));

    // The account (not a transfer).
    let opened = client_account();
    w.run(
        D1_1000 + 30 * MIN,
        &mgr01(),
        Some("r-a"),
        Box::new(move |_, _| {
            Ok(Prepared::new(
                vec![Change::Account(opened)],
                Audit::new("account.create", format!("account:{ACCOUNT}")).fund("B001"),
                json!({}),
            ))
        }),
    )
    .unwrap();

    // W2 (14:00): mgr01 allocates CNY 2,000,000.00.
    // Shares move at the cost basis of the bank's batch.
    let basis = |asset: &Asset| matches!(asset, Asset::Stock { .. }).then(|| "1500.00".to_string());
    let alloc = |asset: &Asset, cash: Option<i64>, qty: Option<i64>| TransferAllocate {
        full_account: account(),
        asset: asset.clone(),
        amount_minor: cash,
        qty,
        cost_basis: basis(asset),
        reason: String::new(),
    };
    let w2 = w
        .run(
            D1_1400,
            &mgr01(),
            Some("r-2"),
            bank::allocate_prepare(mgr01(), "r-2".into(), alloc(&cny, Some(CNY_2M), None)),
        )
        .unwrap();
    let t4 = uid_of(&w2);
    assert_eq!(w2["transfer"]["txn"]["txn_seq"], json!(4));
    assert_eq!(w2["transfer"]["state"]["state"], json!("pending"));
    assert_eq!(events(&w), [ev(&t4, "reserved", "requested", "pending")]);
    assert_eq!(
        postings(&w),
        [p("B:B001", "free", -CNY_2M), p("B:B001", "reserved", CNY_2M)]
    );
    assert_eq!(bank_free(&w, Ccy::CNY), (800_000_000, CNY_2M));

    // W3 (14:01): 500,000 shares.
    let w3 = w
        .run(
            D1_1400 + MIN,
            &mgr01(),
            Some("r-3"),
            bank::allocate_prepare(mgr01(), "r-3".into(), alloc(&stock, None, Some(500_000))),
        )
        .unwrap();
    let t5 = uid_of(&w3);
    assert_eq!(
        (
            w2["transfer"]["txn"]["basis_px"].clone(),
            w3["transfer"]["txn"]["basis_px"].clone()
        ),
        (Value::Null, json!("1500"))
    );
    assert_eq!(
        w.last("ledger_txn")[0]["basis_px"],
        json!("1500"),
        "the cost basis is a column of the transaction"
    );
    assert_eq!(
        postings(&w),
        [p("B:B001", "free", -500_000), p("B:B001", "reserved", 500_000)]
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -500_000, "1500".into(), "0".into(), 20261030),
            ("B-3".to_string(), 500_000, "1500".into(), "0".into(), 20261030)
        ]
    );
    assert_eq!(
        batch(&w, "B-3"),
        (2_500_000, 500_000, "1500".into(), "0".into(), 20261030)
    );

    // W4 (11-03 08:00): generation 7 carries both, each with a `published` event.
    let w4 = publish(&mut w, D2_0800);
    assert_eq!(w4["generation"], json!(7));
    assert_eq!(
        events(&w),
        [
            ev(&t4, "published", "pending", "pending"),
            ev(&t5, "published", "pending", "pending")
        ]
    );
    assert!(w.last("ledger_posting").is_empty() && w.last("ledger_lot").is_empty());
    let p7 = w.state.directory().last().unwrap().clone();
    let ViewData::Funding(f) = &p7.push(kunlun_common::directory::DirectoryView::Funding).data else {
        panic!()
    };
    assert_eq!(
        f.iter()
            .map(|x| (
                x.txn_uid.clone(),
                x.txn_seq,
                x.kind,
                x.amount_minor,
                x.qty,
                x.first_generation
            ))
            .collect::<Vec<_>>(),
        [
            (t4.clone(), 4, TransferKind::Allocate, Some(CNY_2M), None, 7),
            (t5.clone(), 5, TransferKind::Allocate, None, Some(500_000), 7),
        ]
    );
    assert_eq!(f[1].lots.len(), 1);
    assert_eq!(
        (f[0].cost_basis.as_deref(), f[1].cost_basis.as_deref()),
        (None, Some("1500")),
        "the funding view carries the cost basis of the shares"
    );
    assert_eq!(
        (
            f[1].lots[0].batch_id.as_str(),
            f[1].lots[0].n,
            f[1].lots[0].qty,
            f[1].lots[0].px.as_str(),
            f[1].lots[0].origin_day
        ),
        ("B-3", 1, 500_000, "1500", 20261030)
    );
    let e7_seq = w
        .last("ledger_event")
        .iter()
        .map(|e| e["event_seq"].as_u64().unwrap())
        .max()
        .unwrap();
    assert_eq!(p7.meta().ledger_hwm, e7_seq, "ledger_hwm is the newest event, E7");

    // W5 (08:00:02): position applied both.
    answer(
        &mut w,
        D2_0800 + 2 * SEC,
        7,
        vec![
            applied(&t4, Some(CNY_2M), None, vec![]),
            applied(&t5, None, Some(500_000), vec![]),
        ],
    );
    assert_eq!(
        events(&w),
        [
            ev(&t4, "applied", "pending", "effective"),
            ev(&t5, "applied", "pending", "effective")
        ]
    );
    assert_eq!(
        postings(&w),
        [
            p("B:B001", "reserved", -CNY_2M),
            p("A:B0010000001", "net_funded", CNY_2M),
            p("B:B001", "reserved", -500_000),
            p("A:B0010000001", "net_funded", 500_000)
        ]
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -500_000, "1500".into(), "0".into(), 20261030),
            ("B-3".to_string(), 500_000, "1500".into(), "0".into(), 20261030)
        ]
    );
    assert_eq!(
        transfer_pnls(&w),
        [Value::Null, json!("0")],
        "cash has none; the shares moved at the batch's own cost"
    );
    assert_eq!((txn_pnl(&w, &t4), txn_pnl(&w, &t5)), (Value::Null, json!("0")));
    assert_eq!(
        w.last("directory_ack").len(),
        1,
        "the acknowledgment is in the same write set"
    );
    assert_eq!(bank_free(&w, Ccy::CNY), (800_000_000, 0));
    assert_eq!(batch(&w, "B-3"), (2_500_000, 0, "1500".into(), "0".into(), 20261030));
    assert_eq!(w.state.ledger().funding(&account(), &cny).unwrap().net(), CNY_2M);
    assert_eq!(w.state.ledger().funding(&account(), &stock).unwrap().net(), 500_000);

    // W6 (11-03 15:30): mgr01 recalls CNY 2,000,000.00 and 500,000 shares.
    let rec = |asset: &Asset, cash: Option<i64>, qty: Option<i64>| TransferRecall {
        full_account: account(),
        asset: asset.clone(),
        amount_minor: cash,
        qty,
        zeroing: false,
        partial_policy: PartialPolicy::Allow,
        cost_basis: basis(asset),
        reason: String::new(),
    };
    let t6 = uid_of(
        &w.run(
            D2_1530,
            &mgr01(),
            Some("r-6"),
            bank::recall_prepare(mgr01(), "r-6".into(), rec(&cny, Some(CNY_2M), None)),
        )
        .unwrap(),
    );
    assert_eq!(events(&w), [ev(&t6, "accepted", "requested", "pending")]);
    assert!(w.last("ledger_posting").is_empty());
    let t7 = uid_of(
        &w.run(
            D2_1530,
            &mgr01(),
            Some("r-7"),
            bank::recall_prepare(mgr01(), "r-7".into(), rec(&stock, None, Some(500_000))),
        )
        .unwrap(),
    );
    assert_eq!(w.state.ledger().txn(&t7).unwrap().row.txn_seq, 7);
    assert_eq!(w.state.ledger().cash("B001", Ccy::CNY).unwrap().recalling, CNY_2M);

    // W7 (11-04 08:00): generation 8.
    assert_eq!(publish(&mut w, D3_0800)["generation"], json!(8));
    assert_eq!(
        events(&w),
        [
            ev(&t6, "published", "pending", "pending"),
            ev(&t7, "published", "pending", "pending")
        ]
    );

    // W8 (08:00:02): position took back 2,000,000.00 and 500,000 shares: 499,000 of the batch
    // B-3 and the 1,000 bought on 11-03 at 1,520 (fee 1,520). The account gives them back at
    // their own cost; the bank takes all 500,000 into ACQ-7-1 at the cost basis, acquired on the
    // trading day the recall takes effect.
    let back = vec![
        ResultLot {
            open_exec_id: format!("XFER-{t5}-1"),
            batch_id: Some("B-3".into()),
            qty: 499_000,
            px: "1500".into(),
            fee: "0".into(),
            tax: "0".into(),
            open_day: 20261102,
        },
        ResultLot {
            open_exec_id: "20261103-cna-000017".into(),
            batch_id: None,
            qty: 1_000,
            px: "1520".into(),
            fee: "1520".into(),
            tax: "0".into(),
            open_day: 20261103,
        },
    ];
    answer(
        &mut w,
        D3_0800 + 2 * SEC,
        8,
        vec![
            applied(&t6, Some(CNY_2M), None, vec![]),
            applied(&t7, None, Some(500_000), back),
        ],
    );
    assert_eq!(
        events(&w),
        [
            ev(&t6, "applied", "pending", "effective"),
            ev(&t7, "applied", "pending", "effective")
        ]
    );
    assert_eq!(transfer_pnls(&w), [Value::Null, json!("0")]);
    assert_eq!(
        postings(&w),
        [
            p("A:B0010000001", "net_funded", -CNY_2M),
            p("B:B001", "free", CNY_2M),
            p("A:B0010000001", "net_funded", -500_000),
            p("B:B001", "free", 500_000)
        ]
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -499_000, "1500".into(), "0".into(), 20261030),
            ("ACQ-7-1".to_string(), -1_000, "1520".into(), "1520".into(), 20261103),
            ("ACQ-7-1".to_string(), 500_000, "1500".into(), "0".into(), 20261104),
        ]
    );
    assert_eq!(bank_free(&w, Ccy::CNY), (CNY_10M, 0));
    assert_eq!(w.state.ledger().cash("B001", Ccy::CNY).unwrap().recalling, 0);
    assert_eq!(
        batch(&w, "B-3"),
        (2_500_000, 0, "1500".into(), "0".into(), 20261030),
        "never back into the batch they came from"
    );
    assert_eq!(batch(&w, "ACQ-7-1"), (500_000, 0, "1500".into(), "0".into(), 20261104));
    assert!(w.state.ledger().batch("B001", "ACQ-7-2").is_none());
    assert!(!w.state.ledger().funding(&account(), &cny).unwrap().is_open());
    assert!(!w.state.ledger().funding(&account(), &stock).unwrap().is_open());

    // W9 (11-04 09:00): admin takes back everything free in CNY.
    let zero = BankAdjust {
        fund_code: "B001".into(),
        kind: AdjustKind::Defund,
        asset: cny.clone(),
        amount_minor: None,
        qty: None,
        zeroing: true,
        cost: None,
        reason: "zeroing".into(),
    };
    let w9 = w
        .run(
            D3_0900,
            &admin(),
            Some("r-9"),
            bank::adjust_prepare(admin(), "r-9".into(), LedgerSettings::default(), zero),
        )
        .unwrap();
    let t8 = uid_of(&w9);
    assert_eq!(
        (
            w9["transfer"]["txn"]["txn_seq"].as_u64(),
            w9["transfer"]["txn"]["zeroing"].as_bool()
        ),
        (Some(8), Some(true))
    );
    assert_eq!(events(&w), [ev(&t8, "executed", "requested", "effective")]);
    assert_eq!(postings(&w), [p("B:B001", "free", -CNY_10M), p("EXT", "ext", CNY_10M)]);
    assert_eq!(bank_free(&w, Ccy::CNY), (0, 0));

    // The example's totals: 8 transactions, 16 events, 20 postings, 8 lot movements, in order.
    assert_eq!(
        (
            w.rows("ledger_txn").len(),
            w.rows("ledger_event").len(),
            w.rows("ledger_posting").len(),
            w.rows("ledger_lot").len()
        ),
        (8, 16, 20, 8)
    );
    let seqs: Vec<u64> = w
        .rows("ledger_txn")
        .iter()
        .map(|t| t["txn_seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (1..=8).collect::<Vec<_>>());
    let d = w.digest();
    let bal = |h: &str, b: &str, a: &str| {
        d.balances
            .iter()
            .filter(|x| {
                x.holder.to_string() == h
                    && serde_json::to_value(x.bucket).unwrap() == json!(b)
                    && super::model::asset_key(&x.asset) == a
            })
            .map(|x| x.sum_minor.or(x.sum_qty).unwrap())
            .sum::<i64>()
    };
    assert_eq!(
        bal("EXT", "ext", "cash:CNY")
            + bal("B:B001", "free", "cash:CNY")
            + bal("B:B001", "reserved", "cash:CNY")
            + bal("A:B0010000001", "net_funded", "cash:CNY"),
        0,
        "every CNY holder adds up to 0"
    );
    assert_eq!(
        (
            bal("EXT", "ext", "stock:cna:600519"),
            bal("B:B001", "free", "stock:cna:600519"),
            bal("A:B0010000001", "net_funded", "stock:cna:600519")
        ),
        (-3_000_000, 3_000_000, 0)
    );
    // The shares went out and came back at the cost basis 1,500.00: the bank holds 3,000,000
    // shares at the cost it started with, and its transfer PnL is 0.
    assert_eq!(cost(&w), Amount::from_units(4_500_000_000));
    assert_eq!(fund_pnl(&w, "B001", 20261104), Some((Amount::ZERO, Amount::ZERO)));
    // kunlun-data's totals of these rows equal the projections.
    assert!(
        compare(&d, w.state.ledger(), 20).is_empty(),
        "{:?}",
        compare(&d, w.state.ledger(), 20)
    );
    let mut broken = d.clone();
    broken
        .balances
        .retain(|b| !(b.holder.to_string() == "B:B001" && super::model::asset_key(&b.asset) == "stock:cna:600519"));
    assert!(
        !compare(&broken, w.state.ledger(), 20).is_empty(),
        "a missing sum is a difference"
    );
    let states: Vec<TransferState> = [&t1, &t2, &t3, &t4, &t5, &t6, &t7, &t8]
        .iter()
        .map(|u| w.state.ledger().txn(u).unwrap().state.state)
        .collect();
    assert!(states.iter().all(|s| *s == TransferState::Effective));
    // The account's cash transfers by the trading day they applied: 2,000,000.00 allocated on
    // 11-03, recalled on 11-04; the shares and the bank's own movements are not among them.
    let cash = super::applied_cash_transfers(w.state.ledger(), &LedgerSettings::default(), "B001", Ccy::CNY);
    assert_eq!(
        cash,
        BTreeMap::from([(
            account(),
            vec![
                (20261103, Amount::from_units(2_000_000)),
                (20261104, Amount::from_units(-2_000_000))
            ]
        )])
    );
    assert!(super::applied_cash_transfers(w.state.ledger(), &LedgerSettings::default(), "B001", Ccy::USD).is_empty());
    assert!(super::applied_cash_transfers(w.state.ledger(), &LedgerSettings::default(), "B002", Ccy::CNY).is_empty());
    // Every row of the example names the write set that carried it.
    for (t, r) in w.rows.iter().filter(|(t, _)| t == "ledger_txn" || t == "ledger_event") {
        let uid = r["write_set_uid"].as_str().unwrap();
        assert!(w
            .sets
            .iter()
            .any(|ws| ws.write_set_uid == uid && ws.inserts[t].contains(r)));
    }
}

/// Fund `B001` with CNY and USD 10,000,000.00 each and 1,000 shares of 600519 at `cost` (batch
/// `B-3`, acquired the trading day before), and its account `B0010000001`; the publications
/// before are numbered up to 6.
fn basis_world(cost: CostLot) -> World {
    let mut state = State::from_parts(vec![admin_user()], vec![], vec![], vec![], vec![], 0);
    state.note_publication_head(6);
    let mut w = World::new(state);
    let create = FundCreate {
        code: "B001".into(),
        name: "Fund one".into(),
        first_manager: Some(FirstManager::New {
            username: "mgr01".into(),
            display_name: String::new(),
            password: None,
        }),
        initial_bank: vec![
            FundItem {
                asset: Asset::cash(Ccy::CNY),
                amount_minor: Some(CNY_10M),
                qty: None,
                cost: None,
            },
            FundItem {
                asset: Asset::cash(Ccy::USD),
                amount_minor: Some(CNY_10M),
                qty: None,
                cost: None,
            },
            FundItem {
                asset: Asset::stock("600519"),
                amount_minor: None,
                qty: Some(1_000),
                cost: Some(cost),
            },
        ],
    };
    w.run(
        D1_1000,
        &admin(),
        Some("r-1"),
        fund::create_prepare(
            admin(),
            "r-1".into(),
            LedgerSettings::default(),
            create,
            Some("h".into()),
            None,
        ),
    )
    .unwrap();
    let opened = client_account();
    w.run(
        D1_1000 + 30 * MIN,
        &mgr01(),
        Some("r-a"),
        Box::new(move |_, _| {
            Ok(Prepared::new(
                vec![Change::Account(opened)],
                Audit::new("account.create", format!("account:{ACCOUNT}")).fund("B001"),
                json!({}),
            ))
        }),
    )
    .unwrap();
    w
}

fn cost_lot(px: &str, fee: &str, tax: &str) -> CostLot {
    CostLot {
        px: px.into(),
        fee: fee.into(),
        tax: tax.into(),
        origin_day: None,
    }
}

/// `qty` shares of 600519 allocated to the account at `basis` by mgr01 at `now`.
fn allocate_shares(w: &mut World, now: i64, rid: &str, qty: i64, basis: &str) -> String {
    let x = TransferAllocate {
        full_account: account(),
        asset: Asset::stock("600519"),
        amount_minor: None,
        qty: Some(qty),
        cost_basis: Some(basis.into()),
        reason: String::new(),
    };
    uid_of(
        &w.run(now, &mgr01(), Some(rid), bank::allocate_prepare(mgr01(), rid.into(), x))
            .unwrap(),
    )
}

/// `qty` shares of 600519 recalled from the account at `basis` by mgr01 at `now`.
fn recall_shares(w: &mut World, now: i64, rid: &str, qty: i64, basis: &str) -> String {
    let x = TransferRecall {
        full_account: account(),
        asset: Asset::stock("600519"),
        amount_minor: None,
        qty: Some(qty),
        zeroing: false,
        partial_policy: PartialPolicy::Allow,
        cost_basis: Some(basis.into()),
        reason: String::new(),
    };
    uid_of(
        &w.run(now, &mgr01(), Some(rid), bank::recall_prepare(mgr01(), rid.into(), x))
            .unwrap(),
    )
}

/// Transaction `uid` as a store holds a transfer requested without a cost basis.
fn forget_basis(w: &mut World, uid: &str) {
    let mut t = w.state.ledger().txn(uid).cloned().unwrap();
    t.row.basis_px = None;
    let head = w.head;
    w.state.apply(
        &[Change::Ledger(Box::new(LedgerDelta {
            txns: vec![t],
            ..LedgerDelta::default()
        }))],
        head,
    );
}

/// A lot of the account that position takes back.
fn lot(exec: &str, batch: Option<&str>, qty: i64, px: &str, fee: &str, open_day: u32) -> ResultLot {
    ResultLot {
        open_exec_id: exec.into(),
        batch_id: batch.map(str::to_string),
        qty,
        px: px.into(),
        fee: fee.into(),
        tax: "0".into(),
        open_day,
    }
}

/// Position's refusal of `uid`.
fn refused(uid: &str, reason: &str) -> TxnResult {
    TxnResult {
        outcome: TxnOutcome::ApplyRejected,
        reason_code: Some(reason.into()),
        ..applied(uid, None, None, vec![])
    }
}

fn units(n: i64) -> Amount {
    Amount::from_units(n)
}

fn amount(s: &str) -> Amount {
    s.parse().unwrap()
}

#[test]
fn shares_move_at_the_cost_basis_and_the_bank_books_its_transfer_pnl() {
    let mut w = basis_world(cost_lot("9.00", "0", "0"));
    assert_eq!(batch(&w, "B-3"), (1_000, 0, "9".into(), "0".into(), 20261030));

    // The 1,000 shares allocated at 12.00 leave the batch at its cost of 9.00.
    let t = allocate_shares(&mut w, D1_1400, "a-1", 1_000, "12.00");
    assert_eq!(publish(&mut w, D2_0800)["generation"], json!(7));
    let p7 = w.state.directory().last().unwrap().clone();
    let ViewData::Funding(f) = &p7.push(DirectoryView::Funding).data else {
        panic!()
    };
    assert_eq!(
        (f[0].cost_basis.as_deref(), f[0].lots[0].px.as_str()),
        (Some("12"), "9"),
        "position books the basis, the lots name the batch cost"
    );
    answer(
        &mut w,
        D2_0800 + 2 * SEC,
        7,
        vec![applied(&t, None, Some(1_000), vec![])],
    );
    assert_eq!(events(&w), [ev(&t, "applied", "pending", "effective")]);
    assert_eq!(transfer_pnls(&w), [json!("3000")], "(12.00 − 9.00) × 1,000");
    assert_eq!(
        postings(&w),
        [p("B:B001", "reserved", -1_000), p("A:B0010000001", "net_funded", 1_000)]
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -1_000, "9".into(), "0".into(), 20261030),
            ("B-3".to_string(), 1_000, "9".into(), "0".into(), 20261030)
        ]
    );
    assert_eq!(batch(&w, "B-3"), (0, 0, "9".into(), "0".into(), 20261030));
    let view = serde_json::to_value(w.state.ledger().txn(&t).unwrap().view()).unwrap();
    assert_eq!(
        (view["txn"]["basis_px"].clone(), view["state"]["transfer_pnl"].clone()),
        (json!("12"), json!("3000")),
        "transfer.list shows both"
    );
    let out = cost_of(&w.applied_bank_lots(&t), true);
    assert_eq!(
        out + w.state.ledger().txn(&t).unwrap().transfer_pnl().unwrap(),
        units(12_000),
        "cost out + transfer PnL = basis × shares"
    );
    assert_eq!(fund_pnl(&w, "B001", 20261103), Some((units(3_000), units(3_000))));

    // The next day 500 recalled at 14.00: position takes the oldest 500 of the account, opened at
    // 12.00. The account gives them back at that cost; the bank takes them into a new batch at
    // 14.00, acquired on the trading day the recall takes effect, never into B-3.
    let r = recall_shares(&mut w, D2_1530, "r-1", 500, "14.00");
    assert_eq!(w.state.ledger().txn(&r).unwrap().row.txn_seq, 5);
    assert_eq!(publish(&mut w, D3_0800)["generation"], json!(8));
    answer(
        &mut w,
        D3_0800 + 2 * SEC,
        8,
        vec![applied(
            &r,
            None,
            Some(500),
            vec![lot(&format!("XFER-{t}-1"), Some("B-3"), 500, "12", "0", 20261102)],
        )],
    );
    assert_eq!(events(&w), [ev(&r, "applied", "pending", "effective")]);
    assert_eq!(transfer_pnls(&w), [json!("0")]);
    assert_eq!(
        postings(&w),
        [p("A:B0010000001", "net_funded", -500), p("B:B001", "free", 500)]
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -500, "12".into(), "0".into(), 20261030),
            ("ACQ-5-1".to_string(), 500, "14".into(), "0".into(), 20261104)
        ]
    );
    assert_eq!(batch(&w, "ACQ-5-1"), (500, 0, "14".into(), "0".into(), 20261104));
    assert_eq!(batch(&w, "B-3"), (0, 0, "9".into(), "0".into(), 20261030));
    assert_eq!(
        (cost(&w), cost_of(&w.applied_bank_lots(&r), false)),
        (units(7_000), units(7_000)),
        "the new batch costs the basis × the shares"
    );
    assert_eq!(txn_pnl(&w, &r), json!("0"));
    assert_eq!(
        w.state
            .ledger()
            .funding(&account(), &Asset::stock("600519"))
            .unwrap()
            .net(),
        500
    );

    // The fund's transfer PnL: 3,000.00 on the day of the allocation, nothing on the day after.
    assert_eq!(fund_pnl(&w, "B001", 20261103), Some((units(3_000), units(3_000))));
    assert_eq!(fund_pnl(&w, "B001", 20261104), Some((Amount::ZERO, units(3_000))));
    assert_eq!(
        fund_pnl(&w, "B002", 20261104),
        Some((Amount::ZERO, Amount::ZERO)),
        "a fund without transfers"
    );

    // A restart reads the same transfers back from the rows.
    let back = reloaded(&w);
    for uid in [&t, &r] {
        let again = back.iter().find(|x| x.uid() == uid.as_str()).unwrap();
        assert_eq!(again.view(), w.state.ledger().txn(uid).unwrap().view());
    }
    let restarted = Ledger::from_parts(back, vec![], vec![], vec![]);
    let mut rows = vec![fund_row("B001", Market::CnA, Ccy::CNY, 20261103)];
    with_transfer_pnl(&mut rows, &restarted, &LedgerSettings::default(), 20261103);
    assert_eq!(
        rows[0].transfer_pnl.map(|p| (p.day, p.cum)),
        Some((units(3_000), units(3_000)))
    );
    assert!(
        compare(&w.digest(), w.state.ledger(), 20).is_empty(),
        "{:?}",
        compare(&w.digest(), w.state.ledger(), 20)
    );
}

#[test]
fn allocations_take_their_part_of_the_batch_fee_and_tax_into_the_transfer_pnl() {
    let mut w = basis_world(cost_lot("10.00", "5.00", "3.33"));
    // A second batch of the same day: 500 at 11.00 with a fee of 1.01.
    let more = BankAdjust {
        fund_code: "B001".into(),
        kind: AdjustKind::Fund,
        asset: Asset::stock("600519"),
        amount_minor: None,
        qty: Some(500),
        zeroing: false,
        cost: Some(cost_lot("11.00", "1.01", "0")),
        reason: "more".into(),
    };
    w.run(
        D1_1000 + MIN,
        &admin(),
        Some("f-2"),
        bank::adjust_prepare(admin(), "f-2".into(), LedgerSettings::default(), more),
    )
    .unwrap();
    assert_eq!(batch(&w, "B-4"), (500, 0, "11".into(), "1.01".into(), 20261030));

    // 300 at 11.00: 300 of B-3 at 10.00 with floor(5.00 × 300 / 1,000) = 1.50 of its fee and
    // floor(3.33 × 300 / 1,000) = 0.99 of its tax.
    let a1 = allocate_shares(&mut w, D1_1400, "a-1", 300, "11");
    publish(&mut w, D2_0800);
    answer(
        &mut w,
        D2_0800 + 2 * SEC,
        7,
        vec![applied(&a1, None, Some(300), vec![])],
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -300, "10".into(), "1.5".into(), 20261030),
            ("B-3".to_string(), 300, "10".into(), "1.5".into(), 20261030)
        ]
    );
    assert_eq!(
        transfer_pnls(&w),
        [json!("297.51")],
        "3,300.00 − (3,000.00 + 1.50 + 0.99)"
    );
    let b3 = w.state.ledger().batch("B001", "B-3").unwrap().clone();
    assert_eq!((b3.free, b3.fee, b3.tax), (700, amount("3.5"), amount("2.34")));

    // 900 at 9.50: the last 700 of B-3 with the rest of its fee and tax (3.50 and 2.34), and 200
    // of B-4 with floor(1.01 × 200 / 500) = 0.40 of its fee.
    let a2 = allocate_shares(&mut w, D2_1530, "a-2", 900, "9.5");
    publish(&mut w, D3_0800);
    answer(
        &mut w,
        D3_0800 + 2 * SEC,
        8,
        vec![applied(&a2, None, Some(900), vec![])],
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -700, "10".into(), "3.5".into(), 20261030),
            ("B-4".to_string(), -200, "11".into(), "0.4".into(), 20261030),
            ("B-3".to_string(), 700, "10".into(), "3.5".into(), 20261030),
            ("B-4".to_string(), 200, "11".into(), "0.4".into(), 20261030),
        ]
    );
    assert_eq!(
        transfer_pnls(&w),
        [json!("-656.24")],
        "8,550.00 − (7,000.00 + 3.50 + 2.34 + 2,200.00 + 0.40)"
    );
    let b3 = w.state.ledger().batch("B001", "B-3").unwrap().clone();
    assert_eq!(
        (b3.total(), b3.fee, b3.tax),
        (0, Amount::ZERO, Amount::ZERO),
        "every cent of the fee and tax left with the shares"
    );
    assert_eq!(batch(&w, "B-4"), (300, 0, "11".into(), "0.61".into(), 20261030));
    for (uid, basis, q) in [(&a1, "11", 300), (&a2, "9.5", 900)] {
        let pnl = w.state.ledger().txn(uid).unwrap().transfer_pnl().unwrap();
        assert_eq!(
            cost_of(&w.applied_bank_lots(uid), true) + pnl,
            amount(basis).saturating_mul_qty(q),
            "{uid}"
        );
    }
    assert_eq!(
        fund_pnl(&w, "B001", 20261103),
        Some((amount("297.51"), amount("-358.73")))
    );
    assert_eq!(
        fund_pnl(&w, "B001", 20261104),
        Some((amount("-656.24"), amount("-358.73")))
    );
    assert_eq!(fund_pnl(&w, "B001", 20261105), Some((Amount::ZERO, amount("-358.73"))));
    assert!(compare(&w.digest(), w.state.ledger(), 20).is_empty());
}

#[test]
fn refused_cancelled_and_partial_transfers_at_a_cost_basis() {
    let mut w = basis_world(cost_lot("9.00", "0", "0"));
    // Cancelled before any publication: back to free, no transfer PnL.
    let a = allocate_shares(&mut w, D1_1400, "a-1", 400, "12");
    let c = allocate_shares(&mut w, D1_1400, "a-2", 100, "10");
    w.run(
        D1_1400 + MIN,
        &mgr01(),
        Some("c-1"),
        bank::cancel_prepare(
            mgr01(),
            TransferCancel {
                txn_uid: c.clone(),
                reason: String::new(),
            },
        ),
    )
    .unwrap();
    assert_eq!(transfer_pnls(&w), [Value::Null]);
    assert_eq!(
        (txn_pnl(&w, &c), batch(&w, "B-3")),
        (Value::Null, (600, 400, "9".into(), "0".into(), 20261030))
    );
    // Refused by position: back to free, no transfer PnL.
    let x = allocate_shares(&mut w, D1_1400 + 2 * MIN, "a-3", 200, "11");
    publish(&mut w, D2_0800);
    answer(
        &mut w,
        D2_0800 + 2 * SEC,
        7,
        vec![applied(&a, None, Some(400), vec![]), refused(&x, "transfer_refused")],
    );
    assert_eq!(
        events(&w),
        [
            ev(&a, "applied", "pending", "effective"),
            ev(&x, "apply_rejected", "pending", "rejected")
        ]
    );
    assert_eq!(transfer_pnls(&w), [json!("1200"), Value::Null]);
    assert_eq!((txn_pnl(&w, &a), txn_pnl(&w, &x)), (json!("1200"), Value::Null));
    assert_eq!(batch(&w, "B-3"), (600, 0, "9".into(), "0".into(), 20261030));

    // A recall of 300 at 13.00 applied for 100 only, and one of 50 refused.
    let rp = recall_shares(&mut w, D2_1530, "r-1", 300, "13");
    let rx = recall_shares(&mut w, D2_1530, "r-2", 50, "13");
    let (sp, sx) = (
        w.state.ledger().txn(&rp).unwrap().row.txn_seq,
        w.state.ledger().txn(&rx).unwrap().row.txn_seq,
    );
    assert_eq!((sp, sx), (7, 8));
    publish(&mut w, D3_0800);
    let partial = TxnResult {
        outcome: TxnOutcome::AppliedPartial,
        cut_qty: Some(200),
        reason_code: Some(RECALL_INSUFFICIENT_QTY.into()),
        ..applied(
            &rp,
            None,
            Some(100),
            vec![lot(&format!("XFER-{a}-1"), Some("B-3"), 100, "12", "0", 20261102)],
        )
    };
    answer(
        &mut w,
        D3_0800 + 2 * SEC,
        8,
        vec![partial, refused(&rx, RECALL_OPEN_ORDERS)],
    );
    assert_eq!(
        events(&w),
        [
            ev(&rp, "applied_partial", "pending", "partial"),
            ev(&rx, "apply_rejected", "pending", "rejected")
        ]
    );
    assert_eq!(transfer_pnls(&w), [json!("0"), Value::Null]);
    assert_eq!(
        postings(&w),
        [p("A:B0010000001", "net_funded", -100), p("B:B001", "free", 100)]
    );
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -100, "12".into(), "0".into(), 20261030),
            ("ACQ-7-1".to_string(), 100, "13".into(), "0".into(), 20261104)
        ]
    );
    assert_eq!(batch(&w, "ACQ-7-1"), (100, 0, "13".into(), "0".into(), 20261104));
    assert!(
        w.state.ledger().batch("B001", "ACQ-8-1").is_none(),
        "a refused recall brings nothing back"
    );
    let s = &w.state.ledger().txn(&rp).unwrap().state;
    assert_eq!(
        (s.state, s.applied_qty, s.cut_qty, s.transfer_pnl.as_deref()),
        (TransferState::Partial, Some(100), Some(200), Some("0"))
    );
    assert_eq!(txn_pnl(&w, &rx), Value::Null);
    assert_eq!(fund_pnl(&w, "B001", 20261104), Some((Amount::ZERO, units(1_200))));
    assert!(compare(&w.digest(), w.state.ledger(), 20).is_empty());
}

#[test]
fn transfers_of_shares_stored_without_a_cost_basis_move_at_the_original_cost() {
    let mut w = basis_world(cost_lot("9.00", "4.50", "0"));
    // An allocation requested without a cost basis: published without one, no transfer PnL.
    let a = allocate_shares(&mut w, D1_1400, "a-1", 600, "12");
    forget_basis(&mut w, &a);
    publish(&mut w, D2_0800);
    let p7 = w.state.directory().last().unwrap().clone();
    let ViewData::Funding(f) = &p7.push(DirectoryView::Funding).data else {
        panic!()
    };
    assert_eq!(f[0].cost_basis, None);
    answer(&mut w, D2_0800 + 2 * SEC, 7, vec![applied(&a, None, Some(600), vec![])]);
    assert_eq!(transfer_pnls(&w), [Value::Null]);
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -600, "9".into(), "2.7".into(), 20261030),
            ("B-3".to_string(), 600, "9".into(), "2.7".into(), 20261030)
        ]
    );
    assert_eq!(
        (txn_pnl(&w, &a), batch(&w, "B-3")),
        (Value::Null, (400, 0, "9".into(), "1.8".into(), 20261030))
    );

    // A recall without one: the lot of the bank goes back into B-3 with its fee, the other lot
    // into a batch of its own; no transfer PnL.
    let r = recall_shares(&mut w, D2_1530, "r-1", 600, "14");
    forget_basis(&mut w, &r);
    publish(&mut w, D3_0800);
    let back = vec![
        lot(&format!("XFER-{a}-1"), Some("B-3"), 500, "9", "2.25", 20261102),
        lot("20261103-cna-000017", None, 100, "9.5", "0.95", 20261103),
    ];
    answer(&mut w, D3_0800 + 2 * SEC, 8, vec![applied(&r, None, Some(600), back)]);
    assert_eq!(transfer_pnls(&w), [Value::Null]);
    assert_eq!(
        lots(&w),
        [
            ("B-3".to_string(), -500, "9".into(), "2.25".into(), 20261030),
            ("ACQ-5-2".to_string(), -100, "9.5".into(), "0.95".into(), 20261103),
            ("B-3".to_string(), 500, "9".into(), "2.25".into(), 20261030),
            ("ACQ-5-2".to_string(), 100, "9.5".into(), "0.95".into(), 20261103),
        ]
    );
    assert_eq!(batch(&w, "B-3"), (900, 0, "9".into(), "4.05".into(), 20261030));
    assert_eq!(batch(&w, "ACQ-5-2"), (100, 0, "9.5".into(), "0.95".into(), 20261103));
    assert!(w.state.ledger().batch("B001", "ACQ-5-1").is_none());
    assert_eq!(txn_pnl(&w, &r), Value::Null);
    assert_eq!(fund_pnl(&w, "B001", 20261104), Some((Amount::ZERO, Amount::ZERO)));
    assert!(compare(&w.digest(), w.state.ledger(), 20).is_empty());
}
