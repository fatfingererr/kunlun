//! Random sequences of bank operations, transfers (some of shares stored without a cost basis),
//! publications and position answers keep the ledger's invariants after every write:
//!
//! | Invariant | Check |
//! |---|---|
//! | conservation | the postings of every asset add up to 0 over all holders |
//! | no negative bank | free, reserved and recalling cash, free and reserved shares, batch fee and tax ≥ 0 |
//! | reservations | reserved cash and shares equal the pending allocations; recalling cash equals the pending cash recalls |
//! | projections = recomputation | the totals recomputed from the append-only rows (what kunlun-data's `system_digest` answers) equal the projections |
//! | lot sums | every batch's free and reserved shares equal its lot movements |
//! | batch cost | every batch's cost (price × shares + fee + tax) equals its lot movements at the bank valued at its price, with their fee and tax |
//! | transfer PnL of an allocation | applied at a cost basis: basis × shares = the cost of the batches that left + `transfer_pnl`, on the event and the state alike; otherwise none |
//! | recalled batch | a recall of shares applied at a cost basis: `transfer_pnl` 0, one movement into `ACQ-{txn_seq}-1` of the shares taken back, a batch at the basis without fee or tax acquired on the trading day of the event, so its cost is basis × shares |
//! | fund transfer PnL | what `pnl.fund` shows (`day`, `cum`) adds up the `transfer_pnl` of the events written |

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{PublishReason, ResultLot, TxnOutcome, TxnResult};
use kunlun_common::manager::model::{Asset, AssetKind, CostLot, PartialPolicy, Role, TransferKind, TransferState};
use kunlun_common::manager::ops::{
    AdjustKind, BankAdjust, BankReverse, FundCreate, TransferAllocate, TransferCancel, TransferRecall,
};
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::position::{Amount, Ccy};
use proptest::prelude::*;
use serde_json::{json, Value};

use super::reconcile::compare;
use super::testkit::{ack_row, caller, cost_of, fund_row, World};
use super::{LedgerDelta, LedgerSettings};
use crate::directory::{full_prepare, results_prepare, Answered};
use crate::manager::ops::pnl::with_transfer_pnl;
use crate::manager::ops::{bank, fund};
use crate::store::model::{Account, User};
use crate::store::{Audit, Caller, Change, Prepared, State};

/// 2026-11-03 08:00 Asia/Shanghai: before the share cutoff.
const START: i64 = 1_793_664_000_000_000;

#[derive(Debug, Clone)]
enum Act {
    Fund {
        stock: bool,
        qty: i64,
        px: u32,
        fee_cents: u32,
    },
    Defund {
        stock: bool,
        qty: i64,
        zeroing: bool,
    },
    Allocate {
        acct: usize,
        stock: bool,
        qty: i64,
    },
    Recall {
        acct: usize,
        stock: bool,
        qty: i64,
        zeroing: bool,
    },
    Cancel {
        pick: usize,
    },
    Reverse {
        pick: usize,
    },
    /// A pending transfer of shares no publication carried yet becomes one stored without a cost
    /// basis.
    Forget {
        pick: usize,
    },
    Publish,
    Answer {
        seed: u64,
    },
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => (any::<bool>(), 1i64..5_000, 1u32..3_000, 0u32..500).prop_map(|(stock, qty, px, fee_cents)| Act::Fund { stock, qty, px, fee_cents }),
        1 => (any::<bool>(), 1i64..3_000, any::<bool>()).prop_map(|(stock, qty, zeroing)| Act::Defund { stock, qty, zeroing }),
        3 => (0usize..2, any::<bool>(), 1i64..3_000).prop_map(|(acct, stock, qty)| Act::Allocate { acct, stock, qty }),
        2 => (0usize..2, any::<bool>(), 1i64..3_000, any::<bool>()).prop_map(|(acct, stock, qty, zeroing)| Act::Recall { acct, stock, qty, zeroing }),
        1 => (0usize..8).prop_map(|pick| Act::Cancel { pick }),
        1 => (0usize..8).prop_map(|pick| Act::Reverse { pick }),
        1 => (0usize..8).prop_map(|pick| Act::Forget { pick }),
        2 => Just(Act::Publish),
        2 => any::<u64>().prop_map(|seed| Act::Answer { seed }),
    ]
}

fn accounts() -> [FullAccount; 2] {
    ["B0010000001".parse().unwrap(), "B0010000002".parse().unwrap()]
}

fn world() -> World {
    let admin_user = User {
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
    };
    let mut w = World::new(State::from_parts(vec![admin_user], vec![], vec![], vec![], vec![], 0));
    let create = FundCreate {
        code: "B001".into(),
        name: "One".into(),
        first_manager: None,
        initial_bank: vec![],
    };
    w.run(
        START - 1,
        &admin(),
        Some("b"),
        fund::create_prepare(admin(), "b".into(), LedgerSettings::default(), create, None, None),
    )
    .unwrap();
    for (i, full) in accounts().into_iter().enumerate() {
        let a = Account {
            full_account: full,
            fund_code: "B001".into(),
            seq: i as u32 + 1,
            name: String::new(),
            status: AccountStatus::Active,
            markets: vec![Market::CnA],
            password_hash: None,
            must_change_password: false,
            dma: None,
            risk: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            closed_us: None,
            version: 1,
        };
        w.run(
            START - 1,
            &admin(),
            None,
            Box::new(move |_, _| {
                Ok(Prepared::new(
                    vec![Change::Account(a)],
                    Audit::new("account.create", "account"),
                    json!({}),
                ))
            }),
        )
        .unwrap();
    }
    w
}

fn admin() -> Caller {
    caller(1, "admin", Role::Admin)
}

fn asset(stock: bool) -> Asset {
    if stock {
        Asset::stock("600519")
    } else {
        Asset::cash(Ccy::CNY)
    }
}

/// A cost basis per share for a transfer of shares, between 1.00 and 3000.99.
fn basis(qty: i64) -> String {
    format!("{}.{:02}", 1 + qty % 3_000, qty % 100)
}

/// A small deterministic generator for the answers of position.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
}

/// Position's answers about every published pending transfer: allocations mostly applied,
/// recalls applied in full, in part or not at all, shares coming back from the bank's batches
/// or from elsewhere.
fn answers(w: &World, seed: u64) -> Vec<TxnResult> {
    let mut rng = Rng(seed);
    let l = w.state.ledger();
    let batches: Vec<String> = l.all_batches().map(|b| b.batch_id.clone()).collect();
    let mut out = Vec::new();
    for t in l.pending().filter(|t| t.is_published()) {
        if rng.below(4) == 0 {
            continue;
        }
        let cash = t.row.asset.kind() == AssetKind::Cash;
        let (outcome, applied) = match t.kind() {
            TransferKind::Allocate if rng.below(5) == 0 => (TxnOutcome::ApplyRejected, None),
            TransferKind::Allocate => (TxnOutcome::Applied, t.requested()),
            _ => {
                let want = t.requested().unwrap_or(1 + rng.below(4_000) as i64);
                match rng.below(3) {
                    0 => (TxnOutcome::ApplyRejected, None),
                    1 => (TxnOutcome::AppliedPartial, Some(rng.below(want as u64) as i64)),
                    _ => (TxnOutcome::Applied, Some(want)),
                }
            }
        };
        let mut lots = Vec::new();
        if !cash && t.kind() == TransferKind::Recall {
            let mut left = applied.unwrap_or(0);
            let mut n = 0;
            while left > 0 {
                n += 1;
                let q = if n >= 3 {
                    left
                } else {
                    1 + rng.below(left as u64) as i64
                };
                let from_bank = !batches.is_empty() && rng.below(2) == 0;
                lots.push(ResultLot {
                    open_exec_id: format!("E{n}"),
                    batch_id: from_bank.then(|| batches[rng.below(batches.len() as u64) as usize].clone()),
                    qty: q,
                    px: format!("{}.{:02}", 1 + rng.below(3_000), rng.below(100)),
                    fee: format!("{}", rng.below(50)),
                    tax: "0".into(),
                    open_day: 20261102,
                });
                left -= q;
            }
        }
        out.push(TxnResult {
            txn_uid: t.uid().to_string(),
            outcome,
            applied_amount_minor: if cash { applied } else { None },
            applied_qty: if cash { None } else { applied },
            cut_amount_minor: None,
            cut_qty: None,
            reason_code: (outcome != TxnOutcome::Applied).then(|| "insufficient_recallable_cash".to_string()),
            lots,
        });
    }
    out
}

fn step(w: &mut World, a: &Act, now: i64) {
    let mgr = admin();
    let rid = format!("r{now}");
    let pick = |w: &World, n: usize, f: &dyn Fn(&super::model::Txn) -> bool| -> Option<String> {
        let v: Vec<String> = w
            .state
            .ledger()
            .txns()
            .filter(|t| f(t))
            .map(|t| t.uid().to_string())
            .collect();
        (!v.is_empty()).then(|| v[n % v.len()].clone())
    };
    let prepare = match a.clone() {
        Act::Fund {
            stock,
            qty,
            px,
            fee_cents,
        } => {
            let cost = stock.then(|| CostLot {
                px: px.to_string(),
                fee: format!("{}.{:02}", fee_cents / 100, fee_cents % 100),
                tax: "0".into(),
                origin_day: None,
            });
            let x = BankAdjust {
                fund_code: "B001".into(),
                kind: AdjustKind::Fund,
                asset: asset(stock),
                amount_minor: (!stock).then_some(qty * 100),
                qty: stock.then_some(qty),
                zeroing: false,
                cost,
                reason: "fund".into(),
            };
            bank::adjust_prepare(mgr.clone(), rid.clone(), LedgerSettings::default(), x)
        }
        Act::Defund { stock, qty, zeroing } => {
            let x = BankAdjust {
                fund_code: "B001".into(),
                kind: AdjustKind::Defund,
                asset: asset(stock),
                amount_minor: (!stock && !zeroing).then_some(qty * 100),
                qty: (stock && !zeroing).then_some(qty),
                zeroing,
                cost: None,
                reason: "defund".into(),
            };
            bank::adjust_prepare(mgr.clone(), rid.clone(), LedgerSettings::default(), x)
        }
        Act::Allocate { acct, stock, qty } => {
            let x = TransferAllocate {
                full_account: accounts()[acct],
                asset: asset(stock),
                amount_minor: (!stock).then_some(qty * 100),
                qty: stock.then_some(qty),
                cost_basis: stock.then(|| basis(qty)),
                reason: String::new(),
            };
            bank::allocate_prepare(mgr.clone(), rid.clone(), x)
        }
        Act::Recall {
            acct,
            stock,
            qty,
            zeroing,
        } => {
            let x = TransferRecall {
                full_account: accounts()[acct],
                asset: asset(stock),
                amount_minor: (!stock && !zeroing).then_some(qty * 100),
                qty: (stock && !zeroing).then_some(qty),
                zeroing,
                partial_policy: PartialPolicy::Allow,
                cost_basis: stock.then(|| basis(qty)),
                reason: String::new(),
            };
            bank::recall_prepare(mgr.clone(), rid.clone(), x)
        }
        Act::Cancel { pick: n } => {
            let Some(uid) = pick(w, n, &|t| t.is_pending()) else {
                return;
            };
            bank::cancel_prepare(
                mgr.clone(),
                TransferCancel {
                    txn_uid: uid,
                    reason: String::new(),
                },
            )
        }
        Act::Reverse { pick: n } => {
            // Defunds of shares need their stored movements; funds and cash defunds do not.
            let Some(uid) = pick(w, n, &|t| {
                matches!(t.kind(), TransferKind::Fund)
                    || (t.kind() == TransferKind::Defund && t.row.asset.kind() == AssetKind::Cash)
            }) else {
                return;
            };
            bank::reverse_prepare(
                mgr.clone(),
                rid.clone(),
                BankReverse {
                    txn_uid: uid,
                    reason: "correction".into(),
                },
                None,
            )
        }
        Act::Forget { pick: n } => {
            let Some(uid) = pick(w, n, &|t| {
                t.is_pending() && !t.is_published() && t.row.asset.kind() == AssetKind::Stock
            }) else {
                return;
            };
            let mut t = w.state.ledger().txn(&uid).cloned().unwrap();
            t.row.basis_px = None;
            let head = w.head;
            w.state.apply(
                &[Change::Ledger(Box::new(LedgerDelta {
                    txns: vec![t],
                    ..LedgerDelta::default()
                }))],
                head,
            );
            return;
        }
        Act::Publish => {
            let markets: Vec<(Market, MarketParams)> = Market::ALL
                .iter()
                .map(|m| (*m, MarketParams::default_for(*m)))
                .collect();
            full_prepare(
                PublishReason::Manual,
                mgr.clone(),
                true,
                String::new(),
                20,
                markets,
                LedgerSettings::default(),
            )
        }
        Act::Answer { seed } => {
            let Some(generation) = w.state.directory().last().map(|p| p.generation()) else {
                return;
            };
            let results = answers(w, seed);
            if results.is_empty() {
                return;
            }
            results_prepare(
                vec![Answered {
                    generation,
                    consumer: "kunlun-position".into(),
                    results,
                    row: ack_row(generation, now),
                }],
                LedgerSettings::default(),
            )
        }
    };
    // Refusals (E5100 is still written; E5101, E4005 write nothing) are part of the game.
    let _ = w.run(now, &mgr, Some(&rid), prepare);
}

fn check(w: &World) -> Result<(), TestCaseError> {
    let l = w.state.ledger();
    for c in l.all_cash() {
        prop_assert!(c.free >= 0 && c.reserved >= 0 && c.recalling >= 0, "cash {c:?}");
        let pending: i64 = l
            .pending()
            .filter(|t| t.kind() == TransferKind::Allocate && t.row.asset == Asset::cash(c.ccy))
            .filter_map(|t| t.requested())
            .sum();
        prop_assert_eq!(c.reserved, pending, "reserved cash equals the pending allocations");
        let recalling: i64 = l
            .pending()
            .filter(|t| t.kind() == TransferKind::Recall && t.row.asset == Asset::cash(c.ccy))
            .filter_map(|t| t.row.req_amount_minor)
            .sum();
        prop_assert_eq!(c.recalling, recalling, "recalling cash equals the pending cash recalls");
    }
    let mut reserved = 0;
    for b in l.all_batches() {
        prop_assert!(
            b.free >= 0 && b.reserved >= 0 && !b.fee.is_negative() && !b.tax.is_negative(),
            "batch {b:?}"
        );
        reserved += b.reserved;
    }
    let pending: i64 = l
        .pending()
        .filter(|t| t.kind() == TransferKind::Allocate && t.row.asset.kind() == AssetKind::Stock)
        .filter_map(|t| t.requested())
        .sum();
    prop_assert_eq!(reserved, pending, "reserved shares equal the pending allocations");
    let d = w.digest();
    let mut per_asset: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for b in &d.balances {
        *per_asset.entry(super::model::asset_key(&b.asset)).or_default() += b.sum_minor.or(b.sum_qty).unwrap_or(0);
    }
    prop_assert!(per_asset.values().all(|v| *v == 0), "conservation {per_asset:?}");
    let diffs = compare(&d, l, 10);
    prop_assert!(diffs.is_empty(), "projections differ from the recomputation: {diffs:?}");
    for t in l.txns() {
        prop_assert!(
            t.state.state != TransferState::Requested,
            "a transaction left without an event"
        );
    }
    check_costs(w)
}

/// The batch costs, the transfer PnL of every transfer, the recalled batches and the fund's
/// transfer PnL.
fn check_costs(w: &World) -> Result<(), TestCaseError> {
    let l = w.state.ledger();
    let settings = LedgerSettings::default();
    let amount =
        |r: &kunlun_common::system_store::Row, k: &str| r[k].as_str().unwrap_or("0").parse::<Amount>().unwrap();

    // Every batch's fee and tax equal those its movements at the bank brought and took away (its
    // shares equal their sum, compared above).
    let bank_postings: BTreeMap<String, String> = w
        .rows("ledger_posting")
        .into_iter()
        .filter_map(|p| {
            Some((
                p["posting_uid"].as_str()?.to_string(),
                p["holder"].as_str()?.strip_prefix("B:")?.to_string(),
            ))
        })
        .collect();
    let mut charges: BTreeMap<(String, String), Amount> = BTreeMap::new();
    for m in w.rows("ledger_lot") {
        let Some(fund) = bank_postings.get(m["posting_uid"].as_str().unwrap_or("")) else {
            continue;
        };
        let ft = amount(m, "fee") + amount(m, "tax");
        let entry = charges
            .entry((fund.clone(), m["batch_id"].as_str().unwrap_or("").to_string()))
            .or_insert(Amount::ZERO);
        *entry += if m["qty"].as_i64().unwrap_or(0) < 0 { -ft } else { ft };
    }
    for b in l.all_batches() {
        let got = charges
            .get(&(b.fund_code.clone(), b.batch_id.clone()))
            .copied()
            .unwrap_or(Amount::ZERO);
        prop_assert_eq!(b.fee + b.tax, got, "fee and tax of batch {}", b.batch_id);
    }

    for t in l.txns() {
        let pnl = t.transfer_pnl();
        let event = w.applied_event(t.uid());
        let on_event = event.map_or(Value::Null, |e| e["transfer_pnl"].clone());
        prop_assert_eq!(
            on_event,
            t.state.transfer_pnl.clone().map_or(Value::Null, Value::String),
            "the state keeps the transfer PnL of the event that applied {}",
            t.uid()
        );
        let applied = matches!(t.state.state, TransferState::Effective | TransferState::Partial);
        let basis = t.basis().map_err(TestCaseError::fail)?;
        match (t.kind(), basis, applied) {
            (TransferKind::Allocate, Some(basis), true) => {
                let pnl = pnl.ok_or_else(|| {
                    TestCaseError::fail(format!("allocation {} applied without its transfer PnL", t.uid()))
                })?;
                let out = cost_of(&w.applied_bank_lots(t.uid()), true);
                prop_assert_eq!(
                    out + pnl,
                    basis.saturating_mul_qty(t.requested().unwrap_or(0)),
                    "basis × shares = cost out + transfer PnL"
                );
            }
            (TransferKind::Recall, Some(basis), true) => {
                prop_assert_eq!(pnl, Some(Amount::ZERO));
                let day = settings.trading_day(event.and_then(|e| e["ts_us"].as_i64()).unwrap_or(0));
                let qty = t.state.applied_qty.unwrap_or(0);
                let acq = format!("ACQ-{}-1", t.row.txn_seq);
                let moved = w.applied_bank_lots(t.uid());
                prop_assert_eq!(
                    &moved,
                    &vec![(acq.clone(), qty, basis, Amount::ZERO, Amount::ZERO, day)],
                    "one movement into the new batch"
                );
                prop_assert_eq!(cost_of(&moved, false), basis.saturating_mul_qty(qty));
                let b = l
                    .batch(&t.row.fund_code, &acq)
                    .ok_or_else(|| TestCaseError::fail(format!("batch {acq} is missing")))?;
                // The batch keeps the basis and the day of the recall. Its fee and tax are those of
                // all its movements: a later transfer without a cost basis may return shares
                // (with their own fee) into it, so this recall's zero fee and tax are checked on
                // its movement above.
                prop_assert_eq!((b.px, b.origin_day), (basis, day));
            }
            _ => prop_assert_eq!(pnl, None, "no transfer PnL for {}", t.uid()),
        }
    }

    // The fund's transfer PnL as pnl.fund shows it adds up the events written.
    let mut by_day: BTreeMap<u32, Amount> = BTreeMap::new();
    let mut cum = Amount::ZERO;
    for e in w.rows("ledger_event") {
        if !e["transfer_pnl"].is_null() {
            let p = amount(e, "transfer_pnl");
            cum += p;
            *by_day
                .entry(settings.trading_day(e["ts_us"].as_i64().unwrap_or(0)))
                .or_insert(Amount::ZERO) += p;
        }
    }
    let day = settings.trading_day(START);
    let mut rows = vec![fund_row("B001", Market::CnA, Ccy::CNY, day)];
    with_transfer_pnl(&mut rows, l, &settings, day);
    prop_assert_eq!(
        rows[0].transfer_pnl.map(|p| (p.day, p.cum)),
        Some((by_day.get(&day).copied().unwrap_or(Amount::ZERO), cum))
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn random_ledger_traffic_keeps_every_invariant(acts in proptest::collection::vec(act(), 1..40)) {
        let mut w = world();
        for (i, a) in acts.iter().enumerate() {
            step(&mut w, a, START + (i as i64 + 1) * 1_000_000);
            check(&w)?;
        }
    }
}
