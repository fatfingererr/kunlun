//! The records kunlun-system keeps in memory, one per row of the master tables, and their row
//! form for write sets (K28) and `system_state` pages (K12).
//!
//! | Record | Table | Key |
//! |---|---|---|
//! | [`User`] | `sys_user` | `id` |
//! | [`Assignment`] | `sys_user_fund` | `user_id, fund_code` |
//! | [`Fund`] | `sys_fund` | `code` |
//! | [`Account`] | `sys_account` | `full_account` |
//! | [`Funding`] (a ledger projection, [`crate::ledger::model`]) | `account_funding` | `full_account, asset_key` |
//!
//! An upsert row carries every column of its table ([`kunlun_system_schema::Table::check_row`]):
//! absent optional values are written as `null`. Reading accepts what the data service answers:
//! integers, booleans, JSON values, and `null` or a missing column for an optional value.

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::manager::model::{FundStatus, Role, UserStatus};
use kunlun_common::market::Market;
use kunlun_common::system_store::Row;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

/// Table of [`User`].
pub const T_USER: &str = "sys_user";
/// Table of [`Assignment`].
pub const T_USER_FUND: &str = "sys_user_fund";
/// Table of [`Fund`].
pub const T_FUND: &str = "sys_fund";
/// Table of [`Account`].
pub const T_ACCOUNT: &str = "sys_account";
pub use crate::ledger::model::{Funding, T_FUNDING};
/// The audit trail.
pub const T_AUDIT: &str = "audit_log";

/// Highest seven-digit account number; `0000000` is reserved and never assigned.
pub const MAX_ACCOUNT_SEQ: u32 = 9_999_999;

/// A manager-app user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// Id.
    pub id: u64,
    /// Login name.
    pub username: String,
    /// Display name.
    pub display_name: String,
    /// Role.
    pub role: Role,
    /// Status.
    pub status: UserStatus,
    /// Argon2id PHC hash.
    pub password_hash: String,
    /// The next login must change the password first.
    pub must_change_password: bool,
    /// Stored failure count (login failures themselves are counted in memory).
    pub failed_logins: i64,
    /// Stored lock (login locks themselves are kept in memory).
    pub locked_until_us: Option<i64>,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    pub created_by: Option<u64>,
    /// Last change.
    pub updated_us: i64,
    /// Stored last login.
    pub last_login_us: Option<i64>,
    /// Optimistic-lock version.
    pub version: u64,
}

/// A manager assigned to a fund.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// User.
    pub user_id: u64,
    /// Fund.
    pub fund_code: String,
    /// When.
    pub granted_us: i64,
    /// By whom.
    pub granted_by: Option<u64>,
}

/// A fund.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fund {
    /// Four-character code.
    pub code: String,
    /// Name.
    pub name: String,
    /// Status.
    pub status: FundStatus,
    /// The number the next account gets (1 ..= [`MAX_ACCOUNT_SEQ`], or beyond when exhausted).
    pub next_account_seq: u32,
    /// Default risk settings of new accounts (reserved).
    pub risk_defaults: Option<Value>,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    pub created_by: Option<u64>,
    /// Last change.
    pub updated_us: i64,
    /// Optimistic-lock version.
    pub version: u64,
}

/// A trading account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Fund plus seven-digit number.
    pub full_account: FullAccount,
    /// Fund.
    pub fund_code: String,
    /// Seven-digit number.
    pub seq: u32,
    /// Display name.
    pub name: String,
    /// Status.
    pub status: AccountStatus,
    /// Markets it may trade.
    pub markets: Vec<Market>,
    /// Argon2id PHC hash of the trading password.
    pub password_hash: Option<String>,
    /// The password was issued by a manager.
    pub must_change_password: bool,
    /// DMA settings.
    pub dma: Option<Value>,
    /// Risk settings (reserved).
    pub risk: Option<Value>,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    pub created_by: Option<u64>,
    /// Last change.
    pub updated_us: i64,
    /// Closing time.
    pub closed_us: Option<i64>,
    /// Optimistic-lock version.
    pub version: u64,
}

/// Reads the columns of one row, naming the table in errors.
struct Reader<'a> {
    table: &'static str,
    row: &'a Row,
}

impl<'a> Reader<'a> {
    fn new(table: &'static str, row: &'a Row) -> Self {
        Self { table, row }
    }

    fn value(&self, k: &str) -> Option<&'a Value> {
        self.row.get(k).filter(|v| !v.is_null())
    }

    fn missing(&self, k: &str) -> String {
        format!("{}.{k} is missing or of the wrong type", self.table)
    }

    fn str(&self, k: &str) -> Result<String, String> {
        self.value(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| self.missing(k))
    }

    fn opt_str(&self, k: &str) -> Option<String> {
        self.value(k).and_then(Value::as_str).map(str::to_string)
    }

    fn i64(&self, k: &str) -> Result<i64, String> {
        self.value(k).and_then(Value::as_i64).ok_or_else(|| self.missing(k))
    }

    fn u64(&self, k: &str) -> Result<u64, String> {
        let v = self.i64(k)?;
        u64::try_from(v).map_err(|_| format!("{}.{k} is negative: {v}", self.table))
    }

    fn opt_i64(&self, k: &str) -> Option<i64> {
        self.value(k).and_then(Value::as_i64)
    }

    fn opt_u64(&self, k: &str) -> Option<u64> {
        self.opt_i64(k).and_then(|v| u64::try_from(v).ok())
    }

    fn bool(&self, k: &str) -> Result<bool, String> {
        match self.value(k) {
            Some(Value::Bool(b)) => Ok(*b),
            Some(Value::Number(n)) if n.as_i64().is_some() => Ok(n.as_i64() != Some(0)),
            _ => Err(self.missing(k)),
        }
    }

    fn json(&self, k: &str) -> Option<Value> {
        self.value(k).cloned()
    }

    fn parsed<T: DeserializeOwned>(&self, k: &str) -> Result<T, String> {
        let v = self.value(k).ok_or_else(|| self.missing(k))?;
        serde_json::from_value(v.clone()).map_err(|e| format!("{}.{k} {v}: {e}", self.table))
    }
}

/// Wire text of an enum (its serde name).
fn name_of<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn int(v: u64) -> Value {
    Value::from(i64::try_from(v).unwrap_or(i64::MAX))
}

fn opt_int(v: Option<u64>) -> Value {
    v.map_or(Value::Null, int)
}

fn obj(v: Value) -> Row {
    match v {
        Value::Object(m) => m,
        _ => Row::new(),
    }
}

impl User {
    /// The `sys_user` row.
    pub fn to_row(&self) -> Row {
        obj(json!({
            "id": int(self.id),
            "username": self.username,
            "display_name": self.display_name,
            "role": name_of(&self.role),
            "status": name_of(&self.status),
            "password_hash": self.password_hash,
            "must_change_password": self.must_change_password,
            "failed_logins": self.failed_logins,
            "locked_until_us": self.locked_until_us,
            "created_us": self.created_us,
            "created_by": opt_int(self.created_by),
            "updated_us": self.updated_us,
            "last_login_us": self.last_login_us,
            "version": int(self.version),
        }))
    }

    /// The record of a `sys_user` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let r = Reader::new(T_USER, row);
        Ok(Self {
            id: r.u64("id")?,
            username: r.str("username")?,
            display_name: r.opt_str("display_name").unwrap_or_default(),
            role: r.parsed("role")?,
            status: r.parsed("status")?,
            password_hash: r.str("password_hash")?,
            must_change_password: r.bool("must_change_password")?,
            failed_logins: r.opt_i64("failed_logins").unwrap_or(0),
            locked_until_us: r.opt_i64("locked_until_us"),
            created_us: r.i64("created_us")?,
            created_by: r.opt_u64("created_by"),
            updated_us: r.i64("updated_us")?,
            last_login_us: r.opt_i64("last_login_us"),
            version: r.u64("version")?,
        })
    }
}

impl Assignment {
    /// The `sys_user_fund` row.
    pub fn to_row(&self) -> Row {
        obj(json!({
            "user_id": int(self.user_id),
            "fund_code": self.fund_code,
            "granted_us": self.granted_us,
            "granted_by": opt_int(self.granted_by),
        }))
    }

    /// The key of a `sys_user_fund` row (a delete).
    pub fn key_row(user_id: u64, fund_code: &str) -> Row {
        obj(json!({ "user_id": int(user_id), "fund_code": fund_code }))
    }

    /// The record of a `sys_user_fund` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let r = Reader::new(T_USER_FUND, row);
        Ok(Self {
            user_id: r.u64("user_id")?,
            fund_code: r.str("fund_code")?,
            granted_us: r.i64("granted_us")?,
            granted_by: r.opt_u64("granted_by"),
        })
    }
}

impl Fund {
    /// The `sys_fund` row.
    pub fn to_row(&self) -> Row {
        obj(json!({
            "code": self.code,
            "name": self.name,
            "status": name_of(&self.status),
            "next_account_seq": self.next_account_seq,
            "risk_defaults": self.risk_defaults,
            "created_us": self.created_us,
            "created_by": opt_int(self.created_by),
            "updated_us": self.updated_us,
            "version": int(self.version),
        }))
    }

    /// The record of a `sys_fund` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let r = Reader::new(T_FUND, row);
        let next = r.i64("next_account_seq")?;
        Ok(Self {
            code: r.str("code")?,
            name: r.str("name")?,
            status: r.parsed("status")?,
            next_account_seq: u32::try_from(next.max(1)).unwrap_or(u32::MAX),
            risk_defaults: r.json("risk_defaults"),
            created_us: r.i64("created_us")?,
            created_by: r.opt_u64("created_by"),
            updated_us: r.i64("updated_us")?,
            version: r.u64("version")?,
        })
    }
}

impl Account {
    /// The `sys_account` row.
    pub fn to_row(&self) -> Row {
        obj(json!({
            "full_account": self.full_account.to_string(),
            "fund_code": self.fund_code,
            "seq": self.seq,
            "name": self.name,
            "status": name_of(&self.status),
            "markets": name_of(&self.markets),
            "password_hash": self.password_hash,
            "must_change_password": self.must_change_password,
            "dma": self.dma,
            "risk": self.risk,
            "created_us": self.created_us,
            "created_by": opt_int(self.created_by),
            "updated_us": self.updated_us,
            "closed_us": self.closed_us,
            "version": int(self.version),
        }))
    }

    /// The record of a `sys_account` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let r = Reader::new(T_ACCOUNT, row);
        let full: FullAccount = r
            .str("full_account")?
            .parse()
            .map_err(|e| format!("{T_ACCOUNT}.full_account: {e}"))?;
        let seq = r.i64("seq")?;
        Ok(Self {
            full_account: full,
            fund_code: r.str("fund_code")?,
            seq: u32::try_from(seq).map_err(|_| format!("{T_ACCOUNT}.seq {seq} is out of range"))?,
            name: r.opt_str("name").unwrap_or_default(),
            status: r.parsed("status")?,
            markets: r.value("markets").map_or(Ok(Vec::new()), |_| r.parsed("markets"))?,
            password_hash: r.opt_str("password_hash"),
            must_change_password: r.bool("must_change_password")?,
            dma: r.json("dma"),
            risk: r.json("risk"),
            created_us: r.i64("created_us")?,
            created_by: r.opt_u64("created_by"),
            updated_us: r.i64("updated_us")?,
            closed_us: r.opt_i64("closed_us"),
            version: r.u64("version")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::model::Role;
    use kunlun_common::system_store::{TableRows, WriteSet};
    use kunlun_system_schema::{check_write_set, table, RowOp};

    pub(crate) fn user() -> User {
        User {
            id: 7,
            username: "mgr01".into(),
            display_name: "Manager One".into(),
            role: Role::Manager,
            status: UserStatus::Active,
            password_hash: "$argon2id$v=19$m=256,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2g".into(),
            must_change_password: true,
            failed_logins: 0,
            locked_until_us: None,
            created_us: 10,
            created_by: Some(1),
            updated_us: 11,
            last_login_us: None,
            version: 2,
        }
    }

    pub(crate) fn account() -> Account {
        Account {
            full_account: "B0010000001".parse().unwrap(),
            fund_code: "B001".into(),
            seq: 1,
            name: "Client one".into(),
            status: AccountStatus::Suspended,
            markets: vec![Market::CnA, Market::Fx],
            password_hash: Some("$argon2id$v=19$m=256,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2g".into()),
            must_change_password: true,
            dma: None,
            risk: Some(json!({"max_order": 5})),
            created_us: 1,
            created_by: Some(7),
            updated_us: 2,
            closed_us: None,
            version: 3,
        }
    }

    #[test]
    fn rows_round_trip_and_pass_the_catalog() {
        let u = user();
        let a = account();
        let b = Fund {
            code: "B001".into(),
            name: "Fund one".into(),
            status: FundStatus::Active,
            next_account_seq: 2,
            risk_defaults: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            version: 1,
        };
        let g = Assignment {
            user_id: 7,
            fund_code: "B001".into(),
            granted_us: 5,
            granted_by: Some(1),
        };
        assert_eq!(User::from_row(&u.to_row()).unwrap(), u);
        assert_eq!(Account::from_row(&a.to_row()).unwrap(), a);
        assert_eq!(Fund::from_row(&b.to_row()).unwrap(), b);
        assert_eq!(Assignment::from_row(&g.to_row()).unwrap(), g);
        assert_eq!(a.to_row()["markets"], json!(["cna", "fx"]));
        for (t, row) in [
            (T_USER, u.to_row()),
            (T_ACCOUNT, a.to_row()),
            (T_FUND, b.to_row()),
            (T_USER_FUND, g.to_row()),
        ] {
            table(t)
                .unwrap()
                .check_row(RowOp::Upsert, &row)
                .unwrap_or_else(|e| panic!("{t}: {e}"));
        }
        table(T_USER_FUND)
            .unwrap()
            .check_row(RowOp::Delete, &Assignment::key_row(7, "B001"))
            .unwrap();
        let mut upserts = TableRows::new();
        upserts.insert(T_USER.into(), vec![u.to_row()]);
        let ws = WriteSet {
            epoch: 1,
            write_set_uid: crate::store::ulid::new_ulid(),
            prev_seq: 0,
            seq_from: 1,
            seq_to: 1,
            inserts: TableRows::new(),
            upserts,
            deletes: TableRows::new(),
        };
        check_write_set(&ws).unwrap();
        // Booleans stored as integers (MySQL SMALLINT) read back too.
        let mut row = u.to_row();
        row.insert("must_change_password".into(), json!(0));
        assert!(!User::from_row(&row).unwrap().must_change_password);
        row.remove("username");
        assert!(User::from_row(&row).unwrap_err().contains("username"));
        let f = Funding::from_row(&obj(json!({"full_account": "B0010000001", "asset_key": "cash:CNY", "asset_kind": "cash", "ccy": "CNY", "net_amount_minor": 0, "net_qty": null}))).unwrap();
        assert!(!f.is_open());
    }
}
