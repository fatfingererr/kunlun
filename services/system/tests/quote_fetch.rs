//! `quote.fetch_status` with a real kunlun-data (its system store on SQLite) and a fake kunlun-quote
//! answering K31 (`0x1A`) on its own listener:
//!
//! - an admin reads the fetch status as kunlun-quote answered it; every query names the client
//!   `system`, the kind `fetch_status` and the market `cna`; nothing is audited;
//! - a manager is refused (E2300) without a query to kunlun-quote; a market other than `cna` is
//!   E4005;
//! - a kunlun-quote that does not know the kind (`unknown_kind`) is E4004 `not_available`, not
//!   retriable; a silent one is E6103 `no_answer`, an `error` answer E6103 `bad_answer`;
//! - `/metrics` counts the queries by outcome;
//! - `[quote_admin]` off: E4004 `not_available`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::quote::admin::{
    FetchCapacity, FetchRecent, FetchSettings, FetchStatus, FetchSymbol, QuoteAdminAnswer, QuoteAdminQuery,
    ERROR_DISABLED, ERROR_UNKNOWN_KIND, KIND_FETCH_STATUS,
};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// How the fake kunlun-quote answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The fetch status.
    Answer,
    /// `unknown_kind`, as a kunlun-quote that has only the calendar status answers.
    Old,
    /// Commits the query without a reply.
    Silent,
    /// An answer with the error `disabled`.
    Disabled,
}

/// The fake's state: what it answers and what it was asked.
struct FakeState {
    mode: Mode,
    asked: Vec<QuoteAdminQuery>,
}

/// kunlun-quote's K31 side.
struct FakeQuote {
    server: RedundantTcpServer,
    worker: tokio::task::JoinHandle<()>,
    st: Arc<Mutex<FakeState>>,
}

/// The status the fake answers: one order symbol and one lingering symbol, a finished round.
fn status() -> FetchStatus {
    FetchStatus {
        market: "cna".into(),
        as_of_us: 1_793_586_300_000_000,
        trading_day: 20261102,
        state: "open".into(),
        settings: FetchSettings {
            cycle_s: 300,
            bar_period_s: 300,
            settle_s: 30,
            min_interval_ms: 1_000,
            reserve_pct: 10,
            overflow: "stretch".into(),
            ..FetchSettings::default()
        },
        capacity: FetchCapacity {
            budget_ms: 270_000,
            symbols: 270,
            active: 2,
            effective_cycle_s: 300,
            ..FetchCapacity::default()
        },
        symbols: vec![
            FetchSymbol {
                symbol: "300750".into(),
                exchange: "szse".into(),
                active: true,
                tier: Some(5),
                lingering_until_us: Some(1_793_586_900_000_000),
                last_outcome: "ok".into(),
                last_source: "eastmoney".into(),
                ..FetchSymbol::default()
            },
            FetchSymbol {
                symbol: "600519".into(),
                exchange: "sse".into(),
                active: true,
                tier: Some(1),
                subscribers: vec!["gateway".into(), "order-cna".into()],
                last_outcome: "ok".into(),
                last_source: "eastmoney".into(),
                recent: vec![FetchRecent {
                    t_us: 1,
                    job: "round".into(),
                    source: "eastmoney".into(),
                    outcome: "ok".into(),
                    ms: 190,
                    late_ms: Some(0),
                    bar_lag_s: Some(30),
                }],
                ..FetchSymbol::default()
            },
        ],
        ..FetchStatus::default()
    }
}

impl FakeQuote {
    async fn start(addr: &str, mode: Mode) -> Self {
        let st = Arc::new(Mutex::new(FakeState {
            mode,
            asked: Vec::new(),
        }));
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(addr, tx, 1, 1, "quote   ").await.unwrap();
        let state = st.clone();
        let worker = tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let q = QuoteAdminQuery::decode(&p.payload).expect("a K31 query");
                let mode = {
                    let mut s = state.lock().unwrap();
                    s.asked.push(q.clone());
                    s.mode
                };
                let answer = match mode {
                    Mode::Answer => QuoteAdminAnswer::fetched(q.request_id, status()),
                    Mode::Old => QuoteAdminAnswer::failed(
                        q.request_id,
                        ERROR_UNKNOWN_KIND,
                        format!("kind {:?} is not served; known: calendar_status", q.kind),
                    ),
                    Mode::Silent => {
                        let _ = p.committer.commit(p.seq).await;
                        continue;
                    }
                    Mode::Disabled => {
                        QuoteAdminAnswer::failed(q.request_id, ERROR_DISABLED, "admin queries are turned off")
                    }
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &answer.encode().unwrap())
                    .await;
            }
        });
        Self { server, worker, st }
    }

    async fn stop(self) {
        self.server.shutdown().await;
        self.worker.abort();
    }

    fn set(&self, mode: Mode) {
        self.st.lock().unwrap().mode = mode;
    }

    fn asked(&self) -> Vec<QuoteAdminQuery> {
        self.st.lock().unwrap().asked.clone()
    }
}

fn quote_cfg(dir: &std::path::Path, data_addr: &str, quote_addr: &str) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.quote_admin.enabled = true;
    cfg.quote_admin.addr = quote_addr.to_string();
    cfg.quote_admin.timeout_ms = 500;
    cfg.quote_admin.retry_after_ms = 1_500;
    cfg.redundant_channel = load_from_toml_str(
        "[redundant_channel.overrides.system_store]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n\n\
         [redundant_channel.overrides.quote_admin]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n"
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

async fn wait_link(sys: &SystemHandle) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let (code, body) = http_get(sys.admin_addr.unwrap(), "/ready").await;
        assert_eq!(code, 200, "{body}");
        if serde_json::from_str::<Value>(&body).unwrap()["quote_admin"]["connected"] == json!(true) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-quote never connected"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fetch_status_comes_from_quote_for_admins_only() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, quote_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let quote = FakeQuote::start(&quote_addr, Mode::Answer).await;
    let sys = start(quote_cfg(dir.path(), &data_addr, &quote_addr)).await;
    wait_link(&sys).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    ok(admin.call("fund.create", Some("b-1"), json!({"code": "B001", "name": "One", "first_manager": {"kind": "new", "username": "mgr01", "password": "manager-pass-1"}})).await);
    let mut mgr = login(&sys, "mgr01", "manager-pass-1").await;
    ok(mgr
        .call(
            "session.change_password",
            Some("cp-1"),
            json!({"old_password": "manager-pass-1", "new_password": "manager-pass-2"}),
        )
        .await);

    // An admin reads the status as kunlun-quote answered it, with or without `market`.
    let read = ok(admin.call("quote.fetch_status", None, json!({"market": "cna"})).await);
    assert_eq!(serde_json::from_value::<FetchStatus>(read.clone()).unwrap(), status());
    assert_eq!(
        (
            read["round"].clone(),
            read["symbols"][0]["subscribers"].clone(),
            read["symbols"][1]["tier"].clone()
        ),
        (Value::Null, json!([]), json!(1))
    );
    assert_eq!(ok(admin.call("quote.fetch_status", None, json!({})).await), read);
    let asked = quote.asked();
    assert_eq!(asked.len(), 2);
    assert!(
        asked
            .iter()
            .all(|q| (q.client.as_str(), q.kind.as_str(), q.market.as_str()) == ("system", KIND_FETCH_STATUS, "cna")),
        "{asked:?}"
    );
    let audit = ok(admin
        .call("audit.list", None, json!({"op": "quote.fetch_status"}))
        .await);
    assert_eq!(audit["items"], json!([]), "reads are not audited");

    // A manager is refused before kunlun-quote is asked; another market breaks the parameters.
    let r = mgr.call("quote.fetch_status", None, json!({"market": "cna"})).await;
    assert_eq!(code(&r), 2300, "{:?}", r.error);
    let r = admin.call("quote.fetch_status", None, json!({"market": "fx"})).await;
    assert_eq!(code(&r), 4005, "{:?}", r.error);
    assert_eq!(quote.asked().len(), 2);

    // A kunlun-quote without the query: E4004, not retriable.
    quote.set(Mode::Old);
    let r = admin.call("quote.fetch_status", None, json!({})).await;
    let e = r.error.unwrap_or_else(|| panic!("expected E4004, got {:?}", r.result));
    assert_eq!(
        (e.code, e.retriable, e.reason.as_deref(), e.retry_after_ms),
        (4004, false, Some("not_available"), None),
        "{e:?}"
    );
    assert!(e.message.contains("unknown_kind"), "{}", e.message);
    // An `error` answer and a silent kunlun-quote: E6103, retriable.
    quote.set(Mode::Disabled);
    let r = admin.call("quote.fetch_status", None, json!({})).await;
    let e = r.error.unwrap();
    assert_eq!(
        (
            e.code,
            e.slug.as_str(),
            e.retriable,
            e.reason.as_deref(),
            e.retry_after_ms
        ),
        (6103, "quote_unavailable", true, Some("bad_answer"), Some(1_500)),
        "{e:?}"
    );
    quote.set(Mode::Silent);
    let began = std::time::Instant::now();
    let r = admin.call("quote.fetch_status", None, json!({})).await;
    let e = r.error.unwrap();
    assert_eq!(
        (e.code, e.retriable, e.reason.as_deref(), e.retry_after_ms),
        (6103, true, Some("no_answer"), Some(1_500)),
        "{e:?}"
    );
    assert!(
        began.elapsed() >= Duration::from_millis(400),
        "answered after the timeout: {:?}",
        began.elapsed()
    );
    quote.set(Mode::Answer);
    assert_eq!(
        ok(admin.call("quote.fetch_status", None, json!({})).await)["capacity"]["budget_ms"],
        270_000
    );

    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    for (result, n) in [("ok", 3), ("not_available", 1), ("bad_answer", 1), ("no_answer", 1)] {
        assert!(
            metrics.contains(&format!("system_quote_admin_queries_total{{result=\"{result}\"}} {n}")),
            "{result}: {metrics}"
        );
    }

    drop((admin, mgr));
    sys.shutdown().await;
    quote.stop().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_quote_link_the_fetch_status_is_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let sys = start(system_cfg(dir.path(), &data_addr)).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let r = admin.call("quote.fetch_status", None, json!({"market": "cna"})).await;
    assert_eq!(
        (code(&r), r.error.unwrap().reason),
        (4004, Some("not_available".into()))
    );
    drop(admin);
    sys.shutdown().await;
    data.stop().await;
}
