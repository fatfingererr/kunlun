//! Risk control end to end in the test process: a real kunlun-data (its system store on SQLite),
//! kunlun-system with `[directory]` and `[position_query]`, a fake kunlun-position answering K27
//! from a book the test changes, consumers of the three directory views (the position-like one
//! answers transfers), and the account service's K7 `risk_baseline` requests.
//!
//! - Before the baseline: the defaults, amounts accepted without a cap; fund scope (E2300).
//! - K7: `not_ready` while the position service has not applied the publication's funding, the
//!   baseline read and stored, the same answer for the day again, a market added later read then,
//!   an older day refused; the `system.baseline` rows.
//! - Writes over the baseline: conversions, `clamped`, the use estimates, the version lock
//!   (E4103), E5103, E4105, E4005, idempotent repeats, writes that change nothing; the event rows,
//!   the `sys_account.risk` projection and the audit rows; `risk.history` newest first.
//! - Risk publications: `trading` only, the changes of the merge window together, the
//!   generation and `directory.status`; `risk.changed` to the sessions of the fund.
//! - Funding adjustments: an allocation applied after the baseline adds to it, a recall published
//!   and not answered takes off at once, a refused one gives it back.
//! - A restart reloads the day's baseline and the risk day.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::directory::consumer::{self, ApplyView, ConsumerSettings, ViewConsumer};
use kunlun_common::directory::{DirectoryPush, DirectoryView, PublishReason, TxnOutcome, TxnResult, ViewData};
use kunlun_common::manager::event::EventBody;
use kunlun_common::manager::model::{StoreMode, TransferKind};
use kunlun_common::market::Market;
use kunlun_common::position::admin::{AdminResult, CashRow, PnlFigures, PnlRow};
use kunlun_common::position::{Amount, Ccy, FundScope, PnlLevel, PositionAdminAnswer, PositionAdminQuery};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::risk::{RiskBaselineReply, RiskBaselineRequest, RiskDay, RiskMode};
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

const A1: &str = "B0010000001";
const A2: &str = "B0010000002";
const B1: &str = "B0020000001";
/// The FX report sequence mark of `A1` (reply line 7).
const HWM: u64 = (7 << 32) + 5;

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

// ---------------------------------------------------------------- fake kunlun-position (K27)

/// The book the fake answers from.
struct Book {
    /// FX position of `A1` in EURUSD.
    eurusd: i64,
    /// Queries received.
    asked: Vec<PositionAdminQuery>,
}

fn pnl_row(level: PnlLevel, account: &str, market: Market, extra: Value) -> PnlRow {
    PnlRow {
        level,
        node_key: String::new(),
        fund: Some(account[..4].to_string()),
        full_account: Some(account.parse().unwrap()),
        market,
        ccy: if market == Market::Fx { Ccy::USD } else { Ccy::CNY },
        trading_day: Some(20261110),
        accounts: None,
        funds: None,
        lc: None,
        lc_qty: None,
        round_since_day: None,
        ended_lc: None,
        ended_qty: None,
        dd_since_day: None,
        dd_base: None,
        dd_peak: None,
        mdd: None,
        mdd_capital: None,
        ended_mdd: None,
        ended_round_pnl: None,
        cash: None,
        intraday_sum: None,
        session: None,
        transfer_pnl: None,
        figures: PnlFigures::default(),
        extra: match extra {
            Value::Object(m) => m,
            _ => Map::new(),
        },
    }
}

fn cash_row(account: &str, ccy: Ccy, cash: &str, orders: &str, margin: &str) -> CashRow {
    CashRow {
        fund: account[..4].into(),
        full_account: account.parse().unwrap(),
        ccy,
        transfers: a(cash),
        flows: Amount::ZERO,
        cash: a(cash),
        orders: a(orders),
        margin: a(margin),
        recallable: Amount::ZERO,
    }
}

fn answer(book: &Book, q: &PositionAdminQuery) -> PositionAdminAnswer {
    let mut out = PositionAdminAnswer::empty(q.request_id(), AdminResult::Ok, "");
    out.as_of_us = 1_794_300_000_000_000;
    let mut rows = Vec::new();
    match q {
        PositionAdminQuery::Pnl(p) if p.level == PnlLevel::Symbol => {
            rows.push(pnl_row(
                PnlLevel::Symbol,
                A1,
                Market::CnA,
                json!({"symbol": "600519", "trade_class": 0, "qty": 2100, "q_open": 2000}),
            ));
            rows.push(pnl_row(
                PnlLevel::Symbol,
                A1,
                Market::CnA,
                json!({"symbol": "000001", "trade_class": 0, "qty": 300, "q_open": 0}),
            ));
            rows.push(pnl_row(
                PnlLevel::Symbol,
                A1,
                Market::CnA,
                json!({"symbol": "600000", "trade_class": 1, "qty": 900, "q_open": 900}),
            ));
            rows.push(pnl_row(
                PnlLevel::Symbol,
                A1,
                Market::Fx,
                json!({"symbol": "EURUSD", "trade_class": 0, "qty": book.eurusd, "q_open": 0}),
            ));
            rows.push(pnl_row(
                PnlLevel::Symbol,
                B1,
                Market::CnA,
                json!({"symbol": "600519", "trade_class": 0, "qty": 50, "q_open": 50}),
            ));
        }
        PositionAdminQuery::Pnl(p) if p.level == PnlLevel::Order => {
            rows.push(pnl_row(
                PnlLevel::Order,
                A1,
                Market::CnA,
                json!({"row": "carry", "symbol": "600519", "qty": 2000}),
            ));
            rows.push(pnl_row(PnlLevel::Order, A1, Market::CnA, json!({"row": "order", "symbol": "600519", "trade_class": 0, "order_id": 7, "side": "Buy", "status": "Filled", "order_qty": 100, "cum_qty": 100, "fill_qty": 100, "fill_amt": "150000"})));
            rows.push(pnl_row(PnlLevel::Order, A1, Market::Fx, json!({"row": "order", "symbol": "EURUSD", "trade_class": 0, "order_id": 9, "side": "Buy", "status": "New", "order_qty": 100000, "cum_qty": 0, "fill_qty": 0, "fill_amt": "0", "mark": "1.0840"})));
        }
        PositionAdminQuery::Pnl(_) | PositionAdminQuery::Lots(_) => {}
        PositionAdminQuery::Cash(_) => {
            out.cash = vec![
                cash_row(A1, Ccy::CNY, "1200000", "12000", "0"),
                cash_row(A1, Ccy::USD, "50000", "0", "1000"),
                cash_row(B1, Ccy::CNY, "500000", "0", "0"),
            ];
        }
    }
    let account = q.account().copied();
    out.rows = rows
        .into_iter()
        .filter(|r| account.is_none() || r.full_account == account)
        .collect();
    out.cash.retain(|c| account.is_none_or(|x| c.full_account == x));
    out.reply_seq_hwm = BTreeMap::from([(A1.parse().unwrap(), HWM)]);
    out.retain_scope(q.funds());
    out
}

struct FakePosition {
    server: RedundantTcpServer,
    worker: tokio::task::JoinHandle<()>,
    book: Arc<Mutex<Book>>,
}

impl FakePosition {
    async fn start(addr: &str) -> Self {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(addr, tx, 1, 1, "position").await.unwrap();
        let book = Arc::new(Mutex::new(Book {
            eurusd: 100_000,
            asked: Vec::new(),
        }));
        let b = book.clone();
        let worker = tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let q = PositionAdminQuery::decode(&p.payload).expect("a K27 query");
                let out = {
                    let mut book = b.lock().unwrap();
                    book.asked.push(q.clone());
                    answer(&book, &q)
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &out.encode().unwrap())
                    .await;
            }
        });
        Self { server, worker, book }
    }

    async fn stop(self) {
        self.server.shutdown().await;
        self.worker.abort();
    }

    /// Reads of every account's symbol rows: the baseline's (a view asks for one account).
    fn baseline_reads(&self) -> usize {
        self.book
            .lock()
            .unwrap()
            .asked.iter()
            .filter(|q| matches!(q, PositionAdminQuery::Pnl(p) if p.level == PnlLevel::Symbol && p.funds == FundScope::All && p.filter.account.is_none()))
            .count()
    }
}

// ---------------------------------------------------------------- position-like funding consumer

/// Answers the transfers of a funding push: 0 holds them (applied without results), 1 applies
/// them, 2 refuses them.
#[derive(Default)]
struct PositionSink {
    mode: AtomicU8,
    seen: Mutex<Vec<DirectoryPush>>,
}

const HOLD: u8 = 0;
const APPLY: u8 = 1;
const REFUSE: u8 = 2;

impl ApplyView for PositionSink {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        self.seen.lock().unwrap().push(push.clone());
        let ViewData::Funding(transfers) = &push.data else {
            return Err("not funding".into());
        };
        let mode = self.mode.load(Ordering::SeqCst);
        Ok(transfers
            .iter()
            .filter(|_| mode != HOLD)
            .map(|f| {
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
                match (mode, f.kind) {
                    (REFUSE, _) => TxnResult {
                        outcome: TxnOutcome::ApplyRejected,
                        cut_amount_minor: f.amount_minor,
                        reason_code: Some("test_refused".into()),
                        ..base
                    },
                    (_, TransferKind::Allocate | TransferKind::Recall) => TxnResult {
                        applied_amount_minor: f.amount_minor,
                        ..base
                    },
                    _ => base,
                }
            })
            .collect())
    }
}

fn position_consumer(
    dir: &Path,
    bind: &str,
    sink: Arc<PositionSink>,
) -> (Arc<ViewConsumer>, tokio::task::JoinHandle<()>) {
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

// ---------------------------------------------------------------- the system

fn clients_file(dir: &Path) -> String {
    let path = dir.join("clients.toml");
    let hash = cheap_hash("client-pw-1");
    let text = format!(
        "[[client]]\nfull_account = \"{A1}\"\nmarkets = [\"fx\", \"cna\"]\nname = \"One\"\npassword_hash = \"{hash}\"\n\n\
         [[client]]\nfull_account = \"{A2}\"\nmarkets = [\"cna\"]\nname = \"Two\"\npassword_hash = \"{hash}\"\n\n\
         [[client]]\nfull_account = \"{B1}\"\nmarkets = [\"cna\"]\nname = \"Three\"\npassword_hash = \"{hash}\"\n"
    );
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

fn risk_cfg(dir: &Path, data_addr: &str, position_addr: &str) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.directory.enabled = true;
    // The slot of today has passed: the start makes the catch-up publication of the day.
    cfg.directory.publish_times = vec!["00:00".into()];
    cfg.directory.catchup_on_start = true;
    cfg.directory.resend_unacked_ms = 500;
    cfg.bootstrap.import_clients = clients_file(dir);
    cfg.position_query.enabled = true;
    cfg.position_query.addr = position_addr.to_string();
    cfg.position_query.timeout_ms = 1_000;
    cfg.risk.baseline_ack_timeout_ms = 600;
    cfg.risk.baseline_retry_after_ms = 700;
    cfg.risk.publish_merge_ms = 300;
    cfg.risk.funding_check_ms = 60_000;
    cfg.risk.estimate.fx.margin_bp = 400;
    cfg.redundant_channel = load_from_toml_str(
        "[redundant_channel.overrides.system_store]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n\n\
         [redundant_channel.overrides.position_admin]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n"
    ).unwrap();
    cfg.validate().unwrap();
    cfg
}

async fn start(cfg: SystemConfig) -> SystemHandle {
    let sys = bootstrap::start(cfg).await.unwrap();
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the bootstrap", move || store.bootstrapped()).await;
    let store = sys.store.clone().unwrap();
    wait_until("the day's publication", move || store.read().risk_day().is_some()).await;
    sys
}

async fn login(sys: &SystemHandle, user: &str, pw: &str) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    ok(c.login(user, pw).await);
    c
}

async fn manager(sys: &SystemHandle, admin: &mut Client, user: &str, fund: &str) -> Client {
    ok(admin
        .call(
            "user.create",
            Some(&format!("u-{user}")),
            json!({"username": user, "role": "manager", "password": "manager-pass-1", "funds": [fund]}),
        )
        .await);
    let mut c = login(sys, user, "manager-pass-1").await;
    ok(c.call(
        "session.change_password",
        Some(&format!("cp-{user}")),
        json!({"old_password": "manager-pass-1", "new_password": "manager-pass-2"}),
    )
    .await);
    c
}

fn account_client(bind: &str) -> Arc<SystemClient> {
    let resolved = load_from_toml_str("[redundant_channel.overrides.system]\nslot_count = 1\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n")
        .unwrap()
        .resolve("system");
    SystemClient::spawn(bind.to_string(), "account".to_string(), resolved)
}

fn request(day: RiskDay, generation: u64, markets: &[Market]) -> RiskBaselineRequest {
    let mut r = RiskBaselineRequest::new(day, generation, markets.to_vec(), "kunlun-account");
    r.modes = markets.iter().map(|m| (*m, RiskMode::Shadow)).collect();
    r
}

async fn baseline(client: &SystemClient, req: &RiskBaselineRequest) -> anyhow::Result<RiskBaselineReply> {
    client.risk_baseline(req, Duration::from_secs(10)).await
}

fn pool<'a>(view: &'a Value, ccy: &str) -> &'a Value {
    view["pools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["ccy"] == json!(ccy))
        .unwrap_or_else(|| panic!("no pool {ccy}: {view}"))
}

fn level<'a>(view: &'a Value, market: &str, symbol: &str) -> &'a Value {
    let m = view["markets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["market"] == json!(market))
        .unwrap_or_else(|| panic!("no market {market}: {view}"));
    m["levels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["symbol"] == json!(symbol))
        .unwrap_or_else(|| panic!("no level {symbol}: {view}"))
}

fn market<'a>(view: &'a Value, market: &str) -> &'a Value {
    view["markets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["market"] == json!(market))
        .unwrap_or_else(|| panic!("no market {market}: {view}"))
}

fn generation(sys: &SystemHandle) -> u64 {
    sys.directory.as_ref().unwrap().current().unwrap().generation()
}

async fn wait_funding_applied(sys: &SystemHandle, generation: u64) {
    let dir = sys.directory.clone().unwrap();
    wait_until("the position service's acknowledgment", move || {
        dir.subscribers()
            .applied_generation(DirectoryView::Funding)
            .is_some_and(|g| g >= generation)
    })
    .await;
}

/// Waits until `sink` applied a push of `generation` or newer, and returns that push.
async fn wait_push(sink: &ViewSink, generation: u64) -> DirectoryPush {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(p) = sink.last().filter(|p| p.manifest.generation >= generation) {
            return p;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no push of generation {generation}: {:?}",
            sink.generations()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until `sink` applied a push whose `risk` of `account` is at `version`.
async fn wait_settings(sink: &ViewSink, account: &str, version: u64) -> DirectoryPush {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(p) = sink
            .last()
            .filter(|p| trading_risk(p, account).is_some_and(|s| s.version == version))
        {
            return p;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no push of version {version} of {account}: {:?}",
            sink.generations()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn trading_risk(push: &DirectoryPush, account: &str) -> Option<kunlun_common::risk::RiskSettings> {
    let ViewData::Trading(entries) = &push.data else {
        panic!("not trading")
    };
    entries
        .iter()
        .find(|e| e.full_account.to_string() == account)
        .and_then(|e| e.risk.clone())
}

async fn history(c: &mut Client, params: Value) -> Vec<Value> {
    ok(c.call("risk.history", None, params).await)["items"]
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_baselines_and_risk_publications() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, position_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let position = FakePosition::start(&position_addr).await;
    let cfg = risk_cfg(dir.path(), &data_addr, &position_addr);
    let sys = start(cfg.clone()).await;
    let bind = cfg.system.bind.clone();
    let (trading, _tc, _tt) = view_consumer(dir.path(), &bind, "kunlun-account", DirectoryView::Trading);
    let (auth, _ac, _at) = view_consumer(dir.path(), &bind, "kunlun-dispatch", DirectoryView::Auth);
    let funding = Arc::new(PositionSink::default());
    funding.mode.store(APPLY, Ordering::SeqCst);
    let (_pc, _pt) = position_consumer(dir.path(), &bind, funding.clone());
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let mut m1 = manager(&sys, &mut admin, "mgr01", "B001").await;
    let mut m2 = manager(&sys, &mut admin, "mgr02", "B002").await;
    let g0 = generation(&sys);
    wait_push(&trading, g0).await;
    wait_push(&auth, g0).await;
    wait_funding_applied(&sys, g0).await;

    // Before the baseline: the defaults of the day, nothing converted, amounts not capped.
    let v = ok(m1.call("risk.get", None, json!({"full_account": A1})).await);
    let day: RiskDay = v["day"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        Some(day),
        kunlun_system::risk::risk_day_of(sys.directory.as_ref().unwrap().current().unwrap().published_us())
    );
    assert_eq!((v["version"].clone(), v["synced_us"].clone()), (json!(0), Value::Null));
    let cny = pool(&v, "CNY");
    assert_eq!(
        (
            cny["base_cash"].clone(),
            cny["limit"].clone(),
            cny["adjustments"].clone()
        ),
        (Value::Null, Value::Null, json!({"margin": "0", "funding_adj": "0"}))
    );
    assert_eq!(
        (
            cny["limit_input"].clone(),
            cny["source"].clone(),
            cny["used_est"].clone()
        ),
        (
            json!({"mode": "pct", "pct_bp": 10000}),
            json!("default"),
            json!("162000")
        )
    );
    assert_eq!(
        v["markets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["market"].clone())
            .collect::<Vec<_>>(),
        [json!("fx"), json!("cna")]
    );
    assert!(v["markets"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["market_off"] == json!(false) && m["levels"].as_array().unwrap().is_empty()));
    assert_eq!(
        code(&m2.call("risk.get", None, json!({"full_account": A1})).await),
        2300,
        "another fund's manager"
    );
    assert_eq!(
        code(
            &m2.call(
                "risk.set_limit",
                Some("x-1"),
                json!({"full_account": A1, "version": 0, "ccy": "CNY", "pct_bp": 1})
            )
            .await
        ),
        2300
    );
    assert_eq!(
        code(&m2.call("risk.history", None, json!({"full_account": A1})).await),
        2300
    );
    assert_eq!(code(&m2.call("risk.list", None, json!({"fund": "B001"})).await), 2300);
    let v = ok(m1
        .call(
            "risk.set_limit",
            Some("l-0"),
            json!({"full_account": A1, "version": 0, "ccy": "CNY", "mode": "amount", "amount": "99999999"}),
        )
        .await);
    assert_eq!(
        (
            v["version"].clone(),
            pool(&v, "CNY")["limit"].clone(),
            pool(&v, "CNY")["source"].clone()
        ),
        (json!(1), Value::Null, json!("manager")),
        "accepted while the baseline is pending"
    );

    // K7: not ready while the position service has not applied the funding of the generation.
    let client = account_client(&bind);
    assert!(client.wait_for_slot_up(WAIT).await);
    let began = std::time::Instant::now();
    let r = baseline(&client, &request(day, g0 + 50, &[Market::CnA])).await.unwrap();
    assert_eq!(r, RiskBaselineReply::NotReady { retry_after_ms: 700 });
    assert!(began.elapsed() >= Duration::from_millis(600), "{:?}", began.elapsed());
    assert_eq!(
        position.baseline_reads(),
        0,
        "nothing is read before the acknowledgment"
    );

    // The day's baseline: read, stored, answered.
    let RiskBaselineReply::Ok(b) = baseline(&client, &request(day, g0, &[Market::CnA])).await.unwrap() else {
        panic!("no baseline")
    };
    assert_eq!((b.day, b.generation, b.markets.clone()), (day, g0, vec![Market::CnA]));
    assert!(b.funding_generation >= g0);
    let one = b.account(&A1.parse().unwrap()).unwrap();
    assert_eq!(one.fund_code.as_deref(), Some("B001"));
    assert_eq!(
        one.cash.iter().map(|c| (c.ccy, c.cash, c.margin)).collect::<Vec<_>>(),
        [
            (Ccy::CNY, a("1200000"), Amount::ZERO),
            (Ccy::USD, a("50000"), a("1000"))
        ]
    );
    assert_eq!(
        one.positions
            .iter()
            .map(|p| (p.symbol.as_str(), p.qty, p.q_open))
            .collect::<Vec<_>>(),
        [("000001", 300, 0), ("600519", 2100, 2000)],
        "cash class and requested markets only"
    );
    assert_eq!(one.reply_seq_hwm, Some(HWM), "the full u64 mark");
    assert!(b.account(&B1.parse().unwrap()).is_some());
    assert_eq!(b.accounts.len(), 2, "every account the position service books");
    // The same day again: the stored one.
    let RiskBaselineReply::Ok(again) = baseline(&client, &request(day, g0, &[Market::CnA])).await.unwrap() else {
        panic!()
    };
    assert_eq!(again, b);
    assert_eq!(position.baseline_reads(), 1, "read once");
    // A market added later is read then; the cash stays the morning's.
    position.book.lock().unwrap().eurusd = 120_000;
    let RiskBaselineReply::Ok(both) = baseline(&client, &request(day, g0, &[Market::CnA, Market::Fx]))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (both.synced_us, both.markets.clone()),
        (b.synced_us, vec![Market::Fx, Market::CnA])
    );
    let one = both.account(&A1.parse().unwrap()).unwrap();
    let eur = one.position(Market::Fx, "EURUSD").unwrap();
    assert_eq!((eur.qty, eur.synced_us.is_some()), (120_000, true));
    assert_eq!(one.position(Market::CnA, "600519").unwrap().synced_us, None);
    assert_eq!(one.cash, b.account(&A1.parse().unwrap()).unwrap().cash);
    let RiskBaselineReply::Ok(cna_only) = baseline(&client, &request(day, g0, &[Market::CnA])).await.unwrap() else {
        panic!()
    };
    assert!(
        cna_only
            .account(&A1.parse().unwrap())
            .unwrap()
            .position(Market::Fx, "EURUSD")
            .is_none(),
        "only the requested markets"
    );
    // An older day is refused.
    let older = RiskDay::from_date(day.date().pred_opt().unwrap()).unwrap();
    let e = baseline(&client, &request(older, g0, &[Market::CnA]))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("older"), "{e}");
    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    for (label, n) in [("built", 1), ("extended", 1), ("not_ready", 1), ("refused", 1)] {
        assert!(
            metrics.contains(&format!("system_risk_baselines_total{{result=\"{label}\"}} {n}")),
            "{label}: {metrics}"
        );
    }
    assert!(
        metrics.contains("system_risk_baselines_total{result=\"stored\"} 2"),
        "{metrics}"
    );

    // Over the baseline: conversions, clamps, estimates.
    let v = ok(m1.call("risk.get", None, json!({"full_account": A1})).await);
    assert_eq!(
        (v["version"].clone(), v["synced_us"].clone()),
        (json!(1), json!(b.synced_us))
    );
    let cny = pool(&v, "CNY");
    assert_eq!(
        (
            cny["base_cash"].clone(),
            cny["limit"].clone(),
            cny["clamped"].clone(),
            cny["used_est"].clone()
        ),
        (json!("1200000"), json!("1200000"), json!(true), json!("162000"))
    );
    assert_eq!(cny["markets"], json!(["cna"]));
    let usd = pool(&v, "USD");
    assert_eq!(
        (
            usd["base_cash"].clone(),
            usd["adjustments"]["margin"].clone(),
            usd["limit"].clone(),
            usd["used_est"].clone()
        ),
        (json!("50000"), json!("1000"), json!("49000"), json!("4336"))
    );
    let moutai = level(&v, "cna", "600519");
    assert_eq!(
        (
            moutai["base_qty"].clone(),
            moutai["qty_now"].clone(),
            moutai["lower"].clone(),
            moutai["upper"].clone()
        ),
        (json!(2000), json!(2100), json!(1000), json!(3000))
    );
    assert_eq!(
        market(&v, "cna")["levels"].as_array().unwrap().len(),
        1,
        "000001 was not held when the day started"
    );
    assert_eq!(
        (
            market(&v, "cna")["mode"].clone(),
            market(&v, "fx")["market_off"].clone()
        ),
        (json!("shadow"), json!(false))
    );
    assert_eq!(
        (
            level(&v, "fx", "EURUSD")["base_qty"].clone(),
            level(&v, "fx", "EURUSD")["upper"].clone()
        ),
        (json!(120000), json!(180000))
    );
    let v2 = ok(m1.call("risk.get", None, json!({"full_account": A2})).await);
    assert_eq!(
        (pool(&v2, "CNY")["base_cash"].clone(), pool(&v2, "CNY")["limit"].clone()),
        (json!("0"), json!("0")),
        "an account the baseline does not name starts from nothing"
    );

    // Validation, the version lock, idempotency, writes that change nothing.
    let set_limit = |version: u64, extra: Value| {
        let mut p = json!({"full_account": A1, "version": version, "ccy": "CNY"});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        p
    };
    assert_eq!(
        code(
            &m1.call(
                "risk.set_limit",
                Some("l-1"),
                set_limit(1, json!({"mode": "amount", "amount": "1300000"}))
            )
            .await
        ),
        5103
    );
    assert_eq!(
        code(
            &m1.call("risk.set_limit", Some("l-2"), set_limit(0, json!({"pct_bp": 5000})))
                .await
        ),
        4103
    );
    assert_eq!(
        code(
            &m1.call("risk.set_limit", Some("l-3"), set_limit(1, json!({"pct_bp": 10001})))
                .await
        ),
        4005
    );
    assert_eq!(
        code(
            &m1.call(
                "risk.set_limit",
                Some("l-4"),
                json!({"full_account": A2, "version": 0, "ccy": "USD", "pct_bp": 100})
            )
            .await
        ),
        4005,
        "a currency the account neither trades nor holds"
    );
    let v = ok(m1
        .call(
            "risk.set_limit",
            Some("l-5"),
            set_limit(1, json!({"pct_bp": 5000, "reason": "half"})),
        )
        .await);
    assert_eq!(
        (
            v["version"].clone(),
            pool(&v, "CNY")["limit"].clone(),
            pool(&v, "CNY")["used_est"].clone()
        ),
        (json!(2), json!("600000"), json!("162000"))
    );
    let replay = m1
        .call(
            "risk.set_limit",
            Some("l-5"),
            set_limit(1, json!({"pct_bp": 5000, "reason": "half"})),
        )
        .await;
    assert!(replay.replayed, "{replay:?}");
    let same = ok(m1
        .call("risk.set_limit", Some("l-6"), set_limit(2, json!({"pct_bp": 5000})))
        .await);
    assert_eq!(same["version"], 2, "nothing changed, nothing written");
    let levels = |version: u64, market: &str, rows: Value| json!({"full_account": A1, "version": version, "market": market, "rows": rows});
    assert_eq!(
        code(
            &m1.call(
                "risk.set_levels",
                Some("v-1"),
                levels(
                    2,
                    "cna",
                    json!([{"symbol": "600519", "lower": {"qty": 3000}, "upper": {"qty": 2500}}])
                )
            )
            .await
        ),
        4105,
        "lower above upper"
    );
    assert_eq!(
        code(
            &m1.call(
                "risk.set_levels",
                Some("v-2"),
                levels(2, "cna", json!([{"symbol": "000002", "upper": {"pct_bp": 1000}}]))
            )
            .await
        ),
        4105,
        "a percentage of nothing"
    );
    assert_eq!(
        code(
            &m1.call(
                "risk.set_levels",
                Some("v-3"),
                levels(2, "cna", json!([{"symbol": "600519", "lower": {"qty": -100}}]))
            )
            .await
        ),
        4105,
        "no short positions in A-shares"
    );
    assert_eq!(code(&m1.call("risk.set_levels", Some("v-4"), json!({"full_account": A2, "version": 0, "market": "fx", "rows": [{"symbol": "EURUSD", "upper": {"qty": 1}}]})).await), 4105, "a market the account does not trade");
    assert_eq!(
        code(
            &m1.call(
                "risk.set_levels",
                Some("v-5"),
                levels(2, "cna", json!([{"symbol": "60051", "upper": {"qty": 1}}]))
            )
            .await
        ),
        4005
    );
    let v = ok(m1
        .call(
            "risk.set_levels",
            Some("v-6"),
            levels(
                2,
                "cna",
                json!([{"symbol": "600519", "upper": {"qty": 2500}}, {"symbol": "000001", "upper": {"qty": 500}}]),
            ),
        )
        .await);
    assert_eq!(v["version"], 3);
    assert_eq!(
        (
            level(&v, "cna", "600519")["lower"].clone(),
            level(&v, "cna", "600519")["upper"].clone(),
            level(&v, "cna", "600519")["source"].clone()
        ),
        (json!(1000), json!(2500), json!("manager")),
        "the side left out is the default"
    );
    assert_eq!(
        (
            level(&v, "cna", "000001")["base_qty"].clone(),
            level(&v, "cna", "000001")["lower"].clone(),
            level(&v, "cna", "000001")["upper"].clone()
        ),
        (json!(0), json!(0), json!(500))
    );
    assert_eq!(level(&v, "cna", "600519")["set_by"]["username"], "mgr01");
    let v = ok(admin
        .call(
            "risk.reset",
            Some("r-1"),
            json!({"full_account": A1, "version": 3, "limits": ["CNY"], "reason": "back"}),
        )
        .await);
    assert_eq!(
        (
            v["version"].clone(),
            pool(&v, "CNY")["source"].clone(),
            pool(&v, "CNY")["limit"].clone()
        ),
        (json!(4), json!("default"), json!("1200000"))
    );

    // The rows: history newest first, the projection, the audit trail.
    let rows = history(&mut m1, json!({"full_account": A1})).await;
    let ops: Vec<(String, u64)> = rows
        .iter()
        .map(|r| (r["op"].as_str().unwrap().to_string(), r["version"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        ops,
        [
            ("risk.reset", 4),
            ("risk.set_levels", 3),
            ("risk.set_levels", 3),
            ("risk.set_limit", 2),
            ("system.baseline", 1),
            ("system.baseline", 1),
            ("risk.set_limit", 1)
        ]
        .map(|(o, v)| (o.to_string(), v))
    );
    let ids: Vec<u64> = rows.iter().map(|r| r["event_id"].as_u64().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] > w[1]), "{ids:?}");
    assert_eq!(
        (
            rows[0]["actor_role"].clone(),
            rows[0]["actor_username"].clone(),
            rows[0]["reason"].clone(),
            rows[0]["target_key"].clone()
        ),
        (json!("admin"), json!("admin"), json!("back"), json!("limit:CNY"))
    );
    assert_eq!(
        (rows[0]["after"]["source"].clone(), rows[0]["before"]["pct_bp"].clone()),
        (json!("default"), json!(5000))
    );
    assert_eq!(
        (
            rows[3]["actor_role"].clone(),
            rows[3]["actor_username"].clone(),
            rows[3]["after"]["limit"].clone(),
            rows[3]["base"]["base_cash"].clone()
        ),
        (json!("manager"), json!("mgr01"), json!("600000"), json!("1200000"))
    );
    let baseline_rows: Vec<&Value> = rows.iter().filter(|r| r["op"] == "system.baseline").collect();
    assert!(baseline_rows
        .iter()
        .all(|r| r["actor_role"].is_null() && r["before"].is_null() && r["day"] == json!(day.to_string())));
    assert_eq!(
        baseline_rows.iter().map(|r| r["ccy"].clone()).collect::<Vec<_>>(),
        [json!("USD"), json!("CNY")]
    );
    assert_eq!(rows[6]["before"], Value::Null, "the first change of the day");
    assert_eq!(
        (rows[6]["base"].clone(), rows[6]["after"]["limit"].clone()),
        (Value::Null, Value::Null),
        "made while the baseline was pending"
    );
    let cny_rows = history(&mut m1, json!({"full_account": A1, "ccy": "CNY"})).await;
    assert!(
        cny_rows
            .iter()
            .all(|r| r["target_kind"] == "limit" && r["ccy"] == "CNY")
            && cny_rows.len() == 4,
        "{cny_rows:?}"
    );
    let level_rows = history(
        &mut m1,
        json!({"full_account": A1, "market": "cna", "symbol": "600519"}),
    )
    .await;
    assert_eq!(level_rows.len(), 1);
    let page = ok(m1
        .call("risk.history", None, json!({"full_account": A1, "limit": 2}))
        .await);
    assert_eq!(
        (page["items"].as_array().unwrap().len(), page["has_more"].clone()),
        (2, json!(true))
    );
    let next = ok(m1
        .call(
            "risk.history",
            None,
            json!({"full_account": A1, "limit": 2, "cursor": page["next_cursor"]}),
        )
        .await);
    assert_eq!(next["items"][0]["event_id"].as_u64(), Some(ids[2]));
    let account = ok(admin.call("account.get", None, json!({"full_account": A1})).await);
    assert_eq!(
        (
            account["risk"]["version"].clone(),
            account["risk"]["day"].clone(),
            account["version"].clone()
        ),
        (json!(4), json!(day.to_string()), json!(1)),
        "the account's own version is not the settings'"
    );
    assert!(account["risk"]["limits"].is_null() && account["risk"]["levels"]["cna"].as_array().unwrap().len() == 2);
    assert_eq!(
        account["risk"]["set_by"]["level:cna:600519"],
        json!(account_user_id(&mut admin, "mgr01").await)
    );
    let audit = ok(admin.call("audit.list", None, json!({"op": "risk.set_levels"})).await);
    assert_eq!(
        (
            audit["items"][0]["fund_code"].clone(),
            audit["items"][0]["target"].clone()
        ),
        (json!("B001"), json!(format!("risk:{A1}")))
    );

    // Risk publications: trading only, the changes of the window together.
    let push = wait_settings(&trading, A1, 4).await;
    let g_risk = push.manifest.generation;
    assert_eq!(
        (push.manifest.reason, push.manifest.base_generation),
        (PublishReason::Risk, None)
    );
    assert_eq!(generation(&sys), g_risk);
    assert!(
        auth.generations().iter().all(|g| *g < g0 + 1),
        "dispatch gets no risk publication: {:?}",
        auth.generations()
    );
    assert!(
        funding
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|p| p.manifest.reason != PublishReason::Risk),
        "nor does the position service"
    );
    let status = ok(admin.call("directory.status", None, json!({})).await);
    assert_eq!(
        (status["reason"].clone(), status["generation"].as_u64()),
        (json!("risk"), Some(g_risk))
    );
    let consumers = status["consumers"].as_array().unwrap();
    let acked = |svc: &str| {
        consumers.iter().find(|c| c["consumer"] == json!(svc)).unwrap()["acked_generation"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(acked("kunlun-dispatch"), g0);
    let before = trading.generations().len();
    ok(m1
        .call(
            "risk.set_limit",
            Some("w-1"),
            json!({"full_account": A1, "version": 4, "ccy": "CNY", "pct_bp": 4000}),
        )
        .await);
    ok(m1
        .call(
            "risk.set_limit",
            Some("w-2"),
            json!({"full_account": A2, "version": 0, "ccy": "CNY", "pct_bp": 3000}),
        )
        .await);
    let merged = wait_push(&trading, g_risk + 1).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        trading.generations().len(),
        before + 1,
        "one publication for both: {:?}",
        trading.generations()
    );
    assert_eq!(
        (
            trading_risk(&merged, A1).map(|s| s.version),
            trading_risk(&merged, A2).map(|s| s.version)
        ),
        (Some(5), Some(1))
    );
    let v = ok(m1.call("risk.get", None, json!({"full_account": A1})).await);
    assert_eq!(v["version"], 5);
    let listed = ok(admin.call("risk.list", None, json!({"fund": "B001"})).await);
    let rows = listed["items"].as_array().unwrap();
    assert_eq!(
        rows.iter().map(|r| r["full_account"].clone()).collect::<Vec<_>>(),
        [json!(A1), json!(A2)]
    );
    assert_eq!(
        (
            rows[0]["markets"][1]["levels"].clone(),
            rows[0]["markets"][1]["adjusted"].clone()
        ),
        (json!(2), json!(2))
    );
    assert_eq!(
        (
            rows[0]["last_change_by"]["username"].clone(),
            rows[1]["version"].clone()
        ),
        (json!("mgr01"), json!(1))
    );
    let usd_only = ok(admin.call("risk.list", None, json!({"ccy": "USD"})).await);
    assert_eq!(usd_only["items"].as_array().unwrap().len(), 1);

    // risk.changed reaches the sessions of the fund only.
    m1.heartbeat().await;
    m2.heartbeat().await;
    let changed = |c: &Client| {
        c.events
            .iter()
            .filter(|e| matches!(&e.body, EventBody::RiskChanged(r) if r.full_account.to_string() == A1))
            .count()
    };
    assert!(changed(&m1) >= 5, "{:?}", m1.events);
    assert_eq!(changed(&m2), 0);

    // A restart reads the day's baseline and the risk day back.
    drop((admin, m1, m2));
    sys.shutdown().await;
    let mut cfg = cfg.clone();
    cfg.system.bind = free_addr();
    let sys = start(cfg.clone()).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let v = ok(admin.call("risk.get", None, json!({"full_account": A1})).await);
    assert_eq!(
        (v["day"].clone(), v["synced_us"].clone(), v["version"].clone()),
        (json!(day.to_string()), json!(b.synced_us), json!(5))
    );
    assert_eq!(level(&v, "fx", "EURUSD")["base_qty"], 120000);
    let client = account_client(&cfg.system.bind);
    assert!(client.wait_for_slot_up(WAIT).await);
    let RiskBaselineReply::Ok(after) = baseline(&client, &request(day, g0, &[Market::CnA, Market::Fx]))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(after, both, "the stored day after a restart");
    assert_eq!(
        position.baseline_reads(),
        2,
        "the day and the added market, nothing more"
    );
    drop(admin);
    sys.shutdown().await;
    position.stop().await;
    data.stop().await;
}

async fn account_user_id(admin: &mut Client, username: &str) -> u64 {
    let users = ok(admin.call("user.list", None, json!({})).await);
    users["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == json!(username))
        .unwrap()["id"]
        .as_u64()
        .unwrap()
}

async fn wait_adj(c: &mut Client, account: &str, want: &str) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let v = ok(c.call("risk.get", None, json!({"full_account": account})).await);
        if pool(&v, "CNY")["adjustments"]["funding_adj"] == json!(want) {
            return v;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "funding_adj never became {want}: {}",
            pool(&v, "CNY")
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transfers_after_the_baseline_adjust_its_cash() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, position_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let position = FakePosition::start(&position_addr).await;
    let cfg = risk_cfg(dir.path(), &data_addr, &position_addr);
    let sys = start(cfg.clone()).await;
    let bind = cfg.system.bind.clone();
    let (trading, _tc, _tt) = view_consumer(dir.path(), &bind, "kunlun-account", DirectoryView::Trading);
    let funding = Arc::new(PositionSink::default());
    funding.mode.store(APPLY, Ordering::SeqCst);
    let (_pc, _pt) = position_consumer(dir.path(), &bind, funding.clone());
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let mut m1 = manager(&sys, &mut admin, "mgr01", "B001").await;
    let g0 = generation(&sys);
    wait_funding_applied(&sys, g0).await;
    let day: RiskDay = ok(m1.call("risk.get", None, json!({"full_account": A1})).await)["day"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let client = account_client(&bind);
    assert!(client.wait_for_slot_up(WAIT).await);
    // kunlun-position silent: unavailable, asked again later.
    position.stop().await;
    let r = baseline(&client, &request(day, g0, &[Market::CnA])).await.unwrap();
    assert_eq!(r, RiskBaselineReply::Unavailable { retry_after_ms: 700 });
    let position = FakePosition::start(&position_addr).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match baseline(&client, &request(day, g0, &[Market::CnA])).await.unwrap() {
            RiskBaselineReply::Ok(_) => break,
            RiskBaselineReply::Unavailable { .. } if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            other => panic!("{other:?}"),
        }
    }
    ok(admin.call("bank.adjust", Some("f-1"), json!({"fund_code": "B001", "kind": "fund", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 100_000_000, "reason": "seed"})).await);

    // An allocation applied after the baseline adds to it.
    ok(m1
        .call(
            "transfer.allocate",
            Some("t-1"),
            json!({"full_account": A1, "asset_kind": "cash", "ccy": "CNY", "amount_minor": 20_000_000}),
        )
        .await);
    let g1 = ok(admin.call("directory.publish", Some("p-1"), json!({})).await)["generation"]
        .as_u64()
        .unwrap();
    let v = wait_adj(&mut m1, A1, "200000").await;
    assert_eq!(
        (
            pool(&v, "CNY")["limit"].clone(),
            pool(&v, "CNY")["base_cash"].clone(),
            v["version"].clone()
        ),
        (json!("1400000"), json!("1200000"), json!(1))
    );
    let rows = history(&mut m1, json!({"full_account": A1})).await;
    let adj = &rows[0];
    assert_eq!(
        (
            adj["op"].clone(),
            adj["actor_role"].clone(),
            adj["actor_user_id"].clone(),
            adj["target_key"].clone()
        ),
        (
            json!("system.funding_adj"),
            Value::Null,
            Value::Null,
            json!("limit:CNY")
        )
    );
    assert_eq!(
        (
            adj["base"]["adjustments"]["funding_adj"].clone(),
            adj["after"]["limit"].clone()
        ),
        (json!("200000"), json!("1400000"))
    );
    let push = wait_push(&trading, g1 + 1).await;
    let settings = trading_risk(&push, A1).expect("the adjustment is published");
    assert_eq!(
        (
            settings.funding_adj.len(),
            settings.funding_adj[0].amount,
            settings.funding_adj[0].generation
        ),
        (1, a("200000"), g1)
    );
    assert_eq!(push.manifest.reason, PublishReason::Risk);

    // A recall published and not answered yet takes off at once; refused, it gives it back.
    funding.mode.store(HOLD, Ordering::SeqCst);
    ok(m1
        .call(
            "transfer.recall",
            Some("r-1"),
            json!({"full_account": A1, "asset_kind": "cash", "ccy": "CNY", "amount_minor": 5_000_000}),
        )
        .await);
    ok(admin.call("directory.publish", Some("p-2"), json!({})).await);
    let v = wait_adj(&mut m1, A1, "150000").await;
    assert_eq!(
        (pool(&v, "CNY")["limit"].clone(), v["version"].clone()),
        (json!("1350000"), json!(2))
    );
    funding.mode.store(REFUSE, Ordering::SeqCst);
    ok(admin.call("directory.publish", Some("p-3"), json!({})).await);
    let v = wait_adj(&mut m1, A1, "200000").await;
    assert_eq!(v["version"], 3);
    let rows = history(&mut m1, json!({"full_account": A1, "ccy": "CNY"})).await;
    let adjustments: Vec<Value> = rows
        .iter()
        .filter(|r| r["op"] == "system.funding_adj")
        .map(|r| r["base"]["adjustments"]["funding_adj"].clone())
        .collect();
    assert_eq!(adjustments, [json!("200000"), json!("150000"), json!("200000")]);
    // A manager's setting keeps the adjustments; a reset leaves them.
    let v = ok(m1
        .call(
            "risk.set_limit",
            Some("l-1"),
            json!({"full_account": A1, "version": 3, "ccy": "CNY", "pct_bp": 5000}),
        )
        .await);
    assert_eq!(
        (
            pool(&v, "CNY")["limit"].clone(),
            pool(&v, "CNY")["adjustments"]["funding_adj"].clone()
        ),
        (json!("700000"), json!("200000"))
    );
    let v = ok(m1
        .call(
            "risk.reset",
            Some("r-2"),
            json!({"full_account": A1, "version": 4, "limits": ["CNY"]}),
        )
        .await);
    assert_eq!(pool(&v, "CNY")["adjustments"]["funding_adj"], "200000");
    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    assert!(
        metrics.contains("system_risk_funding_adjustments_total{result=\"written\"} 3"),
        "{metrics}"
    );
    drop((admin, m1));
    sys.shutdown().await;
    position.stop().await;
    data.stop().await;
}
