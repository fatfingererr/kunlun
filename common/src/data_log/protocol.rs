//! K11 payload: one [`LogBatch`] of log events and audit records.
//!
//! # Wire format
//!
//! ```text
//! payload = [0x10 PayloadKind::LogBatch][UTF-8 JSON of one LogBatch]
//! ```
//!
//! ```json
//! { "boot_id": 4611686018427387904, "service": "account",
//!   "events": [ { "seq": 1, "level": "INFO", "source": "account_order", "text": "order.accepted id=7",
//!                 "ts_us": 1767600000000000, "full_account": "A0010000001", "order_id": 7 } ],
//!   "audits": [ { "seq": 2, "ts_us": 1767600000000000, "service": "account", "kind": "order_accepted",
//!                 "full_account": "A0010000001", "order_id": 7, "detail": { "qty": 100 } } ] }
//! ```
//!
//! - `events` and `audits` may each be omitted when empty.
//! - Optional item fields are omitted when unset, and `detail` is omitted when null.
//! - Unknown fields are ignored, so a sender may add optional fields without breaking older
//!   receivers. `level`, on the other hand, is required: an event without it fails to decode, so
//!   a sender that never sets a level is rejected at once instead of being stored with a guess.
//!
//! # Identity and deduplication
//!
//! | Field | Meaning |
//! |---|---|
//! | `boot_id` | One reporter process: drawn at random when the reporter starts ([`new_boot_id`]), in `1..=`[`MAX_BOOT_ID`] so that it fits a signed 64-bit column |
//! | `seq` | Item number within one `boot_id`; log events and audit records share one counter that starts at 1 |
//!
//! kunlun-data keeps one row per `(boot_id, seq)` in each table, so resending a batch (after a
//! reconnect, or after kunlun-data restarted before acknowledging it) never stores an item twice,
//! and a restarted reporter never collides with its earlier run.
//!
//! # Limits
//!
//! | Field | Rule | When broken |
//! |---|---|---|
//! | `boot_id` | `1..=`[`MAX_BOOT_ID`] | the whole batch is rejected |
//! | batch `service` | 1 to [`MAX_SERVICE_CHARS`] characters, no control characters | the whole batch is rejected |
//! | event `source` | 1 to [`MAX_SOURCE_CHARS`] characters, no control characters | that event is rejected |
//! | audit `service` | as the batch `service` | that audit record is rejected |
//! | audit `kind` | 1 to [`MAX_KIND_CHARS`] characters, no control characters | that audit record is rejected |
//! | `text`, `context` | any length | kunlun-data cuts them to its `[ingest] max_text_bytes` and flags the row |
//!
//! Unsigned fields (`seq`, `instance_id`, `session_id`, `order_id`) accept their whole range.

use std::fmt;

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::account_id::FullAccount;
use crate::audit::AuditEvent;
use crate::payload_kind::PayloadKind;

/// Largest `boot_id`: 63 bits, so that every `boot_id` is a positive signed 64-bit value.
pub const MAX_BOOT_ID: u64 = i64::MAX as u64;
/// Maximum length (characters) of a service name.
pub const MAX_SERVICE_CHARS: usize = 32;
/// Maximum length (characters) of an event source.
pub const MAX_SOURCE_CHARS: usize = 64;
/// Maximum length (characters) of an audit kind.
pub const MAX_KIND_CHARS: usize = 32;

/// Draw a `boot_id` for a reporter that is starting: uniformly random in `1..=MAX_BOOT_ID`.
pub fn new_boot_id() -> u64 {
    rand::thread_rng().gen_range(1..=MAX_BOOT_ID)
}

/// Severity of a log event.
///
/// Separate from the `log` and `tracing` levels because it has [`LogLevel::Fatal`]. Ordered from
/// [`LogLevel::Trace`] (0) to [`LogLevel::Fatal`] (5); serialized as the upper-case name.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LogLevel {
    /// Fine-grained tracing.
    Trace = 0,
    /// Diagnostics.
    Debug = 1,
    /// Normal operation.
    Info = 2,
    /// Something unexpected that the service handled.
    Warn = 3,
    /// An operation failed.
    Error = 4,
    /// The service cannot continue.
    Fatal = 5,
}

impl LogLevel {
    /// Every level, lowest first.
    pub const ALL: [LogLevel; 6] = [
        LogLevel::Trace,
        LogLevel::Debug,
        LogLevel::Info,
        LogLevel::Warn,
        LogLevel::Error,
        LogLevel::Fatal,
    ];

    /// Numeric value stored in the database (0 to 5).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Level of a stored value; `None` outside 0 to 5.
    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.get(usize::from(v)).copied()
    }

    /// Upper-case name, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Trace => "TRACE",
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
            LogLevel::Fatal => "FATAL",
        }
    }

    /// Whether this level is `threshold` or more severe.
    pub fn at_least(self, threshold: LogLevel) -> bool {
        self >= threshold
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One business log event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEvent {
    /// Severity; required on the wire.
    pub level: LogLevel,
    /// Where the event comes from within the service, e.g. `account_order`.
    pub source: String,
    /// Event text, usually `key=value` pairs.
    pub text: String,
    /// Event time (UTC unix microseconds).
    pub ts_us: i64,
    /// Additional context (plain text or JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Instance of a service that runs several, e.g. an account group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<u32>,
    /// Related account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Related session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u64>,
    /// Related order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<u64>,
}

impl LogEvent {
    /// Event at the current time.
    pub fn new(level: LogLevel, source: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            level,
            source: source.into(),
            text: text.into(),
            ts_us: chrono::Utc::now().timestamp_micros(),
            context: None,
            instance_id: None,
            full_account: None,
            session_id: None,
            order_id: None,
        }
    }

    /// Sets the event time.
    pub fn at(mut self, ts_us: i64) -> Self {
        self.ts_us = ts_us;
        self
    }

    /// Sets the context.
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }

    /// Sets the instance.
    pub fn with_instance(mut self, instance_id: u32) -> Self {
        self.instance_id = Some(instance_id);
        self
    }

    /// Sets the account.
    pub fn with_account(mut self, fa: FullAccount) -> Self {
        self.full_account = Some(fa);
        self
    }

    /// Sets the session.
    pub fn with_session(mut self, session_id: u64) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// Sets the order.
    pub fn with_order(mut self, order_id: u64) -> Self {
        self.order_id = Some(order_id);
        self
    }

    /// Check the item rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_name("source", &self.source, MAX_SOURCE_CHARS)
    }
}

/// One audit record; the same fields as [`AuditEvent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Event time (UTC unix microseconds).
    pub ts_us: i64,
    /// Service that generated the event.
    pub service: String,
    /// Event type (see [`crate::audit::kind`]).
    pub kind: String,
    /// Related account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Related session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u64>,
    /// Related order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<u64>,
    /// Additional details.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub detail: serde_json::Value,
}

impl AuditRecord {
    /// Check the item rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_name("service", &self.service, MAX_SERVICE_CHARS)?;
        check_name("kind", &self.kind, MAX_KIND_CHARS)
    }
}

impl From<AuditEvent> for AuditRecord {
    fn from(e: AuditEvent) -> Self {
        Self {
            ts_us: e.ts_us,
            service: e.service,
            kind: e.kind,
            full_account: e.full_account,
            session_id: e.session_id,
            order_id: e.order_id,
            detail: e.detail,
        }
    }
}

/// An item with its sequence number; on the wire `seq` sits next to the item's own fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sequenced<T> {
    /// Item number within the batch's `boot_id`.
    pub seq: u64,
    /// The item.
    #[serde(flatten)]
    pub item: T,
}

impl<T> Sequenced<T> {
    /// Pair `item` with `seq`.
    pub fn new(seq: u64, item: T) -> Self {
        Self { seq, item }
    }
}

/// One K11 payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogBatch {
    /// Reporter process identity.
    pub boot_id: u64,
    /// Sending service, e.g. `account`; stored with every log event of the batch.
    pub service: String,
    /// Log events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Sequenced<LogEvent>>,
    /// Audit records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audits: Vec<Sequenced<AuditRecord>>,
}

impl LogBatch {
    /// Empty batch.
    pub fn new(boot_id: u64, service: impl Into<String>) -> Self {
        Self {
            boot_id,
            service: service.into(),
            events: Vec::new(),
            audits: Vec::new(),
        }
    }

    /// Adds an event.
    pub fn push_event(&mut self, seq: u64, event: LogEvent) {
        self.events.push(Sequenced::new(seq, event));
    }

    /// Adds an audit record.
    pub fn push_audit(&mut self, seq: u64, record: AuditRecord) {
        self.audits.push(Sequenced::new(seq, record));
    }

    /// Number of items.
    pub fn len(&self) -> usize {
        self.events.len() + self.audits.len()
    }

    /// Whether the batch has no items.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.audits.is_empty()
    }

    /// Envelope payload: `[0x10][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(64 + self.len() * 160);
        out.push(PayloadKind::LogBatch.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the batch-level rules. Item rules are checked
    /// separately ([`LogEvent::validate`], [`AuditRecord::validate`]), so that one bad item does
    /// not reject the others.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let (&kind, body) = payload.split_first().ok_or(DecodeError::Empty)?;
        if kind != PayloadKind::LogBatch.as_u8() {
            return Err(DecodeError::Kind(kind));
        }
        let batch: Self = serde_json::from_slice(body).map_err(|e| DecodeError::Json(e.to_string()))?;
        batch.validate()?;
        Ok(batch)
    }

    /// Check the batch-level rules.
    pub fn validate(&self) -> Result<(), DecodeError> {
        if self.boot_id == 0 || self.boot_id > MAX_BOOT_ID {
            return Err(DecodeError::Invalid(format!(
                "boot_id {} is outside 1..={MAX_BOOT_ID}",
                self.boot_id
            )));
        }
        check_name("service", &self.service, MAX_SERVICE_CHARS).map_err(DecodeError::Invalid)
    }
}

/// Why a payload is not a usable [`LogBatch`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The payload has no bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte is not `PayloadKind::LogBatch`.
    #[error("payload kind {0:#04x} is not LogBatch (0x10)")]
    Kind(u8),
    /// The body is not a JSON `LogBatch`, for example an event without `level`.
    #[error("payload is not a LogBatch: {0}")]
    Json(String),
    /// The batch decoded but breaks a batch-level rule.
    #[error("invalid LogBatch: {0}")]
    Invalid(String),
}

impl DecodeError {
    /// Reason code for dead-letter records and counters.
    pub const fn reason(&self) -> &'static str {
        match self {
            DecodeError::Empty => "empty_payload",
            DecodeError::Kind(_) => "unsupported_payload_kind",
            DecodeError::Json(_) => "bad_json",
            DecodeError::Invalid(_) => "invalid_batch",
        }
    }
}

fn check_name(field: &str, value: &str, max: usize) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    let chars = value.chars().count();
    if chars > max {
        return Err(format!("{field} has {chars} characters; at most {max} are allowed"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{field} contains a control character"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::kind;

    fn account() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn full_event() -> LogEvent {
        LogEvent::new(LogLevel::Warn, "account_order", "order.rejected id=7 reason=limit")
            .at(1_767_600_000_000_000)
            .with_context("{\"limit\":100}")
            .with_instance(3)
            .with_account(account())
            .with_session(u64::MAX)
            .with_order(7)
    }

    fn audit() -> AuditRecord {
        let mut event = AuditEvent::now("account", kind::ORDER_ACCEPTED)
            .account(account())
            .session(9)
            .order(7)
            .detail(serde_json::json!({ "qty": 100 }));
        event.ts_us = 1_767_600_000_000_000;
        AuditRecord::from(event)
    }

    fn batch() -> LogBatch {
        let mut b = LogBatch::new(4_611_686_018_427_387_904, "account");
        b.push_event(1, full_event());
        b.push_event(2, LogEvent::new(LogLevel::Info, "account_rm", "ok").at(5));
        b.push_audit(3, audit());
        b
    }

    #[test]
    fn levels_are_ordered_and_round_trip() {
        for (i, level) in LogLevel::ALL.iter().enumerate() {
            assert_eq!(level.as_u8() as usize, i);
            assert_eq!(LogLevel::from_u8(level.as_u8()), Some(*level));
            let json = serde_json::to_string(level).unwrap();
            assert_eq!(json, format!("\"{}\"", level.as_str()));
            assert_eq!(serde_json::from_str::<LogLevel>(&json).unwrap(), *level);
            assert_eq!(level.to_string(), level.as_str());
        }
        assert_eq!(LogLevel::from_u8(6), None);
        assert!(LogLevel::Fatal.at_least(LogLevel::Error));
        assert!(LogLevel::Info.at_least(LogLevel::Info));
        assert!(!LogLevel::Debug.at_least(LogLevel::Info));
        assert!(serde_json::from_str::<LogLevel>("\"warn\"").is_err());
        assert!(serde_json::from_str::<LogLevel>("\"NOTICE\"").is_err());
    }

    #[test]
    fn event_without_level_fails_to_decode() {
        let json = r#"{"source":"svc","text":"t","ts_us":0}"#;
        assert!(serde_json::from_str::<LogEvent>(json).is_err());
        let with_level = r#"{"source":"svc","text":"t","ts_us":0,"level":"INFO"}"#;
        let ev: LogEvent = serde_json::from_str(with_level).unwrap();
        assert_eq!(ev.level, LogLevel::Info);
        assert!(ev.context.is_none() && ev.instance_id.is_none() && ev.full_account.is_none());

        // Inside a batch the whole payload is rejected.
        let mut payload = vec![PayloadKind::LogBatch.as_u8()];
        payload.extend_from_slice(
            br#"{"boot_id":1,"service":"account","events":[{"seq":1,"source":"s","text":"t","ts_us":0}]}"#,
        );
        let err = LogBatch::decode(&payload).unwrap_err();
        assert_eq!(err.reason(), "bad_json");
        assert!(err.to_string().contains("level"), "{err}");
    }

    #[test]
    fn event_round_trips_and_omits_unset_fields() {
        let ev = full_event();
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"level\":\"WARN\""), "{json}");
        assert!(json.contains("\"full_account\":\"A0010000001\""), "{json}");
        assert!(json.contains(&format!("\"session_id\":{}", u64::MAX)), "{json}");
        assert_eq!(serde_json::from_str::<LogEvent>(&json).unwrap(), ev);

        let bare = LogEvent::new(LogLevel::Info, "s", "t");
        let json = serde_json::to_string(&bare).unwrap();
        for absent in ["context", "instance_id", "full_account", "session_id", "order_id"] {
            assert!(!json.contains(absent), "{json}");
        }
        assert!(bare.ts_us > 1_700_000_000_000_000);
    }

    #[test]
    fn audit_record_mirrors_audit_event() {
        let event = AuditEvent::now("dispatch", kind::LOGIN).account(account()).session(42);
        let record = AuditRecord::from(event.clone());
        assert_eq!(record.ts_us, event.ts_us);
        assert_eq!(record.service, "dispatch");
        assert_eq!(record.kind, "login");
        assert_eq!(record.full_account, Some(account()));
        assert_eq!(record.session_id, Some(42));
        assert_eq!(record.order_id, None);
        assert!(record.detail.is_null());
        // Same JSON shape as the audit file lines.
        assert_eq!(
            serde_json::to_value(&record).unwrap(),
            serde_json::to_value(&event).unwrap()
        );
        let json = serde_json::to_string(&audit()).unwrap();
        assert_eq!(serde_json::from_str::<AuditRecord>(&json).unwrap(), audit());
    }

    #[test]
    fn batch_round_trips_with_the_kind_prefix() {
        let b = batch();
        let payload = b.encode().unwrap();
        assert_eq!(payload[0], 0x10);
        assert_eq!(PayloadKind::split(&payload).unwrap().0, PayloadKind::LogBatch);
        let back = LogBatch::decode(&payload).unwrap();
        assert_eq!(back, b);
        assert_eq!(back.len(), 3);
        assert!(!back.is_empty());

        // `seq` sits next to the item's own fields.
        let v: serde_json::Value = serde_json::from_slice(&payload[1..]).unwrap();
        assert_eq!(v["events"][0]["seq"], 1);
        assert_eq!(v["events"][0]["level"], "WARN");
        assert_eq!(v["audits"][0]["seq"], 3);
        assert_eq!(v["audits"][0]["kind"], "order_accepted");
        assert_eq!(v["audits"][0]["detail"]["qty"], 100);
    }

    #[test]
    fn empty_lists_are_omitted_and_optional() {
        let b = LogBatch::new(7, "reply");
        assert!(b.is_empty());
        let payload = b.encode().unwrap();
        assert_eq!(&payload[1..], br#"{"boot_id":7,"service":"reply"}"#);
        assert_eq!(LogBatch::decode(&payload).unwrap(), b);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let mut payload = vec![0x10];
        payload.extend_from_slice(
            br#"{"boot_id":2,"service":"account","future":1,"events":[{"seq":5,"level":"ERROR","source":"s","text":"t","ts_us":9,"extra":"x"}]}"#
        );
        let b = LogBatch::decode(&payload).unwrap();
        assert_eq!(b.events[0].seq, 5);
        assert_eq!(b.events[0].item.level, LogLevel::Error);
    }

    #[test]
    fn decode_errors_are_classified() {
        assert_eq!(LogBatch::decode(&[]).unwrap_err(), DecodeError::Empty);
        assert_eq!(LogBatch::decode(&[]).unwrap_err().reason(), "empty_payload");
        for kind in [0x01, 0x06, 0x11, 0x7f] {
            let err = LogBatch::decode(&[kind, b'{', b'}']).unwrap_err();
            assert_eq!(err, DecodeError::Kind(kind));
            assert_eq!(err.reason(), "unsupported_payload_kind");
        }
        for body in [&b"not json"[..], b"{}", b"[]", br#"{"boot_id":-1,"service":"a"}"#] {
            let mut p = vec![0x10];
            p.extend_from_slice(body);
            assert_eq!(
                LogBatch::decode(&p).unwrap_err().reason(),
                "bad_json",
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        let invalid = |b: LogBatch| LogBatch::decode(&b.encode().unwrap()).unwrap_err();
        for boot_id in [0, MAX_BOOT_ID + 1, u64::MAX] {
            let err = invalid(LogBatch::new(boot_id, "account"));
            assert_eq!(err.reason(), "invalid_batch");
            assert!(err.to_string().contains("boot_id"), "{err}");
        }
        assert!(LogBatch::decode(&LogBatch::new(MAX_BOOT_ID, "a").encode().unwrap()).is_ok());
        for service in ["", "x".repeat(MAX_SERVICE_CHARS + 1).as_str(), "acc\nount"] {
            assert_eq!(invalid(LogBatch::new(1, service)).reason(), "invalid_batch");
        }
        // Characters, not bytes, are counted.
        assert!(LogBatch::new(1, "\u{5e33}".repeat(MAX_SERVICE_CHARS))
            .validate()
            .is_ok());
    }

    #[test]
    fn item_rules() {
        let ok = LogEvent::new(LogLevel::Info, "s".repeat(MAX_SOURCE_CHARS), "");
        assert!(ok.validate().is_ok());
        for source in ["".to_string(), "s".repeat(MAX_SOURCE_CHARS + 1), "a\tb".to_string()] {
            let err = LogEvent::new(LogLevel::Info, source, "t").validate().unwrap_err();
            assert!(err.starts_with("source"), "{err}");
        }
        assert!(audit().validate().is_ok());
        let mut a = audit();
        a.kind = String::new();
        assert!(a.validate().unwrap_err().starts_with("kind"));
        a.kind = "k".repeat(MAX_KIND_CHARS + 1);
        assert!(a.validate().unwrap_err().starts_with("kind"));
        let mut a = audit();
        a.service = "s".repeat(MAX_SERVICE_CHARS + 1);
        assert!(a.validate().unwrap_err().starts_with("service"));
    }

    #[test]
    fn unicode_text_round_trips() {
        let mut b = LogBatch::new(1, "account");
        b.push_event(
            1,
            LogEvent::new(
                LogLevel::Info,
                "\u{4f86}\u{6e90}",
                "\u{59d4}\u{8a17} \u{1f680} \u{0} \"quoted\" \\ end",
            )
            .with_context("\u{8108}\u{7d61}"),
        );
        let back = LogBatch::decode(&b.encode().unwrap()).unwrap();
        assert_eq!(back, b);
    }

    #[test]
    fn boot_ids_fit_a_signed_column() {
        for _ in 0..1_000 {
            let id = new_boot_id();
            assert!((1..=MAX_BOOT_ID).contains(&id));
            assert!(i64::try_from(id).is_ok());
        }
        assert_ne!(new_boot_id(), new_boot_id());
    }
}
