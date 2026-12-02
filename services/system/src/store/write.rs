//! What an operation hands the store actor, and the write set built from it.
//!
//! An operation's `prepare` runs inside the actor against the current [`State`] and returns a
//! [`Prepared`]: the state [`Change`]s, the audit entry and the result. The actor turns it into
//! one write set:
//!
//! | Part | Rows |
//! |---|---|
//! | `upserts` / `deletes` | the row of every change, whole ([`Change::add_rows`]) |
//! | `inserts.audit_log` | one row per operation, `audit_seq` from the write set's sequence range |
//! | further `inserts` | rows an operation adds itself ([`Prepared::inserts`]), numbered with [`WriteCtx::seq`] |
//!
//! Sequence numbers come from the store head: `seq_from = head + 1`, one number per inserted row
//! (at least one), so `audit_seq` and the other `*_seq` columns are unique and increase across
//! restarts, and the next number after a restart is the `head_seq` that `open` reports.
//!
//! The audit row's `detail.reply` keeps the operation's result without one-time passwords, so a
//! repeated `request_id` can be answered with the original result after a restart too.

use kunlun_common::manager::model::Role;
use kunlun_common::manager::ManagerError;
use kunlun_common::system_store::{Row, TableRows, WriteSet};
use serde_json::{json, Map, Value};

use super::model::T_AUDIT;
use super::state::{Change, State};
use super::ulid::new_ulid;
use super::Notice;

/// Who performs an operation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Caller {
    /// User id; `None` for kunlun-system itself (the first admin).
    pub user_id: Option<u64>,
    /// Username.
    pub username: String,
    /// Role.
    pub role: Option<Role>,
    /// Address of the manager-app.
    pub peer_ip: Option<String>,
    /// Session.
    pub session_id: Option<u64>,
    /// Manager-app version.
    pub client_version: Option<String>,
}

impl Caller {
    /// kunlun-system acting on its own.
    pub fn system() -> Self {
        Self {
            username: "kunlun-system".into(),
            ..Self::default()
        }
    }
}

/// The audit row of an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audit {
    /// Operation (`account.create`, …).
    pub op: String,
    /// Object (`fund:B001`, `user:7`, `account:B0010000001`, `store`).
    pub target: String,
    /// Fund the operation concerns; `None` for users and the store (admins only see those).
    pub fund_code: Option<String>,
    /// State before (never a password hash).
    pub before: Option<Value>,
    /// State after (never a password hash).
    pub after: Option<Value>,
    /// The row's `audit_uid`; a new ULID when `None`.
    pub uid: Option<String>,
    /// Members added to the row's `detail` (beside `reply`, `session_id`, `client_version`).
    pub detail: Map<String, Value>,
}

impl Audit {
    /// An audit entry of `op` on `target`.
    pub fn new(op: &str, target: impl Into<String>) -> Self {
        Self {
            op: op.to_string(),
            target: target.into(),
            fund_code: None,
            before: None,
            after: None,
            uid: None,
            detail: Map::new(),
        }
    }

    /// With this `audit_uid`.
    pub fn uid(mut self, uid: impl Into<String>) -> Self {
        self.uid = Some(uid.into());
        self
    }

    /// With `key` in the row's `detail`.
    pub fn detail(mut self, key: &str, v: impl serde::Serialize) -> Self {
        self.detail
            .insert(key.to_string(), serde_json::to_value(v).unwrap_or(Value::Null));
        self
    }

    /// For fund `code`.
    pub fn fund(mut self, code: &str) -> Self {
        self.fund_code = Some(code.to_string());
        self
    }

    /// With the state before.
    pub fn before(mut self, v: impl serde::Serialize) -> Self {
        self.before = serde_json::to_value(v).ok();
        self
    }

    /// With the state after.
    pub fn after(mut self, v: impl serde::Serialize) -> Self {
        self.after = serde_json::to_value(v).ok();
        self
    }
}

/// The outcome of an operation's `prepare`.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// State changes, applied once the write set is confirmed.
    pub changes: Vec<Change>,
    /// Further rows of append-only tables (numbered with [`WriteCtx::seq`]).
    pub inserts: TableRows,
    /// The audit row; `None` only for an operation that changes nothing.
    pub audit: Option<Audit>,
    /// The result JSON.
    pub result: Value,
    /// Ledger transaction of the write set, if any.
    pub txn_uid: Option<String>,
    /// Users whose sessions are closed once the change is confirmed, with the reason.
    pub revoke: Vec<(u64, &'static str)>,
    /// Notices sent once the change is confirmed.
    pub notices: Vec<Notice>,
}

impl Prepared {
    /// A write of `changes` audited by `audit`, answering `result`.
    pub fn new(changes: Vec<Change>, audit: Audit, result: impl serde::Serialize) -> Self {
        Self {
            changes,
            inserts: TableRows::new(),
            audit: Some(audit),
            result: serde_json::to_value(result).unwrap_or(Value::Null),
            txn_uid: None,
            revoke: Vec::new(),
            notices: Vec::new(),
        }
    }

    /// A write of rows of append-only tables only (numbered with [`WriteCtx::seq`]), without an
    /// audit row, answering `result`.
    pub fn rows(inserts: TableRows, result: impl serde::Serialize) -> Self {
        Self {
            inserts,
            audit: None,
            ..Self::unchanged(result)
        }
    }

    /// An operation that changes nothing and writes nothing.
    pub fn unchanged(result: impl serde::Serialize) -> Self {
        Self {
            changes: Vec::new(),
            inserts: TableRows::new(),
            audit: None,
            result: serde_json::to_value(result).unwrap_or(Value::Null),
            txn_uid: None,
            revoke: Vec::new(),
            notices: Vec::new(),
        }
    }

    /// Closes the sessions of `user_id` once confirmed.
    pub fn revoking(mut self, user_id: u64, reason: &'static str) -> Self {
        self.revoke.push((user_id, reason));
        self
    }

    /// Sends `notice` once confirmed.
    pub fn notifying(mut self, notice: Notice) -> Self {
        self.notices.push(notice);
        self
    }

    /// Whether there is nothing to write.
    pub fn is_unchanged(&self) -> bool {
        self.audit.is_none() && self.changes.is_empty() && self.inserts.is_empty()
    }
}

/// Context of one `prepare`: the time, the sequence numbers and the id of the write set.
#[derive(Debug, Clone)]
pub struct WriteCtx {
    /// Time of the operation (UTC microseconds).
    pub now_us: i64,
    next_seq: u64,
    write_set_uid: String,
}

impl WriteCtx {
    /// Context of a write set following `head_seq`.
    pub fn new(now_us: i64, head_seq: u64) -> Self {
        Self {
            now_us,
            next_seq: head_seq + 1,
            write_set_uid: new_ulid(),
        }
    }

    /// The id the write set gets (ledger rows name the write set that stores them).
    pub fn write_set_uid(&self) -> &str {
        &self.write_set_uid
    }

    /// The next sequence number of the write set.
    pub fn seq(&mut self) -> u64 {
        let s = self.next_seq;
        self.next_seq += 1;
        s
    }

    /// The first number not used.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }
}

/// An operation's `prepare`: reads the state, returns what to write or the error to answer.
pub type PrepareFn = Box<dyn FnOnce(&State, &mut WriteCtx) -> Result<Prepared, ManagerError> + Send>;

/// The result without one-time passwords (every `temp_password` member removed).
pub fn redact(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| k.as_str() != "temp_password")
                .map(|(k, v)| (k.clone(), redact(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(redact).collect()),
        other => other.clone(),
    }
}

fn opt_int(v: Option<u64>) -> Value {
    v.and_then(|v| i64::try_from(v).ok()).map_or(Value::Null, Value::from)
}

/// The audit row of `audit` by `caller`.
pub fn audit_row(
    audit: &Audit,
    caller: &Caller,
    request_id: Option<&str>,
    audit_seq: u64,
    now_us: i64,
    reply: &Value,
) -> Row {
    let mut detail = audit.detail.clone();
    detail.insert("reply".into(), redact(reply));
    if let Some(s) = caller.session_id {
        detail.insert("session_id".into(), json!(s));
    }
    if let Some(v) = &caller.client_version {
        detail.insert("client_version".into(), json!(v));
    }
    let row = json!({
        "audit_uid": audit.uid.clone().unwrap_or_else(new_ulid),
        "audit_seq": audit_seq,
        "ts_us": now_us,
        "fund_code": audit.fund_code,
        "actor_user_id": opt_int(caller.user_id),
        "actor_role": caller.role.map(|r| serde_json::to_value(r).unwrap_or(Value::Null)),
        "peer_ip": caller.peer_ip,
        "op": audit.op,
        "target": audit.target,
        "request_id": request_id,
        "before": audit.before,
        "after": audit.after,
        "result": "ok",
        "detail": Value::Object(detail),
    });
    match row {
        Value::Object(m) => m,
        _ => Row::new(),
    }
}

/// The write set of `prepared` following `head_seq` under writer `epoch`. `ctx` is the context
/// `prepare` ran with (the numbers it took stay taken).
pub fn build_write_set(
    epoch: u64,
    head_seq: u64,
    mut ctx: WriteCtx,
    prepared: &Prepared,
    caller: &Caller,
    request_id: Option<&str>,
) -> WriteSet {
    let mut inserts = prepared.inserts.clone();
    let mut upserts = TableRows::new();
    let mut deletes = TableRows::new();
    for c in &prepared.changes {
        c.add_rows(&mut inserts, &mut upserts, &mut deletes);
    }
    if let Some(a) = &prepared.audit {
        let seq = ctx.seq();
        inserts.entry(T_AUDIT.to_string()).or_default().push(audit_row(
            a,
            caller,
            request_id,
            seq,
            ctx.now_us,
            &prepared.result,
        ));
    }
    let seq_from = head_seq + 1;
    let seq_to = ctx.next_seq().saturating_sub(1).max(seq_from);
    WriteSet {
        epoch,
        write_set_uid: ctx.write_set_uid,
        prev_seq: head_seq,
        seq_from,
        seq_to,
        inserts,
        upserts,
        deletes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::model::{FundStatus, UserStatus};
    use kunlun_system_schema::check_write_set;

    use crate::store::model::{Assignment, Fund, User};

    #[test]
    fn write_sets_number_their_rows_and_pass_the_catalog() {
        let user = User {
            id: 2,
            username: "mgr01".into(),
            display_name: String::new(),
            role: Role::Manager,
            status: UserStatus::Active,
            password_hash: "$argon2id$v=19$m=256,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2g".into(),
            must_change_password: true,
            failed_logins: 0,
            locked_until_us: None,
            created_us: 1,
            created_by: Some(1),
            updated_us: 1,
            last_login_us: None,
            version: 1,
        };
        let fund = Fund {
            code: "B001".into(),
            name: "One".into(),
            status: FundStatus::Active,
            next_account_seq: 1,
            risk_defaults: None,
            created_us: 1,
            created_by: Some(1),
            updated_us: 1,
            version: 1,
        };
        let changes = vec![
            Change::Fund(fund),
            Change::User(user),
            Change::Assign(Assignment {
                user_id: 2,
                fund_code: "B001".into(),
                granted_us: 1,
                granted_by: Some(1),
            }),
        ];
        let p = Prepared::new(
            changes,
            Audit::new("fund.create", "fund:B001")
                .fund("B001")
                .after(json!({"code": "B001"})),
            json!({"temp_password": "x", "fund": {"code": "B001"}}),
        );
        let caller = Caller {
            user_id: Some(1),
            username: "admin".into(),
            role: Some(Role::Admin),
            peer_ip: Some("127.0.0.1".into()),
            session_id: Some(3),
            client_version: None,
        };
        let ws = build_write_set(4, 41, WriteCtx::new(100, 41), &p, &caller, Some("r-1"));
        assert_eq!((ws.prev_seq, ws.seq_from, ws.seq_to), (41, 42, 42));
        check_write_set(&ws).unwrap();
        ws.validate().unwrap();
        let audit = &ws.inserts[T_AUDIT][0];
        assert_eq!(audit["audit_seq"], json!(42));
        assert_eq!(audit["request_id"], json!("r-1"));
        assert_eq!(
            audit["detail"]["reply"],
            json!({"fund": {"code": "B001"}}),
            "one-time passwords stay out of the database"
        );
        assert_eq!(ws.upserts["sys_user_fund"].len(), 1);

        // Rows an operation numbers itself come first; the audit row takes the next number.
        let mut ctx = WriteCtx::new(100, 10);
        assert_eq!((ctx.seq(), ctx.seq()), (11, 12));
        let p = Prepared::new(vec![], Audit::new("store.unblock", "store"), json!({}));
        let ws = build_write_set(4, 10, ctx, &p, &Caller::system(), None);
        assert_eq!((ws.seq_from, ws.seq_to), (11, 13));
        assert_eq!(ws.inserts[T_AUDIT][0]["audit_seq"], json!(13));
        assert!(ws.inserts[T_AUDIT][0]["actor_user_id"].is_null());
        check_write_set(&ws).unwrap();
        assert!(Prepared::unchanged(json!({})).is_unchanged());
    }
}
