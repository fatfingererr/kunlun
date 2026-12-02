//! The table catalog of `kunlun_system`: every table kunlun-system writes through K28 and reads
//! through `system_state`, with its kind, key and columns.
//!
//! | Kind | Write-set part | Meaning |
//! |---|---|---|
//! | [`TableKind::Upsert`] | `upserts` (and `deletes` when [`Table::deletable`]) | One row per key; an upsert carries the whole row and replaces the stored one (absent nullable columns become `NULL`) |
//! | [`TableKind::AppendOnly`] | `inserts` | Rows are only ever inserted; the key makes a resend or a replay a duplicate |
//!
//! Column types and their storage:
//!
//! | [`ColumnType`] | JSON in a row | MySQL | SQLite |
//! |---|---|---|---|
//! | `Int` | integer | `BIGINT` | `INTEGER` |
//! | `Text(n)` | string of at most `n` characters, no control characters | `VARCHAR(n)`/`CHAR(n)` `utf8mb4_bin` | `TEXT` |
//! | `Decimal` | non-negative decimal string, at most 10 decimal places | `DECIMAL(38,10)` | `TEXT` |
//! | `SignedDecimal` | decimal string that may be negative, at most 10 decimal places | `DECIMAL(38,10)` | `TEXT` |
//! | `Bool` | `true`/`false` | `SMALLINT` 0/1 | `INTEGER` 0/1 |
//! | `Json` | any value, stored as its text | `TEXT`, `MEDIUMTEXT` or `LONGTEXT` | `TEXT` |
//!
//! A decimal is read back in its shortest form ([`normalize_decimal`]): MySQL returns the ten
//! decimal places of the column, SQLite the string as written, and both become the same text.
//!
//! The text form of a key ([`Table::key_text`]) is the compact JSON array of the key values in
//! key order, e.g. `["B0010000001"]` or `[7,"B001"]`. It is the cursor of `system_state` pages and
//! the identity of a deleted row in the data service's buffer. Pages ascend by key
//! ([`compare_keys`]): integers by value, text by bytes, as `ORDER BY` does with `utf8mb4_bin`
//! and SQLite's `BINARY` collation.
//!
//! The data service keeps four further tables for itself ([`STORE_TABLES`]); no write set may
//! name them and `system_state` does not read them.

use std::cmp::Ordering;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::check;
use kunlun_common::manager::model::Holder;
use serde_json::{Map, Value};

/// Type of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    /// Signed 64-bit integer.
    Int,
    /// Text of at most this many characters.
    Text(u16),
    /// Non-negative decimal string with at most 10 decimal places.
    Decimal,
    /// Decimal string that may be negative, with at most 10 decimal places.
    SignedDecimal,
    /// `true` or `false`.
    Bool,
    /// Any JSON value, stored as its text.
    Json,
}

/// Further rule on a text column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Any text within the length.
    Free,
    /// A ULID (26 Crockford base-32 characters).
    Ulid,
    /// A fund code: four ASCII letters or digits.
    Fund,
    /// A full account: fund code plus seven digits.
    Account,
    /// A ledger holder: `EXT`, `B:{fund}` or `A:{full_account}`.
    Holder,
}

/// One column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    /// Name.
    pub name: &'static str,
    /// Type.
    pub ty: ColumnType,
    /// Whether the column may be `NULL` (and therefore absent from a row).
    pub nullable: bool,
    /// Further rule of a text column.
    pub format: Format,
    /// The values a text column may take; empty for any value.
    pub values: &'static [&'static str],
}

const fn col(name: &'static str, ty: ColumnType, nullable: bool) -> Column {
    Column {
        name,
        ty,
        nullable,
        format: Format::Free,
        values: &[],
    }
}

const fn int(name: &'static str) -> Column {
    col(name, ColumnType::Int, false)
}

const fn int_null(name: &'static str) -> Column {
    col(name, ColumnType::Int, true)
}

const fn text(name: &'static str, n: u16) -> Column {
    col(name, ColumnType::Text(n), false)
}

const fn text_null(name: &'static str, n: u16) -> Column {
    col(name, ColumnType::Text(n), true)
}

const fn fmt(name: &'static str, n: u16, format: Format, nullable: bool) -> Column {
    Column {
        name,
        ty: ColumnType::Text(n),
        nullable,
        format,
        values: &[],
    }
}

const fn one_of(name: &'static str, n: u16, values: &'static [&'static str], nullable: bool) -> Column {
    Column {
        name,
        ty: ColumnType::Text(n),
        nullable,
        format: Format::Free,
        values,
    }
}

const fn dec(name: &'static str) -> Column {
    col(name, ColumnType::Decimal, false)
}

const fn dec_null(name: &'static str) -> Column {
    col(name, ColumnType::Decimal, true)
}

const fn signed_dec_null(name: &'static str) -> Column {
    col(name, ColumnType::SignedDecimal, true)
}

const fn boolean(name: &'static str) -> Column {
    col(name, ColumnType::Bool, false)
}

const fn json(name: &'static str) -> Column {
    col(name, ColumnType::Json, false)
}

const fn json_null(name: &'static str) -> Column {
    col(name, ColumnType::Json, true)
}

const fn ulid(name: &'static str) -> Column {
    fmt(name, 26, Format::Ulid, false)
}

const fn ulid_null(name: &'static str) -> Column {
    fmt(name, 26, Format::Ulid, true)
}

const fn fund(name: &'static str) -> Column {
    fmt(name, 4, Format::Fund, false)
}

const fn fund_null(name: &'static str) -> Column {
    fmt(name, 4, Format::Fund, true)
}

const fn account(name: &'static str) -> Column {
    fmt(name, 11, Format::Account, false)
}

const fn holder(name: &'static str) -> Column {
    fmt(name, 24, Format::Holder, false)
}

/// Roles of manager-app users.
pub const ROLES: &[&str] = &["admin", "manager"];
/// Statuses of manager-app users.
pub const USER_STATUSES: &[&str] = &["active", "disabled"];
/// Statuses of funds.
pub const FUND_STATUSES: &[&str] = &["active", "closed"];
/// Statuses of trading accounts.
pub const ACCOUNT_STATUSES: &[&str] = &["active", "suspended", "closed"];
/// Kinds of ledger transactions.
pub const TRANSFER_KINDS: &[&str] = &["fund", "defund", "allocate", "recall", "reverse"];
/// States of ledger transactions.
pub const TRANSFER_STATES: &[&str] = &["requested", "pending", "effective", "partial", "rejected", "cancelled"];
/// Kinds of ledger events.
pub const EVENT_KINDS: &[&str] = &[
    "executed",
    "request_rejected",
    "reserved",
    "accepted",
    "published",
    "applied",
    "applied_partial",
    "apply_rejected",
    "cancelled",
    "reversed_by",
];
/// Who causes ledger events.
pub const EVENT_SOURCES: &[&str] = &["manager_app", "scheduler", "position", "system"];
/// Sub-ledgers of holders.
pub const BUCKETS: &[&str] = &["ext", "free", "reserved", "net_funded"];
/// Policies of recalls.
pub const PARTIAL_POLICIES: &[&str] = &["allow", "deny"];
/// Kinds of assets.
pub const ASSET_KINDS: &[&str] = &["cash", "stock"];
/// Markets.
pub const MARKETS: &[&str] = &["fx", "cna"];
/// Reasons of directory publications.
pub const PUBLISH_REASONS: &[&str] = &[
    "scheduled",
    "catch_up",
    "manual",
    "security",
    "emergency",
    "risk",
    "task",
];
/// What a risk setting event changed.
pub const RISK_TARGET_KINDS: &[&str] = &["limit", "level"];
/// Who changes risk settings: the manager-app's roles, and kunlun-system itself.
pub const RISK_ACTOR_ROLES: &[&str] = &["admin", "manager", "system"];
/// States of tasks.
pub const TASK_STATES: &[&str] = &["open", "closed", "removed"];
/// Statuses of the accounts on a task.
pub const TASK_STATUSES: &[&str] = &["in_progress", "achieved", "missed"];
/// What a task revision did.
pub const TASK_REVISION_OPS: &[&str] = &["create", "update", "remove", "system"];
/// Who revises tasks: the manager-app's roles, and kunlun-system itself.
pub const TASK_ACTOR_ROLES: &[&str] = &["admin", "manager", "system"];
/// What a daily task evaluation measures.
pub const TASK_EVAL_BASES: &[&str] = &["day_open"];
/// Directory views.
pub const VIEWS: &[&str] = &["auth", "trading", "funding"];
/// Outcomes of directory pushes at a consumer.
pub const ACK_STATUSES: &[&str] = &["applied", "rejected", "stale"];

/// Kind of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    /// One row per key, replaced whole by an upsert.
    Upsert,
    /// Rows are only inserted.
    AppendOnly,
}

impl TableKind {
    /// Name used in messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            TableKind::Upsert => "upsert",
            TableKind::AppendOnly => "append-only",
        }
    }
}

/// What a write set does with a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOp {
    /// Add a row (`inserts`).
    Insert,
    /// Add or replace a row (`upserts`).
    Upsert,
    /// Remove the row with the given key (`deletes`).
    Delete,
}

impl RowOp {
    /// Name of the write-set part.
    pub const fn part(self) -> &'static str {
        match self {
            RowOp::Insert => "inserts",
            RowOp::Upsert => "upserts",
            RowOp::Delete => "deletes",
        }
    }
}

/// One table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Table {
    /// Name.
    pub name: &'static str,
    /// Kind.
    pub kind: TableKind,
    /// Primary key columns, in order.
    pub key: &'static [&'static str],
    /// Every column, key columns included.
    pub columns: &'static [Column],
    /// Whether rows may be deleted (`deletes`; upsert tables only).
    pub deletable: bool,
}

/// Tables of the data service itself: fencing and head, the write-set log, and the buffer's
/// replay log and deletions.
pub const STORE_TABLES: [&str; 4] = [
    "system_store_head",
    "system_write_set",
    "system_buffer_log",
    "system_buffer_tombstone",
];

/// Every table kunlun-system writes and reads, in dependency order (masters, then the ledger,
/// then the projections).
pub const TABLES: &[Table] = &[
    Table {
        name: "sys_user",
        kind: TableKind::Upsert,
        key: &["id"],
        columns: &[
            int("id"),
            text("username", 32),
            text("display_name", 64),
            one_of("role", 16, ROLES, false),
            one_of("status", 16, USER_STATUSES, false),
            text("password_hash", 255),
            boolean("must_change_password"),
            int("failed_logins"),
            int_null("locked_until_us"),
            int("created_us"),
            int_null("created_by"),
            int("updated_us"),
            int_null("last_login_us"),
            int("version"),
        ],
        deletable: false,
    },
    Table {
        name: "sys_user_fund",
        kind: TableKind::Upsert,
        key: &["user_id", "fund_code"],
        columns: &[
            int("user_id"),
            fund("fund_code"),
            int("granted_us"),
            int_null("granted_by"),
        ],
        deletable: true,
    },
    Table {
        name: "sys_fund",
        kind: TableKind::Upsert,
        key: &["code"],
        columns: &[
            fund("code"),
            text("name", 64),
            one_of("status", 16, FUND_STATUSES, false),
            int("next_account_seq"),
            json_null("risk_defaults"),
            int("created_us"),
            int_null("created_by"),
            int("updated_us"),
            int("version"),
        ],
        deletable: false,
    },
    Table {
        name: "sys_account",
        kind: TableKind::Upsert,
        key: &["full_account"],
        columns: &[
            account("full_account"),
            fund("fund_code"),
            int("seq"),
            text("name", 64),
            one_of("status", 16, ACCOUNT_STATUSES, false),
            json("markets"),
            text_null("password_hash", 255),
            boolean("must_change_password"),
            json_null("dma"),
            json_null("risk"),
            int("created_us"),
            int_null("created_by"),
            int("updated_us"),
            int_null("closed_us"),
            int("version"),
        ],
        deletable: false,
    },
    Table {
        name: "manager_session",
        kind: TableKind::Upsert,
        key: &["token_hash"],
        columns: &[
            text("token_hash", 64),
            int("user_id"),
            int("created_us"),
            int("expires_us"),
            int("last_seen_us"),
            text_null("peer_ip", 45),
            boolean("revoked"),
        ],
        deletable: true,
    },
    Table {
        name: "directory_publication",
        kind: TableKind::AppendOnly,
        key: &["generation"],
        columns: &[
            int("generation"),
            int("published_us"),
            one_of("reason", 16, PUBLISH_REASONS, false),
            int_null("actor_user_id"),
            int("ledger_hwm"),
            int("account_count"),
            int_null("base_generation"),
            json_null("effective_days"),
            text("digest_auth", 80),
            text("digest_trading", 80),
            text("digest_funding", 80),
            json_null("payload_auth"),
            json_null("payload_trading"),
            json_null("payload_funding"),
        ],
        deletable: false,
    },
    Table {
        name: "directory_ack",
        kind: TableKind::AppendOnly,
        key: &["ack_uid"],
        columns: &[
            ulid("ack_uid"),
            int("generation"),
            text("consumer", 32),
            one_of("view", 16, VIEWS, false),
            one_of("status", 16, ACK_STATUSES, false),
            text("digest", 80),
            text_null("detail", 512),
            int("ts_us"),
        ],
        deletable: false,
    },
    Table {
        name: "audit_log",
        kind: TableKind::AppendOnly,
        key: &["audit_uid"],
        columns: &[
            ulid("audit_uid"),
            int("audit_seq"),
            int("ts_us"),
            fund_null("fund_code"),
            int_null("actor_user_id"),
            one_of("actor_role", 16, ROLES, true),
            text_null("peer_ip", 45),
            text("op", 64),
            text("target", 64),
            text_null("request_id", 36),
            json_null("before"),
            json_null("after"),
            text("result", 64),
            json_null("detail"),
        ],
        deletable: false,
    },
    Table {
        name: "ledger_txn",
        kind: TableKind::AppendOnly,
        key: &["txn_uid"],
        columns: &[
            ulid("txn_uid"),
            int("txn_seq"),
            one_of("kind", 16, TRANSFER_KINDS, false),
            boolean("zeroing"),
            fund("fund_code"),
            holder("from_holder"),
            holder("to_holder"),
            one_of("asset_kind", 8, ASSET_KINDS, false),
            text_null("ccy", 3),
            one_of("market", 8, MARKETS, true),
            text_null("symbol", 16),
            int_null("req_amount_minor"),
            int_null("req_qty"),
            dec_null("cost_px"),
            dec_null("cost_fee"),
            dec_null("cost_tax"),
            one_of("partial_policy", 8, PARTIAL_POLICIES, true),
            int("actor_user_id"),
            text("actor_username", 32),
            one_of("actor_role", 16, ROLES, false),
            text("request_id", 36),
            text("reason", 256),
            text_null("peer_ip", 45),
            int_null("session_id"),
            text_null("client_version", 32),
            ulid_null("reverses_txn_uid"),
            ulid("write_set_uid"),
            int("created_us"),
            dec_null("basis_px"),
        ],
        deletable: false,
    },
    Table {
        name: "ledger_event",
        kind: TableKind::AppendOnly,
        key: &["event_uid"],
        columns: &[
            ulid("event_uid"),
            int("event_seq"),
            ulid("txn_uid"),
            one_of("state_from", 16, TRANSFER_STATES, false),
            one_of("state_to", 16, TRANSFER_STATES, false),
            one_of("event_kind", 24, EVENT_KINDS, false),
            int_null("generation"),
            int_null("applied_amount_minor"),
            int_null("applied_qty"),
            int_null("cut_amount_minor"),
            int_null("cut_qty"),
            text_null("reason_code", 64),
            text_null("reason_text", 256),
            one_of("source", 16, EVENT_SOURCES, false),
            int_null("actor_user_id"),
            one_of("actor_role", 16, ROLES, true),
            text_null("consumer_ref", 64),
            ulid("write_set_uid"),
            int("ts_us"),
            signed_dec_null("transfer_pnl"),
        ],
        deletable: false,
    },
    Table {
        name: "ledger_posting",
        kind: TableKind::AppendOnly,
        key: &["posting_uid"],
        columns: &[
            ulid("posting_uid"),
            int("posting_seq"),
            ulid("event_uid"),
            ulid("txn_uid"),
            holder("holder"),
            one_of("bucket", 16, BUCKETS, false),
            fund("fund_code"),
            one_of("asset_kind", 8, ASSET_KINDS, false),
            text_null("ccy", 3),
            one_of("market", 8, MARKETS, true),
            text_null("symbol", 16),
            int_null("delta_minor"),
            int_null("delta_qty"),
            int("ts_us"),
        ],
        deletable: false,
    },
    Table {
        name: "ledger_lot",
        kind: TableKind::AppendOnly,
        key: &["lot_move_uid"],
        columns: &[
            ulid("lot_move_uid"),
            int("lot_seq"),
            ulid("posting_uid"),
            text("batch_id", 48),
            int("qty"),
            dec("px"),
            dec("fee"),
            dec("tax"),
            int("origin_day"),
            int("ts_us"),
        ],
        deletable: false,
    },
    Table {
        name: "bank_cash",
        kind: TableKind::Upsert,
        key: &["fund_code", "ccy"],
        columns: &[
            fund("fund_code"),
            text("ccy", 3),
            int("free_minor"),
            int("reserved_minor"),
            int("recalling_minor"),
            int("updated_us"),
        ],
        deletable: false,
    },
    Table {
        name: "bank_lot",
        kind: TableKind::Upsert,
        key: &["fund_code", "batch_id"],
        columns: &[
            fund("fund_code"),
            text("batch_id", 48),
            one_of("market", 8, MARKETS, false),
            text("symbol", 16),
            int("free_qty"),
            int("reserved_qty"),
            dec("px"),
            dec("fee"),
            dec("tax"),
            int("origin_day"),
            int("updated_us"),
        ],
        deletable: false,
    },
    Table {
        name: "account_funding",
        kind: TableKind::Upsert,
        key: &["full_account", "asset_key"],
        columns: &[
            account("full_account"),
            text("asset_key", 40),
            fund("fund_code"),
            one_of("asset_kind", 8, ASSET_KINDS, false),
            text_null("ccy", 3),
            one_of("market", 8, MARKETS, true),
            text_null("symbol", 16),
            int_null("net_amount_minor"),
            int_null("net_qty"),
            int("updated_us"),
        ],
        deletable: false,
    },
    Table {
        name: "ledger_txn_state",
        kind: TableKind::Upsert,
        key: &["txn_uid"],
        columns: &[
            ulid("txn_uid"),
            one_of("state", 16, TRANSFER_STATES, false),
            int_null("applied_amount_minor"),
            int_null("applied_qty"),
            int_null("cut_amount_minor"),
            int_null("cut_qty"),
            int_null("generation"),
            int("last_event_seq"),
            int("updated_us"),
            signed_dec_null("transfer_pnl"),
        ],
        deletable: false,
    },
    Table {
        name: "risk_setting_event",
        kind: TableKind::AppendOnly,
        key: &["event_id"],
        columns: &[
            int("event_id"),
            text("day", 10),
            account("full_account"),
            fund("fund_code"),
            int("version"),
            text("op", 64),
            one_of("target_kind", 8, RISK_TARGET_KINDS, false),
            text_null("ccy", 3),
            one_of("market", 8, MARKETS, true),
            text_null("symbol", 16),
            text("target_key", 64),
            json_null("before_json"),
            json("after_json"),
            json_null("base_json"),
            text_null("reason", 256),
            int_null("actor_user_id"),
            one_of("actor_role", 16, RISK_ACTOR_ROLES, false),
            text_null("peer_ip", 45),
            text("request_id", 64),
            int("created_us"),
        ],
        deletable: false,
    },
    Table {
        name: "risk_baseline",
        kind: TableKind::Upsert,
        key: &["day", "full_account"],
        columns: &[
            text("day", 10),
            account("full_account"),
            fund("fund_code"),
            json("cash_json"),
            json("positions_json"),
            json("markets"),
            json_null("modes"),
            int_null("reply_seq_hwm"),
            int("generation"),
            int("funding_generation"),
            int("synced_us"),
        ],
        deletable: false,
    },
    Table {
        name: "task",
        kind: TableKind::Upsert,
        key: &["task_id"],
        columns: &[
            int("task_id"),
            fund("fund_code"),
            int("rev"),
            one_of("market", 8, MARKETS, false),
            text("symbol", 16),
            text_null("symbol_name", 32),
            text("ccy", 3),
            json("goals"),
            text("deadline", 10),
            text_null("note", 200),
            one_of("state", 16, TASK_STATES, false),
            int("created_us"),
            int("created_by"),
            int("updated_us"),
            int_null("updated_by"),
            int_null("closed_us"),
        ],
        deletable: false,
    },
    Table {
        name: "task_account",
        kind: TableKind::Upsert,
        key: &["task_id", "full_account"],
        columns: &[
            int("task_id"),
            account("full_account"),
            fund("fund_code"),
            one_of("status", 16, TASK_STATUSES, false),
            boolean("final"),
            boolean("removed"),
            int("assigned_rev"),
            int("status_rev"),
            int_null("removed_rev"),
            text("judged_from", 10),
            json_null("baseline"),
            text_null("last_eval_day", 10),
            json_null("last_eval"),
            int("assigned_us"),
            int_null("ended_us"),
        ],
        deletable: false,
    },
    Table {
        name: "task_revision",
        kind: TableKind::AppendOnly,
        key: &["task_id", "rev"],
        columns: &[
            int("task_id"),
            int("rev"),
            fund("fund_code"),
            one_of("op", 16, TASK_REVISION_OPS, false),
            json("changed"),
            boolean("substantive"),
            json("content"),
            json_null("reopened"),
            text_null("reason", 256),
            int_null("actor_user_id"),
            one_of("actor_role", 16, TASK_ACTOR_ROLES, false),
            text_null("peer_ip", 45),
            text_null("request_id", 64),
            int("created_us"),
        ],
        deletable: false,
    },
    Table {
        name: "task_eval",
        kind: TableKind::AppendOnly,
        key: &["task_id", "full_account", "eval_day"],
        columns: &[
            int("task_id"),
            account("full_account"),
            text("eval_day", 10),
            fund("fund_code"),
            int("rev"),
            json("goals"),
            text("deadline", 10),
            one_of("status_before", 16, TASK_STATUSES, false),
            one_of("status_after", 16, TASK_STATUSES, false),
            boolean("final"),
            one_of("basis", 16, TASK_EVAL_BASES, false),
            text("close_day", 10),
            boolean("cost_exact"),
            boolean("late"),
            json("figures"),
            text("run_id", 64),
            int("created_us"),
        ],
        deletable: false,
    },
];

/// The table named `name`, if the catalog has it.
pub fn table(name: &str) -> Option<&'static Table> {
    TABLES.iter().find(|t| t.name == name)
}

/// Text of the asset key of `account_funding`: `cash:{ccy}` or `stock:{market}:{symbol}`.
pub fn asset_key(asset_kind: &str, ccy: Option<&str>, market: Option<&str>, symbol: Option<&str>) -> String {
    match asset_kind {
        "cash" => format!("cash:{}", ccy.unwrap_or_default()),
        _ => format!("stock:{}:{}", market.unwrap_or_default(), symbol.unwrap_or_default()),
    }
}

impl Table {
    /// The column named `name`.
    pub fn column(&self, name: &str) -> Option<&'static Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// The key columns, in key order.
    pub fn key_columns(&self) -> Vec<&'static Column> {
        self.key.iter().filter_map(|k| self.column(k)).collect()
    }

    /// Whether `name` is a key column.
    pub fn is_key(&self, name: &str) -> bool {
        self.key.contains(&name)
    }

    /// The key values of `row`, in key order.
    pub fn key_of(&self, row: &Map<String, Value>) -> Result<Vec<Value>, String> {
        self.key
            .iter()
            .map(|k| match row.get(*k) {
                Some(v) if !v.is_null() => Ok(v.clone()),
                _ => Err(format!("{}.{k} (a key column) is missing", self.name)),
            })
            .collect()
    }

    /// Text form of the key of `row`: the compact JSON array of its key values.
    pub fn key_text(&self, row: &Map<String, Value>) -> Result<String, String> {
        Ok(Value::Array(self.key_of(row)?).to_string())
    }

    /// Parse the text form of a key (a page cursor) and check its values against the key
    /// columns.
    pub fn parse_key_text(&self, text: &str) -> Result<Vec<Value>, String> {
        let values: Vec<Value> = serde_json::from_str(text).map_err(|_| {
            format!(
                "{text:?} is not a key of {}: a JSON array of the key values is expected",
                self.name
            )
        })?;
        let cols = self.key_columns();
        if values.len() != cols.len() {
            return Err(format!(
                "a key of {} has {} values, got {}",
                self.name,
                cols.len(),
                values.len()
            ));
        }
        for (c, v) in cols.iter().zip(&values) {
            check_value(self.name, c, v)?;
        }
        Ok(values)
    }

    /// Check one row of a write set against the table: known columns, types, formats, allowed
    /// values; every non-null column present for an insert or an upsert; exactly the key
    /// columns for a delete.
    pub fn check_row(&self, op: RowOp, row: &Map<String, Value>) -> Result<(), String> {
        let name = self.name;
        if op == RowOp::Delete && (row.len() != self.key.len() || self.key.iter().any(|k| !row.contains_key(*k))) {
            return Err(format!(
                "a delete of {name} names exactly its key ({})",
                self.key.join(", ")
            ));
        }
        for (k, v) in row {
            let Some(c) = self.column(k) else {
                return Err(format!("{name} has no column {k}"));
            };
            if v.is_null() {
                if !c.nullable {
                    return Err(format!("{name}.{k} must not be null"));
                }
                continue;
            }
            check_value(name, c, v)?;
        }
        if op != RowOp::Delete {
            if let Some(c) = self.columns.iter().find(|c| !c.nullable && !row.contains_key(c.name)) {
                return Err(format!("{name}.{} is required", c.name));
            }
        }
        Ok(())
    }
}

/// Check one non-null value against its column.
pub fn check_value(table: &str, c: &Column, v: &Value) -> Result<(), String> {
    let name = c.name;
    match c.ty {
        ColumnType::Int => {
            if v.as_i64().is_none() {
                return Err(format!("{table}.{name} must be an integer within i64, got {v}"));
            }
        }
        ColumnType::Bool => {
            if !v.is_boolean() {
                return Err(format!("{table}.{name} must be true or false, got {v}"));
            }
        }
        ColumnType::Json => {}
        ColumnType::Decimal => {
            let Some(s) = v.as_str() else {
                return Err(format!("{table}.{name} must be a decimal string, got {v}"));
            };
            check::check_decimal(&format!("{table}.{name}"), s)?;
        }
        ColumnType::SignedDecimal => {
            let Some(s) = v.as_str() else {
                return Err(format!("{table}.{name} must be a decimal string, got {v}"));
            };
            check::check_signed_decimal(&format!("{table}.{name}"), s)?;
        }
        ColumnType::Text(max) => {
            let Some(s) = v.as_str() else {
                return Err(format!("{table}.{name} must be a string, got {v}"));
            };
            check::check_text(&format!("{table}.{name}"), s, usize::from(max), true)?;
            if !c.values.is_empty() && !c.values.contains(&s) {
                return Err(format!("{table}.{name} {s:?} is not one of {}", c.values.join(", ")));
            }
            let field = format!("{table}.{name}");
            match c.format {
                Format::Free => {}
                Format::Ulid => check::check_ulid(&field, s)?,
                Format::Fund => check::check_fund_code(s).map_err(|e| format!("{field}: {e}"))?,
                Format::Account => {
                    s.parse::<FullAccount>().map_err(|e| format!("{field} {s:?}: {e}"))?;
                }
                Format::Holder => {
                    s.parse::<Holder>().map_err(|e| format!("{field}: {e}"))?;
                }
            }
        }
    }
    Ok(())
}

/// Order of two keys as `ORDER BY` the key columns ascending: integers by value, text by bytes.
pub fn compare_keys(a: &[Value], b: &[Value]) -> Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x, y) {
            (Value::Number(m), Value::Number(n)) => m.as_i64().cmp(&n.as_i64()),
            (Value::String(m), Value::String(n)) => m.as_bytes().cmp(n.as_bytes()),
            (Value::Bool(m), Value::Bool(n)) => m.cmp(n),
            _ => x.to_string().cmp(&y.to_string()),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// Shortest text of a decimal: trailing zeros of the fraction and a bare point removed
/// (`1500.0000000000` → `1500`, `0.5000` → `0.5`). Text that is not a plain decimal is kept.
pub fn normalize_decimal(s: &str) -> String {
    let s = s.trim();
    match s.split_once('.') {
        Some((int, frac))
            if !int.is_empty()
                && int.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                && frac.bytes().all(|b| b.is_ascii_digit()) =>
        {
            let frac = frac.trim_end_matches('0');
            if frac.is_empty() {
                int.to_string()
            } else {
                format!("{int}.{frac}")
            }
        }
        _ => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kunlun_common::customer::AccountStatus;
    use kunlun_common::directory::{AckStatus, DirectoryView, PublishReason};
    use kunlun_common::manager::model::{
        AssetKind, Bucket, EventSource, FundStatus, LedgerEventKind, PartialPolicy, RiskTargetKind, Role, TransferKind,
        TransferState, UserStatus,
    };
    use kunlun_common::market::Market;
    use kunlun_common::task::{EvalBasis, RevisionOp, TaskState, TaskStatus};
    use serde::Serialize;
    use serde_json::json;

    use super::*;

    fn names<T: Serialize>(values: &[T]) -> Vec<String> {
        values
            .iter()
            .map(|v| serde_json::to_value(v).unwrap().as_str().unwrap().to_string())
            .collect()
    }

    fn row(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn the_catalog_is_consistent() {
        let mut seen = BTreeSet::new();
        for t in TABLES {
            assert!(seen.insert(t.name), "{} twice", t.name);
            check::check_identifier("table", t.name).unwrap();
            assert!(!STORE_TABLES.contains(&t.name), "{} is a store table", t.name);
            assert!(!kunlun_common::system_store::RESERVED_TABLES.contains(&t.name));
            assert!(!t.key.is_empty(), "{} has no key", t.name);
            let mut cols = BTreeSet::new();
            for c in t.columns {
                assert!(cols.insert(c.name), "{}.{} twice", t.name, c.name);
                check::check_identifier("column", c.name).unwrap();
            }
            for k in t.key {
                let c = t.column(k).unwrap_or_else(|| panic!("{}.{k} is not a column", t.name));
                assert!(!c.nullable, "key {}.{k} is nullable", t.name);
                assert!(
                    matches!(c.ty, ColumnType::Int | ColumnType::Text(_)),
                    "key {}.{k}",
                    t.name
                );
            }
            assert!(
                !t.deletable || t.kind == TableKind::Upsert,
                "{} deletes rows but is append-only",
                t.name
            );
        }
        for s in kunlun_common::system_store::RESERVED_TABLES {
            assert!(STORE_TABLES.contains(&s));
            assert!(table(s).is_none());
        }
        assert_eq!(table("ledger_event").unwrap().kind, TableKind::AppendOnly);
        assert!(table("nope").is_none());
    }

    #[test]
    fn allowed_values_are_the_model_names() {
        assert_eq!(names(&[Role::Admin, Role::Manager]), ROLES);
        assert_eq!(names(&[UserStatus::Active, UserStatus::Disabled]), USER_STATUSES);
        assert_eq!(names(&[FundStatus::Active, FundStatus::Closed]), FUND_STATUSES);
        assert_eq!(
            names(&[AccountStatus::Active, AccountStatus::Suspended, AccountStatus::Closed]),
            ACCOUNT_STATUSES
        );
        assert_eq!(
            names(&[
                TransferKind::Fund,
                TransferKind::Defund,
                TransferKind::Allocate,
                TransferKind::Recall,
                TransferKind::Reverse
            ]),
            TRANSFER_KINDS
        );
        assert_eq!(
            names(&[
                TransferState::Requested,
                TransferState::Pending,
                TransferState::Effective,
                TransferState::Partial,
                TransferState::Rejected,
                TransferState::Cancelled,
            ]),
            TRANSFER_STATES
        );
        assert_eq!(
            names(&[
                LedgerEventKind::Executed,
                LedgerEventKind::RequestRejected,
                LedgerEventKind::Reserved,
                LedgerEventKind::Accepted,
                LedgerEventKind::Published,
                LedgerEventKind::Applied,
                LedgerEventKind::AppliedPartial,
                LedgerEventKind::ApplyRejected,
                LedgerEventKind::Cancelled,
                LedgerEventKind::ReversedBy,
            ]),
            EVENT_KINDS
        );
        assert_eq!(
            names(&[
                EventSource::ManagerApp,
                EventSource::Scheduler,
                EventSource::Position,
                EventSource::System
            ]),
            EVENT_SOURCES
        );
        assert_eq!(
            names(&[Bucket::Ext, Bucket::Free, Bucket::Reserved, Bucket::NetFunded]),
            BUCKETS
        );
        assert_eq!(names(&[PartialPolicy::Allow, PartialPolicy::Deny]), PARTIAL_POLICIES);
        assert_eq!(names(&[AssetKind::Cash, AssetKind::Stock]), ASSET_KINDS);
        assert_eq!(names(&Market::ALL), MARKETS);
        assert_eq!(
            names(&[
                PublishReason::Scheduled,
                PublishReason::CatchUp,
                PublishReason::Manual,
                PublishReason::Security,
                PublishReason::Emergency,
                PublishReason::Risk,
                PublishReason::Task,
            ]),
            PUBLISH_REASONS
        );
        assert_eq!(names(&DirectoryView::ALL), VIEWS);
        assert_eq!(
            names(&[AckStatus::Applied, AckStatus::Rejected, AckStatus::Stale]),
            ACK_STATUSES
        );
        assert_eq!(
            names(&[RiskTargetKind::Limit, RiskTargetKind::Level]),
            RISK_TARGET_KINDS
        );
        assert_eq!(
            &RISK_ACTOR_ROLES[..2],
            ROLES,
            "the manager-app's roles, then kunlun-system"
        );
        assert_eq!(
            names(&[TaskState::Open, TaskState::Closed, TaskState::Removed]),
            TASK_STATES
        );
        assert_eq!(
            names(&[TaskStatus::InProgress, TaskStatus::Achieved, TaskStatus::Missed]),
            TASK_STATUSES
        );
        assert_eq!(
            names(&[
                RevisionOp::Create,
                RevisionOp::Update,
                RevisionOp::Remove,
                RevisionOp::System
            ]),
            TASK_REVISION_OPS
        );
        assert_eq!(
            &TASK_ACTOR_ROLES[..2],
            ROLES,
            "the manager-app's roles, then kunlun-system"
        );
        assert_eq!(names(&[EvalBasis::DayOpen]), TASK_EVAL_BASES);
    }

    #[test]
    fn task_rows_are_checked_against_their_tables() {
        let task = table("task").unwrap();
        assert_eq!(
            (task.kind, task.key, task.deletable),
            (TableKind::Upsert, &["task_id"][..], false)
        );
        let t = row(json!({
            "task_id": 12, "fund_code": "B001", "rev": 3, "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
            "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "note": null, "state": "open",
            "created_us": 1, "created_by": 2, "updated_us": 3, "updated_by": null
        }));
        task.check_row(RowOp::Upsert, &t).unwrap();
        assert_eq!(task.key_text(&t).unwrap(), "[12]");
        for (k, v, want) in [
            ("state", json!("final"), "not one of"),
            ("market", json!("hk"), "not one of"),
            ("symbol_name", json!("x".repeat(33)), "at most 32"),
            ("note", json!("x".repeat(201)), "at most 200"),
            ("created_by", Value::Null, "must not be null"),
        ] {
            let mut bad = t.clone();
            bad.insert(k.into(), v);
            let err = task.check_row(RowOp::Upsert, &bad).unwrap_err();
            assert!(err.contains(want), "{k}: {err}");
        }

        let assignment = table("task_account").unwrap();
        assert_eq!(
            (assignment.kind, assignment.key, assignment.deletable),
            (TableKind::Upsert, &["task_id", "full_account"][..], false)
        );
        let a = row(json!({
            "task_id": 12, "full_account": "B0010000001", "fund_code": "B001", "status": "achieved", "final": true, "removed": false,
            "assigned_rev": 1, "status_rev": 3, "judged_from": "2026-11-12", "baseline": {"at_us": 1, "qty": 0},
            "last_eval_day": "2026-11-13", "last_eval": {"day": "2026-11-13", "rev": 3}, "assigned_us": 1, "ended_us": 9
        }));
        assignment.check_row(RowOp::Upsert, &a).unwrap();
        assert_eq!(assignment.key_text(&a).unwrap(), r#"[12,"B0010000001"]"#);
        for (k, v, want) in [
            ("status", json!("final"), "not one of"),
            ("final", json!(1), "true or false"),
            ("full_account", json!("B001"), "full_account"),
        ] {
            let mut bad = a.clone();
            bad.insert(k.into(), v);
            let err = assignment.check_row(RowOp::Upsert, &bad).unwrap_err();
            assert!(err.contains(want), "{k}: {err}");
        }

        let revision = table("task_revision").unwrap();
        assert_eq!(
            (revision.kind, revision.key),
            (TableKind::AppendOnly, &["task_id", "rev"][..])
        );
        let mut r = row(json!({
            "task_id": 12, "rev": 1, "fund_code": "B001", "op": "create", "changed": [], "substantive": false,
            "content": {"market": "cna", "symbol": "600519", "ccy": "CNY", "goals": {"qty": {"cmp": "gte", "value": 20000}},
                        "deadline": "2026-11-15", "state": "open", "accounts": ["B0010000001"], "added": ["B0010000001"]},
            "actor_user_id": 2, "actor_role": "manager", "peer_ip": "10.0.0.8", "request_id": "r-1", "created_us": 1
        }));
        revision.check_row(RowOp::Insert, &r).unwrap();
        for (k, v) in [
            ("op", json!("system")),
            ("actor_role", json!("system")),
            ("actor_user_id", Value::Null),
            ("request_id", Value::Null),
            ("reopened", json!([])),
        ] {
            r.insert(k.into(), v);
        }
        revision.check_row(RowOp::Insert, &r).unwrap();
        for (k, v, want) in [
            ("op", json!("delete"), "not one of"),
            ("actor_role", json!("trader"), "not one of"),
            ("substantive", json!("yes"), "true or false"),
        ] {
            let mut bad = r.clone();
            bad.insert(k.into(), v);
            let err = revision.check_row(RowOp::Insert, &bad).unwrap_err();
            assert!(err.contains(want), "{k}: {err}");
        }

        let eval = table("task_eval").unwrap();
        assert_eq!(
            (eval.kind, eval.key),
            (TableKind::AppendOnly, &["task_id", "full_account", "eval_day"][..])
        );
        let e = row(json!({
            "task_id": 12, "full_account": "B0010000001", "eval_day": "2026-11-13", "fund_code": "B001", "rev": 3,
            "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "status_before": "in_progress",
            "status_after": "achieved", "final": true, "basis": "day_open", "close_day": "2026-11-12", "cost_exact": true, "late": false,
            "figures": {"q_open": 20000, "as_of_us": 1, "qty": 20000}, "run_id": "2026-11-13T08:00:00+08:00#1", "created_us": 1
        }));
        eval.check_row(RowOp::Insert, &e).unwrap();
        assert_eq!(eval.key_text(&e).unwrap(), r#"[12,"B0010000001","2026-11-13"]"#);
        for (k, v, want) in [
            ("basis", json!("live"), "not one of"),
            ("status_after", json!("removed"), "not one of"),
            ("late", Value::Null, "must not be null"),
        ] {
            let mut bad = e.clone();
            bad.insert(k.into(), v);
            let err = eval.check_row(RowOp::Insert, &bad).unwrap_err();
            assert!(err.contains(want), "{k}: {err}");
        }
    }

    #[test]
    fn risk_rows_are_checked_against_their_tables() {
        let ev = table("risk_setting_event").unwrap();
        assert_eq!((ev.kind, ev.key), (TableKind::AppendOnly, &["event_id"][..]));
        let mut r = row(json!({
            "event_id": 42, "day": "2026-11-10", "full_account": "B0010000001", "fund_code": "B001", "version": 7,
            "op": "risk.set_limit", "target_kind": "limit", "ccy": "CNY", "target_key": "limit:CNY",
            "after_json": {"mode": "pct", "pct_bp": 5000, "limit": "600000", "clamped": false, "source": "manager"},
            "actor_user_id": 2, "actor_role": "manager", "request_id": "r-1", "created_us": 1
        }));
        ev.check_row(RowOp::Insert, &r).unwrap();
        r.insert("actor_role".into(), json!("system"));
        r.insert("actor_user_id".into(), Value::Null);
        ev.check_row(RowOp::Insert, &r).unwrap();
        for (k, v, want) in [
            ("target_kind", json!("pool"), "not one of"),
            ("market", json!("hk"), "not one of"),
            ("full_account", json!("B001"), "full_account"),
        ] {
            let mut bad = r.clone();
            bad.insert(k.into(), v);
            let err = ev.check_row(RowOp::Insert, &bad).unwrap_err();
            assert!(err.contains(want), "{k}: {err}");
        }
        let b = table("risk_baseline").unwrap();
        assert_eq!((b.kind, b.key), (TableKind::Upsert, &["day", "full_account"][..]));
        let r = row(json!({
            "day": "2026-11-10", "full_account": "B0010000001", "fund_code": "B001", "cash_json": [{"ccy": "CNY", "cash": "1200000", "margin": "0"}],
            "positions_json": [], "markets": ["cna"], "generation": 41, "funding_generation": 41, "synced_us": 1
        }));
        b.check_row(RowOp::Upsert, &r).unwrap();
        assert_eq!(b.key_text(&r).unwrap(), r#"["2026-11-10","B0010000001"]"#);
    }

    #[test]
    fn rows_are_checked_against_their_table() {
        let t = table("sys_user_fund").unwrap();
        let ok = row(json!({"user_id": 7, "fund_code": "B001", "granted_us": 1, "granted_by": null}));
        t.check_row(RowOp::Upsert, &ok).unwrap();
        t.check_row(RowOp::Delete, &row(json!({"user_id": 7, "fund_code": "B001"})))
            .unwrap();
        let cases = [
            (
                RowOp::Upsert,
                json!({"user_id": 7, "fund_code": "B001"}),
                "granted_us is required",
            ),
            (
                RowOp::Upsert,
                json!({"user_id": 7, "fund_code": "B001", "granted_us": 1, "extra": 1}),
                "no column extra",
            ),
            (
                RowOp::Upsert,
                json!({"user_id": "7", "fund_code": "B001", "granted_us": 1}),
                "integer",
            ),
            (
                RowOp::Upsert,
                json!({"user_id": 7.5, "fund_code": "B001", "granted_us": 1}),
                "integer",
            ),
            (
                RowOp::Upsert,
                json!({"user_id": 7, "fund_code": "B01", "granted_us": 1}),
                "four letters",
            ),
            (
                RowOp::Upsert,
                json!({"user_id": null, "fund_code": "B001", "granted_us": 1}),
                "must not be null",
            ),
            (RowOp::Delete, json!({"user_id": 7}), "exactly its key"),
            (
                RowOp::Delete,
                json!({"user_id": 7, "fund_code": "B001", "granted_us": 1}),
                "exactly its key",
            ),
        ];
        for (op, r, want) in cases {
            let err = t.check_row(op, &row(r.clone())).unwrap_err();
            assert!(err.contains(want), "{r}: {err}");
        }
        let txn = table("ledger_txn").unwrap();
        let mut r = row(json!({
            "txn_uid": "01JD00000000000000000000T4", "txn_seq": 4, "kind": "allocate", "zeroing": false, "fund_code": "B001",
            "from_holder": "B:B001", "to_holder": "A:B0010000001", "asset_kind": "cash", "ccy": "CNY", "req_amount_minor": 200000000,
            "actor_user_id": 2, "actor_username": "mgr01", "actor_role": "manager", "request_id": "r-1", "reason": "",
            "write_set_uid": "01JD00000000000000000000W2", "created_us": 1
        }));
        txn.check_row(RowOp::Insert, &r).unwrap();
        for (k, v, want) in [
            ("kind", json!("gift"), "not one of"),
            ("from_holder", json!("B:B1"), "holder"),
            ("txn_uid", json!("T4"), "ULID"),
            ("zeroing", json!(0), "true or false"),
            ("cost_px", json!("-1"), "decimal"),
            ("cost_px", json!(1500), "decimal string"),
            ("reason", json!("x".repeat(257)), "at most 256"),
            ("reason", json!("a\nb"), "control"),
        ] {
            let mut bad = r.clone();
            bad.insert(k.into(), v);
            let err = txn.check_row(RowOp::Insert, &bad).unwrap_err();
            assert!(err.contains(want), "{k}: {err}");
        }
        r.insert("cost_px".into(), json!("1500.00"));
        txn.check_row(RowOp::Insert, &r).unwrap();
        let acct = table("sys_account").unwrap();
        let bad = row(
            json!({"full_account": "B001000001", "fund_code": "B001", "seq": 1, "name": "", "status": "active", "markets": ["cna"],
                   "must_change_password": true, "created_us": 1, "updated_us": 1, "version": 1}),
        );
        assert!(acct
            .check_row(RowOp::Upsert, &bad)
            .unwrap_err()
            .contains("full_account"));
    }

    #[test]
    fn the_cost_basis_is_a_decimal_and_the_transfer_pnl_may_be_negative() {
        let txn = table("ledger_txn").unwrap();
        assert_eq!(
            txn.column("basis_px").map(|c| (c.ty, c.nullable)),
            Some((ColumnType::Decimal, true))
        );
        let mut r = row(json!({
            "txn_uid": "01JD00000000000000000000T5", "txn_seq": 5, "kind": "allocate", "zeroing": false, "fund_code": "B001",
            "from_holder": "B:B001", "to_holder": "A:B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "req_qty": 1000,
            "actor_user_id": 2, "actor_username": "mgr01", "actor_role": "manager", "request_id": "r-5", "reason": "",
            "write_set_uid": "01JD00000000000000000000W3", "created_us": 1
        }));
        txn.check_row(RowOp::Insert, &r).unwrap();
        for ok in [json!("12.5"), json!("1500"), Value::Null] {
            r.insert("basis_px".into(), ok.clone());
            txn.check_row(RowOp::Insert, &r).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        for (bad, want) in [(json!("-12"), "decimal"), (json!(12.5), "decimal string")] {
            r.insert("basis_px".into(), bad.clone());
            let err = txn.check_row(RowOp::Insert, &r).unwrap_err();
            assert!(
                err.contains("ledger_txn.basis_px") && err.contains(want),
                "{bad}: {err}"
            );
        }

        let event = table("ledger_event").unwrap();
        assert_eq!(
            event.column("transfer_pnl").map(|c| (c.ty, c.nullable)),
            Some((ColumnType::SignedDecimal, true))
        );
        let mut e = row(json!({
            "event_uid": "01JD00000000000000000000E9", "event_seq": 9, "txn_uid": "01JD00000000000000000000T5", "state_from": "pending",
            "state_to": "effective", "event_kind": "applied", "source": "position", "write_set_uid": "01JD00000000000000000000W4", "ts_us": 2
        }));
        event.check_row(RowOp::Insert, &e).unwrap();
        for ok in [json!("3000"), json!("-1250.5"), json!("0"), Value::Null] {
            e.insert("transfer_pnl".into(), ok.clone());
            event
                .check_row(RowOp::Insert, &e)
                .unwrap_or_else(|err| panic!("{ok}: {err}"));
        }
        for (bad, want) in [
            (json!("-1.00000000001"), "decimal"),
            (json!("1e3"), "decimal"),
            (json!(-12), "decimal string"),
        ] {
            e.insert("transfer_pnl".into(), bad.clone());
            let err = event.check_row(RowOp::Insert, &e).unwrap_err();
            assert!(
                err.contains("ledger_event.transfer_pnl") && err.contains(want),
                "{bad}: {err}"
            );
        }
        assert_eq!(
            normalize_decimal("-1250.5000000000"),
            "-1250.5",
            "MySQL's ten places of a negative decimal read back short"
        );

        // The state of a transaction carries the transfer PnL of the event that applied it.
        let state = table("ledger_txn_state").unwrap();
        assert_eq!(
            state.column("transfer_pnl").map(|c| (c.ty, c.nullable)),
            Some((ColumnType::SignedDecimal, true))
        );
        let mut s = row(
            json!({"txn_uid": "01JD00000000000000000000T5", "state": "effective", "applied_qty": 1000, "generation": 7, "last_event_seq": 9, "updated_us": 2}),
        );
        state.check_row(RowOp::Upsert, &s).unwrap();
        for ok in [json!("-355.84"), json!("0"), Value::Null] {
            s.insert("transfer_pnl".into(), ok.clone());
            state
                .check_row(RowOp::Upsert, &s)
                .unwrap_or_else(|err| panic!("{ok}: {err}"));
        }
        s.insert("transfer_pnl".into(), json!(3000));
        assert!(state
            .check_row(RowOp::Upsert, &s)
            .unwrap_err()
            .contains("ledger_txn_state.transfer_pnl"));
    }

    #[test]
    fn keys_have_a_text_form_that_orders_like_sql() {
        let t = table("sys_user_fund").unwrap();
        let r = row(json!({"fund_code": "B001", "user_id": 7, "granted_us": 1}));
        assert_eq!(t.key_text(&r).unwrap(), r#"[7,"B001"]"#);
        assert_eq!(
            t.parse_key_text(r#"[7,"B001"]"#).unwrap(),
            vec![json!(7), json!("B001")]
        );
        assert!(t.parse_key_text(r#"[7]"#).is_err());
        assert!(t.parse_key_text(r#"["7","B001"]"#).is_err());
        assert!(t.parse_key_text("B001").is_err());
        assert!(t.key_text(&row(json!({"user_id": 7}))).is_err());
        let a = table("sys_account").unwrap();
        assert_eq!(
            a.key_text(&row(json!({"full_account": "B0010000001"}))).unwrap(),
            r#"["B0010000001"]"#
        );
        assert_eq!(
            compare_keys(&[json!(2), json!("A")], &[json!(10), json!("A")]),
            Ordering::Less,
            "integers by value"
        );
        assert_eq!(
            compare_keys(&[json!(7), json!("B002")], &[json!(7), json!("B001")]),
            Ordering::Greater
        );
        assert_eq!(
            compare_keys(&[json!("Z")], &[json!("a")]),
            Ordering::Less,
            "text by bytes"
        );
        assert_eq!(compare_keys(&[json!("x")], &[json!("x")]), Ordering::Equal);
    }

    #[test]
    fn decimals_read_back_in_their_shortest_form() {
        for (raw, want) in [
            ("1500.0000000000", "1500"),
            ("1500.00", "1500"),
            ("1500", "1500"),
            ("0.5000", "0.5"),
            ("0.0000000000", "0"),
            ("1520.1234567890", "1520.123456789"),
            ("-3.10", "-3.1"),
            ("abc", "abc"),
        ] {
            assert_eq!(normalize_decimal(raw), want, "{raw}");
        }
        assert_eq!(asset_key("cash", Some("CNY"), None, None), "cash:CNY");
        assert_eq!(
            asset_key("stock", None, Some("cna"), Some("600519")),
            "stock:cna:600519"
        );
    }
}
