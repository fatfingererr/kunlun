//! System queries: the `system_*` kinds of [`super::DataQuery`], with which kunlun-system reads
//! the system store of kunlun-data over K12 (on its `system_store` channel).
//!
//! | `kind` | Query | Answer |
//! |---|---|---|
//! | `system_state` | [`SystemStateQuery`]: one table, `cursor`, `limit`, `as_of_seq` | [`SystemStatePage`]: rows by primary key, `next_cursor`, `has_more`, `complete` |
//! | `system_ledger_events` | [`LedgerEventsQuery`]: fund scope and filters | [`LedgerEventsPage`]: [`LedgerEventRow`]s, newest first |
//! | `system_ledger_txn` | [`LedgerTxnQuery`]: one transaction | [`LedgerTxnAnswer`]: the transaction with its events, postings and lot movements |
//! | `system_audit` | [`AuditQuery`]: fund scope and filters | [`AuditPage`]: [`AuditRow`]s, newest first |
//! | `system_publications` | [`PublicationsQuery`] | [`PublicationsPage`]: publications without payloads, newest first |
//! | `system_publication` | [`PublicationQuery`]: one generation, the views wanted | [`PublicationAnswer`]: the publication, the stored pushes of the views, the acknowledgments |
//! | `system_digest` | [`DigestQuery`] | [`DigestAnswer`]: posting sums per holder, bucket and asset; batch quantities; last state of every transaction |
//! | `system_risk_events` | [`RiskEventsQuery`]: fund scope and filters | [`RiskEventsPage`]: [`RiskEventRow`]s (`risk_setting_event`), newest first |
//! | `system_risk_baseline` | [`RiskBaselineQuery`]: one risk day (the newest stored one when absent) | [`RiskBaselinePage`]: its `risk_baseline` rows by account |
//! | `system_task_revisions` | [`TaskRevisionsQuery`]: fund scope and filters | [`TaskRevisionsPage`]: [`TaskRevisionRow`]s (`task_revision`), newest first |
//! | `system_task_evals` | [`TaskEvalsQuery`]: fund scope and filters | [`TaskEvalsPage`]: [`TaskEvalRow`]s (`task_eval`), newest evaluation day first |
//!
//! # Pages
//!
//! Keyset paging driven by kunlun-system, as for bar pages: the data service reads `limit + 1`
//! rows and the extra one sets `has_more`. `system_state` pages ascend by primary key and the
//! cursor is the text form of the last key (exclusive); the other pages descend by their
//! sequence number (`event_seq`, `audit_seq`, `generation`, `event_id`) and the cursor is the
//! last number of the page (exclusive). `system_risk_baseline` pages ascend by account and the
//! cursor is the last account of the page (exclusive). `system_task_revisions` pages descend by
//! `(created_us, task_id, rev)` and `system_task_evals` pages by `(eval_day, task_id,
//! full_account)`; their cursors ([`TaskRevisionCursor`], [`TaskEvalCursor`]) are the key of the
//! last row of the page (exclusive), written as text.
//!
//! # NAS and buffer
//!
//! The data service answers from the NAS and lays the rows that so far exist only in its SQLite
//! buffer over them, marked `pending_replay`. While the NAS cannot be read (and it is not running
//! on a local SQLite primary), `system_state` answers `complete = false` and `system_digest`
//! answers `partial = true`: kunlun-system then degrades or skips the reconciliation.
//!
//! # Fund scope
//!
//! Ledger and audit queries carry the [`FundScope`] kunlun-system derives from the session;
//! the data service never answers rows outside it, and a transaction outside it is `not_found`.

use serde::{Deserialize, Serialize};

use crate::account_id::FullAccount;
use crate::directory::{DirectoryPush, DirectoryView};
use crate::manager::check;
use crate::manager::model::{
    AckRow, Asset, AssetKind, AuditRow, Bucket, Holder, LedgerEventRow, LedgerTxnDetail, PublicationRow, RiskEventRow,
    TaskEvalRow, TaskRevisionRow, TransferKind, TransferState,
};
use crate::market::Market;
use crate::position::{Ccy, FundScope};
use crate::risk::RiskDay;
use crate::system_store::Row;
use crate::task::TaskDay;

/// Rows per `system_state` page when the query leaves `limit` at 0.
pub const STATE_DEFAULT_LIMIT: u32 = 1_000;
/// Most rows per `system_state` page.
pub const STATE_MAX_LIMIT: u32 = 5_000;
/// Rows per ledger, audit or publication page when the query leaves `limit` at 0.
pub const PAGE_DEFAULT_LIMIT: u32 = 50;
/// Most rows per ledger, audit or publication page.
pub const PAGE_MAX_LIMIT: u32 = 200;

/// Outcome of a system query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemQueryResult {
    /// Answered (possibly with no rows).
    Ok,
    /// The transaction or publication does not exist or lies outside the fund scope.
    NotFound,
    /// The query breaks a rule (unknown table, bad cursor, limit too large).
    Invalid,
    /// The system store cannot be read (not configured, starting, schema too old, over the time
    /// limit).
    Unavailable,
}

fn effective(limit: u32, default: u32, max: u32) -> u32 {
    if limit == 0 {
        default
    } else {
        limit.min(max)
    }
}

fn check_limit(limit: u32, max: u32) -> Result<(), String> {
    if limit > max {
        return Err(format!("limit {limit} exceeds {max}"));
    }
    Ok(())
}

fn check_range(from_us: Option<i64>, to_us: Option<i64>) -> Result<(), String> {
    match (from_us, to_us) {
        (Some(f), Some(t)) if f > t => Err(format!("from_us {f} is after to_us {t}")),
        _ => Ok(()),
    }
}

/// One page of one table of the system store, for loading kunlun-system's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemStateQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Table (from the schema crate's table catalog).
    pub table: String,
    /// Rows after this primary key (exclusive); absent from the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Rows per page; 0 means [`STATE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
    /// The store head the load is based on (the `head_seq` of `open`); every page of one load
    /// names the same one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_seq: Option<u64>,
}

impl SystemStateQuery {
    /// Checks the table name, the cursor and the limit.
    pub fn validate(&self) -> Result<(), String> {
        check::check_identifier("table", &self.table)?;
        if let Some(c) = &self.cursor {
            check::check_cursor(c)?;
        }
        check_limit(self.limit, STATE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, STATE_DEFAULT_LIMIT, STATE_MAX_LIMIT)
    }
}

/// One page of a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemStatePage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// The table.
    #[serde(default)]
    pub table: String,
    /// Rows in primary-key order.
    #[serde(default)]
    pub rows: Vec<Row>,
    /// Cursor of the next page.
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Whether the rows are the complete state (NAS readable, or a local SQLite primary).
    #[serde(default)]
    pub complete: bool,
    /// Store head the rows reflect.
    #[serde(default)]
    pub as_of_seq: u64,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Ledger events matching the filters, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEventsQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Transaction kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn_kind: Option<TransferKind>,
    /// State after the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TransferState>,
    /// Asset kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_kind: Option<AssetKind>,
    /// Currency of a cash asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Symbol of a stock asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Events at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Events at or before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Acting user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<u64>,
    /// Publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// Events with an `event_seq` below this one (exclusive); absent from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Rows per page; 0 means [`PAGE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl LedgerEventsQuery {
    /// A query of the newest events in `funds` without filters.
    pub fn new(request_id: u64, funds: FundScope) -> Self {
        Self {
            request_id,
            funds,
            account: None,
            txn_kind: None,
            state: None,
            asset_kind: None,
            ccy: None,
            symbol: None,
            from_us: None,
            to_us: None,
            actor: None,
            generation: None,
            cursor: None,
            limit: 0,
        }
    }

    /// Checks the scope, that a filtered account lies inside it, the time range and the limit.
    pub fn validate(&self) -> Result<(), String> {
        self.funds.validate()?;
        if let Some(a) = &self.account {
            if !self.funds.allows(a.fund_str()) {
                return Err(format!("account {a} is outside the fund scope"));
            }
        }
        if let Some(s) = &self.symbol {
            check::check_text("symbol", s, 16, false)?;
        }
        check_range(self.from_us, self.to_us)?;
        check_limit(self.limit, PAGE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, PAGE_DEFAULT_LIMIT, PAGE_MAX_LIMIT)
    }
}

/// A page of ledger events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEventsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Events, newest first.
    #[serde(default)]
    pub rows: Vec<LedgerEventRow>,
    /// Cursor of the next page (the last `event_seq` of this one).
    #[serde(default)]
    pub next_cursor: Option<u64>,
    /// Whether more events follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// One transaction with all its rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerTxnQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Transaction.
    pub txn_uid: String,
    /// Funds the query may see.
    pub funds: FundScope,
}

impl LedgerTxnQuery {
    /// Checks the ULID and the scope.
    pub fn validate(&self) -> Result<(), String> {
        check::check_ulid("txn_uid", &self.txn_uid)?;
        self.funds.validate()
    }
}

/// One transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerTxnAnswer {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// The transaction (`ok` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<LedgerTxnDetail>,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Audit rows matching the filters, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see; rows without a fund are visible only with `all`.
    pub funds: FundScope,
    /// Acting user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<u64>,
    /// Operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// Rows at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Rows at or before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Rows with an `audit_seq` below this one (exclusive); absent from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Rows per page; 0 means [`PAGE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl AuditQuery {
    /// Checks the scope, the operation name, the time range and the limit.
    pub fn validate(&self) -> Result<(), String> {
        self.funds.validate()?;
        if let Some(op) = &self.op {
            check::check_text("op", op, 64, false)?;
        }
        check_range(self.from_us, self.to_us)?;
        check_limit(self.limit, PAGE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, PAGE_DEFAULT_LIMIT, PAGE_MAX_LIMIT)
    }
}

/// A page of audit rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Rows, newest first.
    #[serde(default)]
    pub rows: Vec<AuditRow>,
    /// Cursor of the next page (the last `audit_seq` of this one).
    #[serde(default)]
    pub next_cursor: Option<u64>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Publications, newest first, without payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationsQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Publications with a generation below this one (exclusive); absent from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Rows per page; 0 means [`PAGE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl PublicationsQuery {
    /// Checks the limit.
    pub fn validate(&self) -> Result<(), String> {
        check_limit(self.limit, PAGE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, PAGE_DEFAULT_LIMIT, PAGE_MAX_LIMIT)
    }
}

/// A page of publications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Publications, newest first.
    #[serde(default)]
    pub rows: Vec<PublicationRow>,
    /// Cursor of the next page (the last generation of this one).
    #[serde(default)]
    pub next_cursor: Option<u64>,
    /// Whether more publications follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// One publication with the stored pushes of some views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Generation.
    pub generation: u64,
    /// Views whose pushes are wanted; empty for the publication row and acknowledgments only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<DirectoryView>,
}

/// One publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationAnswer {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// The publication (`ok` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<PublicationRow>,
    /// The stored pushes of the views asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pushes: Vec<DirectoryPush>,
    /// Acknowledgments received for the generation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acks: Vec<AckRow>,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Totals for the business reconciliation of kunlun-system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
}

/// Sum of the postings of one holder, bucket and asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestBalance {
    /// Holder.
    pub holder: Holder,
    /// Sub-ledger.
    pub bucket: Bucket,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Sum of `delta_minor` (cash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sum_minor: Option<i64>,
    /// Sum of `delta_qty` (stock).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sum_qty: Option<i64>,
}

/// Shares of one batch at one holder and bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestLot {
    /// Batch.
    pub batch_id: String,
    /// Holder.
    pub holder: Holder,
    /// Sub-ledger.
    pub bucket: Bucket,
    /// Sum of the lot movements.
    pub qty: i64,
}

/// Last state of one transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestTxnState {
    /// Transaction.
    pub txn_uid: String,
    /// State.
    pub state: TransferState,
}

/// Totals recomputed from the append-only ledger tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestAnswer {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Newest sequence number included.
    #[serde(default)]
    pub max_seq: u64,
    /// The NAS could not be read: the totals cover only the buffer, and kunlun-system skips the
    /// comparison.
    #[serde(default)]
    pub partial: bool,
    /// Posting sums.
    #[serde(default)]
    pub balances: Vec<DigestBalance>,
    /// Batch quantities.
    #[serde(default)]
    pub lots: Vec<DigestLot>,
    /// Last state of every transaction.
    #[serde(default)]
    pub txn_states: Vec<DigestTxnState>,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// `risk_setting_event` rows matching the filters, newest first (`risk.history`).
///
/// `ccy` keeps the rows of that currency's limit; `market` (and `symbol`) the rows of that
/// market's (and symbol's) inventory levels; given both, rows of either kind are kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskEventsQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Limits of this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Inventory levels of this market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Inventory levels of this symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Rows at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Rows at or before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Rows with an `event_id` below this one (exclusive); absent from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Rows per page; 0 means [`PAGE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl RiskEventsQuery {
    /// A query of the newest rows in `funds` without filters.
    pub fn new(request_id: u64, funds: FundScope) -> Self {
        Self {
            request_id,
            funds,
            account: None,
            ccy: None,
            market: None,
            symbol: None,
            from_us: None,
            to_us: None,
            cursor: None,
            limit: 0,
        }
    }

    /// Checks the scope, that a filtered account lies inside it, the symbol, the time range and
    /// the limit.
    pub fn validate(&self) -> Result<(), String> {
        self.funds.validate()?;
        if let Some(a) = &self.account {
            if !self.funds.allows(a.fund_str()) {
                return Err(format!("account {a} is outside the fund scope"));
            }
        }
        if let Some(s) = &self.symbol {
            check::check_text("symbol", s, 16, false)?;
        }
        check_range(self.from_us, self.to_us)?;
        check_limit(self.limit, PAGE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, PAGE_DEFAULT_LIMIT, PAGE_MAX_LIMIT)
    }
}

/// A page of `risk_setting_event` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskEventsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Rows, newest first; `actor_username` is left for kunlun-system to fill in.
    #[serde(default)]
    pub rows: Vec<RiskEventRow>,
    /// Cursor of the next page (the last `event_id` of this one).
    #[serde(default)]
    pub next_cursor: Option<u64>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// The `risk_baseline` rows of one risk day, by account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskBaselineQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Risk day; absent for the newest day stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<RiskDay>,
    /// Rows after this account (exclusive); absent from the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<FullAccount>,
    /// Rows per page; 0 means [`STATE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl RiskBaselineQuery {
    /// Checks the limit.
    pub fn validate(&self) -> Result<(), String> {
        check_limit(self.limit, STATE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, STATE_DEFAULT_LIMIT, STATE_MAX_LIMIT)
    }
}

/// A page of the `risk_baseline` rows of one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskBaselinePage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// The day answered (the newest stored one when the query named none); `null` when nothing
    /// is stored.
    #[serde(default)]
    pub day: Option<RiskDay>,
    /// Rows by account, as `system_state` gives them.
    #[serde(default)]
    pub rows: Vec<Row>,
    /// Cursor of the next page (the last account of this one).
    #[serde(default)]
    pub next_cursor: Option<FullAccount>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Whether the rows are complete (NAS readable, or a local SQLite primary).
    #[serde(default)]
    pub complete: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Key of a `task_revision` row in the order of its pages: `{created_us}.{task_id}.{rev}`
/// (`1762826520000000.12.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskRevisionCursor {
    /// Time of the revision.
    pub created_us: i64,
    /// Task.
    pub task_id: u64,
    /// Revision.
    pub rev: u32,
}

impl TaskRevisionCursor {
    /// The key of `row`.
    pub fn of(row: &TaskRevisionRow) -> Self {
        Self {
            created_us: row.created_us,
            task_id: row.task_id,
            rev: row.rev,
        }
    }
}

impl std::fmt::Display for TaskRevisionCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.created_us, self.task_id, self.rev)
    }
}

impl std::str::FromStr for TaskRevisionCursor {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("task revision cursor {s:?} is not created_us.task_id.rev");
        let mut parts = s.split('.');
        let (Some(a), Some(b), Some(c), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return Err(bad());
        };
        Ok(Self {
            created_us: a.parse().map_err(|_| bad())?,
            task_id: b.parse().map_err(|_| bad())?,
            rev: c.parse().map_err(|_| bad())?,
        })
    }
}

/// Key of a `task_eval` row in the order of its pages: `{YYYYMMDD}.{task_id}.{full_account}`
/// (`20261112.12.A0010000001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskEvalCursor {
    /// Evaluation day.
    pub eval_day: TaskDay,
    /// Task.
    pub task_id: u64,
    /// Account.
    pub full_account: FullAccount,
}

impl TaskEvalCursor {
    /// The key of `row`.
    pub fn of(row: &TaskEvalRow) -> Self {
        Self {
            eval_day: row.eval_day,
            task_id: row.task_id,
            full_account: row.full_account,
        }
    }
}

impl std::fmt::Display for TaskEvalCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.eval_day.yyyymmdd(), self.task_id, self.full_account)
    }
}

impl std::str::FromStr for TaskEvalCursor {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("task evaluation cursor {s:?} is not YYYYMMDD.task_id.full_account");
        let mut parts = s.split('.');
        let (Some(a), Some(b), Some(c), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return Err(bad());
        };
        let day = a.parse().ok().and_then(TaskDay::from_yyyymmdd).ok_or_else(bad)?;
        Ok(Self {
            eval_day: day,
            task_id: b.parse().map_err(|_| bad())?,
            full_account: c.parse().map_err(|_| bad())?,
        })
    }
}

macro_rules! cursor_text_serde {
    ($($t:ty),*) => {
        $(
            impl Serialize for $t {
                fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    serializer.collect_str(self)
                }
            }

            impl<'de> Deserialize<'de> for $t {
                fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                    let s = String::deserialize(deserializer)?;
                    s.parse().map_err(serde::de::Error::custom)
                }
            }
        )*
    };
}

cursor_text_serde!(TaskRevisionCursor, TaskEvalCursor);

/// `task_revision` rows matching the filters, newest first (`task.history` with `kind`
/// `revisions`).
///
/// `account` keeps the revisions whose content lists the account among the accounts on the task,
/// added or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRevisionsQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// Account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Revisions at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Revisions at or before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Rows after this key in page order (exclusive); absent from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<TaskRevisionCursor>,
    /// Rows per page; 0 means [`PAGE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl TaskRevisionsQuery {
    /// A query of the newest rows in `funds` without filters.
    pub fn new(request_id: u64, funds: FundScope) -> Self {
        Self {
            request_id,
            funds,
            task_id: None,
            account: None,
            from_us: None,
            to_us: None,
            cursor: None,
            limit: 0,
        }
    }

    /// Checks the scope, that a filtered account lies inside it, the time range and the limit.
    pub fn validate(&self) -> Result<(), String> {
        self.funds.validate()?;
        if let Some(a) = &self.account {
            if !self.funds.allows(a.fund_str()) {
                return Err(format!("account {a} is outside the fund scope"));
            }
        }
        check_range(self.from_us, self.to_us)?;
        check_limit(self.limit, PAGE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, PAGE_DEFAULT_LIMIT, PAGE_MAX_LIMIT)
    }
}

/// A page of `task_revision` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRevisionsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Rows, newest first; `actor_username` is left for kunlun-system to fill in.
    #[serde(default)]
    pub rows: Vec<TaskRevisionRow>,
    /// Cursor of the next page (the key of the last row of this one).
    #[serde(default)]
    pub next_cursor: Option<TaskRevisionCursor>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// `task_eval` rows matching the filters, newest evaluation day first (`task.history` with
/// `kind` `evals`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvalsQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// Account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Evaluation days on or after this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_from: Option<TaskDay>,
    /// Evaluation days on or before this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_to: Option<TaskDay>,
    /// Rows after this key in page order (exclusive); absent from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<TaskEvalCursor>,
    /// Rows per page; 0 means [`PAGE_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
}

impl TaskEvalsQuery {
    /// A query of the newest rows in `funds` without filters.
    pub fn new(request_id: u64, funds: FundScope) -> Self {
        Self {
            request_id,
            funds,
            task_id: None,
            account: None,
            day_from: None,
            day_to: None,
            cursor: None,
            limit: 0,
        }
    }

    /// Checks the scope, that a filtered account lies inside it, the day range and the limit.
    pub fn validate(&self) -> Result<(), String> {
        self.funds.validate()?;
        if let Some(a) = &self.account {
            if !self.funds.allows(a.fund_str()) {
                return Err(format!("account {a} is outside the fund scope"));
            }
        }
        if let (Some(f), Some(t)) = (self.day_from, self.day_to) {
            if f > t {
                return Err(format!("day_from {f} is after day_to {t}"));
            }
        }
        check_limit(self.limit, PAGE_MAX_LIMIT)
    }

    /// Rows of this page.
    pub fn effective_limit(&self) -> u32 {
        effective(self.limit, PAGE_DEFAULT_LIMIT, PAGE_MAX_LIMIT)
    }
}

/// A page of `task_eval` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvalsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: SystemQueryResult,
    /// Rows, newest evaluation day first.
    #[serde(default)]
    pub rows: Vec<TaskEvalRow>,
    /// Cursor of the next page (the key of the last row of this one).
    #[serde(default)]
    pub next_cursor: Option<TaskEvalCursor>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

macro_rules! answer_codec {
    ($($t:ty),*) => {
        $(
            impl $t {
                /// Reply bytes: the JSON alone.
                pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
                    serde_json::to_vec(self)
                }

                /// Decode reply bytes.
                pub fn decode(bytes: &[u8]) -> Result<Self, super::DataQueryError> {
                    if bytes.is_empty() {
                        return Err(super::DataQueryError::Empty);
                    }
                    serde_json::from_slice(bytes).map_err(|e| super::DataQueryError::Json(e.to_string()))
                }
            }
        )*
    };
}

answer_codec!(
    SystemStatePage,
    LedgerEventsPage,
    LedgerTxnAnswer,
    AuditPage,
    PublicationsPage,
    PublicationAnswer,
    DigestAnswer,
    RiskEventsPage,
    RiskBaselinePage,
    TaskRevisionsPage,
    TaskEvalsPage
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_query::DataQuery;
    use crate::directory::{AuthEntry, PublicationHeader, PublishReason, ViewData, ViewDigests};
    use crate::manager::model::{EventSource, LedgerEventKind, LedgerTxnRow, Role, TxnStateRow};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn scope() -> FundScope {
        FundScope::Only(vec!["B001".into()])
    }

    fn queries() -> Vec<DataQuery> {
        vec![
            DataQuery::SystemState(SystemStateQuery {
                request_id: 1,
                table: "sys_account".into(),
                cursor: Some("B0010000001".into()),
                limit: 1_000,
                as_of_seq: Some(230),
            }),
            DataQuery::SystemLedgerEvents(LedgerEventsQuery {
                account: Some("B0010000001".parse().unwrap()),
                txn_kind: Some(TransferKind::Allocate),
                state: Some(TransferState::Pending),
                asset_kind: Some(AssetKind::Cash),
                ccy: Some(Ccy::CNY),
                from_us: Some(1),
                to_us: Some(2),
                actor: Some(2),
                generation: Some(7),
                cursor: Some(15),
                limit: 200,
                ..LedgerEventsQuery::new(2, scope())
            }),
            DataQuery::SystemLedgerTxn(LedgerTxnQuery {
                request_id: 3,
                txn_uid: "01JD00000000000000000000T4".into(),
                funds: FundScope::All,
            }),
            DataQuery::SystemAudit(AuditQuery {
                request_id: 4,
                funds: scope(),
                actor: None,
                op: Some("account.create".into()),
                from_us: None,
                to_us: None,
                cursor: None,
                limit: 0,
            }),
            DataQuery::SystemPublications(PublicationsQuery {
                request_id: 5,
                cursor: Some(9),
                limit: 20,
            }),
            DataQuery::SystemPublication(PublicationQuery {
                request_id: 6,
                generation: 10,
                views: vec![DirectoryView::Auth, DirectoryView::Trading],
            }),
            DataQuery::SystemDigest(DigestQuery { request_id: 7 }),
        ]
    }

    #[test]
    fn system_queries_round_trip_with_their_kind_names() {
        let kinds = [
            "system_state",
            "system_ledger_events",
            "system_ledger_txn",
            "system_audit",
            "system_publications",
            "system_publication",
            "system_digest",
        ];
        for (q, kind) in queries().into_iter().zip(kinds) {
            let bytes = q.encode().unwrap();
            assert_eq!(bytes[0], 0x11);
            let v: serde_json::Value = serde_json::from_slice(&bytes[1..]).unwrap();
            assert_eq!(v["kind"], kind);
            assert_eq!(q.kind_name(), kind);
            assert!(q.is_system());
            assert_eq!(DataQuery::decode(&bytes).unwrap(), q);
        }
        assert_eq!(
            queries().iter().map(DataQuery::request_id).collect::<Vec<_>>(),
            (1..=7).collect::<Vec<_>>()
        );
        // The minimal state query.
        let mut p = vec![0x11];
        p.extend_from_slice(br#"{"kind":"system_state","request_id":9,"table":"sys_user"}"#);
        let DataQuery::SystemState(q) = DataQuery::decode(&p).unwrap() else {
            panic!("not a state query")
        };
        assert_eq!(q.effective_limit(), STATE_DEFAULT_LIMIT);
        assert_eq!((q.cursor, q.limit, q.as_of_seq), (None, 0, None));
        // A ledger query without a fund scope is not a query.
        let mut p = vec![0x11];
        p.extend_from_slice(br#"{"kind":"system_ledger_events","request_id":9}"#);
        assert!(DataQuery::decode(&p).is_err());
    }

    #[test]
    fn risk_queries_round_trip_and_keep_their_rules() {
        let events = RiskEventsQuery {
            account: Some("B0010000001".parse().unwrap()),
            ccy: Some(Ccy::CNY),
            market: Some(Market::CnA),
            symbol: Some("600519".into()),
            cursor: Some(90),
            limit: 20,
            ..RiskEventsQuery::new(11, scope())
        };
        let baseline = RiskBaselineQuery {
            request_id: 12,
            day: Some("2026-11-10".parse().unwrap()),
            cursor: Some("B0010000001".parse().unwrap()),
            limit: 500,
        };
        for (q, kind) in [
            (DataQuery::SystemRiskEvents(events.clone()), "system_risk_events"),
            (DataQuery::SystemRiskBaseline(baseline.clone()), "system_risk_baseline"),
        ] {
            let bytes = q.encode().unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes[1..]).unwrap();
            assert_eq!((v["kind"].as_str(), q.kind_name()), (Some(kind), kind));
            assert!(q.is_system());
            assert_eq!(DataQuery::decode(&bytes).unwrap(), q);
        }
        assert_eq!(DataQuery::SystemRiskBaseline(baseline.clone()).request_id(), 12);
        assert!(
            RiskEventsQuery {
                account: Some("B0020000001".parse().unwrap()),
                ..events.clone()
            }
            .validate()
            .is_err(),
            "outside the scope"
        );
        assert!(RiskEventsQuery {
            limit: PAGE_MAX_LIMIT + 1,
            ..events.clone()
        }
        .validate()
        .is_err());
        assert!(RiskEventsQuery {
            from_us: Some(2),
            to_us: Some(1),
            ..events.clone()
        }
        .validate()
        .is_err());
        assert!(RiskBaselineQuery {
            limit: STATE_MAX_LIMIT + 1,
            ..baseline.clone()
        }
        .validate()
        .is_err());
        assert_eq!(
            RiskBaselineQuery {
                request_id: 1,
                day: None,
                cursor: None,
                limit: 0
            }
            .effective_limit(),
            STATE_DEFAULT_LIMIT
        );
        let page = RiskBaselinePage {
            request_id: 12,
            result: SystemQueryResult::Ok,
            day: Some("2026-11-10".parse().unwrap()),
            rows: vec![json!({"day": "2026-11-10", "full_account": "B0010000001"})
                .as_object()
                .unwrap()
                .clone()],
            next_cursor: Some("B0010000001".parse().unwrap()),
            has_more: true,
            complete: true,
            detail: String::new(),
        };
        assert_eq!(RiskBaselinePage::decode(&page.encode().unwrap()).unwrap(), page);
        let empty = RiskEventsPage::decode(br#"{"request_id":11,"result":"ok"}"#).unwrap();
        assert!(empty.rows.is_empty() && !empty.has_more);
    }

    #[test]
    fn task_queries_round_trip_and_keep_their_rules() {
        let revision_cursor = TaskRevisionCursor {
            created_us: 1_762_826_520_000_000,
            task_id: 12,
            rev: 1,
        };
        let eval_cursor = TaskEvalCursor {
            eval_day: "2026-11-12".parse().unwrap(),
            task_id: 12,
            full_account: "B0010000001".parse().unwrap(),
        };
        let revisions = TaskRevisionsQuery {
            task_id: Some(12),
            account: Some("B0010000001".parse().unwrap()),
            from_us: Some(1),
            to_us: Some(2),
            cursor: Some(revision_cursor),
            limit: 20,
            ..TaskRevisionsQuery::new(13, scope())
        };
        let evals = TaskEvalsQuery {
            task_id: Some(12),
            account: Some("B0010000001".parse().unwrap()),
            day_from: Some("2026-11-01".parse().unwrap()),
            day_to: Some("2026-11-30".parse().unwrap()),
            cursor: Some(eval_cursor),
            limit: 200,
            ..TaskEvalsQuery::new(14, FundScope::All)
        };
        for (q, kind) in [
            (
                DataQuery::SystemTaskRevisions(revisions.clone()),
                "system_task_revisions",
            ),
            (DataQuery::SystemTaskEvals(evals.clone()), "system_task_evals"),
        ] {
            let bytes = q.encode().unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes[1..]).unwrap();
            assert_eq!((v["kind"].as_str(), q.kind_name()), (Some(kind), kind));
            assert!(q.is_system() && q.validate().is_ok());
            assert_eq!(DataQuery::decode(&bytes).unwrap(), q);
        }
        assert_eq!(
            (
                DataQuery::SystemTaskRevisions(revisions.clone()).request_id(),
                DataQuery::SystemTaskEvals(evals.clone()).request_id()
            ),
            (13, 14)
        );
        // Cursors travel as text and read back.
        let v = serde_json::to_value(&revisions).unwrap();
        assert_eq!(v["cursor"], "1762826520000000.12.1");
        assert_eq!(
            serde_json::to_value(&evals).unwrap()["cursor"],
            "20261112.12.B0010000001"
        );
        assert_eq!(
            "1762826520000000.12.1".parse::<TaskRevisionCursor>(),
            Ok(revision_cursor)
        );
        assert_eq!(eval_cursor.to_string().parse::<TaskEvalCursor>(), Ok(eval_cursor));
        for bad in ["", "1.2", "1.2.3.4", "x.12.1", "1.12.-1"] {
            assert!(bad.parse::<TaskRevisionCursor>().is_err(), "{bad:?}");
        }
        for bad in [
            "20261131.12.B0010000001",
            "20261112.x.B0010000001",
            "20261112.12.B001",
            "20261112.12",
        ] {
            assert!(bad.parse::<TaskEvalCursor>().is_err(), "{bad:?}");
        }
        assert!(
            revision_cursor
                > TaskRevisionCursor {
                    rev: 0,
                    ..revision_cursor
                },
            "keys order by time, task, revision"
        );
        // Rules.
        assert!(
            TaskRevisionsQuery {
                account: Some("B0020000001".parse().unwrap()),
                ..revisions.clone()
            }
            .validate()
            .is_err(),
            "outside the scope"
        );
        assert!(TaskRevisionsQuery {
            from_us: Some(2),
            to_us: Some(1),
            ..revisions.clone()
        }
        .validate()
        .is_err());
        assert!(TaskRevisionsQuery {
            limit: PAGE_MAX_LIMIT + 1,
            ..revisions.clone()
        }
        .validate()
        .is_err());
        assert!(TaskEvalsQuery {
            day_from: Some("2026-12-01".parse().unwrap()),
            ..evals.clone()
        }
        .validate()
        .is_err());
        assert!(TaskEvalsQuery {
            funds: FundScope::Only(vec!["B0".into()]),
            ..evals.clone()
        }
        .validate()
        .is_err());
        assert_eq!(TaskEvalsQuery::new(1, scope()).effective_limit(), PAGE_DEFAULT_LIMIT);
        // Pages.
        let empty = TaskRevisionsPage::decode(br#"{"request_id":13,"result":"ok"}"#).unwrap();
        assert!(empty.rows.is_empty() && empty.next_cursor.is_none() && !empty.has_more);
        let page = TaskEvalsPage {
            request_id: 14,
            result: SystemQueryResult::Ok,
            rows: vec![],
            next_cursor: Some(eval_cursor),
            has_more: true,
            detail: String::new(),
        };
        assert_eq!(TaskEvalsPage::decode(&page.encode().unwrap()).unwrap(), page);
        let down = TaskRevisionsPage::decode(br#"{"request_id":13,"result":"unavailable","detail":"schema too old"}"#)
            .unwrap();
        assert_eq!(
            (down.result, down.detail.as_str()),
            (SystemQueryResult::Unavailable, "schema too old")
        );
    }

    #[test]
    fn system_query_rules() {
        assert!(SystemStateQuery {
            request_id: 1,
            table: "Sys".into(),
            cursor: None,
            limit: 0,
            as_of_seq: None
        }
        .validate()
        .is_err());
        assert!(SystemStateQuery {
            request_id: 1,
            table: "sys_user".into(),
            cursor: Some(String::new()),
            limit: 0,
            as_of_seq: None
        }
        .validate()
        .is_err());
        assert!(SystemStateQuery {
            request_id: 1,
            table: "sys_user".into(),
            cursor: None,
            limit: STATE_MAX_LIMIT + 1,
            as_of_seq: None
        }
        .validate()
        .is_err());
        let base = LedgerEventsQuery::new(1, scope());
        assert!(base.validate().is_ok());
        assert_eq!(base.effective_limit(), PAGE_DEFAULT_LIMIT);
        assert!(LedgerEventsQuery {
            limit: 201,
            ..base.clone()
        }
        .validate()
        .is_err());
        assert!(LedgerEventsQuery {
            from_us: Some(5),
            to_us: Some(4),
            ..base.clone()
        }
        .validate()
        .is_err());
        assert!(
            LedgerEventsQuery {
                account: Some("B0020000001".parse().unwrap()),
                ..base.clone()
            }
            .validate()
            .is_err(),
            "outside the scope"
        );
        assert!(LedgerTxnQuery {
            request_id: 1,
            txn_uid: "x".into(),
            funds: FundScope::All
        }
        .validate()
        .is_err());
        assert!(AuditQuery {
            request_id: 1,
            funds: FundScope::Only(vec!["B0".into()]),
            actor: None,
            op: None,
            from_us: None,
            to_us: None,
            cursor: None,
            limit: 0
        }
        .validate()
        .is_err());
        assert!(PublicationsQuery {
            request_id: 1,
            cursor: None,
            limit: 500
        }
        .validate()
        .is_err());
        for q in queries() {
            assert!(q.validate().is_ok(), "{q:?}");
        }
        let mut p = vec![0x11];
        p.extend_from_slice(br#"{"kind":"system_state","request_id":9,"table":"system_store_head;"}"#);
        assert!(matches!(
            DataQuery::decode(&p),
            Err(crate::data_query::DataQueryError::Invalid(_))
        ));
    }

    fn event_row() -> LedgerEventRow {
        LedgerEventRow {
            event_uid: "01JD00000000000000000000E4".into(),
            event_seq: 4,
            txn_uid: "01JD00000000000000000000T4".into(),
            state_from: TransferState::Requested,
            state_to: TransferState::Pending,
            event_kind: LedgerEventKind::Reserved,
            generation: None,
            applied_amount_minor: None,
            applied_qty: None,
            cut_amount_minor: None,
            cut_qty: None,
            reason_code: None,
            reason_text: None,
            source: EventSource::ManagerApp,
            actor_user_id: Some(2),
            actor_role: Some(Role::Manager),
            consumer_ref: None,
            write_set_uid: "01JD00000000000000000000W2".into(),
            ts_us: 1_762_063_200_000_000,
            transfer_pnl: None,
            txn_kind: TransferKind::Allocate,
            fund_code: "B001".into(),
            from_holder: Holder::bank("B001").unwrap(),
            to_holder: Holder::Account("B0010000001".parse().unwrap()),
            asset: Asset::cash(Ccy::CNY),
            req_amount_minor: Some(200_000_000),
            req_qty: None,
            pending_replay: true,
        }
    }

    #[test]
    fn answers_round_trip() {
        let state = SystemStatePage {
            request_id: 1,
            result: SystemQueryResult::Ok,
            table: "sys_fund".into(),
            rows: vec![json!({"code": "B001", "name": "Fund one", "next_account_seq": 3})
                .as_object()
                .unwrap()
                .clone()],
            next_cursor: Some("B001".into()),
            has_more: false,
            complete: true,
            as_of_seq: 230,
            detail: String::new(),
        };
        assert_eq!(SystemStatePage::decode(&state.encode().unwrap()).unwrap(), state);
        let events = LedgerEventsPage {
            request_id: 2,
            result: SystemQueryResult::Ok,
            rows: vec![event_row()],
            next_cursor: Some(4),
            has_more: true,
            detail: String::new(),
        };
        let bytes = events.encode().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(
            text.contains(r#""from_holder":"B:B001","to_holder":"A:B0010000001","asset_kind":"cash","ccy":"CNY""#),
            "{text}"
        );
        assert_eq!(LedgerEventsPage::decode(&bytes).unwrap(), events);
        let txn = LedgerTxnRow {
            txn_uid: "01JD00000000000000000000T4".into(),
            txn_seq: 4,
            kind: TransferKind::Allocate,
            zeroing: false,
            fund_code: "B001".into(),
            from_holder: Holder::bank("B001").unwrap(),
            to_holder: Holder::Account("B0010000001".parse().unwrap()),
            asset: Asset::cash(Ccy::CNY),
            req_amount_minor: Some(200_000_000),
            req_qty: None,
            cost_px: None,
            cost_fee: None,
            cost_tax: None,
            partial_policy: None,
            actor_user_id: 2,
            actor_username: "mgr01".into(),
            actor_role: Role::Manager,
            request_id: "r-1".into(),
            reason: String::new(),
            peer_ip: Some("203.0.113.13".into()),
            session_id: Some(17),
            client_version: Some("0.0.1".into()),
            reverses_txn_uid: None,
            write_set_uid: "01JD00000000000000000000W2".into(),
            created_us: 1_762_063_200_000_000,
            basis_px: None,
        };
        let state_row = TxnStateRow {
            txn_uid: txn.txn_uid.clone(),
            state: TransferState::Pending,
            applied_amount_minor: None,
            applied_qty: None,
            cut_amount_minor: None,
            cut_qty: None,
            generation: None,
            last_event_seq: 4,
            updated_us: 1_762_063_200_000_000,
            transfer_pnl: None,
        };
        let detail = LedgerTxnAnswer {
            request_id: 3,
            result: SystemQueryResult::Ok,
            txn: Some(LedgerTxnDetail {
                txn,
                state: state_row,
                events: vec![event_row()],
                postings: vec![],
                lots: vec![],
                pending_replay: false,
            }),
            detail: String::new(),
        };
        assert_eq!(LedgerTxnAnswer::decode(&detail.encode().unwrap()).unwrap(), detail);
        let missing = LedgerTxnAnswer {
            request_id: 3,
            result: SystemQueryResult::NotFound,
            txn: None,
            detail: "no such transaction".into(),
        };
        assert_eq!(
            String::from_utf8(missing.encode().unwrap()).unwrap(),
            r#"{"request_id":3,"result":"not_found","detail":"no such transaction"}"#
        );
        let audit = AuditPage {
            request_id: 4,
            result: SystemQueryResult::Ok,
            rows: vec![AuditRow {
                audit_uid: "01JE00000000000000000000E1".into(),
                audit_seq: 233,
                ts_us: 1_762_308_001_000_000,
                fund_code: Some("B001".into()),
                actor_user_id: Some(1),
                actor_role: Some(Role::Admin),
                peer_ip: None,
                op: "account_suspend".into(),
                target: "account:B0010000002".into(),
                request_id: Some("9a2e".into()),
                before: Some(json!({"status": "active", "version": 7})),
                after: Some(json!({"status": "suspended", "version": 8})),
                result: "ok".into(),
                detail: Some(json!({"emergency": true})),
                pending_replay: false,
            }],
            next_cursor: None,
            has_more: false,
            detail: String::new(),
        };
        assert_eq!(AuditPage::decode(&audit.encode().unwrap()).unwrap(), audit);
        let publication = PublicationRow {
            generation: 10,
            published_us: 1_762_308_001_005_000,
            reason: PublishReason::Emergency,
            actor_user_id: Some(1),
            ledger_hwm: 15,
            account_count: 2,
            digests: ViewDigests {
                auth: "sha256:a".into(),
                trading: "sha256:t".into(),
                funding: "sha256:f".into(),
            },
            base_generation: Some(9),
            pending_replay: false,
        };
        let pubs = PublicationsPage {
            request_id: 5,
            result: SystemQueryResult::Ok,
            rows: vec![publication.clone()],
            next_cursor: Some(10),
            has_more: true,
            detail: String::new(),
        };
        assert_eq!(PublicationsPage::decode(&pubs.encode().unwrap()).unwrap(), pubs);
        let header = PublicationHeader {
            generation: 10,
            published_us: 1,
            reason: PublishReason::Emergency,
            base_generation: Some(9),
            ledger_hwm: 15,
            effective_days: BTreeMap::new(),
        };
        let push = DirectoryPush::build(
            header,
            ViewData::Auth(vec![AuthEntry {
                full_account: "B0010000002".parse().unwrap(),
                status: crate::customer::AccountStatus::Suspended,
                password_hash: None,
                dma: None,
            }]),
        )
        .unwrap();
        let one = PublicationAnswer {
            request_id: 6,
            result: SystemQueryResult::Ok,
            publication: Some(publication),
            pushes: vec![push],
            acks: vec![],
            detail: String::new(),
        };
        let back = PublicationAnswer::decode(&one.encode().unwrap()).unwrap();
        assert_eq!(back, one);
        assert!(back.pushes[0].validate().is_ok());
        let digest = DigestAnswer {
            request_id: 7,
            result: SystemQueryResult::Ok,
            max_seq: 239,
            partial: false,
            balances: vec![
                DigestBalance {
                    holder: Holder::Ext,
                    bucket: Bucket::Ext,
                    asset: Asset::cash(Ccy::CNY),
                    sum_minor: Some(-1_000_000_000),
                    sum_qty: None,
                },
                DigestBalance {
                    holder: Holder::bank("B001").unwrap(),
                    bucket: Bucket::Free,
                    asset: Asset::stock("600519"),
                    sum_minor: None,
                    sum_qty: Some(2_500_000),
                },
            ],
            lots: vec![DigestLot {
                batch_id: "B-3".into(),
                holder: Holder::bank("B001").unwrap(),
                bucket: Bucket::Free,
                qty: 2_500_000,
            }],
            txn_states: vec![DigestTxnState {
                txn_uid: "01JD00000000000000000000T4".into(),
                state: TransferState::Effective,
            }],
            detail: String::new(),
        };
        assert_eq!(DigestAnswer::decode(&digest.encode().unwrap()).unwrap(), digest);
        let partial = DigestAnswer::decode(br#"{"request_id":7,"result":"ok","max_seq":239,"partial":true}"#).unwrap();
        assert!(partial.partial && partial.balances.is_empty());
        assert!(matches!(
            DigestAnswer::decode(b""),
            Err(crate::data_query::DataQueryError::Empty)
        ));
    }
}
