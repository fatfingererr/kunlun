//! The risk engine in one account process: the mock system pushes the `trading` view and answers
//! `risk_baseline`, the mock dispatch sends A-share and FX orders and reads query kind 10.

mod support;

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{json, Value};

use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{DirectoryPush, PublicationHeader, PublishReason, TradingEntry, ViewData};
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{RiskChanged, RiskDay, RiskMode, RiskPlan, RiskPlanMarket};
use kunlun_common::wire::client::{NotificationKind, QueryBody, QueryKind};
use kunlun_common::wire::link::{DownBody, LinkDown, Target};
use kunlun_common::wire::order::OrderRequest;

use support::*;

/// `[directory]` and `[risk]` with A-shares in `mode`, retrying the baseline every 200 ms.
fn with_risk(mode: &str) -> impl FnOnce(String) -> String {
    let extra = format!("\n[directory]\nenabled = true\n\n[risk]\nbaseline_retry_ms = 200\nwal_prealloc_mb = 1\n\n[risk.markets.cna]\nmode = \"{mode}\"\n");
    move |t| t + &extra
}

fn today() -> RiskDay {
    RiskDay::from_date(
        chrono::Utc::now()
            .with_timezone(&chrono_tz::Asia::Shanghai)
            .date_naive(),
    )
    .unwrap()
}

/// The scheduled publication of today with accounts 1 and 2 trading FX and A-shares.
fn scheduled(generation: u64) -> DirectoryPush {
    let header = PublicationHeader {
        generation,
        published_us: chrono::Utc::now().timestamp_micros(),
        reason: PublishReason::Scheduled,
        base_generation: None,
        ledger_hwm: 0,
        effective_days: BTreeMap::new(),
    };
    let entry = |n| TradingEntry {
        full_account: fa(n),
        status: AccountStatus::Active,
        markets: vec![Market::Fx, Market::CnA],
        name: None,
        risk: None,
        tasks: Vec::new(),
    };
    DirectoryPush::build(header, ViewData::Trading(vec![entry(1), entry(2)])).unwrap()
}

/// The `ok` answer of today: account 1 with 1,000,000 CNY and 1000 shares of 600519.
fn baseline_ok(generation: u64) -> Value {
    json!({
        "status": "ok", "day": today().to_string(), "generation": generation, "funding_generation": generation,
        "synced_us": chrono::Utc::now().timestamp_micros(), "markets": ["cna"],
        "accounts": [{ "full_account": fa(1).to_string(), "fund_code": "A001",
                       "cash": [{ "ccy": "CNY", "cash": "1000000", "margin": "0" }],
                       "positions": [{ "market": "cna", "symbol": "600519", "qty": 1000, "q_open": 1000 }] }]
    })
}

fn status_of(d: &LinkDown, client_ref: u32) -> Option<kunlun_common::wire::client::OrderStatus> {
    match &d.body {
        DownBody::OrderStatus(s) if s.client_ref == client_ref => Some(s.clone()),
        _ => None,
    }
}

/// Send a limit order of account 1 and return its first status.
async fn send(
    dispatch: &FakeDispatch,
    client_ref: u32,
    symbol: &str,
    qty: u64,
    mantissa: i64,
    scale: u8,
) -> kunlun_common::wire::client::OrderStatus {
    dispatch
        .new_order(7, limit_order(fa(1), client_ref, symbol, qty, mantissa, scale))
        .await;
    let d = dispatch.expect(|d| status_of(d, client_ref).is_some()).await;
    status_of(&d, client_ref).unwrap()
}

/// Query kind 10 for account 1: the plan, or the status of a refused query.
async fn risk_plan(dispatch: &FakeDispatch, request_id: u32) -> Result<RiskPlan, u16> {
    dispatch.query(7, fa(1), request_id, QueryKind::RiskPlan).await;
    let mut items = Vec::new();
    loop {
        let d = dispatch
            .expect(|d| matches!(&d.body, DownBody::QueryResponse(r) if r.request_id == request_id))
            .await;
        let DownBody::QueryResponse(r) = d.body else {
            unreachable!()
        };
        if r.status != 0 {
            return Err(r.status);
        }
        if let QueryBody::RiskPlan(v) = r.body {
            items.extend(v);
        }
        if r.is_last {
            return Ok(RiskPlan::from_items(items).unwrap());
        }
    }
}

async fn admin_risk(acct: &AccountProc) -> Value {
    acct.summary().await["risk"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shares_are_checked_against_the_days_baseline_and_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(1_000, 1_000).await;
    let order = FakeOrder::start().await;
    system.set_baseline(json!({ "status": "not_ready", "retry_after_ms": 5000 }));
    let acct = AccountProc::start_with(tmp.path(), system.port, order.port, with_risk("enforce")).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    // No risk day yet: A-shares wait, FX (off) goes on, kind 10 answers an empty plan.
    let st = send(&dispatch, 1, "600519", 100, 168_800, 2).await;
    assert_eq!(
        (st.ord_status, st.reject_code, st.text.as_str()),
        (
            OrdStatus::Rejected,
            RejectCode::ServiceNotReady.as_u16(),
            "risk engine not ready: market cna"
        )
    );
    let st = send(&dispatch, 2, "EURUSD", 10_000, 108_345, 5).await;
    assert_eq!(st.ord_status, OrdStatus::New);
    assert!(matches!(order.next().await, OrderRequest::New(n) if n.symbol == "EURUSD"));
    let plan = risk_plan(&dispatch, 1).await.unwrap();
    assert_eq!((plan.header.day, plan.header.ready), (None, false));
    assert_eq!(
        plan.markets,
        [RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Enforce,
            ready: false
        }],
        "the configured market, waiting"
    );

    // Today's scheduled publication: account asks for the baseline, retries while kunlun-system
    // is not ready, and the day starts with the answer.
    system.push_directory(&scheduled(5)).await;
    let reqs = system.wait_baseline_requests(2).await;
    assert_eq!(reqs[0]["day"], today().to_string());
    assert_eq!(
        (
            reqs[0]["generation"].as_u64(),
            reqs[0]["markets"].clone(),
            reqs[0]["modes"].clone()
        ),
        (Some(5), json!(["cna"]), json!({ "cna": "enforce" }))
    );
    assert_eq!(reqs[0]["service"], "kunlun-account");
    system.set_baseline(baseline_ok(5));
    let note = dispatch
        .expect(|d| matches!(&d.body, DownBody::Notification(n) if n.kind == NotificationKind::RiskChanged as u16))
        .await;
    assert_eq!(note.target, Target::Account(fa(1)));
    let DownBody::Notification(n) = &note.body else {
        unreachable!()
    };
    assert_eq!(
        RiskChanged::parse(&n.text),
        Some(RiskChanged {
            day: today(),
            version: 0
        })
    );
    acct.wait_summary("A-shares ready", |s| s["risk"]["ready"]["cna"] == true)
        .await;

    // Within the limit and the level: forwarded.
    let st = send(&dispatch, 3, "600519", 100, 168_800, 2).await;
    assert_eq!(st.ord_status, OrdStatus::New);
    let OrderRequest::New(first) = order.next().await else {
        panic!("expected a new order")
    };
    // Above the upper level (1000 held, 100 working, 600 more against 1500): 5016.
    let st = send(&dispatch, 4, "600519", 600, 16_880, 2).await;
    assert_eq!(
        (st.ord_status, st.reject_code),
        (OrdStatus::Rejected, RejectCode::RiskAboveUpper.as_u16())
    );
    assert_eq!(
        st.text,
        "risk: above_upper market=cna symbol=600519 qty=1000 working=100 order=600 upper=1500"
    );
    // Above the day's limit: 168,800 used and 1,000,000 more against 1,000,000.
    let st = send(&dispatch, 5, "600519", 400, 250_000, 2).await;
    assert_eq!(
        (st.ord_status, st.reject_code),
        (OrdStatus::Rejected, RejectCode::RiskDayLimit.as_u16())
    );
    assert!(
        st.text
            .starts_with("risk: day_limit ccy=CNY market=cna used=168800.00 limit=1000000.00"),
        "{}",
        st.text
    );
    assert!(order.try_next().is_none());

    // Kind 10 and /admin/query?type=risk read the same plan.
    let plan = risk_plan(&dispatch, 2).await.unwrap();
    assert_eq!(
        (plan.header.day, plan.header.ready, plan.header.version),
        (Some(today()), true, 0)
    );
    assert_eq!(
        plan.markets,
        [RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Enforce,
            ready: true
        }]
    );
    let pool = plan.pool(Ccy::CNY).unwrap();
    assert_eq!(
        (pool.limit, pool.used),
        (
            "1000000".parse::<Amount>().unwrap(),
            "168800".parse::<Amount>().unwrap()
        )
    );
    let sym = plan.symbol(Market::CnA, "600519").unwrap();
    assert_eq!(
        (sym.base_qty, sym.qty_now, sym.working_buy, sym.upper, sym.buyable()),
        (1_000, 1_000, 100, 1_500, 400)
    );
    assert_eq!(sym.sellable, Some(1_000));
    let admin = acct
        .get_json(&format!("/admin/query?type=risk&account={}", fa(1)))
        .await;
    assert_eq!(admin["plan"]["header"]["ready"], true);
    assert_eq!(admin["plan"]["pools"][0]["used"], "168800");
    assert_eq!(
        admin["plan"]["markets"],
        json!([{ "market": "cna", "mode": "enforce", "ready": true }])
    );
    assert_eq!(admin["modes"]["cna"], "enforce");
    let risk = admin_risk(&acct).await;
    assert_eq!(risk["engine"], "plan");
    assert!(risk["shards"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["day"] == today().to_string() && s["need"].is_null()));
    // The shards take the answer a moment after it arrives; a round in between asks again and
    // gets the same baseline, which the shards that already have the day ignore.
    assert!(acct.counter("risk_baseline_received").await >= 1);
    assert!(acct.counter("risk_baseline_retries").await >= 1);
    let asked = system.baseline_requests().len();
    let dir = acct.dir.clone();
    acct.kill().await;

    // A restart: the engines reopen with the day and the hold of the forwarded order; the
    // order cache agrees.
    let acct = AccountProc::start_with(&dir, system.port, order.port, with_risk("enforce")).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    acct.wait_summary("A-shares ready after the restart", |s| {
        s["risk"]["ready"]["cna"] == true
    })
    .await;
    let plan = risk_plan(&dispatch, 3).await.unwrap();
    assert_eq!(plan.pool(Ccy::CNY).unwrap().used, "168800".parse::<Amount>().unwrap());
    assert_eq!(plan.symbol(Market::CnA, "600519").unwrap().working_buy, 100);
    assert_eq!(acct.counter("risk_reconcile_mismatches").await, 0);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(
        system.baseline_requests().len(),
        asked,
        "the day is in place: nothing to ask"
    );
    let st = send(&dispatch, 6, "600519", 100, 168_800, 2).await;
    assert_eq!(st.ord_status, OrdStatus::New);
    let OrderRequest::New(second) = order.next().await else {
        panic!("expected a new order")
    };
    assert!(second.order_id > first.order_id);
    assert!(std::fs::read_dir(dir.join("data").join("risk").join("shard-1")).is_ok());
    assert!(dir.join("data").join("risk").join("day.json").exists());
    acct.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shadow_mode_passes_what_enforce_refuses_and_without_risk_kind_10_is_unsupported() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(1_000, 1_000).await;
    let order = FakeOrder::start().await;
    system.set_baseline(baseline_ok(5));
    let acct = AccountProc::start_with(tmp.path(), system.port, order.port, with_risk("shadow")).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    system.push_directory(&scheduled(5)).await;
    acct.wait_summary("A-shares ready", |s| s["risk"]["ready"]["cna"] == true)
        .await;
    // 601318 is neither held nor set: [0, 0], refused in enforce mode, passed in shadow mode.
    let st = send(&dispatch, 1, "601318", 100, 5_000, 2).await;
    assert_eq!(st.ord_status, OrdStatus::New);
    assert!(matches!(order.next().await, OrderRequest::New(n) if n.symbol == "601318" && n.side == Side::Buy));
    assert_eq!(acct.counter("risk_shadow_would_reject").await, 1);
    let plan = risk_plan(&dispatch, 1).await.unwrap();
    assert_eq!(
        plan.pool(Ccy::CNY).unwrap().used,
        "5000".parse::<Amount>().unwrap(),
        "a shadow order holds the pool"
    );
    acct.kill().await;

    // No [risk]: kind 10 is not offered, A-shares go through untracked.
    let tmp = tempfile::tempdir().unwrap();
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    assert_eq!(
        risk_plan(&dispatch, 2).await.unwrap_err(),
        RejectCode::UnsupportedMessage.as_u16()
    );
    assert_eq!(admin_risk(&acct).await["engine"], "passthrough");
    let st = send(&dispatch, 2, "601318", 100, 5_000, 2).await;
    assert_eq!(st.ord_status, OrdStatus::New);
    tokio::time::sleep(Duration::from_millis(50)).await;
    acct.kill().await;
}
