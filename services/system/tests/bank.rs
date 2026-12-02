//! Fund banks end to end in the test process: a real kunlun-data (its system store on
//! SQLite), kunlun-system with `[directory]`, and a position-like consumer of the `funding` view
//! that answers the transfers the way position does.
//!
//! - Initial banks, an allocation of cash and of shares, a request the bank cannot cover
//!   (E5100, recorded as `request_rejected`, answered E5100 again when repeated), a cancellation
//!   before and after a publication (E5101).
//! - The cost basis of a transfer of shares: required (E4005 `cost_basis_required`), refused on
//!   cash and in a wrong format, kept as the transaction's `basis_px` (also across a restart) and
//!   carried by the `funding` view; an allocation applied at it books the bank transfer PnL
//!   (`transfer_pnl` in `transfer.list`, `ledger.get`, `ledger.list`, also after a restart), and a
//!   recall brings its shares back as a new batch at it.
//! - A publication carries the pending transfers; position's answers make them effective, a recall
//!   is applied in part and the shortfall is recorded; `transfer.state` events reach the sessions
//!   of the fund only.
//! - Fund isolation: a manager of another fund neither sees nor moves this fund's bank,
//!   transfers or ledger.
//! - The reconciliation against kunlun-data's totals; a restart reloads the banks and a transfer
//!   still pending keeps its first publication and its reserved batches.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::directory::consumer::{self, ApplyView, ConsumerSettings, ViewConsumer};
use kunlun_common::directory::{
    DirectoryPush, DirectoryView, FundingTransfer, ResultLot, TxnOutcome, TxnResult, ViewData, RECALL_INSUFFICIENT_CASH,
};
use kunlun_common::manager::event::EventBody;
use kunlun_common::manager::model::{AssetKind, StoreMode, TransferKind};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Value};

/// A position-like consumer: allocations applied, cash recalls applied for 3/4 of the request,
/// share recalls applied in full with the lots that came from the bank. Answers repeat for a
/// transfer it answered before; with `answer` off it acknowledges without results.
#[derive(Default)]
struct FakePosition {
    answer: AtomicBool,
    answered: Mutex<BTreeMap<String, TxnResult>>,
    seen: Mutex<Vec<DirectoryPush>>,
}

impl FakePosition {
    fn result(f: &FundingTransfer) -> TxnResult {
        let cash = f.asset.kind() == AssetKind::Cash;
        let base = TxnResult {
            txn_uid: f.txn_uid.clone(),
            outcome: TxnOutcome::Applied,
            applied_amount_minor: None,
            applied_qty: None,
            cut_amount_minor: None,
            cut_qty: None,
            reason_code: None,
            lots: vec![],
        };
        match (f.kind, cash) {
            (TransferKind::Allocate, true) => TxnResult {
                applied_amount_minor: f.amount_minor,
                ..base
            },
            (TransferKind::Allocate, false) => TxnResult {
                applied_qty: f.qty,
                ..base
            },
            (_, true) => {
                let want = f.amount_minor.unwrap_or(0);
                let got = want * 3 / 4;
                TxnResult {
                    outcome: TxnOutcome::AppliedPartial,
                    applied_amount_minor: Some(got),
                    cut_amount_minor: Some(want - got),
                    reason_code: Some(RECALL_INSUFFICIENT_CASH.into()),
                    ..base
                }
            }
            (_, false) => {
                let q = f.qty.unwrap_or(0);
                let lot = ResultLot {
                    open_exec_id: "XFER-x-1".into(),
                    batch_id: Some("B-2".into()),
                    qty: q,
                    px: "1500".into(),
                    fee: "0".into(),
                    tax: "0".into(),
                    open_day: 20261102,
                };
                TxnResult {
                    applied_qty: Some(q),
                    lots: vec![lot],
                    ..base
                }
            }
        }
    }
}

impl ApplyView for FakePosition {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        self.seen.lock().unwrap().push(push.clone());
        let ViewData::Funding(transfers) = &push.data else {
            return Err("not funding".into());
        };
        let mut done = self.answered.lock().unwrap();
        let mut out = Vec::new();
        for f in transfers {
            if let Some(r) = done.get(&f.txn_uid) {
                out.push(r.clone());
            } else if self.answer.load(Ordering::SeqCst) {
                let r = Self::result(f);
                done.insert(f.txn_uid.clone(), r.clone());
                out.push(r);
            }
        }
        Ok(out)
    }
}

impl FakePosition {
    fn last(&self) -> Option<DirectoryPush> {
        self.seen.lock().unwrap().last().cloned()
    }
}

fn position(dir: &Path, bind: &str, sink: Arc<FakePosition>) -> (Arc<ViewConsumer>, tokio::task::JoinHandle<()>) {
    let resolved = load_from_toml_str("[redundant_channel.overrides.system]\nslot_count = 1\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n")
        .unwrap()
        .resolve("system");
    let client = SystemClient::spawn(bind.to_string(), "position".to_string(), resolved);
    let settings = ConsumerSettings {
        service: "kunlun-position".into(),
        view: DirectoryView::Funding,
        last_applied: dir.join("position").join("directory-funding.json"),
        request_timeout: Duration::from_secs(2),
        retry_interval: Duration::from_millis(100),
    };
    let c = ViewConsumer::new(settings, sink);
    let task = consumer::spawn(client, c.clone());
    (c, task)
}

/// A fixed-offset zone where it is now about 04:00, so a publication made by the test is always
/// before the share cutoff.
fn early_morning_zone() -> String {
    use chrono::Timelike;
    let h = chrono::Utc::now().hour() as i32;
    let mut off = (4 - h).rem_euclid(24);
    if off > 12 {
        off -= 24;
    }
    // `Etc/GMT-8` is UTC+8: the sign is inverted.
    match off {
        0 => "Etc/GMT".to_string(),
        o if o > 0 => format!("Etc/GMT-{o}"),
        o => format!("Etc/GMT+{}", -o),
    }
}

fn bank_cfg(dir: &Path, data_addr: &str) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.directory.enabled = true;
    cfg.directory.timezone = early_morning_zone();
    // Far from the test's local time; only manual publications happen.
    cfg.directory.publish_times = vec!["16:00".into()];
    cfg.directory.catchup_on_start = false;
    cfg.directory.resend_unacked_ms = 500;
    cfg.validate().unwrap();
    cfg
}

async fn start(cfg: SystemConfig) -> SystemHandle {
    let sys = bootstrap::start(cfg).await.unwrap();
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the bootstrap", move || store.bootstrapped()).await;
    sys
}

async fn login(sys: &SystemHandle, user: &str, pw: &str) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    ok(c.login(user, pw).await);
    c
}

/// A manager created with `pw` who changed it to `pw2`.
async fn manager(sys: &SystemHandle, user: &str, pw: &str, pw2: &str) -> Client {
    let mut c = login(sys, user, pw).await;
    ok(c.call(
        "session.change_password",
        Some(&format!("cp-{user}")),
        json!({"old_password": pw, "new_password": pw2}),
    )
    .await);
    c
}

async fn transfer(c: &mut Client, uid: &str) -> Value {
    let list = ok(c.call("transfer.list", None, json!({"limit": 200})).await);
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["txn"]["txn_uid"] == json!(uid))
        .cloned()
        .unwrap_or(Value::Null)
}

async fn wait_state(c: &mut Client, uid: &str, state: &str) -> Value {
    for _ in 0..400 {
        let t = transfer(c, uid).await;
        if t["state"]["state"] == json!(state) {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("transfer {uid} did not become {state}: {}", transfer(c, uid).await);
}

fn uid(v: &Value) -> String {
    v["transfer"]["txn"]["txn_uid"].as_str().unwrap().to_string()
}

fn cash(bank: &Value, ccy: &str) -> (i64, i64, i64) {
    let c = bank["cash"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["ccy"] == json!(ccy))
        .cloned()
        .unwrap();
    (
        c["free_minor"].as_i64().unwrap(),
        c["reserved_minor"].as_i64().unwrap(),
        c["recalling_minor"].as_i64().unwrap(),
    )
}

fn shares(bank: &Value, batch: &str) -> (i64, i64) {
    let l = bank["lots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["batch_id"] == json!(batch))
        .cloned()
        .unwrap_or(json!({"free_qty": 0, "reserved_qty": 0}));
    (l["free_qty"].as_i64().unwrap(), l["reserved_qty"].as_i64().unwrap())
}

fn transfer_events(c: &Client) -> Vec<(String, String)> {
    c.events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::TransferState(t) => Some((
                t.txn_uid.clone(),
                serde_json::to_value(t.state).unwrap().as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn banks_transfers_publications_answers_and_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let cfg = bank_cfg(dir.path(), &addr);
    let sys = start(cfg.clone()).await;
    let mut a = login(&sys, "admin", ADMIN_PW).await;

    // Two funds with their initial banks.
    let b1 = ok(
        a.call("fund.create", Some("b-1"), json!({"code": "B001", "name": "One", "first_manager": {"kind": "new", "username": "mgr01", "password": "manager-pass-1"},
            "initial_bank": [
                {"asset_kind": "cash", "ccy": "CNY", "amount_minor": 1_000_000_000},
                {"asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 3_000_000, "cost": {"px": "1500.00"}}
            ]})).await
    );
    assert_eq!(b1["funding"].as_array().unwrap().len(), 2);
    assert_eq!(b1["funding"][1]["txn"]["cost_px"], json!("1500"));
    ok(a.call("fund.create", Some("b-2"), json!({"code": "B002", "name": "Two", "first_manager": {"kind": "new", "username": "mgr02", "password": "manager-pass-1"},
        "initial_bank": [{"asset_kind": "cash", "ccy": "CNY", "amount_minor": 500_000_000}]})).await);
    let w = ok(a.call("bank.get", None, json!({"fund_code": "B001"})).await);
    assert_eq!(
        (cash(&w, "CNY"), shares(&w, "B-2")),
        ((1_000_000_000, 0, 0), (3_000_000, 0))
    );
    // A fund of shares without a cost is refused by the request check; a defund beyond the free
    // balance is recorded and answered E5100.
    let r = a.call("bank.adjust", Some("f-1"), json!({"fund_code": "B001", "kind": "fund", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1, "reason": "x"})).await;
    assert_eq!(code(&r), 4005);
    assert_eq!(code(&a.call("bank.adjust", Some("f-2"), json!({"fund_code": "B002", "kind": "defund", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 900_000_000, "reason": "x"})).await), 5100);

    let mut m1 = manager(&sys, "mgr01", "manager-pass-1", "manager-pass-2").await;
    let mut m2 = manager(&sys, "mgr02", "manager-pass-1", "manager-pass-2").await;
    let acct = ok(m1
        .call(
            "account.create",
            Some("a-1"),
            json!({"fund_code": "B001", "name": "Client one", "markets": ["cna"], "password": "client-pass-1"}),
        )
        .await);
    assert_eq!(acct["account"]["full_account"], "B0010000001");
    assert_eq!(code(&m2.call("bank.adjust", Some("x-1"), json!({"fund_code": "B002", "kind": "fund", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 1, "reason": "x"})).await), 2300, "admins fund");

    // Allocations: cash and shares pending, the bank reserves them; one beyond the balance is
    // recorded as request_rejected and answered E5100, also when repeated.
    let t_cash = uid(&ok(m1
        .call(
            "transfer.allocate",
            Some("t-1"),
            json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 200_000_000}),
        )
        .await));
    let stock_alloc = ok(
        m1.call("transfer.allocate", Some("t-2"), json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 500_000, "cost_basis": "1512.30"})).await
    );
    let t_stock = uid(&stock_alloc);
    assert_eq!(
        stock_alloc["transfer"]["txn"]["basis_px"],
        json!("1512.3"),
        "kept in its shortest form"
    );
    assert_eq!(
        stock_alloc["transfer"]["state"]["transfer_pnl"],
        Value::Null,
        "nothing until it is applied"
    );
    let big = m1.call("transfer.allocate", Some("t-3"), json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 10_000_000_000i64})).await;
    assert_eq!(code(&big), 5100);
    let again = m1.call("transfer.allocate", Some("t-3"), json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 10_000_000_000i64})).await;
    assert_eq!(code(&again), 5100, "the original answer");
    let rejected = ok(m1.call("transfer.list", None, json!({"state": "rejected"})).await);
    assert_eq!(rejected["items"].as_array().unwrap().len(), 1);
    // The cost basis: required for shares, refused on cash and in a wrong format; nothing is
    // written for any of them.
    let of_shares = |q: Value| {
        let mut p = json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1_000});
        p.as_object_mut().unwrap().extend(q.as_object().unwrap().clone());
        p
    };
    let count = |v: &Value| v["items"].as_array().unwrap().len();
    let before = count(&ok(m1.call("transfer.list", None, json!({"limit": 200})).await));
    for (op, rid, params, reason) in [
        ("transfer.allocate", "cb-1", of_shares(json!({})), "cost_basis_required"),
        ("transfer.recall", "cb-2", of_shares(json!({})), "cost_basis_required"),
        (
            "transfer.recall",
            "cb-3",
            json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "zeroing": true}),
            "cost_basis_required",
        ),
        (
            "transfer.allocate",
            "cb-4",
            json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 1, "cost_basis": "1"}),
            "cost_basis_not_allowed",
        ),
        (
            "transfer.recall",
            "cb-5",
            json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 1, "cost_basis": "1"}),
            "cost_basis_not_allowed",
        ),
        (
            "transfer.allocate",
            "cb-6",
            of_shares(json!({"cost_basis": "0"})),
            "cost_basis_invalid",
        ),
        (
            "transfer.allocate",
            "cb-7",
            of_shares(json!({"cost_basis": "1500.12345"})),
            "cost_basis_invalid",
        ),
        (
            "transfer.recall",
            "cb-8",
            of_shares(json!({"cost_basis": "-1500"})),
            "cost_basis_invalid",
        ),
    ] {
        let r = m1.call(op, Some(rid), params.clone()).await;
        let e = r.error.clone().unwrap_or_else(|| panic!("{op} {params} was accepted"));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (4005, Some(reason)),
            "{op} {params}: {e}"
        );
    }
    let e = m1
        .call("transfer.allocate", Some("cb-9"), of_shares(json!({})))
        .await
        .error
        .unwrap();
    assert!(e.message.contains("cost basis is required for shares"), "{e}");
    assert_eq!(
        count(&ok(m1.call("transfer.list", None, json!({"limit": 200})).await)),
        before,
        "no transaction was written"
    );
    let w = ok(m1.call("bank.get", None, json!({"fund_code": "B001"})).await);
    assert_eq!(
        (cash(&w, "CNY"), shares(&w, "B-2")),
        ((800_000_000, 200_000_000, 0), (2_500_000, 500_000))
    );
    // Cancelled before any publication: back to free.
    let t_cancel = uid(&ok(m1
        .call(
            "transfer.allocate",
            Some("t-4"),
            json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 1_000}),
        )
        .await));
    let c = ok(m1
        .call("transfer.cancel", Some("c-1"), json!({"txn_uid": t_cancel}))
        .await);
    assert_eq!(c["transfer"]["state"]["state"], json!("cancelled"));
    assert_eq!(
        code(
            &m1.call("transfer.cancel", Some("c-2"), json!({"txn_uid": t_cancel}))
                .await
        ),
        5101
    );

    // Fund isolation.
    assert_eq!(
        code(&m2.call("bank.get", None, json!({"fund_code": "B001"})).await),
        2300
    );
    assert_eq!(
        code(
            &m2.call(
                "transfer.allocate",
                Some("i-1"),
                json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 1})
            )
            .await
        ),
        2300
    );
    assert_eq!(
        code(
            &m2.call(
                "transfer.recall",
                Some("i-2"),
                json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 1})
            )
            .await
        ),
        2300
    );
    assert_eq!(
        code(
            &m2.call("transfer.cancel", Some("i-3"), json!({"txn_uid": t_cash}))
                .await
        ),
        2300
    );
    assert_eq!(
        code(&m2.call("transfer.list", None, json!({"fund": "B001"})).await),
        2300
    );
    assert_eq!(code(&m2.call("ledger.list", None, json!({"fund": "B001"})).await), 2300);
    assert_eq!(
        code(&m2.call("ledger.get", None, json!({"txn_uid": t_cash})).await),
        9002,
        "outside the funds it does not exist"
    );
    let theirs = ok(m2.call("transfer.list", None, json!({})).await);
    assert!(
        theirs["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["txn"]["fund_code"] == "B002"),
        "{theirs}"
    );
    let theirs = ok(m2.call("ledger.list", None, json!({})).await);
    assert!(!theirs["items"].as_array().unwrap().is_empty());
    assert!(
        theirs["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["fund_code"] == "B002"),
        "{theirs}"
    );
    let mine = ok(m1.call("ledger.list", None, json!({"account": "B0010000001"})).await);
    assert!(mine["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["fund_code"] == "B001"));

    // A publication carries both pending transfers; position applies them.
    let pos = Arc::new(FakePosition::default());
    pos.answer.store(true, Ordering::SeqCst);
    let (_consumer, task) = position(dir.path(), &cfg.system.bind, pos.clone());
    let p = ok(a.call("directory.publish", Some("p-1"), json!({})).await);
    let g1 = p["generation"].as_u64().unwrap();
    let applied_cash = wait_state(&mut m1, &t_cash, "effective").await;
    let applied_stock = wait_state(&mut m1, &t_stock, "effective").await;
    // (1,512.30 − 1,500.00) × 500,000: what the bank gains against the cost of its batch.
    assert_eq!(
        (
            applied_cash["state"]["transfer_pnl"].clone(),
            applied_stock["state"]["transfer_pnl"].clone()
        ),
        (Value::Null, json!("6150000")),
        "transfer.list"
    );
    let push = pos.last().unwrap();
    let ViewData::Funding(f) = &push.data else { panic!() };
    assert_eq!(
        f.iter().map(|x| x.txn_uid.clone()).collect::<Vec<_>>(),
        [t_cash.clone(), t_stock.clone()]
    );
    assert_eq!((f[1].lots[0].batch_id.as_str(), f[1].lots[0].qty), ("B-2", 500_000));
    assert_eq!(
        (f[0].cost_basis.as_deref(), f[1].cost_basis.as_deref()),
        (None, Some("1512.3")),
        "the shares go out with their cost basis"
    );
    assert!(push.manifest.ledger_hwm > 0);
    assert_eq!(
        code(
            &m1.call("transfer.cancel", Some("c-3"), json!({"txn_uid": t_cash}))
                .await
        ),
        5101
    );
    let w = ok(m1.call("bank.get", None, json!({"fund_code": "B001"})).await);
    assert_eq!(
        (cash(&w, "CNY"), shares(&w, "B-2")),
        ((800_000_000, 0, 0), (2_500_000, 0))
    );
    let detail = ok(m1.call("ledger.get", None, json!({"txn_uid": t_stock})).await);
    let kinds: Vec<Value> = detail["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event_kind"].clone())
        .collect();
    assert_eq!(kinds, [json!("reserved"), json!("published"), json!("applied")]);
    assert_eq!(
        detail["txn"]["basis_px"],
        json!("1512.3"),
        "ledger.get reads it back from kunlun-data"
    );
    let pnls: Vec<Value> = detail["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["transfer_pnl"].clone())
        .collect();
    assert_eq!(
        pnls,
        [Value::Null, Value::Null, json!("6150000")],
        "on the applied event"
    );
    assert_eq!(detail["state"]["transfer_pnl"], json!("6150000"));
    assert_eq!(detail["lots"].as_array().unwrap().len(), 4);
    let listed = ok(m1
        .call("ledger.list", None, json!({"kind": "allocate", "asset_kind": "stock"}))
        .await);
    let applied_event = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["txn_uid"] == json!(t_stock) && e["event_kind"] == json!("applied"))
        .cloned()
        .unwrap();
    assert_eq!(applied_event["transfer_pnl"], json!("6150000"), "ledger.list");

    // Recalls: cash applied in part (the shortfall recorded, not requested again), shares in full.
    let r_cash = uid(&ok(m1
        .call(
            "transfer.recall",
            Some("r-1"),
            json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 200_000_000}),
        )
        .await));
    let recalled = ok(m1.call("transfer.recall", Some("r-2"), json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 500_000, "cost_basis": "1500"})).await);
    let r_stock = uid(&recalled);
    let acq = format!("ACQ-{}-1", recalled["transfer"]["txn"]["txn_seq"].as_u64().unwrap());
    let w = ok(m1.call("bank.get", None, json!({"fund_code": "B001"})).await);
    assert_eq!(cash(&w, "CNY").2, 200_000_000, "recalling");
    ok(a.call("directory.publish", Some("p-2"), json!({})).await);
    let partial = wait_state(&mut m1, &r_cash, "partial").await;
    assert_eq!(
        (
            partial["state"]["applied_amount_minor"].clone(),
            partial["state"]["cut_amount_minor"].clone()
        ),
        (json!(150_000_000), json!(50_000_000))
    );
    assert_eq!(partial["state"]["transfer_pnl"], Value::Null);
    let back = wait_state(&mut m1, &r_stock, "effective").await;
    assert_eq!(
        back["state"]["transfer_pnl"],
        json!("0"),
        "the shares come back at their cost basis"
    );
    // The shares come back as a new batch at the cost basis, not into B-2.
    let w = ok(m1.call("bank.get", None, json!({"fund_code": "B001"})).await);
    assert_eq!(
        (cash(&w, "CNY"), shares(&w, "B-2"), shares(&w, &acq)),
        ((950_000_000, 0, 0), (2_500_000, 0), (500_000, 0))
    );
    let batch = w["lots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["batch_id"] == json!(acq))
        .cloned()
        .unwrap();
    assert_eq!(
        (batch["px"].clone(), batch["fee"].clone(), batch["tax"].clone()),
        (json!("1500"), json!("0"), json!("0"))
    );
    let events = ok(m1.call("ledger.list", None, json!({"state": "partial"})).await);
    let e = &events["items"][0];
    assert_eq!(
        (e["event_kind"].clone(), e["reason_code"].clone(), e["source"].clone()),
        (
            json!("applied_partial"),
            json!("insufficient_recallable_cash"),
            json!("position")
        )
    );
    // No request was made for the shortfall.
    assert_eq!(
        ok(m1.call("transfer.list", None, json!({"state": "pending"})).await)["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    // The closing needs everything taken back: 50,000,000 of the cash is still allocated.
    let closing = m1
        .call(
            "account.close",
            Some("x-2"),
            json!({"full_account": "B0010000001", "version": 1}),
        )
        .await;
    assert_eq!(
        (code(&closing), closing.error.unwrap().reason),
        (4005, Some("account_not_empty".into()))
    );

    // transfer.state reached mgr01 (and the admin), never mgr02.
    m1.heartbeat().await;
    m2.heartbeat().await;
    let seen = transfer_events(&m1);
    for (u, s) in [
        (&t_cash, "pending"),
        (&t_cash, "effective"),
        (&r_cash, "partial"),
        (&r_stock, "effective"),
    ] {
        assert!(seen.contains(&(u.clone(), s.to_string())), "{u} {s} in {seen:?}");
    }
    assert!(
        transfer_events(&m2)
            .iter()
            .all(|(u, _)| ![&t_cash, &t_stock, &r_cash, &r_stock].contains(&u)),
        "{:?}",
        transfer_events(&m2)
    );

    // The reconciliation agrees with kunlun-data.
    let store = sys.store.clone().unwrap();
    store.reconcile_now().await;
    wait_until("a reconciliation", || {
        store.metrics().reconciliations.get("ok") + store.metrics().reconciliations.get("mismatch") > 0
    })
    .await;
    assert_eq!(store.metrics().reconciliations.get("ok"), 1, "{:?}", store.mode());
    assert_eq!(store.mode().mode, StoreMode::Normal);

    // A transfer published but not answered stays pending across a restart.
    pos.answer.store(false, Ordering::SeqCst);
    let held = uid(
        &ok(m1.call("transfer.allocate", Some("t-5"), json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1_000, "cost_basis": "1712.3456"})).await)
    );
    let g3 = ok(a.call("directory.publish", Some("p-3"), json!({})).await)["generation"]
        .as_u64()
        .unwrap();
    assert!(g3 > g1);
    wait_until("the publication seen", || {
        pos.last().is_some_and(|p| p.manifest.generation == g3)
    })
    .await;
    let before = ok(a.call("bank.get", None, json!({"fund_code": "B001"})).await);
    task.abort();
    drop((a, m1, m2));
    sys.shutdown().await;
    let mut again = cfg.clone();
    again.system.bind = free_addr();
    let sys = start(again.clone()).await;
    let mut a = login(&sys, "admin", ADMIN_PW).await;
    let after = ok(a.call("bank.get", None, json!({"fund_code": "B001"})).await);
    assert_eq!(
        (after["cash"].clone(), after["lots"].clone()),
        (before["cash"].clone(), before["lots"].clone()),
        "the banks are reloaded"
    );
    let t = transfer(&mut a, &held).await;
    assert_eq!(
        (t["state"]["state"].clone(), t["state"]["generation"].clone()),
        (json!("pending"), json!(g3))
    );
    assert_eq!(t["txn"]["basis_px"], json!("1712.3456"), "the cost basis is reloaded");
    // The transfer PnL of the applied transfers is reloaded with their state.
    let (t2, r2) = (transfer(&mut a, &t_stock).await, transfer(&mut a, &r_stock).await);
    assert_eq!(
        (
            t2["txn"]["basis_px"].clone(),
            t2["state"]["transfer_pnl"].clone(),
            r2["state"]["transfer_pnl"].clone()
        ),
        (json!("1512.3"), json!("6150000"), json!("0"))
    );
    let detail = ok(a.call("ledger.get", None, json!({"txn_uid": t_stock})).await);
    assert_eq!(detail["state"]["transfer_pnl"], json!("6150000"));
    // A publication made after the restart builds the view from the reloaded state.
    let (_consumer, task) = position(dir.path(), &again.system.bind, pos.clone());
    let g4 = ok(a.call("directory.publish", Some("p-4"), json!({})).await)["generation"]
        .as_u64()
        .unwrap();
    wait_until("the publication after the restart seen", || {
        pos.last().is_some_and(|p| p.manifest.generation == g4)
    })
    .await;
    let push = pos.last().unwrap();
    let ViewData::Funding(f) = &push.data else { panic!() };
    let entry = f.iter().find(|x| x.txn_uid == held).unwrap();
    assert_eq!(
        (
            entry.first_generation,
            entry.lots.len(),
            entry.lots[0].batch_id.as_str(),
            entry.lots[0].qty
        ),
        (g3, 1, "B-2", 1_000),
        "the first publication and the reserved batch survive the restart"
    );
    assert_eq!(
        entry.cost_basis.as_deref(),
        Some("1712.3456"),
        "and so does the cost basis"
    );
    pos.answer.store(true, Ordering::SeqCst);
    ok(a.call("directory.publish", Some("p-5"), json!({})).await);
    let applied_held = wait_state(&mut a, &held, "effective").await;
    // (1,712.3456 − 1,500.00) × 1,000.
    assert_eq!(
        applied_held["state"]["transfer_pnl"],
        json!("212345.6"),
        "applied after the restart"
    );
    let store = sys.store.clone().unwrap();
    store.reconcile_now().await;
    wait_until("a reconciliation after the restart", || {
        store.metrics().reconciliations.get("ok") > 0
    })
    .await;
    assert_eq!(store.mode().mode, StoreMode::Normal);
    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    assert!(
        metrics.contains("system_ledger_reconciliations_total{result=\"ok\"} 1"),
        "{metrics}"
    );

    task.abort();
    sys.shutdown().await;
    data.stop().await;
}
