//! `calendar.status` with a real kunlun-data (its system store on SQLite) and a fake kunlun-quote
//! answering K31 (`0x1A`) on its own listener:
//!
//! - admins and managers read the same status, as kunlun-quote answered it; every query names the
//!   client `system`, the kind `calendar_status` and the market `cna`; nothing is audited;
//! - each failure is E6103 (retriable, `retry_after_ms`) with its reason: kunlun-quote stopped
//!   (`not_connected`), silent (`no_answer`), a version without admin queries answering
//!   `STATUS_ERR` (`unsupported`), an unreadable answer or an `error` answer (`bad_answer`);
//! - back again on the same address it answers again; kunlun-data down does not matter;
//! - `/ready` reports the link without it deciding readiness, `/metrics` counts the queries;
//! - `[quote_admin]` off: E4004 `not_available`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDate;
use common::*;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::quote::admin::{
    AlertView, CalendarStatus, QuoteAdminAnswer, QuoteAdminQuery, YearState, YearStatus, ERROR_DISABLED,
};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// How the fake kunlun-quote answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The status.
    Answer,
    /// Commits the query without a reply.
    Silent,
    /// `STATUS_ERR`, as a kunlun-quote without admin queries answers `0x1A`.
    Refuse,
    /// Status OK with bytes that are no answer.
    Garbage,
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

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// The status the fake answers: 2026 applied from the SSE notice, 2027 not published yet with
/// 1 January provisionally closed, one alert.
fn status() -> CalendarStatus {
    CalendarStatus {
        market: "cna".into(),
        as_of_us: 1_796_311_800_000_000,
        enabled: true,
        calendar_version: 3,
        sha256: format!("sha256:{}", "ab".repeat(32)),
        version_applied_us: 1_795_081_800_000_000,
        years: vec![
            YearStatus {
                year: 2026,
                state: YearState::Applied,
                revision: Some(2),
                source: Some("sse".into()),
                decided_by: Some("auto".into()),
                applied_us: Some(1_795_081_800_000_000),
                holiday_count: Some(19),
                cross_check: Some("szse_match".into()),
                replaced_source: Some("file".into()),
                ..YearStatus::default()
            },
            YearStatus {
                year: 2027,
                state: YearState::Missing,
                provisional: vec![d(2027, 1, 1)],
                ..YearStatus::default()
            },
        ],
        next_run_us: Some(1_796_823_000_000_000),
        alerts: vec![AlertView {
            event: "calendar.next_year.missing".into(),
            level: "warn".into(),
            since_us: 1_796_000_000_000_000,
            detail: "2027".into(),
        }],
        upcoming_holidays: vec![d(2027, 1, 1)],
        ..CalendarStatus::default()
    }
}

impl FakeQuote {
    async fn start(addr: &str, st: Arc<Mutex<FakeState>>) -> Self {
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
                let (code, bytes) = match mode {
                    Mode::Answer => (
                        STATUS_OK,
                        QuoteAdminAnswer::ok(q.request_id, status()).encode().unwrap(),
                    ),
                    Mode::Silent => {
                        let _ = p.committer.commit(p.seq).await;
                        continue;
                    }
                    Mode::Refuse => (
                        STATUS_ERR,
                        b"payload kind Some(26) is not served by the quote service".to_vec(),
                    ),
                    Mode::Garbage => (STATUS_OK, b"<html>busy</html>".to_vec()),
                    Mode::Disabled => (
                        STATUS_OK,
                        QuoteAdminAnswer::failed(q.request_id, ERROR_DISABLED, "admin queries are turned off")
                            .encode()
                            .unwrap(),
                    ),
                };
                let _ = p.committer.commit_with_reply(p.seq, code, &bytes).await;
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

    fn asked(&self) -> Vec<QuoteAdminQuery> {
        self.st.lock().unwrap().asked.clone()
    }
}

fn calendar_cfg(dir: &std::path::Path, data_addr: &str, quote_addr: &str) -> SystemConfig {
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

async fn ready(sys: &SystemHandle) -> Value {
    let (code, body) = http_get(sys.admin_addr.unwrap(), "/ready").await;
    assert_eq!(code, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn wait_link(sys: &SystemHandle, connected: bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while ready(sys).await["quote_admin"]["connected"] != json!(connected) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-quote never became connected={connected}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The E6103 of `calendar.status`: its reason and message, after checking the shape every E6103
/// shares.
async fn e6103(c: &mut Client) -> (String, String) {
    let r = c.call("calendar.status", None, json!({})).await;
    let e = r.error.unwrap_or_else(|| panic!("expected E6103, got {:?}", r.result));
    assert_eq!(
        (
            e.code,
            e.slug.as_str(),
            e.retriable,
            e.retry_after_ms,
            e.request_id.as_deref()
        ),
        (6103, "quote_unavailable", true, Some(1_500), None),
        "{e:?}"
    );
    (e.reason.unwrap_or_default(), e.message)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_calendar_status_comes_from_quote_for_admins_and_managers() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, quote_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let st = Arc::new(Mutex::new(FakeState {
        mode: Mode::Answer,
        asked: Vec::new(),
    }));
    let quote = FakeQuote::start(&quote_addr, st).await;
    let sys = start(calendar_cfg(dir.path(), &data_addr, &quote_addr)).await;
    wait_link(&sys, true).await;
    let r = ready(&sys).await;
    assert_eq!(
        (
            r["ready"].clone(),
            r["quote_admin"]["enabled"].clone(),
            r["quote_admin"]["addr"].clone()
        ),
        (json!(true), json!(true), json!(quote_addr))
    );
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

    // Admins and managers read the same status, as kunlun-quote answered it.
    let mine = ok(admin.call("calendar.status", None, json!({})).await);
    let theirs = ok(mgr.call("calendar.status", None, json!({})).await);
    assert_eq!(mine, theirs);
    let read: CalendarStatus = serde_json::from_value(mine.clone()).unwrap();
    assert_eq!(read, status());
    assert_eq!(
        (
            mine["years"][1]["state"].clone(),
            mine["years"][1]["provisional"].clone()
        ),
        (json!("missing"), json!(["2027-01-01"]))
    );
    assert_eq!(
        (mine["retry"].clone(), mine["alerts"][0]["event"].clone()),
        (Value::Null, json!("calendar.next_year.missing"))
    );
    let asked = quote.asked();
    assert_eq!(asked.len(), 2);
    assert!(
        asked
            .iter()
            .all(|q| (q.client.as_str(), q.kind.as_str(), q.market.as_str()) == ("system", "calendar_status", "cna")),
        "{asked:?}"
    );
    assert!(asked[0].request_id < asked[1].request_id, "{asked:?}");
    let audit = ok(admin.call("audit.list", None, json!({"op": "calendar.status"})).await);
    assert_eq!(audit["items"], json!([]), "reads are not audited");

    // Every failure is E6103 with its reason.
    quote.set(Mode::Disabled);
    let (reason, message) = e6103(&mut mgr).await;
    assert_eq!(reason, "bad_answer");
    assert!(
        message.contains("kunlun-quote answered disabled: admin queries are turned off"),
        "{message}"
    );
    quote.set(Mode::Garbage);
    assert_eq!(e6103(&mut admin).await.0, "bad_answer");
    quote.set(Mode::Refuse);
    let (reason, message) = e6103(&mut admin).await;
    assert_eq!(reason, "unsupported");
    assert!(message.contains("is not served by the quote service"), "{message}");
    quote.set(Mode::Silent);
    let began = std::time::Instant::now();
    assert_eq!(e6103(&mut mgr).await.0, "no_answer");
    assert!(
        began.elapsed() >= Duration::from_millis(400),
        "answered after the timeout: {:?}",
        began.elapsed()
    );
    quote.set(Mode::Answer);
    assert_eq!(
        ok(mgr.call("calendar.status", None, json!({})).await)["calendar_version"],
        3
    );

    // kunlun-quote stopped: E6103 at once, kunlun-system stays ready; back on the same address:
    // answered again.
    let st = quote.stop().await;
    wait_link(&sys, false).await;
    let began = std::time::Instant::now();
    assert_eq!(e6103(&mut admin).await.0, "not_connected");
    assert!(began.elapsed() < Duration::from_millis(400), "{:?}", began.elapsed());
    let r = ready(&sys).await;
    assert_eq!(
        (r["ready"].clone(), r["quote_admin"]["connected"].clone()),
        (json!(true), json!(false))
    );
    let quote = FakeQuote::start(&quote_addr, st).await;
    wait_link(&sys, true).await;
    assert_eq!(
        ok(admin.call("calendar.status", None, json!({})).await)["sha256"],
        json!(status().sha256)
    );

    let metrics = http_get(sys.admin_addr.unwrap(), "/metrics").await.1;
    for (result, n) in [
        ("ok", 4),
        ("not_connected", 1),
        ("no_answer", 1),
        ("unsupported", 1),
        ("bad_answer", 2),
    ] {
        assert!(
            metrics.contains(&format!("system_quote_admin_queries_total{{result=\"{result}\"}} {n}")),
            "{result}: {metrics}"
        );
    }

    // kunlun-data down: the status still comes from kunlun-quote.
    data.stop().await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::DataUnavailable).await;
    assert_eq!(
        ok(mgr.call("calendar.status", None, json!({})).await)["calendar_version"],
        3
    );

    drop((admin, mgr));
    sys.shutdown().await;
    quote.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_quote_link_the_calendar_status_is_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let sys = start(system_cfg(dir.path(), &data_addr)).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let r = admin.call("calendar.status", None, json!({})).await;
    assert_eq!(
        (code(&r), r.error.unwrap().reason),
        (4004, Some("not_available".into()))
    );
    assert_eq!(ready(&sys).await["quote_admin"], json!({"enabled": false}));
    drop(admin);
    sys.shutdown().await;
    data.stop().await;
}
