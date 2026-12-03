//! Helpers of the store and manager tests: free ports, kunlun-system configurations with short
//! timings, a real kunlun-data in the test process (its system store on SQLite), a fake K28
//! server whose answers a test controls, and a manager protocol client.

// Shared by several test crates; each uses a subset.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::BytesMut;
use kunlun_common::data_query::system::{
    AuditPage, PublicationAnswer, PublicationsPage, RiskBaselinePage, SystemQueryResult, SystemStatePage,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::{DirectoryPush, ViewDigests};
use kunlun_common::manager::event::Event;
use kunlun_common::manager::model::{AuditRow, PublicationRow, StoreMode};
use kunlun_common::manager::{LoginCredential, LoginRequest, Reply, Secret, MANAGER_PROTOCOL_VERSION};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::system_store::{
    CheckState, Committed, DataStoreMode, Durability, NasState, NotReady, OpenOk, OpenReply, Rejection, Row,
    StatusReply, StoreRequest, WriteReply,
};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_common::wire::client::{CodecError, Heartbeat};
use kunlun_common::wire::manager::{
    ManagerClientCodec, ManagerDownstream, ManagerLogin, ManagerRequest, ManagerUpstream, ResponseAssembler,
};
use kunlun_common::wire::relay::RelayHeader;
use kunlun_system::config::SystemConfig;
use kunlun_system::store::Store;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_util::codec::{Decoder, Encoder};

/// Patience of every wait.
pub const WAIT: Duration = Duration::from_secs(20);
/// Password of the first admin.
pub const ADMIN_PW: &str = "admin-password-1";

/// A free loopback address.
pub fn free_addr() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", l.local_addr().unwrap().port())
}

/// A cheap argon2id hash (tests only).
pub fn cheap_hash(pw: &str) -> String {
    kunlun_common::customer::hash_password_with(pw, argon2::Params::new(256, 1, 1, None).unwrap()).unwrap()
}

/// kunlun-system with the store on `data_addr`, the manager listener and the administration
/// interface on free ports, the first admin `admin` / [`ADMIN_PW`], short timings, no launcher.
pub fn system_cfg(dir: &Path, data_addr: &str) -> SystemConfig {
    let mut cfg = SystemConfig::default();
    cfg.system.bind = free_addr();
    cfg.system.data_dir = dir.join("system");
    cfg.system.schedule_check_interval_ms = 200;
    cfg.launcher.enabled = false;
    cfg.order_heartbeat.enabled = false;
    cfg.store.enabled = true;
    cfg.store.data_addr = data_addr.to_string();
    cfg.store.request_timeout_ms = 1_500;
    cfg.store.in_doubt_retry_ms = 200;
    cfg.store.open_retry_ms = 100;
    cfg.store.load_retry_ms = 200;
    cfg.store.status_poll_ms = 300;
    cfg.manager.enabled = true;
    cfg.manager.bind = "127.0.0.1:0".into();
    cfg.manager.password_hash_memory_kib = 256;
    cfg.manager.password_hash_iterations = 1;
    cfg.manager.lockout_ms = 60_000;
    cfg.admin_http.enabled = true;
    cfg.admin_http.bind = "127.0.0.1:0".into();
    cfg.bootstrap.admin_password_hash = cheap_hash(ADMIN_PW);
    cfg.redundant_channel = load_from_toml_str(
        "[redundant_channel.overrides.system_store]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n"
    ).unwrap();
    cfg.validate().unwrap();
    cfg
}

/// Waits until `store` is in `mode`.
pub async fn wait_mode(store: &Store, mode: StoreMode) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while store.mode().mode != mode {
        assert!(
            tokio::time::Instant::now() < deadline,
            "store mode is {:?} ({:?}), not {mode:?}",
            store.mode().mode,
            store.mode().reason
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until `f` holds.
pub async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---------------------------------------------------------------- real kunlun-data

/// kunlun-data running in the test process.
pub struct Data {
    stop: oneshot::Sender<()>,
    handle: tokio::task::JoinHandle<Result<kunlun_data::app::ShutdownReport, kunlun_data::app::DataError>>,
    /// Its listener (K11, K12, K28).
    pub addr: String,
}

impl Data {
    /// Starts kunlun-data on `addr` with its databases (SQLite) under `dir`, and waits until it is
    /// ready: its database migrated (tests also open the SQLite file directly) and its log
    /// pipeline running.
    pub async fn start(dir: &Path, addr: &str) -> Self {
        Self::start_with(dir, addr, |_| {}).await
    }

    /// [`Data::start`] with `tweak` applied to the configuration.
    pub async fn start_with(dir: &Path, addr: &str, tweak: impl FnOnce(&mut kunlun_data::config::DataConfig)) -> Self {
        let mut cfg = kunlun_data::config::DataConfig::default();
        cfg.data.data_dir = dir.join("data");
        cfg.data.metrics_interval_ms = 0;
        cfg.database.backend = kunlun_data::config::DbBackend::Sqlite;
        cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
        cfg.ingest.bind = addr.to_string();
        cfg.ingest.allowed_peers = vec!["127.0.0.1".parse().unwrap()];
        cfg.admin.bind = free_addr();
        cfg.shutdown.grace_ms = 2_000;
        tweak(&mut cfg);
        let admin: SocketAddr = cfg.admin.bind.parse().unwrap();
        let (stop, rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(kunlun_data::app::run(cfg, async move {
            let _ = rx.await;
        }));
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            assert!(!handle.is_finished(), "kunlun-data stopped while starting");
            if TcpStream::connect(admin).await.is_ok() && http_get(admin, "/ready").await.0 == 200 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "kunlun-data was not ready in time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self {
            stop,
            handle,
            addr: addr.to_string(),
        }
    }

    /// Stops it.
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = tokio::time::timeout(WAIT, self.handle).await;
    }
}

// ---------------------------------------------------------------- fake kunlun-data (K28 + K12)

/// What the fake K28 server holds and how it answers.
#[derive(Debug, Default)]
pub struct FakeState {
    /// Writer epoch.
    pub epoch: u64,
    /// Head sequence.
    pub head: u64,
    /// Committed write sets by uid.
    pub committed: HashMap<String, u64>,
    /// `open` answers `not_ready`.
    pub open_not_ready: bool,
    /// `system_state` answers `complete = false`.
    pub incomplete: bool,
    /// Writes are committed (or found duplicate) but answered this late.
    pub late_ms: Option<u64>,
    /// The next write is refused with this code.
    pub reject_next: Option<u32>,
    /// `status.last_check`.
    pub last_check: Option<CheckState>,
    /// Rows of upsert tables by key text.
    pub tables: BTreeMap<String, BTreeMap<String, Row>>,
    /// Audit rows.
    pub audit: Vec<Row>,
    /// Write requests seen (resends included).
    pub writes: usize,
    /// `open` requests seen.
    pub opens: usize,
    /// Stored `directory_publication` rows by generation (`open` reports the highest).
    pub publications: BTreeMap<u64, Row>,
    /// Inserted rows of append-only tables, in order.
    pub inserted: Vec<(String, Row)>,
    /// The next write set with an audit row of this `op` is committed but answered this late.
    pub late_once: Option<(String, u64)>,
    /// `write_set_uid` of every write request, resends included.
    pub write_uids: Vec<String>,
    /// The answer to `system_digest` (its `max_seq` is set to the head); unavailable when absent.
    pub digest: Option<kunlun_common::data_query::system::DigestAnswer>,
    /// The instrument master answered to `cna_instrument_days` and `cna_instruments`;
    /// unavailable when absent.
    pub instruments: Option<FakeInstruments>,
}

/// An instrument master of the fake: the stored days and the rows of its ready days (the same
/// rows for each).
#[derive(Debug, Clone, Default)]
pub struct FakeInstruments {
    /// Stored days.
    pub days: Vec<kunlun_common::instrument::InstrumentDay>,
    /// Rows in code order.
    pub rows: Vec<kunlun_common::instrument::InstrumentRow>,
}

impl FakeInstruments {
    fn days_answer(&self, request_id: u64) -> kunlun_common::data_query::instrument::InstrumentDays {
        let mut days = self.days.clone();
        days.sort_by_key(|d| std::cmp::Reverse(d.trading_day));
        kunlun_common::data_query::instrument::InstrumentDays::ok(request_id, days)
    }

    fn page(
        &self,
        q: &kunlun_common::data_query::instrument::InstrumentsQuery,
    ) -> kunlun_common::data_query::instrument::InstrumentsPage {
        use kunlun_common::data_query::instrument::{InstrumentsPage, InstrumentsResult, PageHead};
        use kunlun_common::instrument::DayStatus;
        let latest = self.days.iter().max_by_key(|d| d.trading_day);
        let ready = self
            .days
            .iter()
            .filter(|d| d.status == DayStatus::Ready && (q.trading_day == 0 || d.trading_day == q.trading_day))
            .max_by_key(|d| d.trading_day);
        let Some(day) = ready else {
            let mut p = InstrumentsPage::empty(
                q.request_id,
                InstrumentsResult::NotFound,
                None,
                &q.cursor,
                "no ready day matches",
            );
            p.latest_day = latest.map_or(0, |l| l.trading_day);
            p.latest_status = latest.map(|l| l.status);
            return p;
        };
        let head = PageHead::of(day, latest);
        if q.rev != 0 && q.rev != day.rev {
            return InstrumentsPage::empty(
                q.request_id,
                InstrumentsResult::Changed,
                Some(&head),
                "",
                "another revision",
            );
        }
        let limit = q.effective_limit(2_000);
        let rows = self
            .rows
            .iter()
            .filter(|r| r.symbol.as_str() > q.cursor.as_str())
            .take(limit as usize + 1)
            .cloned()
            .collect();
        InstrumentsPage::from_rows(q, &head, rows, limit)
    }
}

/// A K28/K12 server answering from [`FakeState`].
pub struct FakeData {
    server: RedundantTcpServer,
    worker: tokio::task::JoinHandle<()>,
    /// Its state.
    pub st: Arc<Mutex<FakeState>>,
}

impl FakeData {
    /// Serves `st` on `addr`.
    pub async fn start(addr: &str, st: Arc<Mutex<FakeState>>) -> Self {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(256);
        let server = RedundantTcpServer::bind(addr, tx, 1, 1, "data    ").await.unwrap();
        let state = st.clone();
        let worker = tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                answer(&state, p).await;
            }
        });
        Self { server, worker, st }
    }

    /// Stops serving (connections close).
    pub async fn stop(self) -> Arc<Mutex<FakeState>> {
        self.server.shutdown().await;
        self.worker.abort();
        self.st
    }

    /// Runs `f` on the state.
    pub fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
        f(&mut self.st.lock().unwrap())
    }
}

async fn answer(st: &Arc<Mutex<FakeState>>, p: InboundPayload) {
    let reply: Option<(Vec<u8>, Option<u64>)> = match p.payload.first() {
        Some(0x18) => StoreRequest::decode(&p.payload)
            .ok()
            .map(|r| store_answer(&mut st.lock().unwrap(), r)),
        Some(0x11) => DataQuery::decode(&p.payload)
            .ok()
            .map(|q| (query_answer(&st.lock().unwrap(), q), None)),
        _ => None,
    };
    match reply {
        Some((bytes, None)) => {
            let _ = p.committer.commit_with_reply(p.seq, STATUS_OK, &bytes).await;
        }
        Some((bytes, Some(ms))) => {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                let _ = p.committer.commit_with_reply(p.seq, STATUS_OK, &bytes).await;
            });
        }
        None => {
            let _ = p.committer.commit(p.seq).await;
        }
    }
}

fn store_answer(s: &mut FakeState, req: StoreRequest) -> (Vec<u8>, Option<u64>) {
    match req {
        StoreRequest::Open(_) => {
            s.opens += 1;
            let r = if s.open_not_ready {
                OpenReply::NotReady(NotReady {
                    detail: "opening the fake store".into(),
                })
            } else {
                s.epoch += 1;
                let publication_head = s.publications.keys().next_back().copied().unwrap_or(0);
                OpenReply::Ok(OpenOk {
                    epoch: s.epoch,
                    head_seq: s.head,
                    last_write_set_uid: None,
                    publication_head,
                    mode: DataStoreMode::Sqlite,
                    nas: NasState::None,
                    schema_version: kunlun_system_schema::SCHEMA_VERSION,
                })
            };
            (r.encode().unwrap(), None)
        }
        StoreRequest::Write(ws) => {
            s.writes += 1;
            s.write_uids.push(ws.write_set_uid.clone());
            let audits_op = |op: &str| {
                ws.inserts
                    .get("audit_log")
                    .is_some_and(|rows| rows.iter().any(|r| r["op"] == op))
            };
            let late_now = match &s.late_once {
                Some((op, ms)) if audits_op(op) => Some(*ms),
                _ => None,
            };
            if late_now.is_some() {
                s.late_once = None;
            }
            let c = |head| Committed {
                durable: Durability::Sqlite,
                head_seq: head,
            };
            let r = if s.committed.contains_key(&ws.write_set_uid) {
                WriteReply::Duplicate(c(s.head))
            } else if let Some(code) = s.reject_next.take() {
                WriteReply::Rejected(Rejection {
                    code,
                    reason: "refused by the test".into(),
                })
            } else if ws.epoch != s.epoch {
                WriteReply::Rejected(Rejection {
                    code: 9201,
                    reason: format!("epoch {} is not {}", ws.epoch, s.epoch),
                })
            } else if ws.prev_seq != s.head {
                WriteReply::Rejected(Rejection {
                    code: 9202,
                    reason: format!("prev_seq {} is not head {}", ws.prev_seq, s.head),
                })
            } else {
                for (t, rows) in &ws.upserts {
                    let table = kunlun_system_schema::table(t).unwrap();
                    for r in rows {
                        s.tables
                            .entry(t.clone())
                            .or_default()
                            .insert(table.key_text(r).unwrap(), r.clone());
                    }
                }
                for (t, rows) in &ws.deletes {
                    let table = kunlun_system_schema::table(t).unwrap();
                    for r in rows {
                        s.tables
                            .entry(t.clone())
                            .or_default()
                            .remove(&table.key_text(r).unwrap());
                    }
                }
                s.audit.extend(ws.inserts.get("audit_log").cloned().unwrap_or_default());
                for (t, rows) in &ws.inserts {
                    for r in rows {
                        s.inserted.push((t.clone(), r.clone()));
                        if t == "directory_publication" {
                            s.publications.insert(r["generation"].as_u64().unwrap(), r.clone());
                        }
                    }
                }
                s.head = ws.seq_to;
                s.committed.insert(ws.write_set_uid.clone(), ws.seq_to);
                WriteReply::Committed(c(s.head))
            };
            let late = if matches!(r, WriteReply::Committed(_) | WriteReply::Duplicate(_)) {
                late_now.or(s.late_ms)
            } else {
                None
            };
            (r.encode().unwrap(), late)
        }
        StoreRequest::Status => {
            let r = StatusReply {
                mode: DataStoreMode::Sqlite,
                nas: NasState::None,
                epoch: s.epoch,
                head_seq: s.head,
                buffer_rows: 0,
                buffer_oldest_us: None,
                last_replay_us: None,
                replayed_to_seq: None,
                last_check: s.last_check,
            };
            (r.encode().unwrap(), None)
        }
    }
}

fn query_answer(s: &FakeState, q: DataQuery) -> Vec<u8> {
    match q {
        DataQuery::SystemState(q) => {
            let rows: Vec<Row> = s
                .tables
                .get(&q.table)
                .map(|t| t.values().cloned().collect())
                .unwrap_or_default();
            let page = SystemStatePage {
                request_id: q.request_id,
                result: SystemQueryResult::Ok,
                table: q.table,
                rows,
                next_cursor: None,
                has_more: false,
                complete: !s.incomplete,
                as_of_seq: s.head,
                detail: String::new(),
            };
            serde_json::to_vec(&page).unwrap()
        }
        DataQuery::SystemAudit(q) => {
            let mut rows: Vec<AuditRow> = s
                .audit
                .iter()
                .filter(|r| q.from_us.is_none_or(|f| r["ts_us"].as_i64().unwrap_or(0) >= f))
                .map(|r| serde_json::from_value(Value::Object(r.clone())).unwrap())
                .filter(|r: &AuditRow| match &q.funds {
                    kunlun_common::position::FundScope::All => true,
                    kunlun_common::position::FundScope::Only(l) => r.fund_code.as_ref().is_some_and(|b| l.contains(b)),
                })
                .collect();
            rows.reverse();
            serde_json::to_vec(&AuditPage {
                request_id: q.request_id,
                result: SystemQueryResult::Ok,
                rows,
                next_cursor: None,
                has_more: false,
                detail: String::new(),
            })
            .unwrap()
        }
        DataQuery::SystemPublication(q) => {
            let answer = match s.publications.get(&q.generation) {
                Some(row) => PublicationAnswer {
                    request_id: q.request_id,
                    result: SystemQueryResult::Ok,
                    publication: Some(publication_row(row)),
                    pushes: q
                        .views
                        .iter()
                        .map(|v| {
                            serde_json::from_value::<DirectoryPush>(row[&format!("payload_{}", v.as_str())].clone())
                                .unwrap()
                        })
                        .collect(),
                    acks: Vec::new(),
                    detail: String::new(),
                },
                None => PublicationAnswer {
                    request_id: q.request_id,
                    result: SystemQueryResult::NotFound,
                    publication: None,
                    pushes: Vec::new(),
                    acks: Vec::new(),
                    detail: String::new(),
                },
            };
            serde_json::to_vec(&answer).unwrap()
        }
        DataQuery::SystemPublications(q) => {
            let rows: Vec<PublicationRow> = s.publications.values().rev().map(publication_row).collect();
            serde_json::to_vec(&PublicationsPage {
                request_id: q.request_id,
                result: SystemQueryResult::Ok,
                rows,
                next_cursor: None,
                has_more: false,
                detail: String::new(),
            })
            .unwrap()
        }
        DataQuery::SystemRiskBaseline(q) => {
            let rows: Vec<Row> = s
                .tables
                .get("risk_baseline")
                .map(|t| t.values().cloned().collect())
                .unwrap_or_default();
            let newest = rows.iter().filter_map(|r| r["day"].as_str()).max().map(str::to_string);
            let day = q.day.map(|d| d.to_string()).or(newest);
            let rows: Vec<Row> = rows
                .into_iter()
                .filter(|r| r["day"].as_str() == day.as_deref())
                .collect();
            let page = RiskBaselinePage {
                request_id: q.request_id,
                result: SystemQueryResult::Ok,
                day: day.and_then(|d| d.parse().ok()),
                rows,
                next_cursor: None,
                has_more: false,
                complete: !s.incomplete,
                detail: String::new(),
            };
            serde_json::to_vec(&page).unwrap()
        }
        DataQuery::CnaInstrumentDays(q) => {
            let answer = match &s.instruments {
                Some(m) => m.days_answer(q.request_id),
                None => kunlun_common::data_query::instrument::InstrumentDays::empty(
                    q.request_id,
                    kunlun_common::data_query::instrument::InstrumentsResult::Unavailable,
                    "no instrument store is configured",
                ),
            };
            serde_json::to_vec(&answer).unwrap()
        }
        DataQuery::CnaInstruments(q) => {
            let page = match &s.instruments {
                Some(m) => m.page(&q),
                None => kunlun_common::data_query::instrument::InstrumentsPage::empty(
                    q.request_id,
                    kunlun_common::data_query::instrument::InstrumentsResult::Unavailable,
                    None,
                    &q.cursor,
                    "no instrument store is configured",
                ),
            };
            serde_json::to_vec(&page).unwrap()
        }
        DataQuery::SystemDigest(q) if s.digest.is_some() => {
            let mut d = s.digest.clone().unwrap();
            d.request_id = q.request_id;
            d.max_seq = s.head;
            serde_json::to_vec(&d).unwrap()
        }
        other => serde_json::to_vec(
            &json!({"request_id": other.request_id(), "result": "unavailable", "detail": "not served by the fake"}),
        )
        .unwrap(),
    }
}

fn publication_row(r: &Row) -> PublicationRow {
    PublicationRow {
        generation: r["generation"].as_u64().unwrap(),
        published_us: r["published_us"].as_i64().unwrap(),
        reason: serde_json::from_value(r["reason"].clone()).unwrap(),
        actor_user_id: r["actor_user_id"].as_u64(),
        ledger_hwm: r["ledger_hwm"].as_u64().unwrap_or(0),
        account_count: r["account_count"].as_u64().unwrap_or(0),
        digests: ViewDigests {
            auth: r["digest_auth"].as_str().unwrap().to_string(),
            trading: r["digest_trading"].as_str().unwrap().to_string(),
            funding: r["digest_funding"].as_str().unwrap().to_string(),
        },
        base_generation: r["base_generation"].as_u64(),
        pending_replay: false,
    }
}

// ---------------------------------------------------------------- manager client

/// A manager protocol client over a direct (or relayed) TCP connection.
pub struct Client {
    stream: TcpStream,
    buf: BytesMut,
    next: u32,
    asm: ResponseAssembler,
    /// Events received so far.
    pub events: Vec<Event>,
    /// `0xB0` frames of the last answer.
    pub last_frames: usize,
}

impl Client {
    /// A direct connection to the manager listener.
    pub async fn connect(addr: SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).await.unwrap();
        Self {
            stream,
            buf: BytesMut::new(),
            next: 1,
            asm: ResponseAssembler::default(),
            events: Vec::new(),
            last_frames: 0,
        }
    }

    /// A connection that first sends the gateway's relay header for `client_ip`.
    pub async fn connect_relayed(addr: SocketAddr, client_ip: IpAddr) -> Self {
        let mut c = Self::connect(addr).await;
        let h = RelayHeader {
            client_ip,
            client_port: 50_000,
            accept_ts_ms: 1,
        };
        c.stream.write_all(&h.encode()).await.unwrap();
        c
    }

    /// Sends one message.
    pub async fn send(&mut self, msg: &ManagerUpstream) {
        let mut out = BytesMut::new();
        ManagerClientCodec.encode(msg, &mut out).unwrap();
        self.stream.write_all(&out).await.unwrap();
    }

    /// The next message; `None` when the connection closed.
    pub async fn recv(&mut self) -> Option<ManagerDownstream> {
        loop {
            match ManagerClientCodec.decode(&mut self.buf) {
                Ok(Some(m)) => return Some(m),
                Ok(None) => {}
                Err(CodecError::Io(_) | CodecError::Wire(_)) => return None,
            }
            let n = tokio::time::timeout(WAIT, self.stream.read_buf(&mut self.buf))
                .await
                .expect("no answer from kunlun-system")
                .ok()?;
            if n == 0 {
                return None;
            }
        }
    }

    async fn login_with(&mut self, credential: LoginCredential) -> Reply<Value> {
        let req = LoginRequest {
            credential,
            protocol_version: MANAGER_PROTOCOL_VERSION,
            client_version: Some("test".into()),
        };
        self.send(&ManagerUpstream::Login(ManagerLogin {
            json: req.encode().unwrap().into(),
        }))
        .await;
        loop {
            match self
                .recv()
                .await
                .expect("the connection closed before the login answer")
            {
                ManagerDownstream::LoginResponse(r) => {
                    let reply = Reply::<Value>::decode(&r.json).unwrap();
                    assert_eq!(r.status, reply.status());
                    return reply;
                }
                ManagerDownstream::Event(e) => self.events.push(Event::decode(&e.json).unwrap()),
                _ => {}
            }
        }
    }

    /// Password login.
    pub async fn login(&mut self, username: &str, password: &str) -> Reply<Value> {
        self.login_with(LoginCredential::Password {
            username: username.into(),
            password: Secret::new(password),
        })
        .await
    }

    /// Resume-token login.
    pub async fn resume(&mut self, token: &str) -> Reply<Value> {
        self.login_with(LoginCredential::Resume {
            token: Secret::new(token),
        })
        .await
    }

    /// One call; `rid` is the idempotency key of a write.
    pub async fn call(&mut self, op: &str, rid: Option<&str>, params: Value) -> Reply<Value> {
        let mut body = json!({ "op": op, "params": params });
        if let Some(r) = rid {
            body["request_id"] = json!(r);
        }
        let id = self.next;
        self.next += 1;
        self.send(&ManagerUpstream::Request(ManagerRequest::new(
            id,
            serde_json::to_vec(&body).unwrap(),
        )))
        .await;
        self.last_frames = 0;
        loop {
            match self
                .recv()
                .await
                .unwrap_or_else(|| panic!("the connection closed before the answer to {op}"))
            {
                ManagerDownstream::Response(f) if f.request_id == id => {
                    self.last_frames += 1;
                    if let Some(done) = self.asm.push(f).unwrap() {
                        let reply = Reply::<Value>::decode(&done.json).unwrap();
                        assert_eq!(done.status, reply.status(), "{op}");
                        return reply;
                    }
                }
                ManagerDownstream::Event(e) => self.events.push(Event::decode(&e.json).unwrap()),
                _ => {}
            }
        }
    }

    /// A heartbeat and its echo.
    pub async fn heartbeat(&mut self) -> bool {
        self.send(&ManagerUpstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
        loop {
            match self.recv().await {
                Some(ManagerDownstream::Heartbeat(_)) => return true,
                Some(ManagerDownstream::Event(e)) => self.events.push(Event::decode(&e.json).unwrap()),
                Some(_) => {}
                None => return false,
            }
        }
    }

    /// Reads until the server closes the connection, collecting events.
    pub async fn until_closed(&mut self) {
        while let Some(m) = self.recv().await {
            if let ManagerDownstream::Event(e) = m {
                self.events.push(Event::decode(&e.json).unwrap());
            }
        }
    }
}

/// The result of an answer that must be a success.
pub fn ok(r: Reply<Value>) -> Value {
    match (r.result, r.error) {
        (Some(v), None) => v,
        (_, e) => panic!("expected a result, got {e:?}"),
    }
}

/// The error code of an answer that must be a failure.
pub fn code(r: &Reply<Value>) -> u32 {
    r.error
        .as_ref()
        .unwrap_or_else(|| panic!("expected an error, got {:?}", r.result))
        .code
}

// ---------------------------------------------------------------- directory consumers

/// Records every push a test consumer applies.
#[derive(Default)]
pub struct ViewSink(pub Mutex<Vec<DirectoryPush>>);

impl kunlun_common::directory::consumer::ApplyView for ViewSink {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<kunlun_common::directory::TxnResult>, String> {
        self.0.lock().unwrap().push(push.clone());
        Ok(Vec::new())
    }
}

impl ViewSink {
    /// Generations applied, in order.
    pub fn generations(&self) -> Vec<u64> {
        self.0.lock().unwrap().iter().map(|p| p.manifest.generation).collect()
    }

    /// The newest push applied.
    pub fn last(&self) -> Option<DirectoryPush> {
        self.0.lock().unwrap().last().cloned()
    }
}

/// A consumer of `view` as `service` (dispatch, account, position) on the system listener
/// `bind`, its last-applied file under `dir`.
pub fn view_consumer(
    dir: &Path,
    bind: &str,
    service: &str,
    view: kunlun_common::directory::DirectoryView,
) -> (
    Arc<ViewSink>,
    Arc<kunlun_common::directory::consumer::ViewConsumer>,
    tokio::task::JoinHandle<()>,
) {
    use kunlun_common::directory::consumer::{self, ConsumerSettings, ViewConsumer};
    let resolved = load_from_toml_str("[redundant_channel.overrides.system]\nslot_count = 1\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n")
        .unwrap()
        .resolve("system");
    let short = service.trim_start_matches("kunlun-");
    let client =
        kunlun_common::system_redundant_client::SystemClient::spawn(bind.to_string(), short.to_string(), resolved);
    let sink = Arc::new(ViewSink::default());
    let settings = ConsumerSettings {
        service: service.into(),
        view,
        last_applied: dir.join(short).join(format!("directory-{}.json", view.as_str())),
        request_timeout: Duration::from_secs(2),
        retry_interval: Duration::from_millis(100),
    };
    let c = ViewConsumer::new(settings, sink.clone());
    let task = consumer::spawn(client, c.clone());
    (sink, c, task)
}

/// `POST path` with a JSON body on `addr`: status code and body.
pub async fn http_post(addr: SocketAddr, path: &str, body: &Value) -> (u16, Value) {
    let text = body.to_string();
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("POST {path} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}", text.len()).as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(WAIT, s.read_to_end(&mut out))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let code = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (code, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

/// `GET path` on `addr`: status code and body.
pub async fn http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(WAIT, s.read_to_end(&mut out))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let code = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (code, body)
}
