//! `pnl.*` and the holdings check of `account.close` with a real kunlun-data (its system store on
//! SQLite) and a fake kunlun-position answering K27 on its own listener:
//!
//! - every query carries the session's fund scope (an admin's `all`, a manager's assigned
//!   funds, or the one fund asked for); a fund or account the manager is not assigned to
//!   is refused with E2300 before kunlun-position is asked;
//! - rows come back per (market, currency) as kunlun-position sends them; rows of other funds
//!   that a misbehaving kunlun-position sends are dropped and counted; `pnl.fund` adds the fund's
//!   bank transfer PnL to its A-share rows in CNY;
//! - `pnl.account_detail` combines the account, symbol, lot and cash reads of one account;
//! - `account.close` asks kunlun-position after the ledger check: lots or cash refuse it
//!   (E4005 `account_not_empty`), nothing held lets it close;
//! - kunlun-position silent or stopped: E6102 (retriable, `retry_after_ms`), nothing written;
//!   back again: answers again; kunlun-data down: the PnL still answers; `[position_query]` off:
//!   E4004 and the ledger-only close;
//! - `pnl.fund_board` reads the fund row, the symbol rows (the active tracks unless `all_symbols`)
//!   and the cash of one fund at once, the cash added up per currency, today's session from the
//!   fund row; `pnl.fund_days` reads the fund's ended days kunlun-data keeps (here written into its
//!   database), completes a day without a day summary, and uses its derived cash only while the
//!   accounts' flows and transfers match kunlun-position's cash, a match kept for the day; a range
//!   of more than three years is E4005, kunlun-data down E6100.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::market::Market;
use kunlun_common::position::admin::{AdminResult, CashRow, LotRow, PnlFigures, PnlRow};
use kunlun_common::position::{Amount, Ccy, FundScope, PnlLevel, PositionAdminAnswer, PositionAdminQuery};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

/// How the fake kunlun-position answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Rows inside the query's scope.
    Honest,
    /// Rows of every fund and account, whatever the scope and the account filter.
    Leak,
    /// The answer only after the link's timeout.
    Late,
    /// `unavailable`.
    Busy,
}

/// The fake's state: what it answers and what it was asked.
struct FakeState {
    mode: Mode,
    asked: Vec<PositionAdminQuery>,
    /// The book answered from.
    book: fn(&PositionAdminQuery, &FakeState) -> PositionAdminAnswer,
    /// Added to the `flows` of the first cash row of [`board_book`].
    cash_offset: Amount,
}

impl FakeState {
    fn new(book: fn(&PositionAdminQuery, &FakeState) -> PositionAdminAnswer) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(FakeState {
            mode: Mode::Honest,
            asked: Vec::new(),
            book,
            cash_offset: Amount::ZERO,
        }))
    }
}

/// [`book`] of the fake's state.
fn default_book(q: &PositionAdminQuery, s: &FakeState) -> PositionAdminAnswer {
    book(q, s.mode == Mode::Leak)
}

/// kunlun-position's K27 side, answering from a fixed book: fund `B001` has CNY A-share and
/// USD FX rows, account `B0010000001` holds 100 of 600519 and CNY cash; fund `B002` has a CNY
/// row, account `B0020000001` holds 50 of 600519.
struct FakePosition {
    server: RedundantTcpServer,
    worker: tokio::task::JoinHandle<()>,
    st: Arc<Mutex<FakeState>>,
}

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

fn pnl_row(level: PnlLevel, fund: &str, account: Option<&str>, market: Market, ccy: Ccy, day_pnl: &str) -> PnlRow {
    let node_key = match (level, account) {
        (PnlLevel::Fund, _) => format!("F|{fund}"),
        (PnlLevel::Account, Some(acct)) => format!("A|{acct}"),
        (_, Some(acct)) => format!("S|{acct}|600519|0"),
        _ => "T".into(),
    };
    let mut extra = Map::new();
    if level == PnlLevel::Symbol {
        extra.insert("symbol".into(), json!("600519"));
        extra.insert("qty".into(), json!(100));
    }
    PnlRow {
        level,
        node_key,
        fund: Some(fund.into()),
        full_account: account.map(|x| x.parse().unwrap()),
        market,
        ccy,
        trading_day: Some(20261105),
        accounts: (level == PnlLevel::Fund).then_some(1),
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
        figures: PnlFigures {
            day_pnl: a(day_pnl),
            realized: a(day_pnl),
            ..PnlFigures::default()
        },
        extra,
    }
}

fn lot(account: &str, qty: i64) -> LotRow {
    LotRow {
        trading_day: Some(20261105),
        market: Market::CnA,
        fund: account[..4].into(),
        full_account: account.parse().unwrap(),
        symbol: "600519".into(),
        trade_class: 0,
        ccy: Ccy::CNY,
        open_exec_id: format!("A20261105{qty:010}"),
        open_order_id: 7,
        open_day: 20261105,
        qty,
        open_px: "1500.00".into(),
        open_fee: Amount::ZERO,
        open_tax: Amount::ZERO,
        cost: a("150000"),
        mark: Some("1510.00".into()),
        mark_ts_us: Some(1_793_334_000_000_000),
        extra: Map::new(),
    }
}

fn cash(account: &str, amount: &str) -> CashRow {
    CashRow {
        fund: account[..4].into(),
        full_account: account.parse().unwrap(),
        ccy: Ccy::CNY,
        transfers: a(amount),
        flows: Amount::ZERO,
        cash: a(amount),
        orders: Amount::ZERO,
        margin: Amount::ZERO,
        recallable: a(amount),
    }
}

/// The fake's book for `q`: every fund; with `leak`, every account too.
fn book(q: &PositionAdminQuery, leak: bool) -> PositionAdminAnswer {
    let mut out = PositionAdminAnswer::empty(q.request_id(), AdminResult::Ok, "");
    out.as_of_us = 1_762_300_000_000_000;
    out.trading_days = [("cna".to_string(), Some(20261105)), ("fx".to_string(), Some(20261105))].into();
    match q {
        PositionAdminQuery::Pnl(p) => {
            let rows = match p.level {
                PnlLevel::Fund => vec![
                    pnl_row(PnlLevel::Fund, "B001", None, Market::CnA, Ccy::CNY, "1000"),
                    pnl_row(PnlLevel::Fund, "B001", None, Market::Fx, Ccy::USD, "-25.5"),
                    pnl_row(PnlLevel::Fund, "B002", None, Market::CnA, Ccy::CNY, "300"),
                ],
                PnlLevel::Account => vec![
                    pnl_row(
                        PnlLevel::Account,
                        "B001",
                        Some("B0010000001"),
                        Market::CnA,
                        Ccy::CNY,
                        "1000",
                    ),
                    pnl_row(
                        PnlLevel::Account,
                        "B001",
                        Some("B0010000001"),
                        Market::Fx,
                        Ccy::USD,
                        "-25.5",
                    ),
                    pnl_row(
                        PnlLevel::Account,
                        "B002",
                        Some("B0020000001"),
                        Market::CnA,
                        Ccy::CNY,
                        "300",
                    ),
                ],
                _ => vec![
                    pnl_row(
                        PnlLevel::Symbol,
                        "B001",
                        Some("B0010000001"),
                        Market::CnA,
                        Ccy::CNY,
                        "1000",
                    ),
                    pnl_row(
                        PnlLevel::Symbol,
                        "B002",
                        Some("B0020000001"),
                        Market::CnA,
                        Ccy::CNY,
                        "300",
                    ),
                ],
            };
            out.rows = rows
                .into_iter()
                .filter(|r| p.filter.market.is_none_or(|m| m == r.market) && p.filter.ccy.is_none_or(|c| c == r.ccy))
                .filter(|r| leak || p.filter.account.is_none_or(|x| r.full_account == Some(x)))
                .collect();
        }
        PositionAdminQuery::Lots(l) => {
            out.lots = [lot("B0010000001", 100), lot("B0020000001", 50)]
                .into_iter()
                .filter(|x| leak || l.filter.account.is_none_or(|a| x.full_account == a))
                .collect();
        }
        PositionAdminQuery::Cash(c) => {
            out.cash = [cash("B0010000001", "2000000"), cash("B0020000001", "0.004")]
                .into_iter()
                .filter(|x| leak || c.account.is_none_or(|a| x.full_account == a))
                .collect();
        }
    }
    out
}

impl FakePosition {
    async fn start(addr: &str, st: Arc<Mutex<FakeState>>) -> Self {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(addr, tx, 1, 1, "position").await.unwrap();
        let state = st.clone();
        let worker = tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let q = PositionAdminQuery::decode(&p.payload).expect("a K27 query");
                let (mode, mut answer) = {
                    let mut s = state.lock().unwrap();
                    s.asked.push(q.clone());
                    (s.mode, (s.book)(&q, &s))
                };
                match mode {
                    Mode::Honest => {
                        answer.retain_scope(q.funds());
                    }
                    Mode::Leak => {}
                    Mode::Busy => {
                        answer = PositionAdminAnswer::empty(
                            q.request_id(),
                            AdminResult::Unavailable,
                            "the engine did not answer in time",
                        )
                    }
                    Mode::Late => {
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(1_500)).await;
                            let _ = p
                                .committer
                                .commit_with_reply(p.seq, STATUS_OK, &answer.encode().unwrap())
                                .await;
                        });
                        continue;
                    }
                }
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &answer.encode().unwrap())
                    .await;
            }
        });
        Self { server, worker, st }
    }

    async fn stop(self) -> Arc<Mutex<FakeState>> {
        self.server.shutdown().await;
        self.worker.abort();
        self.st
    }

    fn set(&self, mode: Mode) {
        self.st.lock().unwrap().mode = mode;
    }

    /// Queries received so far.
    fn asked(&self) -> Vec<PositionAdminQuery> {
        self.st.lock().unwrap().asked.clone()
    }
}

fn pnl_cfg(dir: &std::path::Path, data_addr: &str, position_addr: &str) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.position_query.enabled = true;
    cfg.position_query.addr = position_addr.to_string();
    cfg.position_query.timeout_ms = 500;
    cfg.position_query.retry_after_ms = 1_500;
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
    sys
}

async fn login(sys: &SystemHandle, user: &str, pw: &str) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    ok(c.login(user, pw).await);
    c
}

async fn manager(sys: &SystemHandle, user: &str) -> Client {
    let mut c = login(sys, user, "manager-pass-1").await;
    ok(c.call(
        "session.change_password",
        Some(&format!("cp-{user}")),
        json!({"old_password": "manager-pass-1", "new_password": "manager-pass-2"}),
    )
    .await);
    c
}

/// Whether the link to kunlun-position is up, as `/ready` reports it.
async fn link_up(sys: &SystemHandle) -> bool {
    let (_, body) = http_get(sys.admin_addr.unwrap(), "/ready").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    v["position_query"]["up"] == json!(true)
}

async fn wait_link(sys: &SystemHandle, up: bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while link_up(sys).await != up {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-position never became up={up}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn keys(v: &Value) -> Vec<String> {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            format!(
                "{} {} {}",
                r["node_key"].as_str().unwrap(),
                r["market"].as_str().unwrap(),
                r["ccy"].as_str().unwrap()
            )
        })
        .collect()
}

fn scopes(asked: &[PositionAdminQuery]) -> Vec<FundScope> {
    asked.iter().map(|q| q.funds().clone()).collect()
}

fn only(b: &str) -> FundScope {
    FundScope::Only(vec![b.to_string()])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pnl_reads_position_within_the_session_funds() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, position_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let st = FakeState::new(default_book);
    let position = FakePosition::start(&position_addr, st).await;
    let cfg = pnl_cfg(dir.path(), &data_addr, &position_addr);
    let sys = start(cfg.clone()).await;
    wait_link(&sys, true).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    for (code, user) in [("B001", "mgr01"), ("B002", "mgr02")] {
        ok(admin.call("fund.create", Some(&format!("b-{code}")), json!({"code": code, "name": code, "first_manager": {"kind": "new", "username": user, "password": "manager-pass-1"}})).await);
    }
    for (rid, fund) in [("a-1", "B001"), ("a-2", "B001"), ("a-3", "B002")] {
        ok(admin
            .call(
                "account.create",
                Some(rid),
                json!({"fund_code": fund, "name": rid, "markets": ["cna", "fx"]}),
            )
            .await);
    }
    let mut m1 = manager(&sys, "mgr01").await;
    let mut m2 = manager(&sys, "mgr02").await;

    // An admin sees every fund; rows stay per (market, currency) as kunlun-position sent them.
    let all = ok(admin.call("pnl.fund", None, json!({})).await);
    assert_eq!(keys(&all), ["F|B001 cna CNY", "F|B001 fx USD", "F|B002 cna CNY"]);
    assert_eq!(
        (all["rows"][1]["day_pnl"].clone(), all["rows"][1]["accounts"].clone()),
        (json!("-25.5"), json!(1))
    );
    assert_eq!(
        (all["as_of_us"].as_i64(), all["trading_days"]["cna"].as_u64()),
        (Some(1_762_300_000_000_000), Some(20261105))
    );
    assert_eq!(scopes(&position.asked()), [FundScope::All]);
    // The A-share rows in CNY carry the fund's bank transfer PnL (none transferred here); the
    // other rows and the account rows do not.
    let pnl: Vec<Value> = all["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.get("transfer_pnl").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(
        pnl,
        [
            json!({"day": "0", "cum": "0"}),
            Value::Null,
            json!({"day": "0", "cum": "0"})
        ]
    );

    // A manager: its fund only, also when it names it; another fund is refused before asking.
    let mine = ok(m1.call("pnl.fund", None, json!({})).await);
    assert_eq!(keys(&mine), ["F|B001 cna CNY", "F|B001 fx USD"]);
    let named = ok(m1.call("pnl.fund", None, json!({"fund": "B001", "market": "fx"})).await);
    assert_eq!(keys(&named), ["F|B001 fx USD"]);
    let asked = position.asked();
    assert_eq!(scopes(&asked[1..]), [only("B001"), only("B001")]);
    let PositionAdminQuery::Pnl(q) = &asked[2] else {
        panic!("{asked:?}")
    };
    assert_eq!(
        (q.level, q.filter.market, q.filter.ccy),
        (PnlLevel::Fund, Some(Market::Fx), None)
    );
    for (op, params) in [
        ("pnl.fund", json!({"fund": "B002"})),
        ("pnl.accounts", json!({"fund": "B002"})),
        ("pnl.account_detail", json!({"full_account": "B0020000001"})),
    ] {
        assert_eq!(code(&m1.call(op, None, params).await), 2300, "{op}");
    }
    assert_eq!(
        code(
            &m2.call("pnl.account_detail", None, json!({"full_account": "B0010000001"}))
                .await
        ),
        2300
    );
    assert_eq!(position.asked().len(), 3, "refused before kunlun-position was asked");
    let theirs = ok(m2.call("pnl.accounts", None, json!({})).await);
    assert_eq!(keys(&theirs), ["A|B0020000001 cna CNY"]);
    assert_eq!(theirs["rows"][0]["full_account"], "B0020000001");
    assert!(
        theirs["rows"][0].get("transfer_pnl").is_none(),
        "account rows have none"
    );

    // The detail of one account: its rows, symbols, lots and cash, all inside its fund.
    let before = position.asked().len();
    let d = ok(m1
        .call(
            "pnl.account_detail",
            None,
            json!({"full_account": "B0010000001", "ccy": "CNY"}),
        )
        .await);
    assert_eq!(keys(&json!({"rows": d["account"]})), ["A|B0010000001 cna CNY"]);
    assert_eq!(keys(&json!({"rows": d["symbols"]})), ["S|B0010000001|600519|0 cna CNY"]);
    assert_eq!(d["symbols"][0]["qty"], 100, "level fields come through");
    assert_eq!(
        (d["lots"].as_array().unwrap().len(), d["lots"][0]["qty"].clone()),
        (1, json!(100))
    );
    assert_eq!(
        (
            d["cash"][0]["ccy"].clone(),
            d["cash"][0]["cash"].clone(),
            d["cash"][0]["recallable"].clone()
        ),
        (json!("CNY"), json!("2000000"), json!("2000000"))
    );
    let detail_queries = &position.asked()[before..];
    assert_eq!(detail_queries.len(), 4);
    assert!(detail_queries.iter().all(|q| q.funds() == &only("B001") && q.account().map(|a| a.to_string()).as_deref() == Some("B0010000001")), "{detail_queries:?}");
    let mut kinds: Vec<&str> = detail_queries.iter().map(|q| q.kind_name()).collect();
    kinds.sort();
    assert_eq!(kinds, ["cash", "lots", "pnl", "pnl"]);

    // A misbehaving kunlun-position sending other funds' rows: dropped and counted.
    position.set(Mode::Leak);
    let leaked = ok(m1.call("pnl.accounts", None, json!({})).await);
    assert_eq!(keys(&leaked), ["A|B0010000001 cna CNY", "A|B0010000001 fx USD"]);
    let d = ok(m2
        .call("pnl.account_detail", None, json!({"full_account": "B0020000001"}))
        .await);
    assert!(
        d["lots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["full_account"] == "B0020000001"),
        "{d}"
    );
    assert!(
        d["cash"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["full_account"] == "B0020000001"),
        "{d}"
    );
    position.set(Mode::Honest);
    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    assert!(
        metrics.contains("system_position_queries_total{result=\"outside_scope\"} 5"),
        "{metrics}"
    );

    // account.close asks kunlun-position after the ledger check.
    let refused = m1
        .call(
            "account.close",
            Some("c-1"),
            json!({"full_account": "B0010000001", "version": 1}),
        )
        .await;
    let e = refused.error.clone().unwrap();
    assert_eq!(
        (e.code, e.reason.as_deref(), e.request_id.as_deref()),
        (4005, Some("account_not_empty"), Some("c-1"))
    );
    assert!(
        e.message.contains("100 of cna 600519") && e.message.contains("cash 2000000 CNY"),
        "{}",
        e.message
    );
    let closed = ok(m1
        .call(
            "account.close",
            Some("c-2"),
            json!({"full_account": "B0010000002", "version": 1, "reason": "empty"}),
        )
        .await);
    assert_eq!(closed["status"], "closed");
    // Cash below one minor unit does not count; the lots do.
    let e = m2
        .call(
            "account.close",
            Some("c-3"),
            json!({"full_account": "B0020000001", "version": 1}),
        )
        .await
        .error
        .unwrap();
    assert!(
        e.message.contains("50 of cna 600519") && !e.message.contains("cash"),
        "{}",
        e.message
    );
    // Repeating the closing of the closed account is answered from the store without asking.
    let before = position.asked().len();
    let again = m1
        .call(
            "account.close",
            Some("c-2"),
            json!({"full_account": "B0010000002", "version": 1, "reason": "empty"}),
        )
        .await;
    assert!(again.replayed, "{again:?}");
    assert_eq!(position.asked().len(), before);

    // kunlun-position busy or late: E6102, retriable, after retry_after_ms; nothing written.
    position.set(Mode::Busy);
    let busy = m1.call("pnl.fund", None, json!({})).await.error.unwrap();
    assert_eq!(
        (
            busy.code,
            busy.slug.as_str(),
            busy.retriable,
            busy.reason.as_deref(),
            busy.retry_after_ms
        ),
        (6102, "position_unavailable", true, Some("unavailable"), Some(1_500))
    );
    position.set(Mode::Late);
    let late = m1.call("pnl.accounts", None, json!({})).await.error.unwrap();
    assert_eq!((late.code, late.reason.as_deref()), (6102, Some("no_answer")));
    let closing = m2
        .call(
            "account.close",
            Some("c-4"),
            json!({"full_account": "B0020000001", "version": 1}),
        )
        .await
        .error
        .unwrap();
    assert_eq!((closing.code, closing.request_id.as_deref()), (6102, Some("c-4")));
    let acct = ok(admin
        .call("account.get", None, json!({"full_account": "B0020000001"}))
        .await);
    assert_eq!(acct["status"], "active", "nothing was written");
    position.set(Mode::Honest);
    tokio::time::sleep(Duration::from_millis(1_600)).await;

    // kunlun-position stopped: E6102 at once; back on the same address: answered again.
    let st = position.stop().await;
    wait_link(&sys, false).await;
    let began = std::time::Instant::now();
    let down = admin.call("pnl.fund", None, json!({})).await.error.unwrap();
    assert_eq!(
        (down.code, down.reason.as_deref(), down.request_id.as_deref()),
        (6102, Some("not_connected"), None)
    );
    assert!(began.elapsed() < Duration::from_millis(400), "{:?}", began.elapsed());
    let position = FakePosition::start(&position_addr, st).await;
    wait_link(&sys, true).await;
    let back = ok(admin.call("pnl.fund", None, json!({"ccy": "USD"})).await);
    assert_eq!(keys(&back), ["F|B001 fx USD"]);
    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    for label in ["not_connected", "no_answer", "unavailable"] {
        assert!(
            !metrics.contains(&format!("system_position_queries_total{{result=\"{label}\"}} 0")),
            "{label}: {metrics}"
        );
    }
    let (_, ready) = http_get(sys.admin_addr.unwrap(), "/ready").await;
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(
        (
            ready["position_query"]["enabled"].clone(),
            ready["position_query"]["addr"].clone()
        ),
        (json!(true), json!(position_addr))
    );

    // kunlun-data down: writes wait (E6100), the PnL still answers from kunlun-position.
    data.stop().await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::DataUnavailable).await;
    let still = ok(m1.call("pnl.fund", None, json!({})).await);
    assert_eq!(keys(&still), ["F|B001 cna CNY", "F|B001 fx USD"]);

    drop((admin, m1, m2));
    sys.shutdown().await;
    position.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_position_link_pnl_is_not_served_and_closing_checks_the_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let sys = start(system_cfg(dir.path(), &data_addr)).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    ok(admin
        .call("fund.create", Some("b-1"), json!({"code": "B001", "name": "One"}))
        .await);
    ok(admin
        .call(
            "account.create",
            Some("a-1"),
            json!({"fund_code": "B001", "name": "One"}),
        )
        .await);
    for op in ["pnl.fund", "pnl.accounts"] {
        let r = admin.call(op, None, json!({})).await;
        assert_eq!(
            (code(&r), r.error.unwrap().reason),
            (4004, Some("not_available".into())),
            "{op}"
        );
    }
    let r = admin
        .call("pnl.account_detail", None, json!({"full_account": "B0010000001"}))
        .await;
    assert_eq!(code(&r), 4004);
    let r = admin
        .call("pnl.fund_board", None, json!({"fund": "B001", "market": "cna"}))
        .await;
    assert_eq!(
        (code(&r), r.error.unwrap().reason),
        (4004, Some("not_available".into()))
    );
    // The days come from kunlun-data: none stored, nothing to check.
    let days = ok(admin
        .call("pnl.fund_days", None, json!({"fund": "B001", "market": "cna"}))
        .await);
    assert_eq!((days["days"].clone(), days.get("check")), (json!([]), None));
    let days = ok(admin
        .call(
            "pnl.account_days",
            None,
            json!({"full_account": "B0010000001", "market": "cna"}),
        )
        .await);
    assert_eq!(
        (
            days["days"].clone(),
            days.get("check"),
            days["full_account"].clone(),
            days["fund"].clone()
        ),
        (json!([]), None, json!("B0010000001"), json!("B001"))
    );
    let closed = ok(admin
        .call(
            "account.close",
            Some("c-1"),
            json!({"full_account": "B0010000001", "version": 1}),
        )
        .await);
    assert_eq!(closed["status"], "closed");
    let (_, ready) = http_get(sys.admin_addr.unwrap(), "/ready").await;
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(ready["position_query"], json!({"enabled": false}));
    drop(admin);
    sys.shutdown().await;
    data.stop().await;
}

/// Fund `B003` of the board: its A-share CNY fund row (a holiday by kunlun-position's calendar),
/// the track of `B0030000001` in 600519 (held) and of `B0030000002` in 000001 (flat, nothing done
/// today: left out with `active_only`), and the cash of both accounts in CNY (the first one's flows
/// off by the state's `cash_offset`) and of the first one in USD.
fn board_book(q: &PositionAdminQuery, s: &FakeState) -> PositionAdminAnswer {
    let mut out = PositionAdminAnswer::empty(q.request_id(), AdminResult::Ok, "");
    out.as_of_us = 1_762_300_000_000_000;
    out.trading_days = [("cna".to_string(), Some(20261126)), ("fx".to_string(), Some(20261125))].into();
    match q {
        PositionAdminQuery::Pnl(p) if p.level == PnlLevel::Fund => {
            let mut row = pnl_row(PnlLevel::Fund, "B003", None, Market::CnA, Ccy::CNY, "1000");
            (row.trading_day, row.accounts, row.session) = (Some(20261126), Some(2), Some(false));
            out.rows = vec![row];
            out.as_of_us -= 5;
        }
        PositionAdminQuery::Pnl(_) => {
            let mut flat = pnl_row(
                PnlLevel::Symbol,
                "B003",
                Some("B0030000002"),
                Market::CnA,
                Ccy::CNY,
                "0",
            );
            flat.node_key = "S|B0030000002|000001|0".into();
            flat.extra.insert("qty".into(), json!(0));
            let held = pnl_row(
                PnlLevel::Symbol,
                "B003",
                Some("B0030000001"),
                Market::CnA,
                Ccy::CNY,
                "1000",
            );
            let active_only = matches!(q, PositionAdminQuery::Pnl(p) if p.filter.active_only);
            out.rows = if active_only { vec![held] } else { vec![held, flat] };
        }
        PositionAdminQuery::Cash(c) => {
            let row = |account: &str, ccy: Ccy, transfers: &str, flows: Amount| CashRow {
                fund: "B003".into(),
                full_account: account.parse().unwrap(),
                ccy,
                transfers: a(transfers),
                flows,
                cash: a(transfers) + flows,
                orders: Amount::ZERO,
                margin: Amount::ZERO,
                recallable: Amount::ZERO,
            };
            out.cash = [
                row("B0030000001", Ccy::CNY, "0", a("-171171") + s.cash_offset),
                row("B0030000002", Ccy::CNY, "0", Amount::ZERO),
                row("B0030000001", Ccy::USD, "100", Amount::ZERO),
            ]
            .into_iter()
            .filter(|r| c.ccy.is_none_or(|x| x == r.ccy))
            .collect();
        }
        PositionAdminQuery::Lots(_) => {}
    }
    out.retain_scope(q.funds());
    out
}

/// Writes fund `B003`'s rows into kunlun-data's database (`db/kunlun.sqlite3` under `dir`), as
/// kunlun-position's K17 records would: 20261121 (a Saturday, without a day summary) with its
/// symbol rows, 20261124 with its summary, the rows of its two accounts on both days, and the
/// fills of the two accounts.
async fn seed_b003(dir: &std::path::Path) {
    use kunlun_common::position::data::{FillRecord, PnlRecord};
    use kunlun_data::store::position::{PositionStore, SqlPositionStore, Stored};

    let target = kunlun_data::db::DbTarget::sqlite(kunlun_data::db::SqliteLocation::File(
        dir.join("db").join("kunlun.sqlite3"),
    ))
    .unwrap();
    let db = kunlun_data::db::pool::DbPool::open_existing(&target, &kunlun_data::config::DatabaseConfig::default())
        .await
        .unwrap();
    let s = SqlPositionStore::new(kunlun_data::db::pool::PoolHandle::fixed(db.clone()));
    fn stored<R>(record: R) -> Stored<R> {
        Stored {
            boot_id: 7,
            service: "position".into(),
            batch_seq: 1,
            received_us: 1,
            record,
        }
    }
    let figures = json!({"carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0", "realized": "0", "unrealized": "800",
        "cum_realized": "0", "cum_fee": "170", "cum_tax": "0", "mark_kind": "none", "market": 2, "ccy": "CNY", "is_final": true});
    let record = |more: Value| -> PnlRecord {
        let mut v = figures.clone();
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    };
    let rows = vec![
        record(
            json!({"trading_day": 20261121, "level": 1, "node_key": "F|B003", "fund": "B003", "version": 3, "accounts": 2}),
        ),
        record(
            json!({"trading_day": 20261121, "level": 3, "node_key": "S|B0030000001|600519|0", "fund": "B003", "full_account": "B0030000001", "symbol": "600519",
            "trade_class": 0, "version": 3, "qty": 100, "mark": "1708", "intraday": {"round_qty": 0, "round_buy_amt": "0", "round_sell_amt": "0", "open_qty": 0, "open_cost": "0"}}),
        ),
        record(
            json!({"trading_day": 20261121, "level": 3, "node_key": "S|B0030000002|000001|0", "fund": "B003", "full_account": "B0030000002", "symbol": "000001",
            "trade_class": 0, "version": 3, "qty": 0, "mark": "12.5"}),
        ),
        record(
            json!({"trading_day": 20261124, "level": 1, "node_key": "F|B003", "fund": "B003", "version": 4, "accounts": 2, "market_value": "170800",
            "cash": {"transfers": "0", "flows": "-170170", "cash": "-170170"}, "intraday_sum": {"realized": "0", "unrealized": "0", "partial": false}, "session": true,
            "drawdown": {"since_day": 20261120, "base": "0", "peak": "800", "mdd": "0", "capital": "0"}}),
        ),
        record(
            json!({"trading_day": 20261121, "level": 2, "node_key": "A|B0030000001", "fund": "B003", "full_account": "B0030000001", "version": 3}),
        ),
        record(
            json!({"trading_day": 20261121, "level": 2, "node_key": "A|B0030000002", "fund": "B003", "full_account": "B0030000002", "version": 3, "unrealized": "0",
            "cum_fee": "5.5"}),
        ),
        record(
            json!({"trading_day": 20261124, "level": 2, "node_key": "A|B0030000001", "fund": "B003", "full_account": "B0030000001", "version": 4,
            "market_value": "170800", "cash": {"transfers": "0", "flows": "-170170", "cash": "-170170"}, "intraday_sum": {"realized": "0", "unrealized": "0", "partial": false},
            "session": true, "drawdown": {"since_day": 20261120, "base": "0", "peak": "800", "mdd": "0", "capital": "0"}}),
        ),
        record(
            json!({"trading_day": 20261124, "level": 2, "node_key": "A|B0030000002", "fund": "B003", "full_account": "B0030000002", "version": 4, "unrealized": "0",
            "cum_fee": "5.5", "market_value": "0", "cash": {"transfers": "0", "flows": "0", "cash": "0"}, "intraday_sum": {"realized": "0", "unrealized": "0", "partial": false},
            "session": true}),
        ),
    ];
    s.upsert_pnl(&rows.into_iter().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
    let fill = |exec: &str, day: u32, account: &str, symbol: &str, side: u8, amount: &str, fee: &str| -> FillRecord {
        serde_json::from_value(json!({"exec_id": exec, "trading_day": day, "market": 2, "full_account": account, "fund": "B003", "symbol": symbol, "trade_class": 0,
            "order_id": 1, "side": side, "qty": 100, "px": "1", "amount": amount, "fee": fee, "tax": "0", "ch_source": "config", "ccy": "CNY",
            "transact_us": 1_793_334_000_000_000i64, "applied_us": 1_793_334_000_000_001i64, "source": "live"})).unwrap()
    };
    let fills = vec![
        fill("B1", 20261120, "B0030000001", "600519", 1, "170000", "170"),
        fill("B2", 20261121, "B0030000002", "000001", 1, "1250", "5"),
        fill("B3", 20261121, "B0030000002", "000001", 2, "1255.5", "0.5"),
        fill("B4", 20261126, "B0030000001", "600519", 1, "1000", "1"),
    ];
    s.insert_fills(&fills.into_iter().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
    db.close().await;
}

/// The K27 cash queries the fake answered so far.
fn cash_queries(position: &FakePosition) -> usize {
    position.asked().iter().filter(|q| q.kind_name() == "cash").count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fund_board_and_its_days_read_one_fund() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, position_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let position = FakePosition::start(&position_addr, FakeState::new(board_book)).await;
    let sys = start(pnl_cfg(dir.path(), &data_addr, &position_addr)).await;
    wait_link(&sys, true).await;
    seed_b003(dir.path()).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    for (code, user) in [("B001", "mgr01"), ("B003", "mgr03")] {
        ok(admin.call("fund.create", Some(&format!("b-{code}")), json!({"code": code, "name": code, "first_manager": {"kind": "new", "username": user, "password": "manager-pass-1"}})).await);
    }
    let mut m3 = manager(&sys, "mgr03").await;
    let mut m1 = manager(&sys, "mgr01").await;

    // The board: the fund row as kunlun-position sent it (with the bank transfer PnL), the active
    // track only, the cash of the two accounts added up, the session of the fund row.
    let b = ok(m3
        .call(
            "pnl.fund_board",
            None,
            json!({"fund": "B003", "market": "cna", "ccy": "CNY"}),
        )
        .await);
    assert_eq!(
        (
            b["fund"].as_array().unwrap().len(),
            b["fund"][0]["node_key"].clone(),
            b["fund"][0]["day_pnl"].clone()
        ),
        (1, json!("F|B003"), json!("1000"))
    );
    assert_eq!(b["fund"][0]["transfer_pnl"], json!({"day": "0", "cum": "0"}));
    assert_eq!(keys(&json!({"rows": b["symbols"]})), ["S|B0030000001|600519|0 cna CNY"]);
    assert_eq!(
        b["cash"],
        json!([{"ccy": "CNY", "accounts": 2, "transfers": "0", "flows": "-171171", "cash": "-171171"}])
    );
    assert_eq!(
        (
            b["session"].clone(),
            b["trading_days"]["cna"].clone(),
            b["as_of_us"].as_i64()
        ),
        (json!({"cna": false}), json!(20261126), Some(1_762_300_000_000_000 - 5))
    );
    let asked = position.asked();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert!(asked.iter().all(|q| q.funds() == &only("B003")), "{asked:?}");
    let symbol_query = asked.iter().find_map(|q| match q {
        PositionAdminQuery::Pnl(p) if p.level == PnlLevel::Symbol => Some(p.clone()),
        _ => None,
    });
    let symbol_query = symbol_query.expect("a symbol query");
    assert_eq!(
        (
            symbol_query.filter.active_only,
            symbol_query.filter.market,
            symbol_query.filter.ccy
        ),
        (true, Some(Market::CnA), Some(Ccy::CNY))
    );
    // Every track with `all_symbols`; every currency of the cash without `ccy`.
    let all = ok(m3
        .call(
            "pnl.fund_board",
            None,
            json!({"fund": "B003", "market": "cna", "all_symbols": true}),
        )
        .await);
    assert_eq!(
        keys(&json!({"rows": all["symbols"]})),
        ["S|B0030000001|600519|0 cna CNY", "S|B0030000002|000001|0 cna CNY"]
    );
    assert_eq!(
        all["cash"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["ccy"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["CNY", "USD"]
    );
    // Another manager's fund is refused before kunlun-position is asked.
    let before = position.asked().len();
    assert_eq!(
        code(
            &m1.call("pnl.fund_board", None, json!({"fund": "B003", "market": "cna"}))
                .await
        ),
        2300
    );
    assert_eq!(
        code(
            &m1.call("pnl.fund_days", None, json!({"fund": "B003", "market": "cna"}))
                .await
        ),
        2300
    );
    assert_eq!(position.asked().len(), before);

    // The days: the Saturday without a day summary completed, the flows of B0030000001 off by
    // 1.00 against kunlun-position's: its cash is left out (and the comparison made again).
    position.st.lock().unwrap().cash_offset = a("1");
    let range = json!({"fund": "B003", "market": "cna", "from_day": 20261120, "to_day": 20261125});
    let d = ok(m3.call("pnl.fund_days", None, range.clone()).await);
    assert_eq!(
        (
            d["fund"].clone(),
            d["market"].clone(),
            d["ccy"].clone(),
            d["from_day"].clone(),
            d["to_day"].clone()
        ),
        (
            json!("B003"),
            json!("cna"),
            json!("CNY"),
            json!(20261120),
            json!(20261125)
        )
    );
    let days = d["days"].as_array().unwrap();
    assert_eq!(
        days.iter()
            .map(|x| x["trading_day"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [20261121, 20261124]
    );
    let sat = &days[0];
    assert_eq!(
        (
            sat["session"].clone(),
            sat["session_source"].clone(),
            sat["revision"].clone(),
            sat["accounts"].clone()
        ),
        (json!(false), json!("weekday"), json!(0), json!(2))
    );
    assert_eq!(
        (
            sat["figures"]["market_value"].clone(),
            sat["figures"]["unrealized"].clone()
        ),
        (json!("170800"), json!("800"))
    );
    assert_eq!(
        sat["intraday"],
        json!({"realized": "0", "unrealized": "0", "partial": true}),
        "000001 traded without its matched fills"
    );
    assert_eq!(sat["cash"], json!({"transfers": "0", "flows": null, "cash": null}));
    assert_eq!(
        sat["derived"],
        json!(["market_value", "intraday", "transfers", "cash_mismatch"])
    );
    assert_eq!(
        (sat["transfer_pnl"].clone(), sat["drawdown"].clone()),
        (json!({"day": "0", "cum": "0"}), json!(null))
    );
    let tue = &days[1];
    assert_eq!(
        (
            tue["session"].clone(),
            tue["session_source"].clone(),
            tue["derived"].clone()
        ),
        (json!(true), json!("position"), json!([]))
    );
    assert_eq!(
        tue["cash"],
        json!({"transfers": "0", "flows": "-170170", "cash": "-170170"})
    );
    assert_eq!(
        tue["drawdown"],
        json!({"since_day": 20261120, "base": "0", "peak": "800", "mdd": "0", "capital": "0"})
    );
    assert_eq!(
        (d["check"]["flows_match"].clone(), d["check"]["transfers_match"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(
        d["check"]["accounts"][0],
        json!({"full_account": "B0030000001", "flows": "-171171", "position_flows": "-171170", "transfers": "0", "position_transfers": "0"})
    );
    let asked = cash_queries(&position);
    ok(m3.call("pnl.fund_days", None, range.clone()).await);
    assert_eq!(cash_queries(&position), asked + 1, "a mismatch is checked again");

    // Matching: the derived cash is used, and the match is kept for the day.
    position.st.lock().unwrap().cash_offset = Amount::ZERO;
    let d = ok(m3.call("pnl.fund_days", None, range.clone()).await);
    assert_eq!(
        d["days"][0]["cash"],
        json!({"transfers": "0", "flows": "-170170", "cash": "-170170"}),
        "the fills up to the Saturday"
    );
    assert_eq!(
        d["days"][0]["derived"],
        json!(["market_value", "intraday", "flows", "transfers"])
    );
    assert_eq!(
        (d["check"]["flows_match"].clone(), d["check"]["transfers_match"].clone()),
        (json!(true), json!(true))
    );
    position.st.lock().unwrap().cash_offset = a("1");
    let asked = cash_queries(&position);
    let kept = ok(m3.call("pnl.fund_days", None, range.clone()).await);
    assert_eq!(
        (kept["days"][0]["cash"].clone(), cash_queries(&position)),
        (d["days"][0]["cash"].clone(), asked),
        "kept until the next trading day"
    );
    // A range of days with their summary only: no check.
    let recent = ok(m3
        .call(
            "pnl.fund_days",
            None,
            json!({"fund": "B003", "market": "cna", "from_day": 20261122, "to_day": 20261125}),
        )
        .await);
    assert!(
        recent.get("check").is_none() && recent["days"].as_array().unwrap().len() == 1,
        "{recent}"
    );

    // The range: at most three years; by default the three years up to the day before today.
    let r = m3
        .call(
            "pnl.fund_days",
            None,
            json!({"fund": "B003", "market": "cna", "from_day": 20231120, "to_day": 20261125}),
        )
        .await;
    assert_eq!(code(&r), 4005);
    let whole = ok(m3
        .call("pnl.fund_days", None, json!({"fund": "B003", "market": "cna"}))
        .await);
    let (from, to) = (
        whole["from_day"].as_u64().unwrap() as u32,
        whole["to_day"].as_u64().unwrap() as u32,
    );
    assert_eq!(Some(from), kunlun_common::manager::ops::fund_days_floor(to));
    assert_eq!(whole["days"].as_array().unwrap().len(), 2, "{whole}");

    // kunlun-data down: E6100, retriable; the board still answers.
    data.stop().await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::DataUnavailable).await;
    let down = m3.call("pnl.fund_days", None, range).await.error.unwrap();
    assert_eq!((down.code, down.retriable), (6100, true));
    ok(m3
        .call("pnl.fund_board", None, json!({"fund": "B003", "market": "cna"}))
        .await);

    drop((admin, m1, m3));
    sys.shutdown().await;
    position.stop().await;
}

/// The cash queries of the fake for one account.
fn account_cash_queries(position: &FakePosition, account: &str) -> usize {
    position
        .asked()
        .iter()
        .filter(|q| q.kind_name() == "cash" && q.account().map(|a| a.to_string()).as_deref() == Some(account))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_days_of_one_account_read_its_own_rows_and_check_its_own_cash() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, position_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let position = FakePosition::start(&position_addr, FakeState::new(board_book)).await;
    let sys = start(pnl_cfg(dir.path(), &data_addr, &position_addr)).await;
    wait_link(&sys, true).await;
    seed_b003(dir.path()).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    for (code, user) in [("B001", "mgr01"), ("B003", "mgr03")] {
        ok(admin.call("fund.create", Some(&format!("b-{code}")), json!({"code": code, "name": code, "first_manager": {"kind": "new", "username": user, "password": "manager-pass-1"}})).await);
    }
    let mut m3 = manager(&sys, "mgr03").await;
    let mut m1 = manager(&sys, "mgr01").await;

    // An account of another manager's fund is refused before anything is asked.
    let before = position.asked().len();
    assert_eq!(
        code(
            &m1.call(
                "pnl.account_days",
                None,
                json!({"full_account": "B0030000001", "market": "cna"})
            )
            .await
        ),
        2300
    );
    assert_eq!(position.asked().len(), before);

    // B0030000001, its flows off by 1.00 against kunlun-position's: the Saturday completed from its
    // own rows (B0030000002's 000001 trade does not make it partial), its cash left out; only this
    // account is compared, over a K27 cash query of this account.
    position.st.lock().unwrap().cash_offset = a("1");
    let range =
        |account: &str| json!({"full_account": account, "market": "cna", "from_day": 20261120, "to_day": 20261125});
    let d = ok(m3.call("pnl.account_days", None, range("B0030000001")).await);
    assert_eq!(
        (
            d["fund"].clone(),
            d["full_account"].clone(),
            d["market"].clone(),
            d["ccy"].clone()
        ),
        (json!("B003"), json!("B0030000001"), json!("cna"), json!("CNY"))
    );
    assert_eq!(
        (d["from_day"].clone(), d["to_day"].clone()),
        (json!(20261120), json!(20261125))
    );
    let days = d["days"].as_array().unwrap();
    assert_eq!(
        days.iter()
            .map(|x| x["trading_day"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [20261121, 20261124]
    );
    assert!(
        days.iter()
            .all(|x| x.get("transfer_pnl").is_none() && x["accounts"].is_null()),
        "no bank transfer PnL on an account's days: {d}"
    );
    let sat = &days[0];
    assert_eq!(
        (
            sat["session"].clone(),
            sat["session_source"].clone(),
            sat["figures"]["market_value"].clone(),
            sat["figures"]["unrealized"].clone()
        ),
        (json!(false), json!("weekday"), json!("170800"), json!("800"))
    );
    assert_eq!(
        sat["intraday"],
        json!({"realized": "0", "unrealized": "0", "partial": false})
    );
    assert_eq!(sat["cash"], json!({"transfers": "0", "flows": null, "cash": null}));
    assert_eq!(
        sat["derived"],
        json!(["market_value", "intraday", "transfers", "cash_mismatch"])
    );
    let tue = &days[1];
    assert_eq!(
        (
            tue["session_source"].clone(),
            tue["derived"].clone(),
            tue["cash"].clone()
        ),
        (
            json!("position"),
            json!([]),
            json!({"transfers": "0", "flows": "-170170", "cash": "-170170"})
        )
    );
    assert_eq!(
        tue["drawdown"],
        json!({"since_day": 20261120, "base": "0", "peak": "800", "mdd": "0", "capital": "0"})
    );
    assert_eq!(
        (d["check"]["flows_match"].clone(), d["check"]["transfers_match"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(
        d["check"]["accounts"],
        json!([{"full_account": "B0030000001", "flows": "-171171", "position_flows": "-171170", "transfers": "0", "position_transfers": "0"}])
    );
    assert_eq!(account_cash_queries(&position, "B0030000001"), 1);

    // B0030000002 matches while B0030000001 does not: its derived cash is used and kept for the day,
    // apart from the fund's check, which still fails and is made again.
    let e = ok(m3.call("pnl.account_days", None, range("B0030000002")).await);
    let sat = &e["days"][0];
    assert_eq!(
        (
            sat["figures"]["market_value"].clone(),
            sat["figures"]["unrealized"].clone(),
            sat["intraday"].clone()
        ),
        (json!("0"), json!("0"), json!(null)),
        "no symbol row of its own with matched fills"
    );
    assert_eq!(
        sat["cash"],
        json!({"transfers": "0", "flows": "0", "cash": "0"}),
        "000001's round trip nets 0"
    );
    assert_eq!(sat["derived"], json!(["market_value", "flows", "transfers"]));
    assert_eq!(
        e["check"]["accounts"],
        json!([{"full_account": "B0030000002", "flows": "0", "position_flows": "0", "transfers": "0", "position_transfers": "0"}])
    );
    assert_eq!(
        (e["check"]["flows_match"].clone(), e["check"]["transfers_match"].clone()),
        (json!(true), json!(true))
    );
    let asked = cash_queries(&position);
    let kept = ok(m3.call("pnl.account_days", None, range("B0030000002")).await);
    assert_eq!(
        (kept["check"].clone(), cash_queries(&position)),
        (e["check"].clone(), asked),
        "kept until the next trading day"
    );
    let fund = ok(m3
        .call(
            "pnl.fund_days",
            None,
            json!({"fund": "B003", "market": "cna", "from_day": 20261120, "to_day": 20261125}),
        )
        .await);
    assert_eq!(
        (
            fund["check"]["flows_match"].clone(),
            fund.get("full_account"),
            cash_queries(&position)
        ),
        (json!(false), None, asked + 1),
        "the fund's check is its own"
    );
    // The accounts' rows add up to the fund's (market value, unrealized) on the derived Saturday.
    let figure = |v: &Value, k: &str| v["days"][0]["figures"][k].as_str().unwrap().parse::<Amount>().unwrap();
    for k in ["market_value", "unrealized"] {
        assert_eq!(figure(&d, k) + figure(&e, k), figure(&fund, k), "{k}");
    }
    // A mismatch of B0030000001 is checked again.
    ok(m3.call("pnl.account_days", None, range("B0030000001")).await);
    assert_eq!(account_cash_queries(&position, "B0030000001"), 2);

    // The range rules of `pnl.fund_days`: at most three years; by default the three years up to the
    // day before today; the FX market names its currency; an unknown account has no days.
    let r = m3
        .call(
            "pnl.account_days",
            None,
            json!({"full_account": "B0030000001", "market": "cna", "from_day": 20231120, "to_day": 20261125}),
        )
        .await;
    assert_eq!(code(&r), 4005);
    assert_eq!(
        code(
            &m3.call(
                "pnl.account_days",
                None,
                json!({"full_account": "B0030000001", "market": "fx"})
            )
            .await
        ),
        4005
    );
    let whole = ok(m3
        .call(
            "pnl.account_days",
            None,
            json!({"full_account": "B0030000001", "market": "cna"}),
        )
        .await);
    let (from, to) = (
        whole["from_day"].as_u64().unwrap() as u32,
        whole["to_day"].as_u64().unwrap() as u32,
    );
    assert_eq!(Some(from), kunlun_common::manager::ops::fund_days_floor(to));
    assert_eq!(whole["days"].as_array().unwrap().len(), 2, "{whole}");
    let unknown = ok(m3
        .call(
            "pnl.account_days",
            None,
            json!({"full_account": "B0039999999", "market": "cna"}),
        )
        .await);
    assert_eq!((unknown["days"].clone(), unknown.get("check")), (json!([]), None));

    // kunlun-data down: E6100, retriable.
    data.stop().await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::DataUnavailable).await;
    let down = m3
        .call("pnl.account_days", None, range("B0030000001"))
        .await
        .error
        .unwrap();
    assert_eq!((down.code, down.retriable), (6100, true));

    drop((admin, m1, m3));
    sys.shutdown().await;
    position.stop().await;
}
