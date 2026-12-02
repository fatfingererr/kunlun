//! Write sets, stores and helpers shared by the system store tests (`system_store.rs` on SQLite,
//! `mysql.rs` against a real server).
//!
//! The rows follow the worked example of the system domain: funds `B001` and `B002`, the
//! admin (user 1) and the manager `mgr01` (user 2) assigned to both, one account, a cash
//! funding of `B001` (10,000,000.00 CNY) and a share funding of `B002` (3,000,000 × 600519 at
//! 1500.00) with their events, balanced postings and lot movement, audit rows, and directory
//! publication 1 with one acknowledgment. [`fourth`] adds an allocation of shares at a cost basis
//! with the bank transfer PnL on its applied event.

// Shared by several test crates; each uses a subset.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::customer::AccountStatus;
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::{AuthEntry, DirectoryPush, PublicationHeader, PublishReason, ViewData};
use kunlun_common::system_store::{
    DataStoreMode, OpenOk, OpenReply, OpenRequest, Row, StatusReply, StoreRequest, WriteReply, WriteSet,
};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_data::config::{DatabaseConfig, DbBackend};
use kunlun_data::metrics::DataMetrics;
use kunlun_data::system_store::{Backing, SystemStore, SystemStoreRuntime, SystemStoreSettings};
use kunlun_db::buffer::{BufferDb, Primary};
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DbTarget, SqliteLocation, SYSTEM_DB};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

/// The two funds.
pub const B1: &str = "B001";
/// The second fund.
pub const B2: &str = "B002";
/// The account of `B001`.
pub const ACCOUNT: &str = "B0010000001";

/// A ULID for test object `n` (all digits after a fixed prefix).
pub fn uid(n: u64) -> String {
    format!("01JE{n:022}")
}

/// Write set uid `n`.
pub fn ws_uid(n: u64) -> String {
    uid(1_000 + n)
}

/// Transaction uid `n`.
pub fn txn_uid(n: u64) -> String {
    uid(2_000 + n)
}

/// Event uid `n`.
pub fn event_uid(n: u64) -> String {
    uid(3_000 + n)
}

/// Posting uid `n`.
pub fn posting_uid(n: u64) -> String {
    uid(4_000 + n)
}

/// Lot movement uid `n`.
pub fn lot_uid(n: u64) -> String {
    uid(5_000 + n)
}

/// Audit uid `n`.
pub fn audit_uid(n: u64) -> String {
    uid(6_000 + n)
}

/// Acknowledgment uid `n`.
pub fn ack_uid(n: u64) -> String {
    uid(7_000 + n)
}

/// A row from a JSON object.
pub fn row(v: Value) -> Row {
    v.as_object().expect("an object").clone()
}

/// Rows by table.
pub type Parts = Vec<(&'static str, Vec<Row>)>;

fn parts(p: Parts) -> BTreeMap<String, Vec<Row>> {
    let mut out: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for (t, rows) in p {
        out.entry(t.to_string()).or_default().extend(rows);
    }
    out
}

/// A write set `n` of `epoch` following `prev_seq` over `seqs` sequence numbers.
pub fn write_set(
    n: u64,
    epoch: u64,
    prev_seq: u64,
    seqs: u64,
    inserts: Parts,
    upserts: Parts,
    deletes: Parts,
) -> WriteSet {
    WriteSet {
        epoch,
        write_set_uid: ws_uid(n),
        prev_seq,
        seq_from: prev_seq + 1,
        seq_to: prev_seq + seqs,
        inserts: parts(inserts),
        upserts: parts(upserts),
        deletes: parts(deletes),
    }
}

/// A fund row.
pub fn fund(code: &str, next_seq: i64) -> Row {
    row(
        json!({"code": code, "name": format!("Fund {code}"), "status": "active", "next_account_seq": next_seq, "risk_defaults": {"max_order": 100},
               "created_us": 1, "created_by": 1, "updated_us": 1, "version": 1}),
    )
}

/// A user row.
pub fn user(id: i64, username: &str, role: &str) -> Row {
    row(
        json!({"id": id, "username": username, "display_name": username.to_uppercase(), "role": role, "status": "active",
               "password_hash": "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA", "must_change_password": id != 1, "failed_logins": 0,
               "created_us": 1, "updated_us": 1, "version": 1}),
    )
}

/// An assignment of `user` to `code`.
pub fn assign(user: i64, code: &str) -> Row {
    row(json!({"user_id": user, "fund_code": code, "granted_us": 1, "granted_by": 1}))
}

/// The account row at `version`.
pub fn account(version: i64, status: &str) -> Row {
    row(
        json!({"full_account": ACCOUNT, "fund_code": B1, "seq": 1, "name": "Client one", "status": status, "markets": ["cna"],
               "password_hash": null, "must_change_password": true, "dma": null, "risk": null, "created_us": 1, "created_by": 2,
               "updated_us": version, "version": version}),
    )
}

#[allow(clippy::too_many_arguments)]
fn txn(n: u64, seq: i64, kind: &str, code: &str, from: &str, to: &str, asset: Value, extra: Value, ws: u64) -> Row {
    let mut r = row(
        json!({"txn_uid": txn_uid(n), "txn_seq": seq, "kind": kind, "zeroing": false, "fund_code": code,
                           "from_holder": from, "to_holder": to, "actor_user_id": 1, "actor_username": "admin", "actor_role": "admin",
                           "request_id": format!("r-{n}"), "reason": "", "write_set_uid": ws_uid(ws), "created_us": 100 + seq}),
    );
    r.extend(row(asset));
    r.extend(row(extra));
    r
}

fn event(n: u64, txn: u64, seq: i64, from: &str, to: &str, kind: &str, ws: u64) -> Row {
    row(
        json!({"event_uid": event_uid(n), "event_seq": seq, "txn_uid": txn_uid(txn), "state_from": from, "state_to": to, "event_kind": kind,
               "source": "manager_app", "actor_user_id": 1, "actor_role": "admin", "write_set_uid": ws_uid(ws), "ts_us": 1_000 + seq}),
    )
}

#[allow(clippy::too_many_arguments)]
fn posting(
    n: u64,
    ev: u64,
    txn: u64,
    seq: i64,
    holder: &str,
    bucket: &str,
    code: &str,
    asset: Value,
    minor: Option<i64>,
    qty: Option<i64>,
) -> Row {
    let mut r = row(
        json!({"posting_uid": posting_uid(n), "posting_seq": seq, "event_uid": event_uid(ev), "txn_uid": txn_uid(txn),
                           "holder": holder, "bucket": bucket, "fund_code": code, "delta_minor": minor, "delta_qty": qty, "ts_us": 1_000 + seq}),
    );
    r.extend(row(asset));
    r
}

/// Cash in CNY.
pub fn cny() -> Value {
    json!({"asset_kind": "cash", "ccy": "CNY"})
}

/// Shares of 600519.
pub fn moutai() -> Value {
    json!({"asset_kind": "stock", "market": "cna", "symbol": "600519"})
}

/// An audit row.
pub fn audit(n: u64, seq: i64, code: Option<&str>, op: &str) -> Row {
    row(
        json!({"audit_uid": audit_uid(n), "audit_seq": seq, "ts_us": 2_000 + seq, "fund_code": code, "actor_user_id": 1, "actor_role": "admin",
               "op": op, "target": format!("op:{n}"), "request_id": format!("r-a{n}"), "before": {"status": "active"},
               "after": {"status": "suspended", "version": 2}, "result": "ok", "detail": null}),
    )
}

/// The push of the `auth` view of publication `generation`.
pub fn auth_push(generation: u64) -> DirectoryPush {
    let header = PublicationHeader {
        generation,
        published_us: 5_000,
        reason: PublishReason::Scheduled,
        base_generation: None,
        ledger_hwm: 2,
        effective_days: BTreeMap::new(),
    };
    DirectoryPush::build(
        header,
        ViewData::Auth(vec![AuthEntry {
            full_account: ACCOUNT.parse().unwrap(),
            status: AccountStatus::Active,
            password_hash: None,
            dma: None,
        }]),
    )
    .unwrap()
}

/// Publication `generation` with its `auth` push.
pub fn publication(generation: i64) -> Row {
    let push = auth_push(generation as u64);
    row(
        json!({"generation": generation, "published_us": 5_000, "reason": "scheduled", "actor_user_id": null, "ledger_hwm": 2, "account_count": 1,
               "effective_days": {"cna": 20261103}, "digest_auth": push.manifest.digest, "digest_trading": "sha256:t", "digest_funding": "sha256:f",
               "payload_auth": serde_json::to_value(&push).unwrap()}),
    )
}

/// The first write set (sequence numbers 1–10): funds, users, assignments, the account, two
/// fundings with their ledger rows and projections, audit rows, publication 1 and its
/// acknowledgment.
pub fn first(epoch: u64) -> WriteSet {
    let w = 1;
    write_set(
        w,
        epoch,
        0,
        10,
        vec![
            (
                "ledger_txn",
                vec![
                    txn(
                        1,
                        1,
                        "fund",
                        B1,
                        "EXT",
                        "B:B001",
                        cny(),
                        json!({"req_amount_minor": 1_000_000_000}),
                        w,
                    ),
                    txn(
                        2,
                        2,
                        "fund",
                        B2,
                        "EXT",
                        "B:B002",
                        moutai(),
                        json!({"req_qty": 3_000_000, "cost_px": "1500.00", "cost_fee": "0", "cost_tax": "0.5000"}),
                        w,
                    ),
                ],
            ),
            (
                "ledger_event",
                vec![
                    event(1, 1, 1, "requested", "effective", "executed", w),
                    event(2, 2, 2, "requested", "effective", "executed", w),
                ],
            ),
            (
                "ledger_posting",
                vec![
                    posting(1, 1, 1, 1, "EXT", "ext", B1, cny(), Some(-1_000_000_000), None),
                    posting(2, 1, 1, 2, "B:B001", "free", B1, cny(), Some(1_000_000_000), None),
                    posting(3, 2, 2, 3, "EXT", "ext", B2, moutai(), None, Some(-3_000_000)),
                    posting(4, 2, 2, 4, "B:B002", "free", B2, moutai(), None, Some(3_000_000)),
                ],
            ),
            (
                "ledger_lot",
                vec![row(
                    json!({"lot_move_uid": lot_uid(1), "lot_seq": 1, "posting_uid": posting_uid(4), "batch_id": "B-2", "qty": 3_000_000,
                                "px": "1500.00", "fee": "0", "tax": "0", "origin_day": 20261030, "ts_us": 1_004}),
                )],
            ),
            (
                "audit_log",
                vec![
                    audit(1, 1, Some(B1), "fund.create"),
                    audit(2, 2, Some(B2), "fund.create"),
                    audit(3, 3, None, "user.create"),
                ],
            ),
            ("directory_publication", vec![publication(1)]),
            (
                "directory_ack",
                vec![row(
                    json!({"ack_uid": ack_uid(1), "generation": 1, "consumer": "kunlun-dispatch", "view": "auth", "status": "applied",
                                "digest": auth_push(1).manifest.digest, "ts_us": 5_100}),
                )],
            ),
        ],
        vec![
            ("sys_fund", vec![fund(B1, 2), fund(B2, 1)]),
            ("sys_user", vec![user(1, "admin", "admin"), user(2, "mgr01", "manager")]),
            ("sys_user_fund", vec![assign(2, B1), assign(2, B2)]),
            ("sys_account", vec![account(1, "active")]),
            (
                "bank_cash",
                vec![row(
                    json!({"fund_code": B1, "ccy": "CNY", "free_minor": 1_000_000_000, "reserved_minor": 0, "recalling_minor": 0, "updated_us": 1}),
                )],
            ),
            (
                "bank_lot",
                vec![row(
                    json!({"fund_code": B2, "batch_id": "B-2", "market": "cna", "symbol": "600519", "free_qty": 3_000_000, "reserved_qty": 0,
                                "px": "1500.00", "fee": "0", "tax": "0", "origin_day": 20261030, "updated_us": 1}),
                )],
            ),
            (
                "ledger_txn_state",
                vec![
                    row(
                        json!({"txn_uid": txn_uid(1), "state": "effective", "applied_amount_minor": 1_000_000_000, "last_event_seq": 1, "updated_us": 1_001}),
                    ),
                    row(
                        json!({"txn_uid": txn_uid(2), "state": "effective", "applied_qty": 3_000_000, "last_event_seq": 2, "updated_us": 1_002}),
                    ),
                ],
            ),
        ],
        vec![],
    )
}

/// Write set 2 (three sequence numbers after `prev`): revoke `mgr01` from `B002`, suspend the
/// account (version 2), one audit row.
pub fn second(epoch: u64, prev: u64) -> WriteSet {
    write_set(
        2,
        epoch,
        prev,
        3,
        vec![("audit_log", vec![audit(4, 4, Some(B1), "account.update")])],
        vec![("sys_account", vec![account(2, "suspended")])],
        vec![("sys_user_fund", vec![row(json!({"user_id": 2, "fund_code": B2}))])],
    )
}

/// Write set 3 (three sequence numbers after `prev`): the account active again (version 3),
/// and an allocation of 2,000,000.00 CNY from `B001` to the account, pending.
pub fn third(epoch: u64, prev: u64) -> WriteSet {
    let w = 3;
    write_set(
        w,
        epoch,
        prev,
        3,
        vec![
            (
                "ledger_txn",
                vec![txn(
                    3,
                    3,
                    "allocate",
                    B1,
                    "B:B001",
                    "A:B0010000001",
                    cny(),
                    json!({"req_amount_minor": 200_000_000}),
                    w,
                )],
            ),
            (
                "ledger_event",
                vec![event(3, 3, 3, "requested", "pending", "reserved", w)],
            ),
            (
                "ledger_posting",
                vec![
                    posting(5, 3, 3, 5, "B:B001", "free", B1, cny(), Some(-200_000_000), None),
                    posting(6, 3, 3, 6, "B:B001", "reserved", B1, cny(), Some(200_000_000), None),
                ],
            ),
            ("audit_log", vec![audit(5, 5, Some(B1), "transfer.allocate")]),
        ],
        vec![
            ("sys_account", vec![account(3, "active")]),
            (
                "bank_cash",
                vec![row(
                    json!({"fund_code": B1, "ccy": "CNY", "free_minor": 800_000_000, "reserved_minor": 200_000_000, "recalling_minor": 0, "updated_us": 3}),
                )],
            ),
            (
                "ledger_txn_state",
                vec![row(
                    json!({"txn_uid": txn_uid(3), "state": "pending", "last_event_seq": 3, "updated_us": 1_003}),
                )],
            ),
        ],
        vec![],
    )
}

/// The account of `B002` that [`fourth`] allocates to.
pub const ACCOUNT_B2: &str = "B0020000001";

/// Write set 4 (three sequence numbers after `prev`): an allocation of 500,000 × 600519 from
/// `B002` at the cost basis 1499.9975, reserved and applied, the applied event and the state with
/// the bank transfer PnL against the batch's cost of 1500.00 (-1,250.00).
pub fn fourth(epoch: u64, prev: u64) -> WriteSet {
    let w = 4;
    let mut applied = event(5, 4, 5, "pending", "effective", "applied", w);
    applied.insert("source".into(), json!("position"));
    applied.insert("transfer_pnl".into(), json!("-1250.0000"));
    write_set(
        w,
        epoch,
        prev,
        3,
        vec![
            (
                "ledger_txn",
                vec![txn(
                    4,
                    4,
                    "allocate",
                    B2,
                    "B:B002",
                    &format!("A:{ACCOUNT_B2}"),
                    moutai(),
                    json!({"req_qty": 500_000, "basis_px": "1499.9975"}),
                    w,
                )],
            ),
            (
                "ledger_event",
                vec![event(4, 4, 4, "requested", "pending", "reserved", w), applied],
            ),
        ],
        vec![(
            "ledger_txn_state",
            vec![row(
                json!({"txn_uid": txn_uid(4), "state": "effective", "applied_qty": 500_000, "last_event_seq": 5, "updated_us": 1_005, "transfer_pnl": "-1250.0000"}),
            )],
        )],
        vec![],
    )
}

/// Settings with short timeouts; the watermark lives in `dir`.
pub fn settings(dir: &Path) -> SystemStoreSettings {
    SystemStoreSettings {
        allowed_peers: vec!["127.0.0.1".parse().unwrap()],
        nas_write_timeout: Duration::from_millis(1_500),
        start_wait: Duration::from_millis(300),
        probe_interval: Duration::from_millis(100),
        replay_batch: 2,
        check_retry: Duration::from_millis(300),
        alert_after: Duration::from_secs(60),
        max_write_set_bytes: 1 << 20,
        query_timeout: Duration::from_secs(5),
        watermark_path: dir.join("system-store-watermark.json"),
    }
}

/// The source address of kunlun-system.
pub fn peer() -> SocketAddr {
    "127.0.0.1:40000".parse().unwrap()
}

/// SQLite settings of `path`.
pub fn sqlite_cfg(path: PathBuf) -> DatabaseConfig {
    DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: path,
        ..DatabaseConfig::default()
    }
}

/// A store on a local SQLite primary at `dir/system.sqlite3`.
pub fn sqlite_store(dir: &Path) -> (SystemStore, SystemStoreRuntime) {
    let cfg = sqlite_cfg(dir.join("system.sqlite3"));
    let target = DbTarget::from_config(&cfg).unwrap().with_names(&SYSTEM_DB);
    SystemStore::start_with(
        settings(dir),
        Backing::Sqlite { target, cfg },
        Arc::new(DataMetrics::default()),
        None,
    )
}

/// A store on the NAS behind `nas` with its buffer at `dir/system-buffer.sqlite3`.
pub fn nas_store(dir: &Path, nas: PoolHandle, settings: SystemStoreSettings) -> (SystemStore, SystemStoreRuntime) {
    let cfg = sqlite_cfg(dir.join("system-buffer.sqlite3"));
    let target = DbTarget::from_config(&cfg).unwrap().with_names(&SYSTEM_DB);
    let buffer = BufferDb::new(target, cfg, kunlun_system_schema::migrations::schema());
    SystemStore::start_with(
        settings,
        Backing::Nas {
            primary: Primary::Remote(nas),
            target: "nas".into(),
            buffer,
        },
        Arc::new(DataMetrics::default()),
        None,
    )
}

/// A SQLite file standing in for the NAS, with the system schema applied.
pub async fn fake_nas(path: &Path) -> DbPool {
    let target = DbTarget::sqlite(SqliteLocation::File(path.to_path_buf())).unwrap();
    let pool = DbPool::open(&target, &sqlite_cfg(path.to_path_buf())).await.unwrap();
    kunlun_db::migrate::prepare(
        pool.pool(),
        DbBackend::Sqlite,
        &kunlun_system_schema::migrations::schema(),
        true,
    )
    .await
    .unwrap();
    pool
}

/// Wait until the store reaches `mode`.
pub async fn wait_mode(store: &SystemStore, mode: DataStoreMode, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let s = store.snapshot();
        if s.mode == mode {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "mode {:?} not reached: {s:?}",
            mode
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Send a K28 request and decode the answer as `T`.
pub async fn call<T: DeserializeOwned>(store: &SystemStore, req: &StoreRequest) -> T {
    let (status, bytes) = store.call(req.encode().unwrap(), peer()).await;
    assert_eq!(status, STATUS_OK, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&bytes)))
}

/// `open`, expected to succeed.
pub async fn open(store: &SystemStore, boot: &str) -> OpenOk {
    match call::<OpenReply>(
        store,
        &StoreRequest::Open(OpenRequest {
            boot_id: boot.into(),
            schema_version: kunlun_system_schema::SCHEMA_VERSION,
        }),
    )
    .await
    {
        OpenReply::Ok(o) => o,
        other => panic!("open: {other:?}"),
    }
}

/// `write`.
pub async fn write(store: &SystemStore, ws: &WriteSet) -> WriteReply {
    call(store, &StoreRequest::Write(ws.clone())).await
}

/// `status`.
pub async fn status(store: &SystemStore) -> StatusReply {
    call(store, &StoreRequest::Status).await
}

/// Ask `q` and decode the answer as `T`.
pub async fn ask<T: DeserializeOwned>(store: &SystemStore, q: DataQuery) -> T {
    let (status, bytes) = store.call_query(q, peer()).await;
    assert_eq!(status, STATUS_OK, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&bytes)))
}
