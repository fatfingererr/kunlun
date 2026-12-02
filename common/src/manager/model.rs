//! Records of the manager domain as they travel in JSON: users, funds, accounts, the fund
//! bank, ledger rows, audit rows, publications, the store and launcher states, the risk
//! settings of accounts (`risk.*`), and the tasks of funds (`task.*`).
//!
//! The ledger rows mirror the append-only tables of the system store (`ledger_txn`,
//! `ledger_event`, `ledger_posting`, `ledger_lot`) column for column, plus `pending_replay`,
//! which the data service sets on rows that so far exist only in its SQLite buffer. The same
//! rows answer the manager's `ledger.*` operations and the data service's `system_ledger_*`
//! queries ([`crate::data_query::system`]).
//!
//! Units: cash amounts are whole minor units of the currency (`*_amount_minor`, `i64`); stock
//! quantities are shares (`*_qty`, `i64`); cost prices, fees and taxes are non-negative decimal
//! strings with at most 10 decimal places, the cost basis of a transfer of shares (`basis_px`) one
//! with at most 4, and the bank transfer PnL of a ledger event (`transfer_pnl`) a decimal string
//! that may be negative; times are UTC unix microseconds (`*_us`). The risk
//! records carry amounts as [`Amount`] decimal strings (`"600000"`, `"-27850.5"`, like the PnL
//! rows) and signed quantities in the unit of their market ([`QtyUnit`]). The task records carry
//! market values as [`Amount`] decimal strings, average costs and prices as decimal strings that
//! keep their scale, and days as `YYYY-MM-DD` ([`TaskDay`]). The instrument master records
//! (`instrument.*`) carry the codes of [`crate::instrument`], prices as decimal strings of the
//! page's scale and days as `YYYYMMDD` numbers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::check;
use super::error::InDoubtRef;
use crate::account_id::FullAccount;
use crate::data_query::instrument::{InstrumentDays, InstrumentsPage, InstrumentsResult};
use crate::directory::{AckStatus, DirectoryView, PublishReason, ViewDigests};
use crate::instrument::{DayStatus, Flags, InstrumentDay, InstrumentPhase, InstrumentRow};
use crate::market::Market;
use crate::market::Price;
use crate::position::{Amount, Ccy, MarkKind};
use crate::risk::{LevelBound, LimitInput, QtyUnit, RiskDay, RiskMode, SettingSource};
use crate::system_store::StatusReply;
use crate::task::{
    opt_value_serde, DayOpen, EvalBasis, GoalChecks, RevisionOp, TaskContent, TaskCounts, TaskDay, TaskEval, TaskField,
    TaskGoals, TaskState, TaskStatus,
};

pub use crate::customer::AccountStatus;

/// A secret text (password, one-time password, resume token): serialized as a plain string,
/// never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl Secret {
    /// Wraps `s`.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// The text.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Role of a manager-app user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Every fund and every operation, including bank funding and the emergency suspension.
    Admin,
    /// The funds assigned to the user.
    Manager,
}

/// Status of a manager-app user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UserStatus {
    /// May log in.
    #[default]
    Active,
    /// May not log in; open sessions are closed.
    Disabled,
}

/// Status of a fund.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FundStatus {
    /// Accounts may be opened and funded.
    #[default]
    Active,
    /// No new accounts or transfers; kept for history.
    Closed,
}

/// Kind of an asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// Cash of one currency.
    Cash,
    /// Shares of one A-share symbol.
    Stock,
}

/// An asset of a bank or a transfer, flattened into the record that holds it:
/// `{"asset_kind":"cash","ccy":"CNY"}` or `{"asset_kind":"stock","market":"cna","symbol":"600519"}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "asset_kind", rename_all = "snake_case")]
pub enum Asset {
    /// Cash; amounts are minor units of `ccy`.
    Cash {
        /// Currency.
        ccy: Ccy,
    },
    /// Shares; quantities are shares. Only A-shares (cost currency CNY).
    Stock {
        /// Market (`cna`).
        market: Market,
        /// Symbol.
        symbol: String,
    },
}

impl Asset {
    /// Cash of `ccy`.
    pub const fn cash(ccy: Ccy) -> Self {
        Asset::Cash { ccy }
    }

    /// Shares of the A-share `symbol`.
    pub fn stock(symbol: impl Into<String>) -> Self {
        Asset::Stock {
            market: Market::CnA,
            symbol: symbol.into(),
        }
    }

    /// Kind of the asset.
    pub const fn kind(&self) -> AssetKind {
        match self {
            Asset::Cash { .. } => AssetKind::Cash,
            Asset::Stock { .. } => AssetKind::Stock,
        }
    }

    /// A stock must be an A-share symbol.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Asset::Cash { .. } => Ok(()),
            Asset::Stock { market, symbol } => check::check_bank_stock(*market, symbol),
        }
    }

    /// Checks that exactly the quantity field of the asset's kind is set and positive:
    /// `amount_minor` for cash, `qty` for stock. With `zeroing` (take everything available)
    /// both must be absent.
    pub fn check_quantity(&self, amount_minor: Option<i64>, qty: Option<i64>, zeroing: bool) -> Result<(), String> {
        let (want, other, name, other_name) = match self.kind() {
            AssetKind::Cash => (amount_minor, qty, "amount_minor", "qty"),
            AssetKind::Stock => (qty, amount_minor, "qty", "amount_minor"),
        };
        if other.is_some() {
            return Err(format!("{other_name} does not apply to this asset; use {name}"));
        }
        match (want, zeroing) {
            (None, true) => Ok(()),
            (Some(_), true) => Err(format!("{name} must be absent when zeroing")),
            (Some(v), false) if v > 0 => Ok(()),
            (Some(v), false) => Err(format!("{name} must be greater than 0, got {v}")),
            (None, false) => Err(format!("{name} is required")),
        }
    }
}

/// Cost of shares injected into a bank: price, fee and tax of the batch, and the day the
/// shares were acquired (default: the previous trading day of the day the batch takes effect).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CostLot {
    /// Cost price per share (decimal string).
    pub px: String,
    /// Fee of the whole batch (decimal string).
    #[serde(default = "zero_decimal")]
    pub fee: String,
    /// Tax of the whole batch (decimal string).
    #[serde(default = "zero_decimal")]
    pub tax: String,
    /// Acquisition day (`YYYYMMDD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_day: Option<u32>,
}

fn zero_decimal() -> String {
    "0".to_string()
}

impl CostLot {
    /// Checks the decimals and the day.
    pub fn validate(&self) -> Result<(), String> {
        check::check_decimal("cost.px", &self.px)?;
        check::check_decimal("cost.fee", &self.fee)?;
        check::check_decimal("cost.tax", &self.tax)?;
        if let Some(d) = self.origin_day {
            check::check_day("cost.origin_day", d)?;
        }
        Ok(())
    }
}

/// Kind of a ledger transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    /// Outside → bank (admin; immediate).
    Fund,
    /// Bank → outside (admin; immediate; `zeroing` takes everything free).
    Defund,
    /// Bank → account (two-phase: pending until a publication is applied).
    Allocate,
    /// Account → bank (two-phase; the position service decides what can be taken back).
    Recall,
    /// Correction of a `fund` or `defund` with the opposite postings.
    Reverse,
}

/// State of a ledger transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// Being validated.
    Requested,
    /// Waiting for a publication to be applied.
    Pending,
    /// Took effect in full.
    Effective,
    /// A recall took effect for less than requested.
    Partial,
    /// Refused at the request or by the consumer.
    Rejected,
    /// Cancelled before it was published.
    Cancelled,
}

impl TransferState {
    /// Whether no further event changes the state (a `reverse` adds a new transaction).
    pub const fn is_final(self) -> bool {
        !matches!(self, TransferState::Requested | TransferState::Pending)
    }
}

/// Kind of a ledger event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerEventKind {
    /// `fund`, `defund` or `reverse` took effect at once.
    Executed,
    /// Refused at the request (`cut` = the requested quantity).
    RequestRejected,
    /// An allocation reserved its quantity in the bank.
    Reserved,
    /// A recall was accepted and waits for a publication.
    Accepted,
    /// The transaction went out with a publication (state unchanged).
    Published,
    /// The consumer applied the transaction in full.
    Applied,
    /// The consumer applied a recall partly (`cut` = the shortfall).
    AppliedPartial,
    /// The consumer refused the transaction.
    ApplyRejected,
    /// Cancelled before it was published.
    Cancelled,
    /// A `reverse` transaction corrected this one.
    ReversedBy,
}

/// Who caused a ledger event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    /// A manager-app user.
    ManagerApp,
    /// The daily publication schedule.
    Scheduler,
    /// The position service's answer to a publication.
    Position,
    /// kunlun-system itself (for example a catch-up publication).
    System,
}

/// Sub-ledger of a holder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    /// Outside the system (holder `EXT`).
    Ext,
    /// Free in a bank.
    Free,
    /// Reserved in a bank for pending allocations.
    Reserved,
    /// Net amount allocated to an account.
    NetFunded,
}

/// What a recall does when the account holds less than requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PartialPolicy {
    /// Take back what is available.
    #[default]
    Allow,
    /// Take back nothing.
    Deny,
}

/// Holder of a ledger posting: `EXT` (outside), `B:{fund}` (a fund bank) or
/// `A:{full_account}` (an account).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Holder {
    /// Outside the system.
    Ext,
    /// Bank of a fund.
    Bank([u8; 4]),
    /// An account.
    Account(FullAccount),
}

impl Holder {
    /// Bank of the fund `code`.
    pub fn bank(code: &str) -> Result<Self, String> {
        check::check_fund_code(code)?;
        let b = code.as_bytes();
        Ok(Holder::Bank([b[0], b[1], b[2], b[3]]))
    }

    /// Fund of a bank or an account holder.
    pub fn fund(&self) -> Option<&str> {
        match self {
            Holder::Ext => None,
            Holder::Bank(b) => std::str::from_utf8(b).ok(),
            Holder::Account(a) => Some(a.fund_str()),
        }
    }
}

impl fmt::Display for Holder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Holder::Ext => f.write_str("EXT"),
            Holder::Bank(b) => write!(f, "B:{}", std::str::from_utf8(b).unwrap_or("????")),
            Holder::Account(a) => write!(f, "A:{a}"),
        }
    }
}

impl FromStr for Holder {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "EXT" {
            return Ok(Holder::Ext);
        }
        match s.split_once(':') {
            Some(("B", code)) => Holder::bank(code),
            Some(("A", acct)) => acct
                .parse::<FullAccount>()
                .map(Holder::Account)
                .map_err(|e| format!("holder {s:?}: {e}")),
            _ => Err(format!("holder {s:?} is not EXT, B:{{fund}} or A:{{account}}")),
        }
    }
}

impl Serialize for Holder {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Holder {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Mode of kunlun-system's store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreMode {
    /// Writes go to the data service (which writes the NAS or its buffer).
    Normal,
    /// A write set awaits confirmation; new writes get E6100 `in_doubt`.
    InDoubt,
    /// K28 is down or the data service is not running; new writes get E6100 `data_unavailable`.
    DataUnavailable,
    /// The data service runs but its system store is not ready; E6100 `data_starting`.
    DataStarting,
    /// The complete state could not be loaded at start; E6100 `degraded`, no logins.
    Degraded,
    /// A reconciliation mismatch, a fencing or sequence error, or a corrupt emergency journal;
    /// writes get E9200 until an admin unblocks the store.
    Blocked,
}

/// A user shown next to a fund.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UserRef {
    /// User id.
    pub id: u64,
    /// Username.
    pub username: String,
    /// Display name.
    #[serde(default)]
    pub display_name: String,
}

/// A manager-app user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserView {
    /// User id.
    pub id: u64,
    /// Username (login name).
    pub username: String,
    /// Display name.
    #[serde(default)]
    pub display_name: String,
    /// Role.
    pub role: Role,
    /// Status.
    pub status: UserStatus,
    /// The next login must change the password first.
    #[serde(default)]
    pub must_change_password: bool,
    /// Assigned funds (empty for an admin, who sees every fund).
    #[serde(default)]
    pub funds: Vec<String>,
    /// Locked after repeated login failures until this time.
    #[serde(default)]
    pub locked_until_us: Option<i64>,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    #[serde(default)]
    pub created_by: Option<u64>,
    /// Last change.
    pub updated_us: i64,
    /// Last successful login.
    #[serde(default)]
    pub last_login_us: Option<i64>,
    /// Optimistic-lock version.
    pub version: u64,
}

/// A fund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundView {
    /// Four-character fund code.
    pub code: String,
    /// Name.
    pub name: String,
    /// Status.
    pub status: FundStatus,
    /// Seven-digit number the next account gets (`0000000` is never used).
    pub next_account_seq: u32,
    /// Accounts of the fund, closed ones included.
    #[serde(default)]
    pub account_count: u64,
    /// Managers assigned to the fund.
    #[serde(default)]
    pub managers: Vec<UserRef>,
    /// Default risk settings of new accounts (reserved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_defaults: Option<Value>,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    #[serde(default)]
    pub created_by: Option<u64>,
    /// Last change.
    pub updated_us: i64,
    /// Optimistic-lock version.
    pub version: u64,
}

/// A trading account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountView {
    /// Fund code plus seven-digit number.
    pub full_account: FullAccount,
    /// Fund.
    pub fund_code: String,
    /// Seven-digit number.
    pub seq: u32,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Status.
    pub status: AccountStatus,
    /// Markets the account may trade.
    #[serde(default)]
    pub markets: Vec<Market>,
    /// The password was issued by a manager (one-time or typed in).
    #[serde(default)]
    pub must_change_password: bool,
    /// Whether DMA settings exist.
    #[serde(default)]
    pub dma: bool,
    /// Risk settings (reserved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Value>,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    #[serde(default)]
    pub created_by: Option<u64>,
    /// Last change.
    pub updated_us: i64,
    /// When the account was closed.
    #[serde(default)]
    pub closed_us: Option<i64>,
    /// Optimistic-lock version.
    pub version: u64,
    /// Generation of the newest publication that carries the account's current state.
    #[serde(default)]
    pub published_generation: Option<u64>,
    /// The current state waits for the next publication.
    #[serde(default)]
    pub pending_publish: bool,
    /// Suspended through the emergency channel; not yet written to the database.
    #[serde(default)]
    pub pending_persist: bool,
}

/// Cash of one currency in a fund bank.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankCash {
    /// Currency.
    pub ccy: Ccy,
    /// Free.
    pub free_minor: i64,
    /// Reserved for pending allocations.
    #[serde(default)]
    pub reserved_minor: i64,
    /// Requested back by pending recalls (not yet in the bank).
    #[serde(default)]
    pub recalling_minor: i64,
}

/// One cost batch of shares in a fund bank.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankLot {
    /// Batch id (`B-{txn_seq}` for funded shares, `ACQ-{txn_seq}-{n}` for recalled ones).
    pub batch_id: String,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Free shares.
    pub free_qty: i64,
    /// Shares reserved for pending allocations.
    #[serde(default)]
    pub reserved_qty: i64,
    /// Cost price per share.
    pub px: String,
    /// Fee of the remaining shares.
    #[serde(default = "zero_decimal")]
    pub fee: String,
    /// Tax of the remaining shares.
    #[serde(default = "zero_decimal")]
    pub tax: String,
    /// Acquisition day (`YYYYMMDD`).
    pub origin_day: u32,
}

/// A fund bank.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankView {
    /// Fund.
    pub fund_code: String,
    /// Cash per currency.
    #[serde(default)]
    pub cash: Vec<BankCash>,
    /// Share batches, oldest first per symbol.
    #[serde(default)]
    pub lots: Vec<BankLot>,
    /// Store sequence the view reflects.
    #[serde(default)]
    pub head_seq: u64,
}

/// One `ledger_txn` row: a transfer request, unchanged after it is written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerTxnRow {
    /// ULID.
    pub txn_uid: String,
    /// Consecutive number assigned by kunlun-system.
    pub txn_seq: u64,
    /// Kind.
    pub kind: TransferKind,
    /// Take everything available (`defund`, `recall`).
    #[serde(default)]
    pub zeroing: bool,
    /// Fund.
    pub fund_code: String,
    /// Source holder.
    pub from_holder: Holder,
    /// Destination holder.
    pub to_holder: Holder,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Requested cash in minor units.
    #[serde(default)]
    pub req_amount_minor: Option<i64>,
    /// Requested shares.
    #[serde(default)]
    pub req_qty: Option<i64>,
    /// Cost price of injected shares.
    #[serde(default)]
    pub cost_px: Option<String>,
    /// Fee of injected shares.
    #[serde(default)]
    pub cost_fee: Option<String>,
    /// Tax of injected shares.
    #[serde(default)]
    pub cost_tax: Option<String>,
    /// Policy of a recall.
    #[serde(default)]
    pub partial_policy: Option<PartialPolicy>,
    /// Acting user.
    pub actor_user_id: u64,
    /// Acting username.
    #[serde(default)]
    pub actor_username: String,
    /// Acting role.
    pub actor_role: Role,
    /// Idempotency key; unique per actor.
    pub request_id: String,
    /// Reason given.
    #[serde(default)]
    pub reason: String,
    /// Address of the manager-app.
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Session.
    #[serde(default)]
    pub session_id: Option<u64>,
    /// Manager-app version.
    #[serde(default)]
    pub client_version: Option<String>,
    /// The transaction a `reverse` corrects.
    #[serde(default)]
    pub reverses_txn_uid: Option<String>,
    /// Write set that stored the row.
    pub write_set_uid: String,
    /// Request time.
    pub created_us: i64,
    /// Cost basis of an allocation or a recall of shares: the price per share in the trading
    /// currency, without fee or tax, at which the shares move (decimal string). `null` for cash,
    /// for the other kinds, and for a transfer of shares requested without one, which moves at
    /// the cost of its lots.
    #[serde(default)]
    pub basis_px: Option<String>,
}

/// One `ledger_txn_state` row: the current state of a transaction (a projection).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxnStateRow {
    /// Transaction.
    pub txn_uid: String,
    /// State.
    pub state: TransferState,
    /// Cash that took effect.
    #[serde(default)]
    pub applied_amount_minor: Option<i64>,
    /// Shares that took effect.
    #[serde(default)]
    pub applied_qty: Option<i64>,
    /// Cash cut from the request.
    #[serde(default)]
    pub cut_amount_minor: Option<i64>,
    /// Shares cut from the request.
    #[serde(default)]
    pub cut_qty: Option<i64>,
    /// Newest publication that carried the transaction.
    #[serde(default)]
    pub generation: Option<u64>,
    /// Newest event.
    pub last_event_seq: u64,
    /// Time of the newest event.
    pub updated_us: i64,
    /// Bank transfer PnL of the transaction: that of the event that applied it
    /// ([`LedgerEventRow::transfer_pnl`], decimal string). `null` until a transfer of shares at a
    /// cost basis is applied, and for every other transaction.
    #[serde(default)]
    pub transfer_pnl: Option<String>,
}

/// A transfer with its current state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferView {
    /// The request.
    pub txn: LedgerTxnRow,
    /// Its state.
    pub state: TxnStateRow,
    /// Rows so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

/// One `ledger_event` row with a summary of its transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEventRow {
    /// ULID.
    pub event_uid: String,
    /// Consecutive number; the cursor of `ledger.list`.
    pub event_seq: u64,
    /// Transaction.
    pub txn_uid: String,
    /// State before.
    pub state_from: TransferState,
    /// State after.
    pub state_to: TransferState,
    /// Kind.
    pub event_kind: LedgerEventKind,
    /// Publication the event belongs to.
    #[serde(default)]
    pub generation: Option<u64>,
    /// Cash that took effect.
    #[serde(default)]
    pub applied_amount_minor: Option<i64>,
    /// Shares that took effect.
    #[serde(default)]
    pub applied_qty: Option<i64>,
    /// Cash cut.
    #[serde(default)]
    pub cut_amount_minor: Option<i64>,
    /// Shares cut.
    #[serde(default)]
    pub cut_qty: Option<i64>,
    /// Machine reason (`insufficient_recallable_cash`, `insufficient_sellable_qty`, `open_orders`, …).
    #[serde(default)]
    pub reason_code: Option<String>,
    /// Text reason.
    #[serde(default)]
    pub reason_text: Option<String>,
    /// Who caused it.
    pub source: EventSource,
    /// Acting user.
    #[serde(default)]
    pub actor_user_id: Option<u64>,
    /// Acting role.
    #[serde(default)]
    pub actor_role: Option<Role>,
    /// Consumer reference (for example the position service's answer).
    #[serde(default)]
    pub consumer_ref: Option<String>,
    /// Write set that stored the row.
    pub write_set_uid: String,
    /// Event time.
    pub ts_us: i64,
    /// Bank transfer PnL of the event that applied a transfer of shares at a cost basis
    /// (`applied`, or `applied_partial` of a recall), in the cost currency (decimal string). An
    /// allocation: the cost basis × the shares minus the cost of the batches that left (their
    /// price × shares plus their part of the batch fee and tax), what the bank gains (positive) or
    /// gives up (negative); a recall: 0, its shares come back as a batch at the cost basis. `null`
    /// on every other event.
    #[serde(default)]
    pub transfer_pnl: Option<String>,
    /// Kind of the transaction.
    pub txn_kind: TransferKind,
    /// Fund of the transaction.
    pub fund_code: String,
    /// Source holder of the transaction.
    pub from_holder: Holder,
    /// Destination holder of the transaction.
    pub to_holder: Holder,
    /// Asset of the transaction.
    #[serde(flatten)]
    pub asset: Asset,
    /// Requested cash.
    #[serde(default)]
    pub req_amount_minor: Option<i64>,
    /// Requested shares.
    #[serde(default)]
    pub req_qty: Option<i64>,
    /// Row so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

/// One `ledger_posting` row; the postings of one event and one asset add up to 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerPostingRow {
    /// ULID.
    pub posting_uid: String,
    /// Consecutive number.
    pub posting_seq: u64,
    /// Event.
    pub event_uid: String,
    /// Transaction.
    pub txn_uid: String,
    /// Holder.
    pub holder: Holder,
    /// Sub-ledger.
    pub bucket: Bucket,
    /// Fund.
    pub fund_code: String,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Signed cash change.
    #[serde(default)]
    pub delta_minor: Option<i64>,
    /// Signed share change.
    #[serde(default)]
    pub delta_qty: Option<i64>,
    /// Time.
    pub ts_us: i64,
}

/// One `ledger_lot` row: a signed share movement of one cost batch; the movements of one posting
/// add up to its `delta_qty`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerLotRow {
    /// ULID.
    pub lot_move_uid: String,
    /// Consecutive number.
    pub lot_seq: u64,
    /// Posting.
    pub posting_uid: String,
    /// Batch.
    pub batch_id: String,
    /// Signed shares.
    pub qty: i64,
    /// Cost price per share.
    pub px: String,
    /// Fee share of the movement.
    #[serde(default = "zero_decimal")]
    pub fee: String,
    /// Tax share of the movement.
    #[serde(default = "zero_decimal")]
    pub tax: String,
    /// Acquisition day.
    pub origin_day: u32,
    /// Time.
    pub ts_us: i64,
}

/// A transaction with every row that belongs to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerTxnDetail {
    /// The request.
    pub txn: LedgerTxnRow,
    /// Its state.
    pub state: TxnStateRow,
    /// Events in order.
    #[serde(default)]
    pub events: Vec<LedgerEventRow>,
    /// Postings in order.
    #[serde(default)]
    pub postings: Vec<LedgerPostingRow>,
    /// Lot movements in order.
    #[serde(default)]
    pub lots: Vec<LedgerLotRow>,
    /// Some rows are so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

/// One `audit_log` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRow {
    /// ULID (the `record_uid` of an emergency suspension).
    pub audit_uid: String,
    /// Consecutive number; the cursor of `audit.list`.
    pub audit_seq: u64,
    /// Time.
    pub ts_us: i64,
    /// Fund the operation concerns; the fund scope of `audit.list` filters on it. Rows
    /// without a fund (users, the store) are visible to admins only.
    #[serde(default)]
    pub fund_code: Option<String>,
    /// Acting user.
    #[serde(default)]
    pub actor_user_id: Option<u64>,
    /// Acting role.
    #[serde(default)]
    pub actor_role: Option<Role>,
    /// Address of the manager-app.
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Operation (`account.create`, `account_suspend`, …).
    pub op: String,
    /// Object (`fund:B001`, `account:B0010000001`, `user:7`, …).
    pub target: String,
    /// Idempotency key.
    #[serde(default)]
    pub request_id: Option<String>,
    /// State before.
    #[serde(default)]
    pub before: Option<Value>,
    /// State after.
    #[serde(default)]
    pub after: Option<Value>,
    /// Outcome (`ok` or an error slug).
    pub result: String,
    /// Further detail (for example `{"emergency": true}`).
    #[serde(default)]
    pub detail: Option<Value>,
    /// Row so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

/// One `directory_publication` row without its payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationRow {
    /// Generation.
    pub generation: u64,
    /// Publication time.
    pub published_us: i64,
    /// Why it was published.
    pub reason: PublishReason,
    /// Acting user of a manual or emergency publication.
    #[serde(default)]
    pub actor_user_id: Option<u64>,
    /// Newest ledger event the publication includes.
    #[serde(default)]
    pub ledger_hwm: u64,
    /// Accounts in the `auth` view.
    pub account_count: u64,
    /// Digests of the three views.
    pub digests: ViewDigests,
    /// The publication an emergency one was built on.
    #[serde(default)]
    pub base_generation: Option<u64>,
    /// Row so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

/// One `directory_ack` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AckRow {
    /// Generation acknowledged.
    pub generation: u64,
    /// Consumer service (`kunlun-dispatch`, `kunlun-account`, `kunlun-position`).
    pub consumer: String,
    /// View.
    pub view: DirectoryView,
    /// Outcome.
    pub status: AckStatus,
    /// Digest the consumer computed.
    #[serde(default)]
    pub digest: String,
    /// Detail of a refusal.
    #[serde(default)]
    pub detail: Option<String>,
    /// Time the acknowledgment arrived.
    pub ts_us: i64,
}

/// State of a child service under kunlun-system's launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildState {
    /// Started; the readiness probe has not answered yet.
    Starting,
    /// Running.
    Running,
    /// Exited and not restarted (normal stop, an exit code excluded from restarts, or a child
    /// without restarts).
    Exited,
    /// Exited unexpectedly; a restart is scheduled.
    Restarting,
    /// Too many restarts in the window; an operator must act.
    GaveUp,
    /// Stopped by kunlun-system's shutdown.
    Stopped,
    /// Not started by the launcher.
    Disabled,
}

/// One child service of the launcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherChildView {
    /// Child name (`data`, `position`, …).
    pub name: String,
    /// State.
    pub state: ChildState,
    /// Process id while it runs.
    #[serde(default)]
    pub pid: Option<u32>,
    /// Restarts inside the current window.
    #[serde(default)]
    pub restarts: u32,
    /// Restarts allowed inside the window.
    #[serde(default)]
    pub restart_burst: u32,
    /// Exit code of the last exit (`null` when killed by a signal or never exited).
    #[serde(default)]
    pub last_exit_code: Option<i32>,
    /// Time of the last exit.
    #[serde(default)]
    pub last_exit_us: Option<i64>,
    /// When the scheduled restart happens.
    #[serde(default)]
    pub next_restart_us: Option<i64>,
}

/// Emergency journal of kunlun-system.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmergencyStatus {
    /// Suspensions not yet written to the database.
    #[serde(default)]
    pub pending_records: u32,
    /// Newest emergency generation.
    #[serde(default)]
    pub last_generation: Option<u64>,
    /// Time of the oldest pending record.
    #[serde(default)]
    pub oldest_pending_us: Option<i64>,
}

/// State of kunlun-system's store, the data service's system store, and the launcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreStatusView {
    /// kunlun-system's mode.
    pub mode: StoreMode,
    /// Since when.
    pub since_us: i64,
    /// Why (for `blocked` and `degraded`).
    #[serde(default)]
    pub reason: Option<String>,
    /// Writer epoch granted by the newest `open`.
    #[serde(default)]
    pub epoch: Option<u64>,
    /// Newest confirmed store sequence.
    #[serde(default)]
    pub head_seq: u64,
    /// The write set awaiting confirmation.
    #[serde(default)]
    pub in_doubt: Option<InDoubtRef>,
    /// The data service's answer to K28 `status`, when it answered.
    #[serde(default)]
    pub data: Option<StatusReply>,
    /// Children of the launcher.
    #[serde(default)]
    pub launcher: Vec<LauncherChildView>,
    /// Emergency journal.
    #[serde(default)]
    pub emergency: EmergencyStatus,
}

/// A consumer of the directory as kunlun-system sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumerStatus {
    /// Consumer service.
    pub consumer: String,
    /// View it receives.
    pub view: DirectoryView,
    /// Whether the consumer is subscribed.
    #[serde(default)]
    pub connected: bool,
    /// Newest generation it acknowledged.
    #[serde(default)]
    pub acked_generation: Option<u64>,
    /// Outcome of that acknowledgment.
    #[serde(default)]
    pub status: Option<AckStatus>,
    /// Time of that acknowledgment.
    #[serde(default)]
    pub last_ack_us: Option<i64>,
    /// Detail of a refusal.
    #[serde(default)]
    pub detail: Option<String>,
}

/// State of the daily directory publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryStatus {
    /// Newest generation.
    #[serde(default)]
    pub generation: Option<u64>,
    /// Its publication time.
    #[serde(default)]
    pub published_us: Option<i64>,
    /// Its reason.
    #[serde(default)]
    pub reason: Option<PublishReason>,
    /// Accounts in its `auth` view.
    #[serde(default)]
    pub account_count: u64,
    /// Changes that wait for the next publication.
    #[serde(default)]
    pub pending_changes: u64,
    /// Next scheduled publication.
    #[serde(default)]
    pub next_publish_us: Option<i64>,
    /// A scheduled publication waits for the data service.
    #[serde(default)]
    pub waiting_for_data: bool,
    /// Consumers.
    #[serde(default)]
    pub consumers: Vec<ConsumerStatus>,
}

// ========== Risk ==========

/// What was deducted from or added to the baseline cash of a pool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskAdjustments {
    /// Unrealized loss of the account's margin positions in the currency (deducted; not below 0).
    #[serde(default)]
    pub margin: Amount,
    /// Net cash transferred to (positive) or recalled from (negative) the account since the
    /// baseline.
    #[serde(default)]
    pub funding_adj: Amount,
}

/// One limit pool (account × currency) as kunlun-system sees it.
///
/// The effective baseline is `max(0, base_cash − margin + funding_adj)`; `limit` is the limit as
/// an amount of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskPoolView {
    /// Currency.
    pub ccy: Ccy,
    /// Cash at the day's baseline; `null` before the baseline of the risk day.
    #[serde(default)]
    pub base_cash: Option<Amount>,
    /// Deductions and additions to the baseline cash.
    #[serde(default)]
    pub adjustments: RiskAdjustments,
    /// The limit as given: `{"mode":"pct","pct_bp":5000}` or `{"mode":"amount","amount":"50000"}`.
    pub limit_input: LimitInput,
    /// The limit as an amount; `null` before the baseline.
    #[serde(default)]
    pub limit: Option<Amount>,
    /// An amount above the effective baseline was cut to it.
    #[serde(default)]
    pub clamped: bool,
    /// Use of the pool estimated from the position service's fills and open orders; `null` when
    /// the position service did not answer.
    #[serde(default)]
    pub used_est: Option<Amount>,
    /// Where the limit comes from.
    pub source: SettingSource,
    /// When the limit was set.
    #[serde(default)]
    pub set_us: Option<i64>,
    /// Who set it.
    #[serde(default)]
    pub set_by: Option<UserRef>,
    /// Markets of the account whose orders use the pool.
    #[serde(default)]
    pub markets: Vec<Market>,
}

/// The inventory levels of one symbol as kunlun-system sees them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskLevelView {
    /// Symbol.
    pub symbol: String,
    /// Position at the baseline; `null` before the baseline.
    #[serde(default)]
    pub base_qty: Option<i64>,
    /// Position now as the position service books it (an estimate); `null` when it did not
    /// answer.
    #[serde(default)]
    pub qty_now: Option<i64>,
    /// Lower level as given: `{"pct_bp":-5000}` or `{"qty":1000}`; `{"qty":0}` (or 0 %) sets none.
    pub lower_input: LevelBound,
    /// Lower level as a quantity; `null` before the baseline, and without a lower level.
    #[serde(default)]
    pub lower: Option<i64>,
    /// Upper level as given; 0 sets none.
    pub upper_input: LevelBound,
    /// Upper level as a quantity; `null` before the baseline, and without an upper level.
    #[serde(default)]
    pub upper: Option<i64>,
    /// Where the levels come from.
    pub source: SettingSource,
    /// When they were set.
    #[serde(default)]
    pub set_us: Option<i64>,
    /// Who set them.
    #[serde(default)]
    pub set_by: Option<UserRef>,
}

/// The inventory levels of one market of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskMarketView {
    /// Market.
    pub market: Market,
    /// The account service's mode for the market, when known.
    #[serde(default)]
    pub mode: Option<RiskMode>,
    /// The account service does not track the market (`off`): settings are kept and take effect
    /// once the market is tracked.
    #[serde(default)]
    pub market_off: bool,
    /// Unit of the quantities.
    pub qty_unit: QtyUnit,
    /// One row per symbol held at the baseline or with a setting; rows with a position first
    /// (largest absolute value first), then by symbol.
    #[serde(default)]
    pub levels: Vec<RiskLevelView>,
}

/// The risk settings of one account for the current risk day (`risk.get` and the writes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskView {
    /// Account.
    pub full_account: FullAccount,
    /// Fund.
    pub fund_code: String,
    /// Version of the account's risk settings (0: never set); a write names it (E4103 otherwise).
    pub version: u64,
    /// Current risk day; `null` before the first baseline.
    #[serde(default)]
    pub day: Option<RiskDay>,
    /// Time of the day's baseline; `null` while it is pending.
    #[serde(default)]
    pub synced_us: Option<i64>,
    /// One pool per currency the account has cash in or a market of the account uses.
    #[serde(default)]
    pub pools: Vec<RiskPoolView>,
    /// One entry per market the account may trade.
    #[serde(default)]
    pub markets: Vec<RiskMarketView>,
}

/// Inventory levels of one market in a list row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskMarketSummary {
    /// Market.
    pub market: Market,
    /// The account service does not track the market.
    #[serde(default)]
    pub market_off: bool,
    /// Rows (symbols held at the baseline or with a setting).
    #[serde(default)]
    pub levels: u32,
    /// Rows whose levels differ from the default.
    #[serde(default)]
    pub adjusted: u32,
}

/// One account in `risk.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskSummary {
    /// Account.
    pub full_account: FullAccount,
    /// Fund.
    pub fund_code: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Version of the account's risk settings.
    pub version: u64,
    /// Current risk day.
    #[serde(default)]
    pub day: Option<RiskDay>,
    /// Time of the day's baseline.
    #[serde(default)]
    pub synced_us: Option<i64>,
    /// Pools, as in [`RiskView`].
    #[serde(default)]
    pub pools: Vec<RiskPoolView>,
    /// Inventory levels per market.
    #[serde(default)]
    pub markets: Vec<RiskMarketSummary>,
    /// Time of the newest change of the settings.
    #[serde(default)]
    pub last_change_us: Option<i64>,
    /// Who made it (`null` for kunlun-system).
    #[serde(default)]
    pub last_change_by: Option<UserRef>,
}

/// What a `risk_setting_event` row changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTargetKind {
    /// The limit of one currency (`ccy` set; `target_key` `limit:{ccy}`).
    Limit,
    /// The inventory levels of one symbol (`market`, `symbol` set; `target_key`
    /// `level:{market}:{symbol}`).
    Level,
}

/// `op` of a `risk_setting_event` row written by kunlun-system itself: an intraday funding
/// adjustment of the baseline cash.
pub const RISK_OP_FUNDING_ADJ: &str = "system.funding_adj";

/// `op` of a `risk_setting_event` row written by kunlun-system itself when a risk day starts: the
/// day's baseline of one pool (`target_kind` `limit`, `target_key` [`risk_baseline_key`],
/// `before` `null`, `after` the pool's limit over the new baseline, `base` the baseline cash).
pub const RISK_OP_BASELINE: &str = "system.baseline";

/// `target_key` of a [`RISK_OP_BASELINE`] row: `baseline:2026-11-10:CNY` (the settings version
/// does not change when a day starts, so the day keeps the key unique).
pub fn risk_baseline_key(day: RiskDay, ccy: Ccy) -> String {
    format!("baseline:{day}:{ccy}")
}

/// `target_key` of a limit: `limit:CNY`.
pub fn risk_limit_key(ccy: Ccy) -> String {
    format!("limit:{ccy}")
}

/// `target_key` of an inventory level: `level:cna:600519`.
pub fn risk_level_key(market: Market, symbol: &str) -> String {
    format!("level:{}:{symbol}", market.as_str())
}

/// The `before` and `after` of a limit event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskLimitState {
    /// The limit as given (`mode` with `pct_bp` or `amount`).
    #[serde(flatten)]
    pub input: LimitInput,
    /// The limit as an amount; `null` before the baseline.
    #[serde(default)]
    pub limit: Option<Amount>,
    /// The amount was cut to the effective baseline.
    #[serde(default)]
    pub clamped: bool,
    /// Where it comes from.
    pub source: SettingSource,
}

/// The `before` and `after` of an inventory level event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskLevelState {
    /// Lower level as given; 0 sets none.
    pub lower_input: LevelBound,
    /// Lower level as a quantity; `null` before the baseline, and without a lower level.
    #[serde(default)]
    pub lower: Option<i64>,
    /// Upper level as given; 0 sets none.
    pub upper_input: LevelBound,
    /// Upper level as a quantity; `null` before the baseline, and without an upper level.
    #[serde(default)]
    pub upper: Option<i64>,
    /// Where they come from.
    pub source: SettingSource,
}

/// The `base` of a limit event: the pool's baseline when the change was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskLimitBase {
    /// Cash at the baseline.
    pub base_cash: Amount,
    /// Deductions and additions.
    #[serde(default)]
    pub adjustments: RiskAdjustments,
}

/// The `base` of an inventory level event: the symbol's baseline position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskLevelBase {
    /// Position at the baseline.
    pub base_qty: i64,
}

/// One `risk_setting_event` row: one change of one limit or one symbol's levels, never changed
/// after it is written (`risk.history`, newest first).
///
/// `before` and `after` are a [`RiskLimitState`] or a [`RiskLevelState`] after `target_kind`
/// (`before` is `null` for the first change of the day); `base` is a [`RiskLimitBase`] or a
/// [`RiskLevelBase`], `null` while the day's baseline is pending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskEventRow {
    /// Consecutive number; the cursor of `risk.history`.
    pub event_id: u64,
    /// Risk day.
    pub day: RiskDay,
    /// Account.
    pub full_account: FullAccount,
    /// Fund.
    pub fund_code: String,
    /// Version of the account's settings after the change; one write changing several symbols
    /// writes one row per symbol with the same version.
    pub version: u64,
    /// `risk.set_limit`, `risk.set_levels`, `risk.reset`, [`RISK_OP_FUNDING_ADJ`] or
    /// [`RISK_OP_BASELINE`].
    pub op: String,
    /// What changed.
    pub target_kind: RiskTargetKind,
    /// Currency of a limit.
    #[serde(default)]
    pub ccy: Option<Ccy>,
    /// Market of a level.
    #[serde(default)]
    pub market: Option<Market>,
    /// Symbol of a level.
    #[serde(default)]
    pub symbol: Option<String>,
    /// [`risk_limit_key`] or [`risk_level_key`]; unique with `full_account` and `version`.
    pub target_key: String,
    /// State before the change.
    #[serde(default)]
    pub before: Option<Value>,
    /// State after the change.
    pub after: Value,
    /// The baseline when the change was made.
    #[serde(default)]
    pub base: Option<Value>,
    /// Reason given.
    #[serde(default)]
    pub reason: Option<String>,
    /// Acting user (`null` for kunlun-system).
    #[serde(default)]
    pub actor_user_id: Option<u64>,
    /// Acting role (`null` for kunlun-system, `system` in the table).
    #[serde(default)]
    pub actor_role: Option<Role>,
    /// Acting username.
    #[serde(default)]
    pub actor_username: Option<String>,
    /// Address of the manager-app.
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Idempotency key of the write.
    pub request_id: String,
    /// Time of the change.
    pub created_us: i64,
    /// Row so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

// ========== Tasks ==========

/// The newest revision of a task in a [`TaskView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRevisionInfo {
    /// Revision.
    pub rev: u32,
    /// What it did.
    pub op: RevisionOp,
    /// Fields it changed.
    #[serde(default)]
    pub changed: Vec<TaskField>,
    /// When.
    pub at_us: i64,
    /// Username of the acting user (`null` for kunlun-system).
    #[serde(default)]
    pub by: Option<String>,
    /// Reason given.
    #[serde(default)]
    pub reason: Option<String>,
}

/// The position of an account when it was assigned (or when the symbol changed); kept for
/// reference, never judged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskBaseline {
    /// When it was read.
    pub at_us: i64,
    /// Quantity.
    pub qty: i64,
    /// Market value.
    #[serde(default)]
    pub value: Option<Amount>,
    /// Average cost.
    #[serde(default, with = "opt_value_serde")]
    pub avg_cost: Option<Price>,
    /// Price of the market value.
    #[serde(default, with = "opt_value_serde")]
    pub mark: Option<Price>,
}

/// The position of an account now, as kunlun-position books it (`task.get` with `live`), and how
/// the goals of the current revision stand against it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskLive {
    /// Engine time of the read.
    pub as_of_us: i64,
    /// Quantity.
    pub qty: i64,
    /// Market value; `null` for a position without a price.
    #[serde(default)]
    pub value: Option<Amount>,
    /// Average cost; `null` without a position.
    #[serde(default, with = "opt_value_serde")]
    pub avg_cost: Option<Price>,
    /// Price of the market value.
    #[serde(default, with = "opt_value_serde")]
    pub mark: Option<Price>,
    /// Source of the price.
    #[serde(default)]
    pub mark_kind: MarkKind,
    /// Time of the price's source.
    #[serde(default)]
    pub mark_ts_us: i64,
    /// How each goal of the current revision stands.
    #[serde(default)]
    pub goals: GoalChecks,
}

/// One account of a task in a [`TaskView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskAssignmentView {
    /// Account.
    pub full_account: FullAccount,
    /// Display name of the account.
    #[serde(default)]
    pub account_name: String,
    /// Status.
    pub status: TaskStatus,
    /// Revision that assigned the account.
    pub assigned_rev: u32,
    /// Revision the status belongs to.
    pub status_rev: u32,
    /// Only evaluation days after this one judge the assignment.
    pub judged_from: TaskDay,
    /// When the account was assigned.
    pub assigned_us: i64,
    /// When the assignment became final or was removed.
    #[serde(default)]
    pub ended_us: Option<i64>,
    /// Removed from the task (only in `removed_accounts`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// Revision that removed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_rev: Option<u32>,
    /// Position when assigned; `null` when kunlun-position did not answer.
    #[serde(default)]
    pub baseline: Option<TaskBaseline>,
    /// Newest daily judgement.
    #[serde(default)]
    pub last_eval: Option<TaskEval>,
    /// Position now (`task.get` with `live`); `null` otherwise or when kunlun-position did not
    /// answer.
    #[serde(default)]
    pub live: Option<TaskLive>,
    /// Why `live` is `null` although it was asked for (`position_unavailable`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_error: Option<String>,
}

/// A task with its accounts (`task.get` and the writes).
///
/// The content fields (`market`, `symbol`, `symbol_name`, `ccy`, `goals`, `deadline`, `note`)
/// are those of the current revision `rev`, which a write names (E4103 otherwise).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    /// Task.
    pub task_id: u64,
    /// Current revision.
    pub rev: u32,
    /// Fund (never changes).
    pub fund: String,
    /// State.
    pub state: TaskState,
    /// Content of the current revision.
    #[serde(flatten)]
    pub content: TaskContent,
    /// Unit of the quantities.
    pub qty_unit: QtyUnit,
    /// Last trading day on or before the deadline; `null` when the trading calendar did not say.
    #[serde(default)]
    pub last_trading_day: Option<TaskDay>,
    /// Creation time.
    pub created_us: i64,
    /// Username of the creator.
    pub created_by: String,
    /// Time of the newest revision or evaluation.
    pub updated_us: i64,
    /// Username of the user of the newest revision (`null` for kunlun-system).
    #[serde(default)]
    pub updated_by: Option<String>,
    /// When the task became closed or removed.
    #[serde(default)]
    pub closed_us: Option<i64>,
    /// The newest revision.
    pub last_revision: TaskRevisionInfo,
    /// Progress of the accounts on the task.
    #[serde(default)]
    pub counts: TaskCounts,
    /// Accounts on the task.
    #[serde(default)]
    pub accounts: Vec<TaskAssignmentView>,
    /// Accounts removed from it (`include_removed`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_accounts: Vec<TaskAssignmentView>,
}

/// One task in `task.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    /// Task.
    pub task_id: u64,
    /// Fund.
    pub fund: String,
    /// Current revision.
    pub rev: u32,
    /// Content of the current revision.
    #[serde(flatten)]
    pub content: TaskContent,
    /// Last trading day on or before the deadline.
    #[serde(default)]
    pub last_trading_day: Option<TaskDay>,
    /// Calendar days from today to the deadline (negative once it passed).
    pub days_left: i64,
    /// State.
    pub state: TaskState,
    /// Progress of the accounts on the task.
    #[serde(default)]
    pub counts: TaskCounts,
    /// Newest evaluation day among its accounts.
    #[serde(default)]
    pub last_eval_day: Option<TaskDay>,
    /// Username of the creator.
    pub created_by: String,
    /// Creation time.
    pub created_us: i64,
    /// Time of the newest revision or evaluation.
    pub updated_us: i64,
}

/// The full content of a task after one revision: what `task_revision.content` stores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRevisionContent {
    /// Content.
    #[serde(flatten)]
    pub content: TaskContent,
    /// State of the task after the revision.
    pub state: TaskState,
    /// Accounts on the task after the revision, ascending.
    #[serde(default)]
    pub accounts: Vec<FullAccount>,
    /// Accounts the revision added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<FullAccount>,
    /// Accounts the revision removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<FullAccount>,
}

/// `reason` of a `task_revision` row (`op` `system`) written when kunlun-system removes the
/// assignments of a closed account.
pub const TASK_REASON_ACCOUNT_CLOSED: &str = "account_closed";
/// `reason` of a `task_revision` row (`op` `system`) written when kunlun-system removes the tasks
/// of a closed fund.
pub const TASK_REASON_FUND_CLOSED: &str = "fund_closed";

/// One `task_revision` row: one creation, change or removal of a task, with the full content
/// after it, never changed after it is written (`task.history` with `kind` `revisions`, newest
/// first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRevisionRow {
    /// Task.
    pub task_id: u64,
    /// Revision (1 for the creation).
    pub rev: u32,
    /// Fund.
    pub fund_code: String,
    /// What it did.
    pub op: RevisionOp,
    /// Fields changed (empty for the creation).
    #[serde(default)]
    pub changed: Vec<TaskField>,
    /// The change is substantive.
    #[serde(default)]
    pub substantive: bool,
    /// Full content after the revision.
    pub content: TaskRevisionContent,
    /// Accounts set back from a final status to `in_progress`.
    #[serde(default)]
    pub reopened: Vec<FullAccount>,
    /// Reason given.
    #[serde(default)]
    pub reason: Option<String>,
    /// Acting user (`null` for kunlun-system).
    #[serde(default)]
    pub actor_user_id: Option<u64>,
    /// Acting role (`null` for kunlun-system, `system` in the table).
    #[serde(default)]
    pub actor_role: Option<Role>,
    /// Acting username (filled in by kunlun-system).
    #[serde(default)]
    pub actor_username: Option<String>,
    /// Address of the manager-app.
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Idempotency key of the write (`null` for kunlun-system).
    #[serde(default)]
    pub request_id: Option<String>,
    /// Time of the revision.
    pub created_us: i64,
    /// Row so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

/// What a daily evaluation read and computed for one assignment.
///
/// ```json
/// { "q_open": 12000, "prev_close": "1700.00", "carry_qty": 12000, "carry_cost": "19564890",
///   "mark_kind": "close", "mark_ts_us": 1762844400000000, "trading_day": 20261112, "fifo_rev": 0,
///   "as_of_us": 1762905600400000, "qty": 12000, "value": "20400000", "avg_cost": "1630.407500",
///   "goals": { "qty": { "diff": 8000, "met": false } } }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvalFigures {
    /// The position at the start of the evaluation day.
    #[serde(flatten)]
    pub day_open: DayOpen,
    /// Source of the previous close.
    #[serde(default)]
    pub mark_kind: MarkKind,
    /// Time of the price's source.
    #[serde(default)]
    pub mark_ts_us: i64,
    /// Trading day of the position service's row.
    #[serde(default)]
    pub trading_day: Option<u32>,
    /// FIFO revision of the row's trading day.
    #[serde(default)]
    pub fifo_rev: Option<u32>,
    /// Engine time of the read.
    pub as_of_us: i64,
    /// Quantity judged.
    pub qty: i64,
    /// Market value judged; `null` for a position without a price.
    #[serde(default)]
    pub value: Option<Amount>,
    /// Average cost judged; `null` without a position.
    #[serde(default, with = "opt_value_serde")]
    pub avg_cost: Option<Price>,
    /// How each goal stood.
    #[serde(default)]
    pub goals: GoalChecks,
}

/// One `task_eval` row: one daily judgement of one assignment under the revision it applied,
/// never changed after it is written (`task.history` with `kind` `evals`, newest day first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvalRow {
    /// Task.
    pub task_id: u64,
    /// Account.
    pub full_account: FullAccount,
    /// Evaluation day.
    pub eval_day: TaskDay,
    /// Fund.
    pub fund_code: String,
    /// Revision applied.
    pub rev: u32,
    /// Goals of that revision.
    pub goals: TaskGoals,
    /// Deadline of that revision.
    pub deadline: TaskDay,
    /// Status before.
    pub status_before: TaskStatus,
    /// Status after.
    pub status_after: TaskStatus,
    /// What was measured.
    #[serde(default)]
    pub basis: EvalBasis,
    /// Day whose close was judged.
    pub close_day: TaskDay,
    /// The average cost is that of every opening lot.
    pub cost_exact: bool,
    /// The evaluation did not run within a minute of its scheduled time.
    #[serde(default)]
    pub late: bool,
    /// What was read and computed.
    pub figures: TaskEvalFigures,
    /// The evaluation run.
    pub run_id: String,
    /// When the row was written.
    pub created_us: i64,
    /// Row so far only in the data service's SQLite buffer.
    #[serde(default)]
    pub pending_replay: bool,
}

impl TaskEvalRow {
    /// Whether the judgement was final.
    pub fn is_final(&self) -> bool {
        self.status_after.is_final()
    }

    /// The row as the [`TaskEval`] of the assignment's views.
    pub fn to_eval(&self) -> TaskEval {
        TaskEval {
            day: self.eval_day,
            rev: self.rev,
            at_us: self.created_us,
            basis: self.basis,
            status: self.status_after,
            late: self.late,
            cost_exact: self.cost_exact,
            qty: self.figures.qty,
            value: self.figures.value,
            avg_cost: self.figures.avg_cost,
            mark: self.figures.day_open.prev_close,
            mark_kind: self.figures.mark_kind,
            mark_ts_us: self.figures.mark_ts_us,
            goals: self.figures.goals.clone(),
        }
    }
}

// ========== Instrument master ==========

/// Result of `instrument.days`: the days of the A-share instrument master as kunlun-data
/// answers them ([`crate::data_query::instrument::InstrumentDays`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentDaysView {
    /// The largest stored trading day; 0 when none.
    pub latest_day: u32,
    /// The state of `latest_day`.
    #[serde(default)]
    pub latest_status: Option<DayStatus>,
    /// Stored days, newest first.
    #[serde(default)]
    pub days: Vec<InstrumentDay>,
}

impl From<InstrumentDays> for InstrumentDaysView {
    fn from(a: InstrumentDays) -> Self {
        Self {
            latest_day: a.latest_day,
            latest_status: a.latest_status,
            days: a.days,
        }
    }
}

/// One instrument of `instrument.list`: the row of kunlun-data with its prices as decimal
/// strings of the page's scale (`"1700.00"`; absent limits mean no limit that day).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentView {
    /// Six-digit code.
    pub symbol: String,
    /// Exchange code (1 SSE, 2 SZSE, 3 BSE).
    pub exchange: u8,
    /// Board code (1 `sse_main`, 2 `star`, 3 `szse_main`, 4 `chinext`, 5 `bse`).
    pub board: u8,
    /// Exchange short name.
    pub name: String,
    /// Status code (1 normal, 2 suspended, 3 pending).
    pub status: u8,
    /// Flag bits ([`Flags`]).
    #[serde(default)]
    pub flags: Flags,
    /// Base price of the day.
    #[serde(default)]
    pub prev_close: Option<String>,
    /// Upper price limit.
    #[serde(default)]
    pub limit_up: Option<String>,
    /// Lower price limit.
    #[serde(default)]
    pub limit_down: Option<String>,
    /// Limit source code (1 computed, 2 source).
    pub limit_source: u8,
    /// Limit percentage.
    #[serde(default)]
    pub limit_pct: Option<u8>,
    /// Smallest order in shares.
    pub min_qty: u32,
    /// Step above the smallest order in shares.
    pub qty_step: u32,
    /// Listing date (`YYYYMMDD`).
    #[serde(default)]
    pub list_date: Option<u32>,
    /// Total shares.
    #[serde(default)]
    pub total_shares: Option<i64>,
    /// Shares in free float.
    #[serde(default)]
    pub float_shares: Option<i64>,
    /// Industry.
    #[serde(default)]
    pub industry: Option<String>,
}

impl InstrumentView {
    /// The view of `row`, whose prices have scale `px_scale`.
    pub fn of(row: &InstrumentRow, px_scale: u8) -> Self {
        let px = |m: Option<i64>| m.map(|v| crate::market::price::format_scaled(v, px_scale));
        Self {
            symbol: row.symbol.clone(),
            exchange: row.exchange,
            board: row.board,
            name: row.name.clone(),
            status: row.status,
            flags: row.flags,
            prev_close: px(row.prev_close_m),
            limit_up: px(row.limit_up_m),
            limit_down: px(row.limit_down_m),
            limit_source: row.limit_source,
            limit_pct: row.limit_pct,
            min_qty: row.min_qty,
            qty_step: row.qty_step,
            list_date: row.list_date,
            total_shares: row.total_shares,
            float_shares: row.float_shares,
            industry: row.industry.clone(),
        }
    }
}

/// Result of `instrument.list`: one page of the rows of one day.
///
/// `result` is `ok`; `not_found` when no ready day matches (the day asked for is not stored or
/// not ready, or none is ready yet); `changed` when `rev` was given and the day has another
/// revision now (`rev` is then the current one: start again from the first page).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentListView {
    /// Outcome.
    pub result: InstrumentsResult,
    /// Trading day of the rows; 0 when none.
    #[serde(default)]
    pub trading_day: u32,
    /// Current revision of the day.
    #[serde(default)]
    pub rev: u32,
    /// Phase of the revision.
    #[serde(default)]
    pub phase: Option<InstrumentPhase>,
    /// Rows of the revision.
    #[serde(default)]
    pub total: u32,
    /// Price scale of the rows.
    #[serde(default)]
    pub px_scale: u8,
    /// Publication of the revision (UTC unix microseconds); 0 when none.
    #[serde(default)]
    pub published_us: i64,
    /// The largest stored trading day; 0 when none.
    #[serde(default)]
    pub latest_day: u32,
    /// The state of `latest_day`.
    #[serde(default)]
    pub latest_status: Option<DayStatus>,
    /// Rows in ascending code order.
    #[serde(default)]
    pub items: Vec<InstrumentView>,
    /// Cursor of the next page (the last code of this one).
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
}

impl From<&InstrumentsPage> for InstrumentListView {
    fn from(p: &InstrumentsPage) -> Self {
        Self {
            result: p.result,
            trading_day: p.trading_day,
            rev: p.rev,
            phase: p.phase,
            total: p.total,
            px_scale: p.px_scale,
            published_us: p.published_us,
            latest_day: p.latest_day,
            latest_status: p.latest_status,
            items: p.rows.iter().map(|r| InstrumentView::of(r, p.px_scale)).collect(),
            next_cursor: (p.has_more && !p.next_cursor.is_empty()).then(|| p.next_cursor.clone()),
            has_more: p.has_more,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets_flatten_into_their_records() {
        let cash = serde_json::to_value(Asset::cash(Ccy::CNY)).unwrap();
        assert_eq!(cash, serde_json::json!({"asset_kind": "cash", "ccy": "CNY"}));
        let stock = serde_json::to_value(Asset::stock("600519")).unwrap();
        assert_eq!(
            stock,
            serde_json::json!({"asset_kind": "stock", "market": "cna", "symbol": "600519"})
        );
        assert_eq!(serde_json::from_value::<Asset>(stock).unwrap(), Asset::stock("600519"));
        assert!(Asset::stock("600519").validate().is_ok());
        assert!(Asset::stock("60019").validate().is_err());
        assert!(Asset::Stock {
            market: Market::Fx,
            symbol: "EURUSD".into()
        }
        .validate()
        .is_err());
        assert!(serde_json::from_str::<Asset>(r#"{"asset_kind":"bond","isin":"x"}"#).is_err());
    }

    #[test]
    fn quantities_follow_the_asset_kind() {
        let cash = Asset::cash(Ccy::USD);
        assert!(cash.check_quantity(Some(100), None, false).is_ok());
        assert!(cash.check_quantity(None, Some(100), false).is_err());
        assert!(cash.check_quantity(Some(0), None, false).is_err());
        assert!(cash.check_quantity(None, None, false).is_err());
        assert!(cash.check_quantity(None, None, true).is_ok());
        assert!(cash.check_quantity(Some(1), None, true).is_err());
        let stock = Asset::stock("600519");
        assert!(stock.check_quantity(None, Some(500_000), false).is_ok());
        assert!(stock.check_quantity(Some(1), None, false).is_err());
        assert!(stock.check_quantity(None, Some(-1), false).is_err());
    }

    #[test]
    fn holders_have_a_text_form() {
        let acct: FullAccount = "B0010000001".parse().unwrap();
        for (h, text) in [
            (Holder::Ext, "EXT"),
            (Holder::bank("B001").unwrap(), "B:B001"),
            (Holder::Account(acct), "A:B0010000001"),
        ] {
            assert_eq!(h.to_string(), text);
            assert_eq!(text.parse::<Holder>().unwrap(), h);
            assert_eq!(serde_json::to_value(h).unwrap(), text);
            assert_eq!(serde_json::from_value::<Holder>(serde_json::json!(text)).unwrap(), h);
        }
        assert_eq!(Holder::Account(acct).fund(), Some("B001"));
        assert_eq!(Holder::bank("B001").unwrap().fund(), Some("B001"));
        assert_eq!(Holder::Ext.fund(), None);
        for bad in ["ext", "B:B01", "A:B001", "X:B001", "B:", ""] {
            assert!(bad.parse::<Holder>().is_err(), "{bad}");
        }
    }

    #[test]
    fn secrets_do_not_show_in_debug() {
        let s = Secret::new("hunter2-hunter2");
        assert_eq!(format!("{s:?}"), "Secret(***)");
        assert_eq!(serde_json::to_string(&s).unwrap(), r#""hunter2-hunter2""#);
        assert_eq!(s.expose(), "hunter2-hunter2");
    }

    #[test]
    fn cost_lots_and_states() {
        let lot: CostLot = serde_json::from_str(r#"{"px":"1500.00"}"#).unwrap();
        assert_eq!((lot.fee.as_str(), lot.tax.as_str(), lot.origin_day), ("0", "0", None));
        assert!(lot.validate().is_ok());
        assert!(CostLot {
            px: "-1".into(),
            ..lot.clone()
        }
        .validate()
        .is_err());
        assert!(CostLot {
            origin_day: Some(20261332),
            ..lot
        }
        .validate()
        .is_err());
        assert!(!TransferState::Pending.is_final());
        assert!(TransferState::Partial.is_final());
        assert_eq!(
            serde_json::to_value(LedgerEventKind::AppliedPartial).unwrap(),
            "applied_partial"
        );
        assert_eq!(serde_json::to_value(EventSource::ManagerApp).unwrap(), "manager_app");
        assert_eq!(serde_json::to_value(Bucket::NetFunded).unwrap(), "net_funded");
        assert_eq!(
            serde_json::to_value(StoreMode::DataUnavailable).unwrap(),
            "data_unavailable"
        );
        assert_eq!(serde_json::to_value(ChildState::GaveUp).unwrap(), "gave_up");
        assert_eq!(serde_json::to_value(AccountStatus::Suspended).unwrap(), "suspended");
    }
}
