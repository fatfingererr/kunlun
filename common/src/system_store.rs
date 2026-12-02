//! K28: write sets from kunlun-system to the system store of kunlun-data.
//!
//! ```text
//! request = [0x18 PayloadKind::SystemStore][UTF-8 JSON of one StoreRequest]   (send_request)
//! answer  = UTF-8 JSON of OpenReply | WriteReply | StatusReply             (reply bytes of commit_with_reply)
//! ```
//!
//! The link is the data listener `127.0.0.1:9110` (shared with K11, K12 and K17), RedundantChannel
//! label `system_store`, cumulative ack, one slot, loopback only. kunlun-system keeps one `write`
//! in flight (window 1); the data service hands `0x18` payloads to its system-store task, which
//! handles them one at a time and answers only after the transaction committed.
//!
//! | `op` | Request | Answer |
//! |---|---|---|
//! | `open` | [`OpenRequest`]: `boot_id`, `schema_version` | [`OpenReply`]: `ok` with the new writer `epoch`, `head_seq`, `publication_head`, `mode`, `nas`; `not_ready` while the store's databases are being opened or checked; `rejected` 9203 for a schema version the data service does not run |
//! | `write` | [`WriteSet`]: `epoch`, `write_set_uid`, `prev_seq`, `seq_from..=seq_to`, rows by table in `inserts`, `upserts`, `deletes` | [`WriteReply`]: `committed` or `duplicate` with `durable` (`nas`, `buffer`, `sqlite`) and `head_seq`; `rejected` 9201 (stale epoch), 9202 (`prev_seq` is not the head), 9203 (table catalog, unbalanced postings, permanent database error); `not_ready` |
//! | `status` | — | [`StatusReply`]: mode, NAS reachability, buffer size, replay progress, last storage check |
//!
//! # Rules
//!
//! - Every `open` raises the writer epoch; a write with an older epoch is refused (fencing).
//! - Sequence numbers are consecutive: `seq_from = prev_seq + 1`, and `prev_seq` must equal the
//!   store's `head_seq`. A committed write moves `head_seq` to `seq_to`.
//! - A write whose `write_set_uid` the store already holds is answered `duplicate` (with the
//!   durability it has), whatever its epoch: a write sent again after a timeout is never
//!   applied twice.
//! - One write set is one database transaction. Rows are JSON objects keyed by column name
//!   ([`Row`]); the table catalog of the schema crate decides which tables exist and which are
//!   append-only (allowed only in `inserts`). `system_store_head` and `system_write_set` belong
//!   to the data service and can never be written ([`RESERVED_TABLES`]).
//! - `committed` with `durable: "buffer"` means the rows are in the data service's SQLite buffer
//!   and will be replayed to the NAS; kunlun-system treats it like `nas`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::manager::check;
use crate::manager::error::ManagerErrorCode;
use crate::payload_kind::PayloadKind;

/// One row: column name to value.
pub type Row = Map<String, Value>;

/// Rows by table.
pub type TableRows = BTreeMap<String, Vec<Row>>;

/// Default upper bound of one encoded write set (the data service's `max_write_set_bytes`).
pub const MAX_WRITE_SET_BYTES: usize = 4 * 1024 * 1024;

/// Tables kept by the data service itself; no write set may name them.
pub const RESERVED_TABLES: [&str; 2] = ["system_store_head", "system_write_set"];

/// Longest `boot_id`.
pub const MAX_BOOT_ID_CHARS: usize = 64;

/// A request to the system store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum StoreRequest {
    /// Become the writer.
    Open(OpenRequest),
    /// Commit one write set.
    Write(WriteSet),
    /// Report the store's state.
    Status,
}

impl StoreRequest {
    /// Envelope payload: `[0x18][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(512);
        out.push(PayloadKind::SystemStore.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the message rules.
    pub fn decode(payload: &[u8]) -> Result<Self, StoreDecodeError> {
        let (&first, body) = payload.split_first().ok_or(StoreDecodeError::Empty)?;
        if first != PayloadKind::SystemStore.as_u8() {
            return Err(StoreDecodeError::Kind(first));
        }
        let req: Self = serde_json::from_slice(body).map_err(|e| StoreDecodeError::Json(e.to_string()))?;
        req.validate().map_err(StoreDecodeError::Invalid)?;
        Ok(req)
    }

    /// Checks the message rules of the request.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            StoreRequest::Open(o) => o.validate(),
            StoreRequest::Write(w) => w.validate(),
            StoreRequest::Status => Ok(()),
        }
    }
}

/// `open`: become the writer of the system store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    /// Random id of this kunlun-system start, for logs.
    pub boot_id: String,
    /// Schema version kunlun-system was built with.
    pub schema_version: u32,
}

impl OpenRequest {
    /// Checks `boot_id` and the schema version.
    pub fn validate(&self) -> Result<(), String> {
        check::check_text("boot_id", &self.boot_id, MAX_BOOT_ID_CHARS, false)?;
        if self.schema_version == 0 {
            return Err("schema_version must be greater than 0".into());
        }
        Ok(())
    }
}

/// `write`: the rows of one change, committed in one transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteSet {
    /// Writer epoch from the newest `open`.
    pub epoch: u64,
    /// ULID of the write set; the same on every resend.
    pub write_set_uid: String,
    /// The store's head the write set follows.
    pub prev_seq: u64,
    /// First sequence number of the write set (`prev_seq + 1`).
    pub seq_from: u64,
    /// Last sequence number of the write set.
    pub seq_to: u64,
    /// Rows to insert, by table; the only place for append-only tables.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inserts: TableRows,
    /// Rows to insert or replace by key, by table.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub upserts: TableRows,
    /// Keys of rows to delete, by table.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deletes: TableRows,
}

impl WriteSet {
    /// Number of rows in all three parts.
    pub fn row_count(&self) -> usize {
        [&self.inserts, &self.upserts, &self.deletes]
            .iter()
            .flat_map(|part| part.values())
            .map(Vec::len)
            .sum()
    }

    /// Checks the epoch, the ULID, the sequence range, the table names and that every row is a
    /// non-empty object. The table catalog (known tables, append-only tables, columns) is checked
    /// by the data service.
    pub fn validate(&self) -> Result<(), String> {
        if self.epoch == 0 {
            return Err("epoch must be greater than 0".into());
        }
        check::check_ulid("write_set_uid", &self.write_set_uid)?;
        if self.prev_seq.checked_add(1) != Some(self.seq_from) {
            return Err(format!(
                "seq_from {} must be prev_seq {} + 1",
                self.seq_from, self.prev_seq
            ));
        }
        if self.seq_to < self.seq_from {
            return Err(format!("seq_to {} is before seq_from {}", self.seq_to, self.seq_from));
        }
        if self.row_count() == 0 {
            return Err("a write set carries at least one row".into());
        }
        for (part, rows) in [
            ("inserts", &self.inserts),
            ("upserts", &self.upserts),
            ("deletes", &self.deletes),
        ] {
            for (table, list) in rows {
                check::check_identifier("table", table)?;
                if RESERVED_TABLES.contains(&table.as_str()) {
                    return Err(format!("table {table} is kept by the data service"));
                }
                if list.is_empty() {
                    return Err(format!("{part}.{table} is empty"));
                }
                if let Some(i) = list.iter().position(Map::is_empty) {
                    return Err(format!("{part}.{table}[{i}] has no columns"));
                }
            }
        }
        Ok(())
    }
}

/// Why a K28 payload cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreDecodeError {
    /// No bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte of a request is not `PayloadKind::SystemStore`.
    #[error("payload kind {0:#04x} is not SystemStore (0x18)")]
    Kind(u8),
    /// The body is not the expected JSON.
    #[error("payload is not a system store message: {0}")]
    Json(String),
    /// The message decoded but breaks a message rule.
    #[error("invalid system store message: {0}")]
    Invalid(String),
}

/// Where the data service writes the system domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataStoreMode {
    /// Opening or checking the databases; writes are answered `not_ready`.
    Starting,
    /// Writes go to the NAS.
    Direct,
    /// The NAS is unreachable; writes go to the SQLite buffer.
    Buffered,
    /// Buffered rows are being replayed to the NAS; new writes still go to the buffer.
    Replaying,
    /// No NAS is configured; the local SQLite database is the primary store.
    Sqlite,
}

/// Whether the data service reaches the NAS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NasState {
    /// Reachable.
    Up,
    /// Unreachable.
    Down,
    /// Not configured (`mode = sqlite`).
    None,
}

/// Where a committed write set is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Durability {
    /// In the NAS database.
    Nas,
    /// In the data service's SQLite buffer, waiting for replay to the NAS.
    Buffer,
    /// In the local SQLite primary store (`mode = sqlite`).
    Sqlite,
}

/// Successful `open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOk {
    /// The writer epoch granted; every later write carries it.
    pub epoch: u64,
    /// Newest committed sequence number.
    pub head_seq: u64,
    /// Newest committed write set.
    #[serde(default)]
    pub last_write_set_uid: Option<String>,
    /// Newest stored publication generation (0 before the first one).
    #[serde(default)]
    pub publication_head: u64,
    /// Storage mode.
    pub mode: DataStoreMode,
    /// NAS reachability.
    pub nas: NasState,
    /// Schema version the data service runs.
    pub schema_version: u32,
}

/// The store cannot work yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotReady {
    /// Why, for logs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// A refused request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    /// Error catalog code: 9201, 9202 or 9203.
    pub code: u32,
    /// Why, for logs.
    #[serde(default)]
    pub reason: String,
}

impl Rejection {
    /// Refusal with a manager code.
    pub fn new(code: ManagerErrorCode, reason: impl Into<String>) -> Self {
        Self {
            code: code.code(),
            reason: reason.into(),
        }
    }

    /// Typed form of `code`.
    pub fn manager_code(&self) -> Option<ManagerErrorCode> {
        ManagerErrorCode::from_code(self.code)
    }
}

/// Answer to `open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OpenReply {
    /// kunlun-system is the writer.
    Ok(OpenOk),
    /// The store is not ready; try again.
    NotReady(NotReady),
    /// Refused (9203 for a schema version mismatch).
    Rejected(Rejection),
}

/// Where a committed write set went and the new head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Committed {
    /// Where the rows are.
    pub durable: Durability,
    /// The store's head after the write set.
    pub head_seq: u64,
}

/// Answer to `write`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WriteReply {
    /// Committed by this send.
    Committed(Committed),
    /// Committed by an earlier send of the same write set.
    Duplicate(Committed),
    /// Refused; nothing was written.
    Rejected(Rejection),
    /// The store is not ready; nothing was written.
    NotReady(NotReady),
}

impl WriteReply {
    /// Where the rows are when the write set is stored (`committed` or `duplicate`).
    pub fn stored(&self) -> Option<Committed> {
        match self {
            WriteReply::Committed(c) | WriteReply::Duplicate(c) => Some(*c),
            _ => None,
        }
    }
}

/// Outcome of the newest storage check after a replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// Sequences are consecutive, postings balance, the NAS was not restored.
    Ok,
    /// The check failed; kunlun-system blocks the store.
    Mismatch,
}

/// Answer to `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReply {
    /// Storage mode.
    pub mode: DataStoreMode,
    /// NAS reachability.
    pub nas: NasState,
    /// Current writer epoch.
    #[serde(default)]
    pub epoch: u64,
    /// Newest committed sequence number.
    #[serde(default)]
    pub head_seq: u64,
    /// Rows in the SQLite buffer.
    #[serde(default)]
    pub buffer_rows: u64,
    /// Time of the oldest buffered row.
    #[serde(default)]
    pub buffer_oldest_us: Option<i64>,
    /// End of the newest replay.
    #[serde(default)]
    pub last_replay_us: Option<i64>,
    /// Sequence number the newest replay reached.
    #[serde(default)]
    pub replayed_to_seq: Option<u64>,
    /// Outcome of the newest storage check.
    #[serde(default)]
    pub last_check: Option<CheckState>,
}

macro_rules! reply_codec {
    ($($t:ty),*) => {
        $(
            impl $t {
                /// Reply bytes: the JSON alone.
                pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
                    serde_json::to_vec(self)
                }

                /// Decode reply bytes.
                pub fn decode(bytes: &[u8]) -> Result<Self, StoreDecodeError> {
                    if bytes.is_empty() {
                        return Err(StoreDecodeError::Empty);
                    }
                    serde_json::from_slice(bytes).map_err(|e| StoreDecodeError::Json(e.to_string()))
                }
            }
        )*
    };
}

reply_codec!(OpenReply, WriteReply, StatusReply);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(v: Value) -> Row {
        match v {
            Value::Object(m) => m,
            _ => panic!("not an object"),
        }
    }

    fn write_set() -> WriteSet {
        WriteSet {
            epoch: 44,
            write_set_uid: "01JE00000000000000000000W7".into(),
            prev_seq: 234,
            seq_from: 235,
            seq_to: 239,
            inserts: BTreeMap::from([
                (
                    "ledger_txn".to_string(),
                    vec![row(
                        json!({"txn_uid": "01JE00000000000000000000T8", "kind": "allocate", "req_amount_minor": 50_000_000}),
                    )],
                ),
                (
                    "audit_log".to_string(),
                    vec![row(
                        json!({"audit_uid": "01JE00000000000000000000A1", "op": "transfer.allocate"}),
                    )],
                ),
            ]),
            upserts: BTreeMap::from([(
                "bank_cash".to_string(),
                vec![row(
                    json!({"fund_code": "B001", "ccy": "CNY", "free_minor": 750_000_000}),
                )],
            )]),
            deletes: BTreeMap::new(),
        }
    }

    #[test]
    fn requests_round_trip_with_their_kind_byte() {
        let open = StoreRequest::Open(OpenRequest {
            boot_id: "b7e1".into(),
            schema_version: 1,
        });
        let bytes = open.encode().unwrap();
        assert_eq!(bytes[0], 0x18);
        assert_eq!(&bytes[1..], br#"{"op":"open","boot_id":"b7e1","schema_version":1}"#);
        assert_eq!(StoreRequest::decode(&bytes).unwrap(), open);
        let status = StoreRequest::Status;
        assert_eq!(&status.encode().unwrap()[1..], br#"{"op":"status"}"#);
        assert_eq!(StoreRequest::decode(&status.encode().unwrap()).unwrap(), status);
        let write = StoreRequest::Write(write_set());
        let bytes = write.encode().unwrap();
        let text = std::str::from_utf8(&bytes[1..]).unwrap();
        assert!(text.starts_with(r#"{"op":"write","epoch":44,"write_set_uid":"01JE00000000000000000000W7","prev_seq":234,"seq_from":235,"seq_to":239,"inserts":{"audit_log""#), "{text}");
        assert!(!text.contains("deletes"), "an empty part is left out");
        assert_eq!(StoreRequest::decode(&bytes).unwrap(), write);
        assert_eq!(write_set().row_count(), 3);
        assert_eq!(StoreRequest::decode(&[]), Err(StoreDecodeError::Empty));
        assert_eq!(StoreRequest::decode(b"\x11{}"), Err(StoreDecodeError::Kind(0x11)));
        assert!(matches!(
            StoreRequest::decode(b"\x18{\"op\":\"truncate\"}"),
            Err(StoreDecodeError::Json(_))
        ));
    }

    #[test]
    fn write_set_rules() {
        assert!(write_set().validate().is_ok());
        let cases: Vec<(WriteSet, &str)> = vec![
            (
                WriteSet {
                    epoch: 0,
                    ..write_set()
                },
                "epoch",
            ),
            (
                WriteSet {
                    write_set_uid: "W7".into(),
                    ..write_set()
                },
                "ULID",
            ),
            (
                WriteSet {
                    seq_from: 236,
                    ..write_set()
                },
                "prev_seq",
            ),
            (
                WriteSet {
                    seq_to: 234,
                    ..write_set()
                },
                "before",
            ),
            (
                WriteSet {
                    inserts: BTreeMap::new(),
                    upserts: BTreeMap::new(),
                    ..write_set()
                },
                "at least one row",
            ),
            (
                WriteSet {
                    deletes: BTreeMap::from([("system_store_head".to_string(), vec![row(json!({"id": 1}))])]),
                    ..write_set()
                },
                "kept by the data service",
            ),
            (
                WriteSet {
                    deletes: BTreeMap::from([("Ledger".to_string(), vec![row(json!({"id": 1}))])]),
                    ..write_set()
                },
                "identifier",
            ),
            (
                WriteSet {
                    deletes: BTreeMap::from([("sys_user_fund".to_string(), vec![])]),
                    ..write_set()
                },
                "empty",
            ),
            (
                WriteSet {
                    deletes: BTreeMap::from([("sys_user_fund".to_string(), vec![Map::new()])]),
                    ..write_set()
                },
                "no columns",
            ),
            (
                WriteSet {
                    prev_seq: u64::MAX,
                    seq_from: 0,
                    ..write_set()
                },
                "prev_seq",
            ),
        ];
        for (ws, want) in cases {
            let err = ws.validate().unwrap_err();
            assert!(err.contains(want), "{err} does not mention {want}");
            assert!(matches!(
                StoreRequest::decode(&StoreRequest::Write(ws).encode().unwrap()),
                Err(StoreDecodeError::Invalid(_))
            ));
        }
        assert!(OpenRequest {
            boot_id: String::new(),
            schema_version: 1
        }
        .validate()
        .is_err());
        assert!(OpenRequest {
            boot_id: "b".into(),
            schema_version: 0
        }
        .validate()
        .is_err());
    }

    #[test]
    fn replies_round_trip() {
        let opens = [
            (
                OpenReply::Ok(OpenOk {
                    epoch: 44,
                    head_seq: 230,
                    last_write_set_uid: Some("01JE00000000000000000000W1".into()),
                    publication_head: 9,
                    mode: DataStoreMode::Direct,
                    nas: NasState::Up,
                    schema_version: 1,
                }),
                None,
            ),
            (
                OpenReply::NotReady(NotReady::default()),
                Some(r#"{"status":"not_ready"}"#),
            ),
            (
                OpenReply::Rejected(Rejection::new(
                    ManagerErrorCode::StoreRejected,
                    "schema_version 2 is not 1",
                )),
                Some(r#"{"status":"rejected","code":9203,"reason":"schema_version 2 is not 1"}"#),
            ),
        ];
        for (reply, text) in opens {
            let bytes = reply.encode().unwrap();
            if let Some(t) = text {
                assert_eq!(std::str::from_utf8(&bytes).unwrap(), t);
            }
            assert_eq!(OpenReply::decode(&bytes).unwrap(), reply);
        }
        let ok = OpenReply::decode(
            br#"{"status":"ok","epoch":42,"head_seq":1234,"mode":"buffered","nas":"down","schema_version":1}"#,
        )
        .unwrap();
        assert!(matches!(
            ok,
            OpenReply::Ok(OpenOk {
                epoch: 42,
                head_seq: 1234,
                publication_head: 0,
                mode: DataStoreMode::Buffered,
                nas: NasState::Down,
                ..
            })
        ));
        let writes = [
            (
                WriteReply::Committed(Committed {
                    durable: Durability::Nas,
                    head_seq: 1248,
                }),
                r#"{"status":"committed","durable":"nas","head_seq":1248}"#,
            ),
            (
                WriteReply::Duplicate(Committed {
                    durable: Durability::Buffer,
                    head_seq: 1248,
                }),
                r#"{"status":"duplicate","durable":"buffer","head_seq":1248}"#,
            ),
            (
                WriteReply::Committed(Committed {
                    durable: Durability::Sqlite,
                    head_seq: 7,
                }),
                r#"{"status":"committed","durable":"sqlite","head_seq":7}"#,
            ),
            (
                WriteReply::Rejected(Rejection::new(ManagerErrorCode::StoreStaleEpoch, "epoch 43 is not 44")),
                r#"{"status":"rejected","code":9201,"reason":"epoch 43 is not 44"}"#,
            ),
            (
                WriteReply::Rejected(Rejection::new(ManagerErrorCode::StoreSeqGap, "prev_seq 233 is not 234")),
                r#"{"status":"rejected","code":9202,"reason":"prev_seq 233 is not 234"}"#,
            ),
            (
                WriteReply::NotReady(NotReady {
                    detail: "connecting".into(),
                }),
                r#"{"status":"not_ready","detail":"connecting"}"#,
            ),
        ];
        for (reply, text) in writes {
            let bytes = reply.encode().unwrap();
            assert_eq!(std::str::from_utf8(&bytes).unwrap(), text);
            assert_eq!(WriteReply::decode(&bytes).unwrap(), reply);
        }
        assert_eq!(
            WriteReply::Duplicate(Committed {
                durable: Durability::Nas,
                head_seq: 3
            })
            .stored(),
            Some(Committed {
                durable: Durability::Nas,
                head_seq: 3
            })
        );
        assert_eq!(WriteReply::NotReady(NotReady::default()).stored(), None);
        let rejected = WriteReply::decode(br#"{"status":"rejected","code":9202}"#).unwrap();
        let WriteReply::Rejected(r) = rejected else {
            panic!("not rejected")
        };
        assert_eq!(r.manager_code(), Some(ManagerErrorCode::StoreSeqGap));
        let status = StatusReply {
            mode: DataStoreMode::Replaying,
            nas: NasState::Up,
            epoch: 44,
            head_seq: 239,
            buffer_rows: 31,
            buffer_oldest_us: Some(1_762_300_800_000_000),
            last_replay_us: None,
            replayed_to_seq: Some(234),
            last_check: Some(CheckState::Ok),
        };
        assert_eq!(StatusReply::decode(&status.encode().unwrap()).unwrap(), status);
        let min = StatusReply::decode(br#"{"mode":"sqlite","nas":"none"}"#).unwrap();
        assert_eq!(
            (min.mode, min.nas, min.buffer_rows, min.last_check),
            (DataStoreMode::Sqlite, NasState::None, 0, None)
        );
        assert_eq!(StatusReply::decode(b""), Err(StoreDecodeError::Empty));
        assert!(matches!(
            WriteReply::decode(br#"{"status":"lost"}"#),
            Err(StoreDecodeError::Json(_))
        ));
    }
}
