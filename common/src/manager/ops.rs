//! Operations of the manager protocol: the `op` of a [`super::Call`] with its `params`, and the
//! `result` each one answers with.
//!
//! | `op` | Role | Write | `params` | `result` |
//! |---|---|---|---|---|
//! | `session.info` | any | | — | [`SessionInfo`] |
//! | `session.change_password` | any | ✓ | [`ChangePassword`] | [`Empty`] |
//! | `session.logout` | any | | — | [`Empty`] |
//! | `fund.list` | any | | [`FundList`] | [`Page`]`<`[`FundView`]`>` |
//! | `fund.get` | any | | [`FundKey`] | [`FundView`] |
//! | `fund.create` | admin | ✓ | [`FundCreate`] | [`FundCreated`] |
//! | `fund.update` | admin; a manager: `name` of its funds | ✓ | [`FundUpdate`] | [`FundView`] |
//! | `user.list` | admin | | [`UserList`] | [`Page`]`<`[`UserView`]`>` |
//! | `user.get` | admin | | [`UserKey`] | [`UserView`] |
//! | `user.create` | admin | ✓ | [`UserCreate`] | [`UserCreated`] |
//! | `user.update` | admin | ✓ | [`UserUpdate`] | [`UserView`] |
//! | `user.reset_password` | admin | ✓ | [`UserResetPassword`] | [`PasswordReset`] |
//! | `user.assign_fund` | admin | ✓ | [`UserFund`] | [`UserView`] |
//! | `user.unassign_fund` | admin | ✓ | [`UserFund`] | [`UserView`] |
//! | `account.list` | any | | [`AccountList`] | [`Page`]`<`[`AccountView`]`>` |
//! | `account.get` | any | | [`AccountKey`] | [`AccountView`] |
//! | `account.create` | any | ✓ | [`AccountCreate`] | [`AccountCreated`] |
//! | `account.update` | any | ✓ | [`AccountUpdate`] | [`AccountView`] |
//! | `account.reset_password` | any | ✓ | [`AccountResetPassword`] | [`PasswordReset`] |
//! | `account.close` | any | ✓ | [`AccountClose`] | [`AccountView`] |
//! | `account.emergency_suspend` | admin | ✓ | [`EmergencySuspend`] | [`EmergencySuspended`] |
//! | `bank.get` | any | | [`BankKey`] | [`BankView`] |
//! | `bank.adjust` | admin | ✓ | [`BankAdjust`] | [`TransferResult`] |
//! | `bank.reverse` | admin | ✓ | [`BankReverse`] | [`TransferResult`] |
//! | `transfer.allocate` | any | ✓ | [`TransferAllocate`] | [`TransferResult`] |
//! | `transfer.recall` | any | ✓ | [`TransferRecall`] | [`TransferResult`] |
//! | `transfer.cancel` | any | ✓ | [`TransferCancel`] | [`TransferResult`] |
//! | `transfer.list` | any | | [`TransferList`] | [`Page`]`<`[`TransferView`]`>` |
//! | `ledger.list` | any | | [`LedgerList`] | [`Page`]`<`[`LedgerEventRow`]`>` |
//! | `ledger.get` | any | | [`TxnKey`] | [`LedgerTxnDetail`] |
//! | `directory.status` | any | | — | [`DirectoryStatus`] |
//! | `directory.publish` | admin | ✓ | [`DirectoryPublish`] | [`PublishResult`] |
//! | `directory.history` | any | | [`HistoryList`] | [`Page`]`<`[`PublicationRow`]`>` |
//! | `pnl.fund` | any | | [`PnlFund`] | [`PnlAnswer`] (fund rows) |
//! | `pnl.accounts` | any | | [`PnlAccounts`] | [`PnlAnswer`] (account rows) |
//! | `pnl.account_detail` | any | | [`PnlAccountDetail`] | [`PnlAccountDetailAnswer`] |
//! | `pnl.fund_board` | any | | [`PnlFundBoard`] | [`PnlFundBoardAnswer`] |
//! | `pnl.fund_days` | any | | [`PnlFundDays`] | [`PnlFundDaysAnswer`] |
//! | `pnl.account_days` | any | | [`PnlAccountDays`] | [`PnlFundDaysAnswer`] (with `full_account`) |
//! | `store.status` | admin | | — | [`StoreStatusView`] |
//! | `store.unblock` | admin | ✓ | [`StoreUnblock`] | [`StoreStatusView`] |
//! | `audit.list` | any | | [`AuditList`] | [`Page`]`<`[`AuditRow`]`>` |
//! | `calendar.status` | any | | — | [`Calendar`] |
//! | `risk.list` | any | | [`RiskList`] | [`Page`]`<`[`RiskSummary`]`>` |
//! | `risk.get` | any | | [`AccountKey`] | [`RiskView`] |
//! | `risk.set_limit` | any | ✓ | [`RiskSetLimit`] | [`RiskView`] |
//! | `risk.set_levels` | any | ✓ | [`RiskSetLevels`] | [`RiskView`] |
//! | `risk.reset` | any | ✓ | [`RiskReset`] | [`RiskView`] |
//! | `risk.history` | any | | [`RiskHistory`] | [`Page`]`<`[`RiskEventRow`]`>` |
//! | `task.list` | any | | [`TaskList`] | [`Page`]`<`[`TaskSummary`]`>` |
//! | `task.get` | any | | [`TaskGet`] | [`TaskView`] |
//! | `task.create` | any | ✓ | [`TaskCreate`] | [`TaskView`] |
//! | `task.update` | any | ✓ | [`TaskUpdate`] | [`TaskView`] |
//! | `task.remove` | any | ✓ | [`TaskRemove`] | [`TaskView`] |
//! | `task.history` | any | | [`TaskHistory`] | [`Page`]`<`[`TaskRevisionRow`]`>` or [`Page`]`<`[`TaskEvalRow`]`>` |
//! | `instrument.days` | any | | [`InstrumentDays`] | [`InstrumentDaysView`] |
//! | `instrument.list` | any | | [`InstrumentList`] | [`InstrumentListView`] |
//! | `quote.fetch_status` | admin | | [`QuoteFetchParams`] | [`QuoteFetch`] |
//! | `announcement.list` | any | | [`AnnouncementList`] | [`AnnouncementPage`] |
//!
//! "any" is an admin or a manager; a manager reaches only the funds assigned to it, which
//! kunlun-system enforces for every operation (E2300 otherwise). Writes carry the call's
//! `request_id` (idempotency key); kunlun-system answers a repeated one with the original
//! result and `replayed: true`. `account.emergency_suspend` suspends at once: while the store
//! is `data_unavailable`, `data_starting` or `in_doubt` through kunlun-system's emergency
//! journal (written to the database once the data service is back), otherwise as one write set
//! with a security publication. `account.update` with `status: "suspended"` goes out with the
//! security publication that follows it.
//!
//! A password left out of `user.create`, `user.reset_password`, `account.create`,
//! `account.reset_password` or a new first manager makes kunlun-system generate a one-time
//! password, returned once in `temp_password`.
//!
//! `transfer.allocate` and `transfer.recall` of shares name their `cost_basis`: a price per share
//! in the trading currency (CNY for A-shares) without fee or tax, a decimal above 0 with at most
//! four decimal places. The account opens (allocation) or closes (recall) its lots at it; the
//! transaction keeps it (`basis_px`) and the `funding` view carries it to the position service. A
//! transfer of cash names none. A broken rule fails with E4005 and a
//! [`CostBasisReason`] as `reason` ([`check_transfer_cost_basis`]).
//!
//! The `pnl.*` operations read kunlun-position (K27, [`crate::position::admin`]) within the
//! funds the session reaches; their rows are per (market, currency) and never converted
//! between currencies. When kunlun-position cannot answer they fail with E6102
//! (`position_unavailable`, retriable).
//!
//! `pnl.fund_board` reads today's figures of one fund in one market at once: its fund rows (the
//! A-share row in CNY with the bank transfer PnL), the cash of its accounts added up per currency
//! ([`FundCashRow`]) and its symbol rows, of the active tracks only (a quantity, a fill, a fee or a
//! tax on the day, or a round that ended on it) unless `all_symbols` is set; `session` tells for
//! the market whether today is a trading day (the fund row's `session`, else Monday to Friday
//! without the A-share holidays kunlun-system knows). `pnl.fund_days` reads the ended days of one
//! fund in one market and currency through kunlun-data (K12,
//! [`crate::data_query::position`]): one [`FundDayView`] per calendar day the position service
//! ended (weekends and holidays included, with `session` false; today is not one of them) within
//! at most [`MAX_FUND_DAYS_YEARS`] years (`from_day` defaults to `to_day` that many years back,
//! `to_day` to the day before today). A day without a day summary is completed from the fund's
//! symbol rows, fills and ledger, and is used only while the derived cash of every account agrees
//! with kunlun-position's cash of today ([`FundDaysCheck`]); otherwise the parts that disagree are
//! `null`. Without an answer from kunlun-data `pnl.fund_days` fails with E6100, while it cannot read
//! the rows with E4004 (`not_available`).
//!
//! `pnl.account_days` reads the ended days of one account the same way, within its fund's scope:
//! the account's own rows under the same range rules, a day without a day summary completed from
//! the account's own symbol rows, fills and ledger transfers and used only while they agree with
//! kunlun-position's cash of that account. Its days carry no bank transfer PnL (it belongs to the
//! fund). The answer is a [`PnlFundDaysAnswer`] with `full_account` set and `fund` the account's
//! fund.
//!
//! `calendar.status` reads the status of kunlun-quote's A-share trading calendar (K31,
//! [`crate::quote::admin`]) as kunlun-quote answers it: the same for every user, read only (the
//! calendar is changed on kunlun-quote's own administration interface). When kunlun-quote cannot
//! answer it fails with E6103 (`quote_unavailable`, retriable).
//!
//! The `risk.*` operations read and change the risk settings of an account ([`crate::risk`]): the
//! daily trading limit of each currency and the inventory levels of each symbol. Every write names
//! the account's settings `version` it is based on (E4103 otherwise), raises it by one, records
//! one `risk_setting_event` row per changed limit or symbol and takes effect at once through a
//! `risk` publication of the `trading` view; the settings stay the account's for the following
//! risk days until they are changed or set back to the defaults (the intraday funding
//! adjustments belong to their day). A level given as 0 sets none on its side
//! ([`crate::risk::LevelBound::is_unbounded`]); its quantity in the views is `null`. Field shapes
//! fail with E4005; the market rules of a level (lower not above upper, not below zero where
//! short positions are not allowed, a percentage other than 0 only on a held symbol) with E4105
//! `risk_invalid_level`; a limit
//! amount above the baseline cash with E5103 `risk_limit_above_cash` (accepted while the day's
//! baseline is pending and cut to it once it arrives). A market the account service does not
//! track may be set in advance ([`RiskMarketView::market_off`](super::model::RiskMarketView::market_off)).
//!
//! The `task.*` operations read and change the tasks of a fund ([`crate::task`]): one symbol,
//! one to three goals, a deadline and a note, assigned to accounts of the fund, each of which has
//! to reach the goals on its own. Every write that changes something makes a new revision `rev`
//! and stores the full content after it (`task_revision`); a write names the current `rev` (E4103
//! otherwise), and one that changes nothing makes no revision. Everything but the fund can be
//! changed; a change of the goals, the deadline, the market or the symbol sets every account back
//! to `in_progress` under the new revision. kunlun-system judges every assignment each day at the
//! evaluation time (`task_eval`). Field shapes fail with E4005; a rule that needs kunlun-system's
//! state, and an A-share quantity goal that is not a whole number of lots, with E4106
//! `task_invalid` and a `reason` ([`crate::task::TaskInvalidReason`]); a write of a removed task
//! with E5104 `task_removed`. While tasks are disabled every `task.*` operation fails with E4004.
//!
//! The `instrument.*` operations read the daily A-share instrument master ([`crate::instrument`])
//! that kunlun-quote builds every trading day, through kunlun-data (K12,
//! [`crate::data_query::instrument`]): the same for every user, read only, never cached by
//! kunlun-system. `instrument.days` answers the stored days with their state (the newest day's
//! state tells whether today's master is ready); `instrument.list` pages the rows of one day (the
//! newest ready day when `trading_day` is absent) by code, at most [`MAX_INSTRUMENT_LIST_LIMIT`]
//! rows a page, with prices as decimal strings, and answers `result: changed` when `rev` names a
//! revision the day no longer has. A fetch is never started from here: kunlun-quote's own
//! administration interface does that. Without a readable instrument store in kunlun-data they
//! fail with E4004 (`not_available`); without an answer from kunlun-data with E6100.
//!
//! `quote.fetch_status` (admins only: it names the symbols with orders and positions of every
//! fund) reads how kunlun-quote fetches the bars of a market (K31, [`crate::quote::admin`]): the
//! schedule settings, the capacity and load, the running and the finished rounds of the current
//! and the previous trading day, the day's counts, the sources and every symbol with its tier and
//! subscribers, as kunlun-quote answers it from memory. `market` is absent or `cna` (E4005
//! otherwise). The numbers start over when kunlun-quote restarts. Without `[quote_admin] enabled`,
//! or from a kunlun-quote that does not know the query, it fails with E4004 (`not_available`);
//! when kunlun-quote cannot answer, with E6103 (`quote_unavailable`, retriable).
//!
//! `announcement.list` reads the system announcements kunlun-system holds (those created on its
//! host with `kunlun-system announce`, kept for `[announcements] keep_days` after they end), newest
//! first, the same for every user and read only: nothing is created or ended from here. `state`
//! picks `current` (scheduled or active), one state, or `all` (default); `from_us` and `to_us`
//! bound the creation time; the cursor is the `id` the previous page ended with. Without
//! `[announcements] enabled` it fails with E4004 (`not_available`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::check;
use super::model::{
    AccountStatus, AccountView, Asset, AssetKind, AuditRow, BankView, CostLot, DirectoryStatus, FundStatus, FundView,
    InstrumentDaysView, InstrumentListView, LedgerEventRow, LedgerTxnDetail, PartialPolicy, PublicationRow,
    RiskEventRow, RiskSummary, RiskView, Role, Secret, StoreMode, StoreStatusView, TaskEvalRow, TaskRevisionRow,
    TaskSummary, TaskView, TransferKind, TransferState, TransferView, UserStatus, UserView,
};
use super::{CostBasisReason, ManagerErrorCode, ParamError};
use crate::account_id::FullAccount;
use crate::data_query::position::{DayCash, DayDrawdown, Derived};
use crate::market::Market;
use crate::position::admin::{CashRow, LotRow, PnlFigures, PnlRow, TransferPnl};
use crate::position::data::IntradaySum;
use crate::position::{Amount, Ccy};
use crate::risk::{check_level_symbol, LevelRow, LimitInput};
use crate::task::{
    repeated_accounts, TaskContent, TaskDay, TaskGoals, TaskInvalidReason, TaskState, TaskStatus, MAX_NOTE_CHARS,
    MAX_SYMBOL_NAME_CHARS, MAX_TASK_ACCOUNTS,
};

/// Rows per list page when `limit` is absent.
pub const DEFAULT_PAGE_LIMIT: u32 = 50;
/// Most rows per list page.
pub const MAX_PAGE_LIMIT: u32 = 200;
/// Most markets of an account.
pub const MAX_MARKETS: usize = 8;
/// Most funds assigned at user creation and most items of an initial bank.
pub const MAX_LIST_ITEMS: usize = 64;
/// Most symbols of one `risk.set_levels` or `risk.reset`.
pub const MAX_RISK_ROWS: usize = 200;
/// Most rows of one `instrument.list` page.
pub const MAX_INSTRUMENT_LIST_LIMIT: u32 = 2_000;

/// Parameters of an operation without parameters (`{}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoParams {}

/// A result without content (`{}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

/// One page of a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    /// Rows.
    pub items: Vec<T>,
    /// Cursor of the next page (opaque).
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
}

/// Paging of a list request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paging {
    /// Cursor from the previous page (`next_cursor`); absent for the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Rows per page; absent for [`DEFAULT_PAGE_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl Paging {
    /// Checks the cursor and the limit (1–[`MAX_PAGE_LIMIT`]).
    pub fn validate(&self) -> Result<(), ParamError> {
        if let Some(c) = &self.cursor {
            check::check_cursor(c).map_err(ParamError::field)?;
        }
        match self.limit {
            Some(l) if l == 0 || l > MAX_PAGE_LIMIT => {
                Err(ParamError::field(format!("limit must be 1-{MAX_PAGE_LIMIT}, got {l}")))
            }
            _ => Ok(()),
        }
    }

    /// Rows of the page.
    pub fn effective_limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT)
    }
}

fn field(r: Result<(), String>) -> Result<(), ParamError> {
    r.map_err(ParamError::field)
}

fn fund(code: &str) -> Result<(), ParamError> {
    field(check::check_fund_code(code))
}

fn opt_fund(code: &Option<String>) -> Result<(), ParamError> {
    code.as_deref().map_or(Ok(()), fund)
}

fn name(field_name: &str, s: &str) -> Result<(), ParamError> {
    field(check::check_text(field_name, s, check::MAX_NAME_CHARS, false))
}

fn reason(s: &str, required: bool) -> Result<(), ParamError> {
    field(check::check_text("reason", s, check::MAX_REASON_CHARS, !required))
}

fn uid(field_name: &str, s: &str) -> Result<(), ParamError> {
    field(check::check_ulid(field_name, s))
}

/// A password chosen by a manager: every rule it breaks (empty, too long, control characters,
/// too short) is E2301.
fn new_password(field_name: &str, pw: &Secret) -> Result<(), ParamError> {
    check::check_password_field(field_name, pw.expose())
        .map_err(|d| ParamError::code(ManagerErrorCode::PasswordPolicy, d))?;
    check::password_policy(pw.expose()).map_err(|d| ParamError::code(ManagerErrorCode::PasswordPolicy, d))
}

fn opt_new_password(field_name: &str, pw: &Option<Secret>) -> Result<(), ParamError> {
    pw.as_ref().map_or(Ok(()), |p| new_password(field_name, p))
}

fn markets(list: &[Market]) -> Result<(), ParamError> {
    if list.len() > MAX_MARKETS || list.iter().enumerate().any(|(i, m)| list[..i].contains(m)) {
        return Err(ParamError::field("markets must be distinct"));
    }
    Ok(())
}

fn range(from_us: Option<i64>, to_us: Option<i64>) -> Result<(), ParamError> {
    match (from_us, to_us) {
        (Some(f), Some(t)) if f > t => Err(ParamError::field(format!("from_us {f} is after to_us {t}"))),
        _ => Ok(()),
    }
}

/// `session.change_password`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePassword {
    /// Current password.
    pub old_password: Secret,
    /// New password (password policy).
    pub new_password: Secret,
}

/// `fund.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundList {
    /// Only funds of this status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<FundStatus>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// A fund by code (`fund.get`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundKey {
    /// Fund code.
    pub code: String,
}

/// The first manager of a new fund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FirstManager {
    /// Create a manager.
    New {
        /// Username.
        username: String,
        /// Display name.
        #[serde(default)]
        display_name: String,
        /// Password; absent for a one-time password.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<Secret>,
    },
    /// Assign an existing manager.
    Existing {
        /// User id.
        user_id: u64,
    },
}

/// One initial bank item: an asset injected from outside (`fund`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundItem {
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Cash in minor units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_minor: Option<i64>,
    /// Shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<i64>,
    /// Cost of injected shares (required for stock).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostLot>,
}

impl FundItem {
    fn validate(&self) -> Result<(), ParamError> {
        field(self.asset.validate())?;
        field(self.asset.check_quantity(self.amount_minor, self.qty, false))?;
        check_cost(&self.asset, &self.cost)
    }
}

fn check_cost(asset: &Asset, cost: &Option<CostLot>) -> Result<(), ParamError> {
    match (asset.kind(), cost) {
        (AssetKind::Stock, Some(c)) => field(c.validate()),
        (AssetKind::Stock, None) => Err(ParamError::field("cost is required when shares are injected")),
        (AssetKind::Cash, Some(_)) => Err(ParamError::field("cost applies to shares only")),
        (AssetKind::Cash, None) => Ok(()),
    }
}

/// `fund.create`: the fund, its first manager and its initial bank in one write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundCreate {
    /// New fund code (`[0-9A-Z]{4}`, E4100 otherwise).
    pub code: String,
    /// Name.
    pub name: String,
    /// First manager.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_manager: Option<FirstManager>,
    /// Initial cash and shares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initial_bank: Vec<FundItem>,
}

/// `fund.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundUpdate {
    /// Fund code.
    pub code: String,
    /// The version the change is based on (E4103 otherwise).
    pub version: u64,
    /// New name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<FundStatus>,
}

/// `user.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserList {
    /// Only users of this role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    /// Only users of this status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<UserStatus>,
    /// Only users assigned to this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// A user by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserKey {
    /// User id.
    pub user_id: u64,
}

/// `user.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserCreate {
    /// Username (E4102 when taken).
    pub username: String,
    /// Display name.
    #[serde(default)]
    pub display_name: String,
    /// Role.
    pub role: Role,
    /// Password; absent for a one-time password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    /// Funds assigned to a manager.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub funds: Vec<String>,
}

/// `user.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserUpdate {
    /// User id.
    pub user_id: u64,
    /// The version the change is based on.
    pub version: u64,
    /// New display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// New status (`disabled` closes the user's sessions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<UserStatus>,
}

/// `user.reset_password`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserResetPassword {
    /// User id.
    pub user_id: u64,
    /// New password; absent for a one-time password. The user must change it at the next login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
}

/// `user.assign_fund`, `user.unassign_fund`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserFund {
    /// User id.
    pub user_id: u64,
    /// Fund code.
    pub fund_code: String,
}

/// `account.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountList {
    /// Only accounts of this fund (a manager without it sees all assigned funds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only accounts of this status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<AccountStatus>,
    /// Account number prefix or part of the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// An account by number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountKey {
    /// Account.
    pub full_account: FullAccount,
}

/// `account.create`: kunlun-system assigns the next seven-digit number of the fund (E6101
/// when none is left).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCreate {
    /// Fund.
    pub fund_code: String,
    /// Display name.
    pub name: String,
    /// Markets the account may trade.
    #[serde(default)]
    pub markets: Vec<Market>,
    /// Password; absent for a one-time password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
}

/// `account.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountUpdate {
    /// Account.
    pub full_account: FullAccount,
    /// The version the change is based on.
    pub version: u64,
    /// New name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New markets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markets: Option<Vec<Market>>,
    /// `active` or `suspended` (closing is `account.close`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<AccountStatus>,
}

/// `account.reset_password`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountResetPassword {
    /// Account.
    pub full_account: FullAccount,
    /// New password; absent for a one-time password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
}

/// `account.close`: only an account without cash or shares left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountClose {
    /// Account.
    pub full_account: FullAccount,
    /// The version the change is based on.
    pub version: u64,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `account.emergency_suspend`: suspend an active account at once, also while the data service is down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmergencySuspend {
    /// Account.
    pub full_account: FullAccount,
    /// Reason (required).
    pub reason: String,
}

/// A bank by fund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankKey {
    /// Fund.
    pub fund_code: String,
}

/// Direction of `bank.adjust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdjustKind {
    /// Inject from outside.
    Fund,
    /// Take out of the bank's free balance.
    Defund,
}

/// `bank.adjust`: `fund` or `defund` one asset of a fund bank at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankAdjust {
    /// Fund.
    pub fund_code: String,
    /// Direction.
    pub kind: AdjustKind,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Cash in minor units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_minor: Option<i64>,
    /// Shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<i64>,
    /// `defund` only: take everything free (no quantity).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zeroing: bool,
    /// `fund` of shares only: their cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostLot>,
    /// Reason (required).
    pub reason: String,
}

/// `bank.reverse`: correct a `fund` or `defund` with the opposite postings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankReverse {
    /// Transaction to correct.
    pub txn_uid: String,
    /// Reason (required).
    pub reason: String,
}

/// The `cost_basis` rule of `transfer.allocate` and `transfer.recall`: required for shares,
/// absent for cash, a decimal above 0 with at most [`check::MAX_COST_BASIS_PLACES`] decimal
/// places. A broken rule is E4005 with a [`CostBasisReason`] as `reason`.
pub fn check_transfer_cost_basis(asset: &Asset, cost_basis: Option<&str>) -> Result<(), ParamError> {
    let refuse = |r: CostBasisReason, detail: String| Err(ParamError::field(detail).with_reason(r.as_str()));
    match (asset.kind(), cost_basis) {
        (AssetKind::Stock, None) => refuse(
            CostBasisReason::CostBasisRequired,
            CostBasisReason::CostBasisRequired.message().to_string(),
        ),
        (AssetKind::Stock, Some(s)) => {
            check::check_cost_basis("cost_basis", s).or_else(|d| refuse(CostBasisReason::CostBasisInvalid, d))
        }
        (AssetKind::Cash, Some(_)) => refuse(
            CostBasisReason::CostBasisNotAllowed,
            CostBasisReason::CostBasisNotAllowed.message().to_string(),
        ),
        (AssetKind::Cash, None) => Ok(()),
    }
}

/// `transfer.allocate`: bank → account, effective with the next publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferAllocate {
    /// Account.
    pub full_account: FullAccount,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Cash in minor units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_minor: Option<i64>,
    /// Shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<i64>,
    /// Shares: the cost basis, a price per share in the trading currency without fee or tax
    /// (decimal string above 0 with at most four decimal places). The account opens its lots at
    /// it; the bank's batches leave at their own cost. Required for shares, absent for cash
    /// ([`check_transfer_cost_basis`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<String>,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `transfer.recall`: account → bank, decided by the position service at the next publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRecall {
    /// Account.
    pub full_account: FullAccount,
    /// Asset.
    #[serde(flatten)]
    pub asset: Asset,
    /// Cash in minor units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_minor: Option<i64>,
    /// Shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<i64>,
    /// Take back everything recallable (no quantity).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zeroing: bool,
    /// What to do when the account holds less.
    #[serde(default)]
    pub partial_policy: PartialPolicy,
    /// Shares: the cost basis, a price per share in the trading currency without fee or tax
    /// (decimal string above 0 with at most four decimal places). The account closes its lots
    /// first-in first-out at it; the bank takes the shares back at it. Required for shares,
    /// absent for cash ([`check_transfer_cost_basis`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<String>,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `transfer.cancel`: only before the transfer was published (E5101 otherwise).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferCancel {
    /// Transaction.
    pub txn_uid: String,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `transfer.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferList {
    /// Only this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Only this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<TransferKind>,
    /// Only this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TransferState>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// `ledger.list`: events, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerList {
    /// Only this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Only this transaction kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<TransferKind>,
    /// Only events leading to this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TransferState>,
    /// Only this asset kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_kind: Option<AssetKind>,
    /// Only this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Only this symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// From this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Up to this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Only this acting user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<u64>,
    /// Only this publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// A ledger transaction by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxnKey {
    /// Transaction.
    pub txn_uid: String,
}

/// `directory.publish`: publish at once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryPublish {
    /// Publish even when the accounts drop by more than the configured share (E4104 otherwise).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirm_shrink: bool,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `directory.history`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryList {
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// Market and currency filters of a PnL request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlFilter {
    /// Only this market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Only this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
}

/// `pnl.fund`: fund rows (every fund the session may see, or one). The row of the A-share
/// market in CNY carries the fund's bank transfer PnL (`transfer_pnl`, of the row's trading day
/// and cumulative).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlFund {
    /// One fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Filters.
    #[serde(flatten)]
    pub filter: PnlFilter,
}

/// `pnl.accounts`: account rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlAccounts {
    /// One fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Filters.
    #[serde(flatten)]
    pub filter: PnlFilter,
}

/// `pnl.account_detail`: the account's rows, its symbol rows and its lots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlAccountDetail {
    /// Account.
    pub full_account: FullAccount,
    /// Filters.
    #[serde(flatten)]
    pub filter: PnlFilter,
}

/// `pnl.fund_board`: today's PnL of one fund in one market: its fund rows, the cash of its
/// accounts per currency and its symbol rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlFundBoard {
    /// Fund.
    pub fund: String,
    /// Market.
    pub market: Market,
    /// Only this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Every track of the fund, flat ones without activity on the day included; absent (`false`),
    /// the active tracks only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_symbols: bool,
}

/// Most years one `pnl.fund_days` reads.
pub const MAX_FUND_DAYS_YEARS: i32 = 3;

/// The first day (`YYYYMMDD`) of the longest `pnl.fund_days` range ending on `to_day`: the same
/// date [`MAX_FUND_DAYS_YEARS`] years before (28 February for a 29 February); `None` when `to_day`
/// is not a date.
pub fn fund_days_floor(to_day: u32) -> Option<u32> {
    use chrono::Datelike;
    let d = crate::instrument::day_of_number(to_day)?;
    let year = d.year() - MAX_FUND_DAYS_YEARS;
    let back = chrono::NaiveDate::from_ymd_opt(year, d.month(), d.day())
        .or_else(|| chrono::NaiveDate::from_ymd_opt(year, d.month(), 28))?;
    Some(crate::instrument::day_number(back))
}

/// `pnl.fund_days`: the ended days of one fund in one market and currency, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlFundDays {
    /// Fund.
    pub fund: String,
    /// Market.
    pub market: Market,
    /// Currency; absent for CNY in the A-share market (required in the FX market).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// First day (`YYYYMMDD`, inclusive); absent for [`fund_days_floor`] of `to_day`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_day: Option<u32>,
    /// Last day (`YYYYMMDD`, inclusive); absent for the day before today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_day: Option<u32>,
}

/// The currency of a days read (`pnl.fund_days`, `pnl.account_days`): `ccy`, else CNY in the
/// A-share market.
fn days_ccy(market: Market, ccy: Option<Ccy>) -> Option<Ccy> {
    ccy.or((market == Market::CnA).then_some(Ccy::CNY))
}

/// The rules of a days read's range and currency: dates, `from_day <= to_day`, at most
/// [`MAX_FUND_DAYS_YEARS`] years, and a currency in the FX market.
fn check_days(market: Market, ccy: Option<Ccy>, from_day: Option<u32>, to_day: Option<u32>) -> Result<(), ParamError> {
    for (name, day) in [("from_day", from_day), ("to_day", to_day)] {
        if let Some(d) = day {
            if crate::instrument::day_of_number(d).is_none() {
                return Err(ParamError::field(format!("{name} {d} is not a YYYYMMDD date")));
            }
        }
    }
    if let (Some(f), Some(t)) = (from_day, to_day) {
        PnlFundDays::check_range(f, t)?;
    }
    if days_ccy(market, ccy).is_none() {
        return Err(ParamError::field(format!(
            "ccy is required in market {}",
            market.as_str()
        )));
    }
    Ok(())
}

impl PnlFundDays {
    /// The currency of the days: `ccy`, else CNY in the A-share market.
    pub fn ccy_of(&self) -> Option<Ccy> {
        days_ccy(self.market, self.ccy)
    }

    /// The range rules of `pnl.fund_days` and `pnl.account_days`: `from_day <= to_day` and at most
    /// [`MAX_FUND_DAYS_YEARS`] years.
    pub fn check_range(from_day: u32, to_day: u32) -> Result<(), ParamError> {
        if from_day > to_day {
            return Err(ParamError::field(format!(
                "from_day {from_day} is after to_day {to_day}"
            )));
        }
        match fund_days_floor(to_day) {
            Some(floor) if from_day >= floor => Ok(()),
            _ => Err(ParamError::field(format!(
                "from_day {from_day} to to_day {to_day} is more than {MAX_FUND_DAYS_YEARS} years"
            ))),
        }
    }

    /// A fund code, then the rules of [`check_days`].
    fn check(&self) -> Result<(), ParamError> {
        fund(&self.fund)?;
        check_days(self.market, self.ccy, self.from_day, self.to_day)
    }
}

/// `pnl.account_days`: the ended days of one account in one market and currency, oldest first;
/// the parameters of [`PnlFundDays`] with the account in place of the fund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlAccountDays {
    /// Account.
    pub full_account: FullAccount,
    /// Market.
    pub market: Market,
    /// Currency; absent for CNY in the A-share market (required in the FX market).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// First day (`YYYYMMDD`, inclusive); absent for [`fund_days_floor`] of `to_day`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_day: Option<u32>,
    /// Last day (`YYYYMMDD`, inclusive); absent for the day before today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_day: Option<u32>,
}

impl PnlAccountDays {
    /// The currency of the days: `ccy`, else CNY in the A-share market.
    pub fn ccy_of(&self) -> Option<Ccy> {
        days_ccy(self.market, self.ccy)
    }

    /// The rules of [`check_days`] (the account's form is checked when it is decoded).
    fn check(&self) -> Result<(), ParamError> {
        check_days(self.market, self.ccy, self.from_day, self.to_day)
    }
}

/// `store.unblock`: leave the `blocked` mode after an operator resolved the cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreUnblock {
    /// What was resolved (required).
    pub reason: String,
}

/// `audit.list`: rows, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditList {
    /// Only this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only this acting user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<u64>,
    /// Only this operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// From this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Up to this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// `risk.list`: one row per account (one account may hold several currencies).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskList {
    /// Only accounts of this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only accounts with a pool of this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Only accounts that may trade this market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Account number prefix or part of the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// `risk.set_limit`: the day's trading limit of one currency of an account.
///
/// ```json
/// { "full_account": "B0010000001", "version": 7, "ccy": "CNY", "pct_bp": 5000, "reason": "" }
/// { "full_account": "B0010000001", "version": 8, "ccy": "USD", "mode": "amount", "amount": "50000" }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskSetLimit {
    /// Account.
    pub full_account: FullAccount,
    /// The settings version the change is based on (E4103 otherwise).
    pub version: u64,
    /// Currency of the pool.
    pub ccy: Ccy,
    /// The limit: `pct_bp` (0–10000) or `amount` (not below 0), with or without `mode`.
    #[serde(flatten)]
    pub input: LimitInput,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `risk.set_levels`: the inventory levels of one or more symbols of one market, written at once
/// with one new version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskSetLevels {
    /// Account.
    pub full_account: FullAccount,
    /// The settings version the change is based on (E4103 otherwise).
    pub version: u64,
    /// Market of the symbols.
    pub market: Market,
    /// The symbols (1–[`MAX_RISK_ROWS`], distinct), each with the side or sides that change.
    pub rows: Vec<LevelRow>,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

/// `risk.reset`: back to the defaults. `all` resets every limit and every level; otherwise
/// `limits` names currencies whose limits reset, and `market` resets the levels of `symbols` (or,
/// without `symbols`, every level of the market). Resetting is a change like any other: it needs
/// the current `version` and is recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskReset {
    /// Account.
    pub full_account: FullAccount,
    /// The settings version the change is based on (E4103 otherwise).
    pub version: u64,
    /// Currencies whose limits reset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<Ccy>,
    /// Market whose levels reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Symbols of `market` whose levels reset; empty for every symbol of the market.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    /// Reset everything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    /// Reason.
    #[serde(default)]
    pub reason: String,
}

impl RiskReset {
    /// Checks that the request names something to reset, distinct currencies and symbols of the
    /// market's shape, and that `all` stands alone.
    fn check(&self) -> Result<(), ParamError> {
        if self.all && (!self.limits.is_empty() || self.market.is_some() || !self.symbols.is_empty()) {
            return Err(ParamError::field(
                "all resets everything and takes no limits, market or symbols",
            ));
        }
        if !self.all && self.limits.is_empty() && self.market.is_none() {
            return Err(ParamError::field("name limits, a market, or all"));
        }
        if self.limits.len() > MAX_LIST_ITEMS
            || self
                .limits
                .iter()
                .enumerate()
                .any(|(i, c)| self.limits[..i].contains(c))
        {
            return Err(ParamError::field("limits must be distinct currencies"));
        }
        if self.symbols.len() > MAX_RISK_ROWS {
            return Err(ParamError::field(format!(
                "symbols has more than {MAX_RISK_ROWS} items"
            )));
        }
        match self.market {
            None if !self.symbols.is_empty() => Err(ParamError::field("symbols need their market")),
            None => Ok(()),
            Some(m) => {
                for (i, s) in self.symbols.iter().enumerate() {
                    field(check_level_symbol(m, s))?;
                    if self.symbols[..i].contains(s) {
                        return Err(ParamError::field(format!("symbols repeat {s}")));
                    }
                }
                Ok(())
            }
        }
    }
}

/// `risk.history`: `risk_setting_event` rows, newest first (read from the data service).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskHistory {
    /// Only this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Only this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only limits of this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Only levels of this market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Only levels of this symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// From this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Up to this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// `task.list`: one row per task, by deadline (nearest first), then by task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    /// Only tasks of this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only tasks in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TaskState>,
    /// Only tasks with an account of this status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskStatus>,
    /// Only tasks of this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Only tasks of this market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Only tasks of this symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Part of the symbol, the symbol name or an account number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// Only deadlines on or after this day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_from: Option<TaskDay>,
    /// Only deadlines on or before this day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_to: Option<TaskDay>,
    /// Also removed tasks (left out otherwise).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_removed: bool,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// `task.get`: one task with its accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskGet {
    /// Task.
    pub task_id: u64,
    /// Also read every account's position now from kunlun-position.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
    /// Also list the accounts removed from the task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_removed: bool,
}

/// `task.create`: a task of one fund for one or more of its accounts (revision 1).
///
/// ```json
/// { "fund": "A001", "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台",
///   "goals": { "qty": { "cmp": "gte", "value": 20000 }, "avg_cost": { "cmp": "lte", "value": "1650.00" } },
///   "deadline": "2026-11-15", "note": "分三天建仓，避开午盘",
///   "accounts": ["A0010000001", "A0010000002"], "reason": null }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCreate {
    /// Fund (never changes).
    pub fund: String,
    /// Market.
    pub market: Market,
    /// Symbol of the market's shape.
    pub symbol: String,
    /// Name of the symbol (1–32 characters; empty for none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    /// One to three goals.
    pub goals: TaskGoals,
    /// Last day (Asia/Shanghai, inclusive); not before today.
    pub deadline: TaskDay,
    /// Note (1–200 characters; empty for none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Accounts of the fund (1–64, distinct).
    pub accounts: Vec<FullAccount>,
    /// Reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl TaskCreate {
    /// The content of revision 1: empty name and note are none, the currency is the symbol's;
    /// `None` when the symbol has no currency in the market.
    pub fn content(&self) -> Option<TaskContent> {
        Some(TaskContent {
            market: self.market,
            symbol: self.symbol.clone(),
            symbol_name: non_empty(&self.symbol_name),
            ccy: crate::position::Ccy::for_symbol(self.market, &self.symbol)?,
            goals: self.goals.clone(),
            deadline: self.deadline,
            note: non_empty(&self.note),
        })
    }
}

/// `task.update`: changes any part of a task but its fund, as one new revision. A field left
/// out keeps its value; `goals` replaces every goal; an empty `symbol_name` or `note` clears it.
///
/// ```json
/// { "task_id": 12, "rev": 2, "goals": { "qty": { "cmp": "gte", "value": 25000 } },
///   "deadline": "2026-11-20", "add_accounts": ["A0010000003"], "remove_accounts": ["A0010000002"],
///   "reason": "延长两天并提高数量目标" }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskUpdate {
    /// Task.
    pub task_id: u64,
    /// The revision the change is based on (E4103 otherwise).
    pub rev: u32,
    /// New market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// New symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// New symbol name; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    /// New goals (all of them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goals: Option<TaskGoals>,
    /// New deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<TaskDay>,
    /// New note; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Accounts of the fund to add.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_accounts: Vec<FullAccount>,
    /// Accounts to remove from the task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_accounts: Vec<FullAccount>,
    /// Reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl TaskUpdate {
    /// The content after the update of `before`; `None` when the symbol has no currency in the
    /// market.
    pub fn apply_to(&self, before: &TaskContent) -> Option<TaskContent> {
        let market = self.market.unwrap_or(before.market);
        let symbol = self.symbol.clone().unwrap_or_else(|| before.symbol.clone());
        Some(TaskContent {
            ccy: crate::position::Ccy::for_symbol(market, &symbol)?,
            market,
            symbol,
            symbol_name: self
                .symbol_name
                .as_ref()
                .map_or_else(|| before.symbol_name.clone(), |n| non_empty(&Some(n.clone()))),
            goals: self.goals.clone().unwrap_or_else(|| before.goals.clone()),
            deadline: self.deadline.unwrap_or(before.deadline),
            note: self
                .note
                .as_ref()
                .map_or_else(|| before.note.clone(), |n| non_empty(&Some(n.clone()))),
        })
    }
}

/// `task.remove`: removes some accounts from a task (a revision like `task.update` with
/// `remove_accounts`), or the whole task when `accounts` is empty (a revision with `op`
/// `remove`; the task takes no further writes, E5104).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRemove {
    /// Task.
    pub task_id: u64,
    /// The revision the change is based on (E4103 otherwise).
    pub rev: u32,
    /// Accounts to remove; empty for the whole task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<FullAccount>,
    /// Reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What `task.history` reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskHistoryKind {
    /// `task_revision` rows ([`TaskRevisionRow`]), newest first.
    #[default]
    Revisions,
    /// `task_eval` rows ([`TaskEvalRow`]), newest evaluation day first.
    Evals,
}

/// `task.history`: revisions or daily judgements of tasks (read from the data service).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskHistory {
    /// Only this task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// Only tasks of this fund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Only rows of this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Revisions or judgements.
    #[serde(default)]
    pub kind: TaskHistoryKind,
    /// From this time (revisions: when made; judgements: the start of the evaluation day).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Up to this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Paging.
    #[serde(flatten)]
    pub paging: Paging,
}

/// `instrument.days`: the days of the instrument master of a market (A-shares, the only one).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentDays {
    /// Market; absent for A-shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
}

/// `instrument.list`: one page of the rows of one day of the instrument master.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentList {
    /// Market; absent for A-shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Trading day (`YYYYMMDD`); absent for the newest ready day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trading_day: Option<u32>,
    /// The revision of the earlier pages; absent for the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u32>,
    /// Rows after this code (`next_cursor` of the previous page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Rows per page (1–[`MAX_INSTRUMENT_LIST_LIMIT`]); absent for the data service's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl InstrumentList {
    fn check(&self) -> Result<(), ParamError> {
        instrument_market(self.market)?;
        if let Some(d) = self.trading_day {
            if crate::instrument::day_of_number(d).is_none() {
                return Err(ParamError::field(format!("trading_day {d} is not a YYYYMMDD date")));
            }
        }
        if let Some(c) = &self.cursor {
            field(crate::wire::codec::validate_symbol(c).map_err(|_| format!("cursor {c:?} is not a symbol")))?;
        }
        match self.limit {
            Some(l) if l == 0 || l > MAX_INSTRUMENT_LIST_LIMIT => Err(ParamError::field(format!(
                "limit must be 1-{MAX_INSTRUMENT_LIST_LIMIT}, got {l}"
            ))),
            _ => Ok(()),
        }
    }

    /// The kunlun-data query of this page under `request_id` (no byte budget).
    pub fn to_query(&self, request_id: u64) -> crate::data_query::instrument::InstrumentsQuery {
        crate::data_query::instrument::InstrumentsQuery {
            request_id,
            trading_day: self.trading_day.unwrap_or(0),
            rev: self.rev.unwrap_or(0),
            cursor: self.cursor.clone().unwrap_or_default(),
            limit: self.limit.unwrap_or(0),
            max_bytes: 0,
        }
    }
}

/// `quote.fetch_status`: the fetch status of a market of kunlun-quote (A-shares, the only one).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteFetchParams {
    /// Market; absent for A-shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
}

/// Which announcements `announcement.list` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnouncementListState {
    /// Every one kept.
    #[default]
    All,
    /// Scheduled or active.
    Current,
    /// Only scheduled ones.
    Scheduled,
    /// Only active ones.
    Active,
    /// Only those ended early.
    Ended,
    /// Only those whose last window is over.
    Expired,
}

impl AnnouncementListState {
    /// Whether an announcement in `state` is answered.
    pub fn matches(self, state: crate::announce::State) -> bool {
        use crate::announce::State;
        match self {
            AnnouncementListState::All => true,
            AnnouncementListState::Current => state.is_live(),
            AnnouncementListState::Scheduled => state == State::Scheduled,
            AnnouncementListState::Active => state == State::Active,
            AnnouncementListState::Ended => state == State::Ended,
            AnnouncementListState::Expired => state == State::Expired,
        }
    }
}

/// `announcement.list`: the system announcements, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncementList {
    /// Which ones; absent for every one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<AnnouncementListState>,
    /// Created at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_us: Option<i64>,
    /// Created before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_us: Option<i64>,
    /// Paging; the cursor is the `id` of the last announcement of the previous page.
    #[serde(flatten)]
    pub paging: Paging,
}

impl AnnouncementList {
    fn check(&self) -> Result<(), ParamError> {
        range(self.from_us, self.to_us)?;
        self.paging.validate()?;
        if let Some(c) = &self.paging.cursor {
            c.parse::<u64>()
                .map_err(|_| ParamError::field(format!("cursor {c:?} is not an announcement id")))?;
        }
        Ok(())
    }
}

/// Only the A-share instrument master exists.
fn instrument_market(market: Option<Market>) -> Result<(), ParamError> {
    only_cna(market, "instrument master")
}

/// `market` absent or A-shares; E4005 naming `what` the market lacks otherwise.
fn only_cna(market: Option<Market>, what: &str) -> Result<(), ParamError> {
    match market {
        Some(m) if m != Market::CnA => Err(ParamError::field(format!(
            "market {} has no {what}; only cna",
            m.as_str()
        ))),
        _ => Ok(()),
    }
}

fn non_empty(s: &Option<String>) -> Option<String> {
    s.as_ref().filter(|v| !v.is_empty()).cloned()
}

fn opt_reason(s: &Option<String>) -> Result<(), ParamError> {
    s.as_deref().map_or(Ok(()), |r| reason(r, false))
}

/// A name or note that may be empty (to clear it) or within its limit.
fn clearable(field_name: &str, s: &Option<String>, max: usize) -> Result<(), ParamError> {
    field(
        s.as_deref()
            .map_or(Ok(()), |v| check::check_text(field_name, v, max, true)),
    )
}

fn task_accounts(field_name: &str, list: &[FullAccount], required: bool) -> Result<(), ParamError> {
    if (required && list.is_empty()) || list.len() > MAX_TASK_ACCOUNTS {
        let min = usize::from(required);
        return Err(ParamError::field(format!(
            "{field_name} must hold {min}-{MAX_TASK_ACCOUNTS} accounts, got {}",
            list.len()
        )));
    }
    if let Some(a) = repeated_accounts(list).first() {
        return Err(ParamError::field(format!("{field_name} repeat {a}")));
    }
    Ok(())
}

/// The lot rule of an A-share quantity goal (E4106 `qty_lot`).
fn task_lot(goals: &TaskGoals, market: Market) -> Result<(), ParamError> {
    goals
        .check_lot(market)
        .map_err(|d| ParamError::code(ManagerErrorCode::TaskInvalid, d).with_reason(TaskInvalidReason::QtyLot.as_str()))
}

impl TaskCreate {
    fn check(&self) -> Result<(), ParamError> {
        fund(&self.fund)?;
        field(check_level_symbol(self.market, &self.symbol))?;
        clearable("symbol_name", &self.symbol_name, MAX_SYMBOL_NAME_CHARS)?;
        clearable("note", &self.note, MAX_NOTE_CHARS)?;
        field(self.goals.check_shape(self.market, &self.symbol))?;
        task_accounts("accounts", &self.accounts, true)?;
        opt_reason(&self.reason)?;
        task_lot(&self.goals, self.market)
    }
}

impl TaskUpdate {
    fn check(&self) -> Result<(), ParamError> {
        if self.rev == 0 {
            return Err(ParamError::field("rev must be at least 1"));
        }
        match (self.market, &self.symbol) {
            (Some(m), Some(sym)) => field(check_level_symbol(m, sym))?,
            (_, Some(sym)) => field(check::check_text("symbol", sym, 16, false))?,
            _ => {}
        }
        clearable("symbol_name", &self.symbol_name, MAX_SYMBOL_NAME_CHARS)?;
        clearable("note", &self.note, MAX_NOTE_CHARS)?;
        if let Some(g) = &self.goals {
            match (self.market, &self.symbol) {
                (Some(m), Some(sym)) => field(g.check_shape(m, sym))?,
                _ if g.is_empty() => {
                    return Err(ParamError::field(
                        "goals must hold at least one of qty, value and avg_cost",
                    ))
                }
                _ => {}
            }
        }
        task_accounts("add_accounts", &self.add_accounts, false)?;
        task_accounts("remove_accounts", &self.remove_accounts, false)?;
        if let Some(a) = self.add_accounts.iter().find(|a| self.remove_accounts.contains(a)) {
            return Err(ParamError::field(format!("account {a} is both added and removed")));
        }
        opt_reason(&self.reason)?;
        match (&self.goals, self.market) {
            (Some(g), Some(m)) => task_lot(g, m),
            _ => Ok(()),
        }
    }
}

/// The session (`session.info`, and the result of a login).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Session id.
    pub session_id: u64,
    /// The logged-in user.
    pub user: UserView,
    /// Server time.
    pub server_time_us: i64,
    /// kunlun-system's store mode (decides between `account.update` and
    /// `account.emergency_suspend`).
    pub store_mode: StoreMode,
    /// Manager protocol version of the server ([`super::MANAGER_PROTOCOL_VERSION`]).
    pub protocol_version: u16,
}

/// Result of `fund.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundCreated {
    /// The fund.
    pub fund: FundView,
    /// Its first manager.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<UserView>,
    /// One-time password of a new first manager.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_password: Option<Secret>,
    /// The `fund` transactions of the initial bank.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub funding: Vec<TransferView>,
}

/// Result of `user.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserCreated {
    /// The user.
    pub user: UserView,
    /// One-time password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_password: Option<Secret>,
}

/// Result of a password reset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordReset {
    /// New version of the user or account.
    pub version: u64,
    /// One-time password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_password: Option<Secret>,
}

/// Result of `account.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCreated {
    /// The account (pending the next publication).
    pub account: AccountView,
    /// One-time password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_password: Option<Secret>,
}

/// Result of `account.emergency_suspend`: pushed to the consumers, not yet in the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmergencySuspended {
    /// Account.
    pub full_account: FullAccount,
    /// The emergency publication.
    pub generation: u64,
    /// Emergency journal record (also the `audit_uid` written later).
    pub record_uid: String,
    /// Still waiting to be written to the database.
    pub pending_persist: bool,
}

/// Result of a bank adjustment or a transfer operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferResult {
    /// The transfer with its state.
    pub transfer: TransferView,
}

/// Result of `directory.publish`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishResult {
    /// New generation.
    pub generation: u64,
    /// Publication time.
    pub published_us: i64,
    /// Accounts in the `auth` view.
    pub account_count: u64,
}

/// Result of `pnl.fund` and `pnl.accounts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlAnswer {
    /// Engine time of the read.
    pub as_of_us: i64,
    /// Trading day of each market.
    #[serde(default)]
    pub trading_days: BTreeMap<String, Option<u32>>,
    /// Rows, one per node and (market, currency); never summed across currencies.
    #[serde(default)]
    pub rows: Vec<PnlRow>,
}

/// Result of `pnl.account_detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlAccountDetailAnswer {
    /// Engine time of the oldest of the reads the answer is made of.
    pub as_of_us: i64,
    /// Trading day of each market.
    #[serde(default)]
    pub trading_days: BTreeMap<String, Option<u32>>,
    /// Account rows.
    #[serde(default)]
    pub account: Vec<PnlRow>,
    /// Symbol rows.
    #[serde(default)]
    pub symbols: Vec<PnlRow>,
    /// FIFO lots.
    #[serde(default)]
    pub lots: Vec<LotRow>,
    /// Cash per currency as the position service books it.
    #[serde(default)]
    pub cash: Vec<CashRow>,
}

/// The cash of a fund's accounts in one currency (`pnl.fund_board`): the sums of kunlun-position's
/// `cash` rows of the fund in that currency (decimal strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundCashRow {
    /// Currency.
    pub ccy: Ccy,
    /// Accounts added up (the `cash` rows).
    pub accounts: u64,
    /// Cash allocated minus cash recalled.
    pub transfers: Amount,
    /// Cash moved by A-share fills.
    pub flows: Amount,
    /// `transfers + flows` plus the FX PnL realized since first booked.
    pub cash: Amount,
}

impl FundCashRow {
    /// One row per currency of `rows`, in currency order.
    pub fn sums(rows: &[CashRow]) -> Vec<FundCashRow> {
        let mut by: BTreeMap<Ccy, FundCashRow> = BTreeMap::new();
        for r in rows {
            let s = by.entry(r.ccy).or_insert(FundCashRow {
                ccy: r.ccy,
                accounts: 0,
                transfers: Amount::ZERO,
                flows: Amount::ZERO,
                cash: Amount::ZERO,
            });
            s.accounts += 1;
            s.transfers += r.transfers;
            s.flows += r.flows;
            s.cash += r.cash;
        }
        by.into_values().collect()
    }
}

/// Result of `pnl.fund_board`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlFundBoardAnswer {
    /// Engine time of the oldest of the three reads the answer is made of.
    pub as_of_us: i64,
    /// Trading day of each market.
    #[serde(default)]
    pub trading_days: BTreeMap<String, Option<u32>>,
    /// Whether today is a trading day, for the market asked (`cna`, `fx`).
    #[serde(default)]
    pub session: BTreeMap<String, bool>,
    /// The fund's rows, one per currency of the market.
    #[serde(default)]
    pub fund: Vec<PnlRow>,
    /// The cash of the fund's accounts, one row per currency.
    #[serde(default)]
    pub cash: Vec<FundCashRow>,
    /// The fund's symbol rows (the active tracks, or every track with `all_symbols`).
    #[serde(default)]
    pub symbols: Vec<PnlRow>,
}

/// Where the `session` of a day of `pnl.fund_days` comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSource {
    /// The position service's trading calendar, stored with the day.
    Position,
    /// Monday to Friday (a day without a day summary).
    Weekday,
}

/// One ended day of a fund in `pnl.fund_days`, or of an account in `pnl.account_days` (decimal
/// strings; a part not known is `null`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundDayView {
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Whether the day was a trading day of the market.
    pub session: bool,
    /// Where `session` comes from.
    pub session_source: SessionSource,
    /// Corrections of the day after its end (0 for the first end of day).
    #[serde(default)]
    pub revision: u32,
    /// Version of the fund row (the account row in `pnl.account_days`).
    #[serde(default)]
    pub version: u64,
    /// Accounts behind the fund row; `null` for an account.
    #[serde(default)]
    pub accounts: Option<u32>,
    /// The PnL figures of the node's row at the day's closes.
    pub figures: PnlFigures,
    /// The day's fills of the node's tracks matched against each other and added up; `null` when
    /// not known.
    #[serde(default)]
    pub intraday: Option<IntradaySum>,
    /// The cash of the node's accounts at the end of the day; `null` without a cash record.
    #[serde(default)]
    pub cash: Option<DayCash>,
    /// The node's drawdown window at the end of the day and its denominator; `null` when the day
    /// has none.
    #[serde(default)]
    pub drawdown: Option<DayDrawdown>,
    /// The fund's bank transfer PnL (`pnl.fund_days` in the A-share market in CNY): of the
    /// transfers applied on the day (`day`) and up to and including it (`cum`); absent on an
    /// account's days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_pnl: Option<TransferPnl>,
    /// The parts worked out instead of read from the day's summary, and the checks they failed.
    #[serde(default)]
    pub derived: Vec<Derived>,
}

/// The derived cash of one account against kunlun-position's cash of today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCashCheck {
    /// Account.
    pub full_account: FullAccount,
    /// The flows of all its fills (kunlun-data); `null` where no flows are derived.
    #[serde(default)]
    pub flows: Option<Amount>,
    /// kunlun-position's `flows`.
    pub position_flows: Amount,
    /// The cash transfers applied to it (kunlun-system's ledger).
    pub transfers: Amount,
    /// kunlun-position's `transfers`.
    pub position_transfers: Amount,
}

/// Whether the derived cash of a fund's accounts (or of the one account of `pnl.account_days`)
/// agrees with kunlun-position's cash of today (when a day is derived). A match is kept until the
/// next A-share trading day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundDaysCheck {
    /// Whether every account's derived flows equal kunlun-position's; `null` where no flows are
    /// derived.
    #[serde(default)]
    pub flows_match: Option<bool>,
    /// Whether every account's ledger transfers equal kunlun-position's.
    pub transfers_match: bool,
    /// When the comparison was made.
    pub checked_us: i64,
    /// Every account of the comparison.
    #[serde(default)]
    pub accounts: Vec<AccountCashCheck>,
    /// Why there was nothing to compare with (kunlun-position not asked or not answering).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Result of `pnl.fund_days` and `pnl.account_days`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlFundDaysAnswer {
    /// Fund (the account's fund in `pnl.account_days`).
    pub fund: String,
    /// The account of `pnl.account_days`; absent in `pnl.fund_days`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Market.
    pub market: Market,
    /// Currency of the days.
    pub ccy: Ccy,
    /// Time of the read.
    pub as_of_us: i64,
    /// First day of the range read.
    pub from_day: u32,
    /// Last day of the range read.
    pub to_day: u32,
    /// The days, oldest first.
    #[serde(default)]
    pub days: Vec<FundDayView>,
    /// The check of the derived cash, when a day is derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<FundDaysCheck>,
}

macro_rules! ops {
    ($( $name:literal => $variant:ident($params:ty), $write:literal, $check:expr; )*) => {
        /// An operation with its parameters: `{"op": "…", "params": {…}}`.
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(tag = "op", content = "params")]
        pub enum Op {
            $(
                #[doc = concat!("`", $name, "`.")]
                #[serde(rename = $name)]
                $variant($params),
            )*
        }

        impl Op {
            /// Every operation name, as on the wire.
            pub const NAMES: &'static [&'static str] = &[$($name),*];

            /// Name of the operation, as on the wire.
            pub const fn name(&self) -> &'static str {
                match self {
                    $(Op::$variant(_) => $name,)*
                }
            }

            /// Whether the operation changes state and so needs the call's `request_id`.
            pub const fn is_write(&self) -> bool {
                match self {
                    $(Op::$variant(_) => $write,)*
                }
            }

            /// Checks the parameters. Field shapes fail with E4005; a new fund code with
            /// E4100; a password chosen by a manager that breaks the password policy with E2301.
            pub fn validate(&self) -> Result<(), ParamError> {
                match self {
                    $(Op::$variant(p) => {
                        let check: fn(&$params) -> Result<(), ParamError> = $check;
                        check(p)
                    })*
                }
            }
        }
    };
}

ops! {
    "session.info" => SessionInfo(NoParams), false, |_| Ok(());
    "session.change_password" => SessionChangePassword(ChangePassword), true, |p| {
        field(check::check_password_field("old_password", p.old_password.expose()))?;
        new_password("new_password", &p.new_password)
    };
    "session.logout" => SessionLogout(NoParams), false, |_| Ok(());
    "fund.list" => FundList(FundList), false, |p| p.paging.validate();
    "fund.get" => FundGet(FundKey), false, |p| fund(&p.code);
    "fund.create" => FundCreate(FundCreate), true, |p| {
        check::check_new_fund_code(&p.code).map_err(|d| ParamError::code(ManagerErrorCode::FundCodeInvalid, d))?;
        field(check::check_fund_name(&p.name))?;
        match &p.first_manager {
            Some(FirstManager::New { username, display_name, password }) => {
                field(check::check_username(username))?;
                field(check::check_text("display_name", display_name, check::MAX_NAME_CHARS, true))?;
                opt_new_password("password", password)?;
            }
            Some(FirstManager::Existing { .. }) | None => {}
        }
        if p.initial_bank.len() > MAX_LIST_ITEMS {
            return Err(ParamError::field(format!("initial_bank has more than {MAX_LIST_ITEMS} items")));
        }
        p.initial_bank.iter().try_for_each(FundItem::validate)
    };
    "fund.update" => FundUpdate(FundUpdate), true, |p| {
        fund(&p.code)?;
        p.name.as_deref().map_or(Ok(()), |n| field(check::check_fund_name(n)))
    };
    "user.list" => UserList(UserList), false, |p| {
        opt_fund(&p.fund)?;
        p.paging.validate()
    };
    "user.get" => UserGet(UserKey), false, |_| Ok(());
    "user.create" => UserCreate(UserCreate), true, |p| {
        field(check::check_username(&p.username))?;
        field(check::check_text("display_name", &p.display_name, check::MAX_NAME_CHARS, true))?;
        opt_new_password("password", &p.password)?;
        if p.funds.len() > MAX_LIST_ITEMS {
            return Err(ParamError::field(format!("funds has more than {MAX_LIST_ITEMS} items")));
        }
        if p.role == Role::Admin && !p.funds.is_empty() {
            return Err(ParamError::field("an admin is not assigned to funds"));
        }
        p.funds.iter().try_for_each(|b| fund(b))
    };
    "user.update" => UserUpdate(UserUpdate), true, |p| {
        field(p.display_name.as_deref().map_or(Ok(()), |n| check::check_text("display_name", n, check::MAX_NAME_CHARS, true)))
    };
    "user.reset_password" => UserResetPassword(UserResetPassword), true, |p| opt_new_password("password", &p.password);
    "user.assign_fund" => UserAssignFund(UserFund), true, |p| fund(&p.fund_code);
    "user.unassign_fund" => UserUnassignFund(UserFund), true, |p| fund(&p.fund_code);
    "account.list" => AccountList(AccountList), false, |p| {
        opt_fund(&p.fund)?;
        field(p.search.as_deref().map_or(Ok(()), |s| check::check_text("search", s, check::MAX_NAME_CHARS, false)))?;
        p.paging.validate()
    };
    "account.get" => AccountGet(AccountKey), false, |_| Ok(());
    "account.create" => AccountCreate(AccountCreate), true, |p| {
        fund(&p.fund_code)?;
        name("name", &p.name)?;
        markets(&p.markets)?;
        opt_new_password("password", &p.password)
    };
    "account.update" => AccountUpdate(AccountUpdate), true, |p| {
        p.name.as_deref().map_or(Ok(()), |n| name("name", n))?;
        p.markets.as_deref().map_or(Ok(()), markets)?;
        match p.status {
            Some(AccountStatus::Closed) => Err(ParamError::field("an account is closed with account.close")),
            _ => Ok(()),
        }
    };
    "account.reset_password" => AccountResetPassword(AccountResetPassword), true, |p| opt_new_password("password", &p.password);
    "account.close" => AccountClose(AccountClose), true, |p| reason(&p.reason, false);
    "account.emergency_suspend" => AccountEmergencySuspend(EmergencySuspend), true, |p| reason(&p.reason, true);
    "bank.get" => BankGet(BankKey), false, |p| fund(&p.fund_code);
    "bank.adjust" => BankAdjust(BankAdjust), true, |p| {
        fund(&p.fund_code)?;
        field(p.asset.validate())?;
        if p.zeroing && p.kind == AdjustKind::Fund {
            return Err(ParamError::field("only a defund may be zeroing"));
        }
        field(p.asset.check_quantity(p.amount_minor, p.qty, p.zeroing))?;
        match p.kind {
            AdjustKind::Fund => check_cost(&p.asset, &p.cost)?,
            AdjustKind::Defund if p.cost.is_some() => return Err(ParamError::field("cost applies to a fund of shares only")),
            AdjustKind::Defund => {}
        }
        reason(&p.reason, true)
    };
    "bank.reverse" => BankReverse(BankReverse), true, |p| {
        uid("txn_uid", &p.txn_uid)?;
        reason(&p.reason, true)
    };
    "transfer.allocate" => TransferAllocate(TransferAllocate), true, |p| {
        field(p.asset.validate())?;
        field(p.asset.check_quantity(p.amount_minor, p.qty, false))?;
        check_transfer_cost_basis(&p.asset, p.cost_basis.as_deref())?;
        reason(&p.reason, false)
    };
    "transfer.recall" => TransferRecall(TransferRecall), true, |p| {
        field(p.asset.validate())?;
        field(p.asset.check_quantity(p.amount_minor, p.qty, p.zeroing))?;
        check_transfer_cost_basis(&p.asset, p.cost_basis.as_deref())?;
        reason(&p.reason, false)
    };
    "transfer.cancel" => TransferCancel(TransferCancel), true, |p| {
        uid("txn_uid", &p.txn_uid)?;
        reason(&p.reason, false)
    };
    "transfer.list" => TransferList(TransferList), false, |p| {
        opt_fund(&p.fund)?;
        p.paging.validate()
    };
    "ledger.list" => LedgerList(LedgerList), false, |p| {
        opt_fund(&p.fund)?;
        field(p.symbol.as_deref().map_or(Ok(()), |s| check::check_text("symbol", s, 16, false)))?;
        range(p.from_us, p.to_us)?;
        p.paging.validate()
    };
    "ledger.get" => LedgerGet(TxnKey), false, |p| uid("txn_uid", &p.txn_uid);
    "directory.status" => DirectoryStatus(NoParams), false, |_| Ok(());
    "directory.publish" => DirectoryPublish(DirectoryPublish), true, |p| reason(&p.reason, false);
    "directory.history" => DirectoryHistory(HistoryList), false, |p| p.paging.validate();
    "pnl.fund" => PnlFund(PnlFund), false, |p| opt_fund(&p.fund);
    "pnl.accounts" => PnlAccounts(PnlAccounts), false, |p| opt_fund(&p.fund);
    "pnl.account_detail" => PnlAccountDetail(PnlAccountDetail), false, |_| Ok(());
    "pnl.fund_board" => PnlFundBoard(PnlFundBoard), false, |p| fund(&p.fund);
    "pnl.fund_days" => PnlFundDays(PnlFundDays), false, PnlFundDays::check;
    "pnl.account_days" => PnlAccountDays(PnlAccountDays), false, PnlAccountDays::check;
    "store.status" => StoreStatus(NoParams), false, |_| Ok(());
    "store.unblock" => StoreUnblock(StoreUnblock), true, |p| reason(&p.reason, true);
    "audit.list" => AuditList(AuditList), false, |p| {
        opt_fund(&p.fund)?;
        field(p.op.as_deref().map_or(Ok(()), |s| check::check_text("op", s, 64, false)))?;
        range(p.from_us, p.to_us)?;
        p.paging.validate()
    };
    "calendar.status" => CalendarStatus(NoParams), false, |_| Ok(());
    "risk.list" => RiskList(RiskList), false, |p| {
        opt_fund(&p.fund)?;
        field(p.search.as_deref().map_or(Ok(()), |s| check::check_text("search", s, check::MAX_NAME_CHARS, false)))?;
        p.paging.validate()
    };
    "risk.get" => RiskGet(AccountKey), false, |_| Ok(());
    "risk.set_limit" => RiskSetLimit(RiskSetLimit), true, |p| {
        field(p.input.validate())?;
        reason(&p.reason, false)
    };
    "risk.set_levels" => RiskSetLevels(RiskSetLevels), true, |p| {
        if p.rows.is_empty() || p.rows.len() > MAX_RISK_ROWS {
            return Err(ParamError::field(format!("rows must hold 1-{MAX_RISK_ROWS} symbols, got {}", p.rows.len())));
        }
        for (i, r) in p.rows.iter().enumerate() {
            field(r.validate(p.market))?;
            if p.rows[..i].iter().any(|o| o.symbol == r.symbol) {
                return Err(ParamError::field(format!("rows repeat symbol {}", r.symbol)));
            }
        }
        reason(&p.reason, false)
    };
    "risk.reset" => RiskReset(RiskReset), true, |p| {
        p.check()?;
        reason(&p.reason, false)
    };
    "risk.history" => RiskHistory(RiskHistory), false, |p| {
        opt_fund(&p.fund)?;
        field(p.symbol.as_deref().map_or(Ok(()), |s| check::check_text("symbol", s, 16, false)))?;
        range(p.from_us, p.to_us)?;
        p.paging.validate()
    };
    "task.list" => TaskList(TaskList), false, |p| {
        opt_fund(&p.fund)?;
        field(p.symbol.as_deref().map_or(Ok(()), |s| check::check_text("symbol", s, 16, false)))?;
        field(p.search.as_deref().map_or(Ok(()), |s| check::check_text("search", s, check::MAX_NAME_CHARS, false)))?;
        if let (Some(f), Some(t)) = (p.deadline_from, p.deadline_to) {
            if f > t {
                return Err(ParamError::field(format!("deadline_from {f} is after deadline_to {t}")));
            }
        }
        p.paging.validate()
    };
    "task.get" => TaskGet(TaskGet), false, |_| Ok(());
    "task.create" => TaskCreate(TaskCreate), true, TaskCreate::check;
    "task.update" => TaskUpdate(TaskUpdate), true, TaskUpdate::check;
    "task.remove" => TaskRemove(TaskRemove), true, |p| {
        if p.rev == 0 {
            return Err(ParamError::field("rev must be at least 1"));
        }
        task_accounts("accounts", &p.accounts, false)?;
        opt_reason(&p.reason)
    };
    "task.history" => TaskHistory(TaskHistory), false, |p| {
        opt_fund(&p.fund)?;
        if let (Some(f), Some(a)) = (&p.fund, &p.account) {
            if a.fund_str() != f {
                return Err(ParamError::field(format!("account {a} is not of fund {f}")));
            }
        }
        range(p.from_us, p.to_us)?;
        p.paging.validate()
    };
    "instrument.days" => InstrumentDays(InstrumentDays), false, |p| instrument_market(p.market);
    "instrument.list" => InstrumentList(InstrumentList), false, InstrumentList::check;
    "quote.fetch_status" => QuoteFetchStatus(QuoteFetchParams), false, |p| only_cna(p.market, "fetch status");
    "announcement.list" => AnnouncementList(AnnouncementList), false, AnnouncementList::check;
}

/// Typed results of the read operations, for clients that decode `result` by operation.
pub type FundPage = Page<FundView>;
/// Page of users.
pub type UserPage = Page<UserView>;
/// Page of accounts.
pub type AccountPage = Page<AccountView>;
/// Page of transfers.
pub type TransferPage = Page<TransferView>;
/// Page of ledger events.
pub type LedgerPage = Page<LedgerEventRow>;
/// Page of publications.
pub type PublicationPage = Page<PublicationRow>;
/// Page of audit rows.
pub type AuditPage = Page<AuditRow>;
/// Result of `ledger.get`.
pub type LedgerTxn = LedgerTxnDetail;
/// Result of `bank.get`.
pub type Bank = BankView;
/// Result of `directory.status`.
pub type Directory = DirectoryStatus;
/// Result of `store.status` and `store.unblock`.
pub type Store = StoreStatusView;
/// Result of `calendar.status`.
pub type Calendar = crate::quote::admin::CalendarStatus;
/// Result of `risk.get`, `risk.set_limit`, `risk.set_levels` and `risk.reset`.
pub type Risk = RiskView;
/// Page of `risk.list`.
pub type RiskPage = Page<RiskSummary>;
/// Page of `risk.history`.
pub type RiskEventPage = Page<RiskEventRow>;
/// Result of `task.get`, `task.create`, `task.update` and `task.remove`.
pub type Task = TaskView;
/// Page of `task.list`.
pub type TaskPage = Page<TaskSummary>;
/// Page of `task.history` with `kind` `revisions`.
pub type TaskRevisionPage = Page<TaskRevisionRow>;
/// Page of `task.history` with `kind` `evals`.
pub type TaskEvalPage = Page<TaskEvalRow>;
/// Result of `instrument.days`.
pub type InstrumentDaysResult = InstrumentDaysView;
/// Result of `instrument.list`.
pub type InstrumentListResult = InstrumentListView;
/// Result of `quote.fetch_status`.
pub type QuoteFetch = crate::quote::admin::FetchStatus;
/// Page of `announcement.list`.
pub type AnnouncementPage = Page<crate::announce::AnnouncementView>;
