//! `kunlun-cli manager`: manager operations against kunlun-system, through the gateway (TLS) or
//! directly on the proxy host, with the `kunlun-manager-client` SDK.
//!
//! ```text
//! kunlun-cli manager [--addr 127.0.0.1:8888 [--backup-ports 8889,8890|none] --ca <pem> | --insecure-dev | --direct 127.0.0.1:7778]
//!                    [--user admin] [--password …] [--json] [--request-id <id>] <command>
//!
//! whoami                                              the session (session.info)
//! fund  list [--status active|closed] | get <code>
//! fund  create <code> <name> [--manager <username> [--manager-password <pw>] | --manager-id <id>]
//! fund  update <code> --version <n> [--name <name>] [--status active|closed]
//! user    list [--role admin|manager] [--status active|disabled] [--fund <code>] | get <id>
//! user    create <username> [--role manager|admin] [--display-name <text>] [--fund <code> ...] [--new-password <pw>]
//! user    update <id> --version <n> [--display-name <text>] [--status active|disabled]
//! user    reset-password <id> [--new-password <pw>] | assign <id> <fund> | unassign <id> <fund>
//! account list [--fund <code>] [--status active|suspended|closed] [--search <text>] | get <account>
//! account create <fund> <name> [--markets cna,fx] [--new-password <pw>]
//! account update <account> --version <n> [--name <name>] [--markets cna,fx] [--status active|suspended]
//! account reset-password <account> [--new-password <pw>] | close <account> --version <n> [--reason <text>]
//! account emergency-suspend <account> --reason <text>  (admin; also while kunlun-data is down)
//! bank  get <fund>
//! bank  fund <fund> (--ccy CNY --amount <minor> | --symbol 600519 --qty <n> --px <price> [--fee <x>] [--tax <x>] [--origin-day YYYYMMDD]) --reason <text>
//! bank  defund <fund> (--ccy CNY | --symbol 600519) (--amount <minor> | --qty <n> | --zeroing) --reason <text>
//! bank  reverse <txn_uid> --reason <text>                (admin: the opposite postings of a fund or defund)
//! transfer allocate <account> (--ccy CNY --amount <minor> | --symbol 600519 --qty <n> --cost-basis <px>) [--reason <text>]
//! transfer recall <account> (--ccy CNY | --symbol 600519 --cost-basis <px>) (--amount <minor> | --qty <n> | --zeroing) [--deny-partial] [--reason <text>]
//! transfer cancel <txn_uid> [--reason <text>] | list [--fund <code>] [--account <account>] [--kind …] [--state …]
//! ledger  list [--fund] [--account] [--kind] [--state] [--ccy] [--symbol] [--generation] | get <txn_uid>
//! pnl     fund [--fund <code>] [--market cna|fx] [--ccy CNY]   rows per fund and (market, currency)
//! pnl     accounts [--fund <code>] [--market cna|fx] [--ccy CNY] rows per account and (market, currency)
//! pnl     account-detail <account> [--market cna|fx] [--ccy CNY]  account rows, symbols, lots, cash
//! pnl     board <fund> [--market cna|fx] [--ccy CNY] [--all]  one fund today: fund rows, cash per currency, symbol rows
//! pnl     days <fund> [--market cna|fx] [--ccy CNY] [--from YYYYMMDD] [--to YYYYMMDD]  the fund's ended days, one row per day
//! pnl     account-days <account> [--market cna|fx] [--ccy CNY] [--from YYYYMMDD] [--to YYYYMMDD]  the account's ended days, one row per day
//! risk    list [--fund <code>] [--ccy CNY] [--market cna|fx] [--search <text>]  one row per account and currency
//! risk    get <account>                                   the day's limit per currency, the inventory levels per market
//! risk    set-limit <account> --ccy CNY (--pct 50 | --amount 500000.00) [--version <n>] [--reason <text>]
//! risk    set-level <account> --market cna|fx --symbol 600519 [--symbol …] [--lower -50%|<qty>|none] [--upper +50%|<qty>|none] [--version <n>] [--reason <text>]
//! risk    reset <account> ([--ccy CNY …] [--market cna|fx [--symbol 600519 …]] | --all) [--version <n>] [--reason <text>]
//! risk    history [--account <account>] [--fund <code>] [--ccy CNY] [--market cna|fx] [--symbol 600519]
//! task    list [--fund <code>] [--state open|closed|removed] [--status in_progress|achieved|missed] [--account <account>]
//!              [--market cna|fx] [--symbol 600519] [--search <text>] [--deadline-from YYYY-MM-DD] [--deadline-to YYYY-MM-DD] [--include-removed]
//! task    get <task_id> [--live] [--include-removed]       the task with its accounts (--live: their positions now)
//! task    create --fund <code> --market cna|fx --symbol 600519 [--name <text>] [--qty '>=20000'] [--value '>=30000000']
//!                [--avg-cost '<=1650'] --deadline YYYY-MM-DD --account <account> [--account …] [--note <text>] [--reason <text>]
//! task    update --task <task_id> [--rev <n>] [--market cna|fx] [--symbol <symbol>] [--name <text>] [--qty …] [--value …]
//!                [--avg-cost …] [--deadline YYYY-MM-DD] [--note <text>] [--add-account <account> …] [--remove-account <account> …] [--reason <text>]
//! task    remove --task <task_id> [--rev <n>] [--account <account> …] [--reason <text>]   (no --account: the whole task)
//! task    history [--task <task_id>] [--fund <code>] [--account <account>] [--kind revisions|evals]
//! calendar status                                         kunlun-quote's A-share trading calendar
//! instrument days                                         the days of the daily A-share instrument master (商品档)
//! instrument list [--day YYYYMMDD] [--rev <n>] [--cursor <code>] [--limit <n>] [--symbol <prefix>] [--all]
//!                                                         a day's instruments (default: the newest ready day)
//! quote   fetch-status [--market cna]                     how kunlun-quote fetches the bars (行情订阅, admin)
//! announcement list [--state all|current|scheduled|active|ended|expired]  the system announcements (系统公告), newest first
//! store   status
//! audit   list [--fund <code>] [--actor <user id>] [--op <name>]
//! ```
//!
//! The risk settings stay the account's from day to day until they are changed or reset: `--pct`
//! is a share of the pool's baseline cash (0–100, at most two decimals: `12.5` is 1250 basis
//! points), `--amount` a decimal amount of the currency; a level is a signed percentage of the
//! baseline position (`-50%`, `+20%`) or a signed quantity (`3000`; shares for A-shares,
//! base-currency units for FX), `none` (or `0`, `0%`) for no level on that side, and `--lower`
//! and `--upper` apply to every `--symbol` given. A write names the settings version it is based on;
//! without `--version` kunlun-cli reads the account's current one first (`risk.get`, noted as
//! `== risk account=… version=…`).
//!
//! A task goal is a direction and a value: `>=20000` (at least) or `<=1650` (at most); `≥` and `≤`
//! work too, and a value alone takes the usual direction (at least for `--qty` and `--value`, at
//! most for `--avg-cost`). `--qty` is a signed quantity (shares for A-shares, a whole number of lots
//! of 100), `--value` a decimal amount of the symbol's currency, `--avg-cost` a price with at most
//! the symbol's decimals. An update that gives any goal replaces every goal of the task with the
//! goals given; an empty `--name` or `--note` clears it. A task write names the revision it is
//! based on; without `--rev` kunlun-cli reads the task first (`task.get`, noted as
//! `== task task_id=… rev=…`).
//!
//! A transfer of shares names its cost basis (成本计价, `--cost-basis`): a price per share in the
//! trading currency, without fee or tax, above 0 with at most four decimals (checked before the
//! call is sent, as kunlun-system checks it); a transfer of cash takes none. The account opens
//! allocated shares and closes recalled shares at the cost basis, the bank takes recalled shares
//! back at it, and the difference between the cost basis of an allocation and the cost of the bank
//! batches it draws on (fees and taxes included) is the fund's bank transfer PnL. `transfer list`
//! shows `BASIS` (the cost basis) and `TRANSFER_PNL` (the bank transfer PnL once the transfer
//! applied; 0 for a recall), `ledger list` the `TRANSFER_PNL` of the event that booked it, a
//! transfer result and `ledger get` the `basis_px` of the transaction and the `transfer_pnl` of its
//! state, and `pnl fund` the fund's `TRANSFER_PNL_DAY` and `TRANSFER_PNL_CUM` on its A-share CNY
//! row (`-` elsewhere and from a kunlun-system that does not report them).
//!
//! `instrument list` prints one page (up to 2,000 rows); `--all` reads every page of the day, held
//! to the first page's revision (a page answered `changed` starts the reading again once), and
//! `--symbol` keeps the codes starting with the prefix (reading every page). The table shows
//! the code and the name in their own columns, the board, status, flags and limit source by name.
//!
//! `quote fetch-status` prints kunlun-quote's fetch status: the overview (`settings`, `capacity`,
//! the running `round`, the `next_round`, `today`, and `revise`: the after-close revision of the
//! day's Shanghai bars by the exchange, its `state`, the bars `changed`, `relabeled` and
//! `inserted`, and the symbols still `failed`), then the finished rounds of the current and the
//! previous trading day (`USE` is the time the round's requests needed over the round budget), the
//! sources of the chain in `RANK` order (0 the primary, then the fallbacks: `tencent`, `eastmoney`,
//! `sina`, ...) with their breakers and durations, and every symbol with its `TIER` (1 is fetched
//! first; `-` while inactive) and `REASONS`: its subscribers (`order-cna`, `position`, `gateway`,
//! …), `watchlist`, and `linger` while it is kept after its last subscriber left. A next fetch
//! marked `~` is a projection beyond the running round.
//!
//! `announcement list` shows the system announcements kunlun-system keeps (created on its host with
//! `kunlun-system announce`; nothing is created or ended from here): number, code, category, severity,
//! audience, state, window, the English text, who created it and how it ended. While a command runs,
//! an `announcement` event prints as `== announcement #17 A1001 [maintenance/warning] state=active`.
//!
//! Lists take `--cursor` and `--limit`. The username comes from `--user`, then
//! `KUNLUN_MANAGER_USER`, then `admin`; the password from `--password`, then
//! `KUNLUN_MANAGER_PASSWORD`, then one line of standard input. A password left out of a create or
//! a reset makes kunlun-system generate a one-time password, printed once.
//!
//! The result goes to standard output: a table (lists and PnL) or `key: value` lines, or with
//! `--json` the result JSON. Cash amounts are minor units of the currency (`--amount 1000000000`
//! is 10,000,000.00 CNY); prices, fees and taxes are decimal strings. PnL figures are decimal
//! amounts of each row's own currency, one row per (market, currency), never converted; they come
//! from kunlun-position (E6102 while it does not answer). The symbol rows of `pnl account-detail`
//! show the established cost `AVG_COST` and the round of the position: `LC`, the liquidation cost
//! of the running round, `SINCE`, the trading day it started (0 for a position held before
//! tracking started, `-` while flat), and `ENDED_LC`, the liquidation cost of a round that ended on
//! the day; a cost the row does not have (a flat position, a round that closed nothing, no round
//! ended) shows `0`. The rows of `pnl fund` and `pnl accounts`, and the account and symbol rows of
//! `pnl account-detail`, show the drawdown of the node's P&L to date (`cum_realized +
//! unrealized`; a symbol row's running round, an account's or a fund's series since its first
//! close) as kunlun-position reads it at the row's mark (`PnlRow::drawdown_shown`, the figures
//! the manager-app shows): `MDD` the max drawdown amount, `MDD_PCT` it over the row's
//! `mdd_capital` (the deposits of the account, or of the fund's accounts; `-` without deposits above
//! zero), `RF` the recovery factor (the window's P&L over `MDD`, `0.00` when `MDD_PCT` shows
//! `0.00%`), and `DD_SINCE` the day the window started. A flat position whose round ended on the
//! day shows `0`, `0.00%`, `0.00`; a row without a window (not measured yet, or from a
//! kunlun-position without drawdowns) shows `-`.
//!
//! `pnl board` (`pnl.fund_board`) prints one fund in one market (`--market`, default `cna`) as
//! kunlun-position reads it at the call: its fund rows with the columns of `pnl fund` and the day's summary
//! (`CASH`, `INTRADAY_REALIZED`, `INTRADAY_UNREALIZED`, `SESSION`), the cash of its accounts added
//! up per currency (`CCY ACCOUNTS TRANSFERS FLOWS CASH`), and its symbol rows with the columns of
//! `pnl account-detail` and their `ACCOUNT`: the active tracks (a quantity, a fill, a fee or a tax
//! on the day, or a round that ended on it), every track with `--all`. `pnl days`
//! (`pnl.fund_days`) prints one row per ended calendar day of the fund in the market and currency
//! (`--ccy`, CNY by default in the A-share market), weekends and holidays included (`SESSION` `0`),
//! within at most three years (`--from` defaults to three years before `--to`, `--to` to the day
//! before today): `DAY SESSION REV ACCOUNTS CARRY TRADING DAY_NET REALIZED UNREALIZED MARKET_VALUE
//! CUM_REALIZED INTRADAY_REALIZED INTRADAY_UNREALIZED TRANSFERS FLOWS CASH MDD MDD_CAPITAL
//! TRANSFER_PNL_DAY TRANSFER_PNL_CUM DERIVED`, `-` where a day has no value; `DERIVED` names the
//! parts of a day without a day summary that were worked out (`market_value`, `intraday`, `flows`,
//! `transfers`) and the checks they failed (`cash_mismatch`, `transfers_mismatch`). When a day is
//! derived, a `check:` table follows: each account's derived flows and ledger transfers next to
//! kunlun-position's cash of today. `pnl account-days` (`pnl.account_days`) prints the days of one
//! account the same way, from the account's own rows, with the same options and columns (`ACCOUNTS`,
//! `TRANSFER_PNL_DAY` and `TRANSFER_PNL_CUM` show `-`: the bank transfer PnL belongs to the fund),
//! `account=` in its `== days=…` line, and a `check:` table of that account alone. Notes go to
//! standard error:
//! `==` for the connection and the store mode, `..`
//! for a write waiting in the retry queue (E6100 while kunlun-data is down: the write is sent
//! again with the same request id for up to `KUNLUN_MANAGER_RETRY_MAX_MS`, ten minutes by
//! default), `!!` for the error that ended the command.
//!
//! Exit codes: 0 success, 1 the operation failed, 2 connection or login failure.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::instrument::{Board, Flags, InstrumentStatus, LimitSource};
use kunlun_common::manager::check::check_cost_basis;
use kunlun_common::manager::model::{
    AccountStatus, Asset, CostLot, FundStatus, InstrumentListView, PartialPolicy, Role, TransferKind, TransferState,
    UserStatus,
};
use kunlun_common::manager::ops::{
    AccountClose, AccountCreate, AccountKey, AccountList, AccountResetPassword, AccountUpdate, AdjustKind,
    AnnouncementList, AnnouncementListState, AuditList, BankAdjust, BankKey, BankReverse, EmergencySuspend,
    FirstManager, FundCreate, FundKey, FundList, FundUpdate, InstrumentDays, InstrumentList, LedgerList, NoParams, Op,
    Paging, PnlAccountDays, PnlAccountDetail, PnlAccounts, PnlFilter, PnlFund, PnlFundBoard, PnlFundDays,
    QuoteFetchParams, RiskHistory, RiskList, RiskReset, RiskSetLevels, RiskSetLimit, TaskCreate, TaskGet, TaskHistory,
    TaskHistoryKind, TaskList, TaskRemove, TaskUpdate, TransferAllocate, TransferCancel, TransferList, TransferRecall,
    TxnKey, UserCreate, UserFund, UserKey, UserList, UserResetPassword, UserUpdate,
};
use kunlun_common::manager::{Call, EventBody, Secret};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::admin::PnlRow;
use kunlun_common::position::{bp_pct_text, centi_text, Amount, Ccy};
use kunlun_common::risk::{LevelBound, LevelRow, LimitInput, BP_WHOLE};
use kunlun_common::task::{Goal, GoalCmp, GoalKind, GoalValue, TaskDay, TaskGoals, TaskState, TaskStatus};
use kunlun_manager_client::{
    new_request_id, parse_backup_ports, Endpoint, EntryState, Error, ManagerClient, ManagerEvent, TrustAnchor,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::render::bp_text;
use crate::EXIT_LOGIN_FAILED;

/// `kunlun-cli manager` arguments.
#[derive(Debug, Args)]
pub struct ManagerArgs {
    /// gateway address, host:port; the host is the TLS name and must be in the gateway certificate
    #[arg(long, default_value = "127.0.0.1:8888")]
    pub addr: String,
    /// backup ports of the gateway on the host of --addr, comma-separated (at most 4), tried in order while --addr cannot be connected to; none for no backup port [default: 8889,8890]
    #[arg(long, value_name = "LIST|none", conflicts_with = "direct")]
    pub backup_ports: Option<String>,
    /// kunlun-system's manager listener (plain TCP, from the proxy host only) instead of the gateway
    #[arg(long, conflicts_with_all = ["ca", "insecure_dev"])]
    pub direct: Option<String>,
    /// trusted CA certificate PEM of the gateway (e.g. logs/gateway-dev-ca.pem)
    #[arg(long)]
    pub ca: Option<PathBuf>,
    /// do not verify the gateway certificate (local development only)
    #[arg(long)]
    pub insecure_dev: bool,
    /// username (falls back to KUNLUN_MANAGER_USER, then admin)
    #[arg(long)]
    pub user: Option<String>,
    /// password (falls back to KUNLUN_MANAGER_PASSWORD, then standard input)
    #[arg(long)]
    pub password: Option<String>,
    /// print the result JSON instead of a table
    #[arg(long)]
    pub json: bool,
    /// idempotency key of a write (default: a new one); the same key again returns the original result
    #[arg(long)]
    pub request_id: Option<String>,
    /// the operation
    #[command(subcommand)]
    pub command: ManagerCommand,
}

/// Paging of a list.
#[derive(Debug, Clone, Args)]
pub struct PageArgs {
    /// cursor from the previous page (next_cursor)
    #[arg(long)]
    pub cursor: Option<String>,
    /// rows per page (1-200)
    #[arg(long)]
    pub limit: Option<u32>,
}

impl PageArgs {
    fn paging(&self) -> Paging {
        Paging {
            cursor: self.cursor.clone(),
            limit: self.limit,
        }
    }
}

/// A manager command.
#[derive(Debug, Subcommand)]
pub enum ManagerCommand {
    /// show the session (session.info)
    Whoami,
    /// funds
    #[command(subcommand)]
    Fund(FundCommand),
    /// manager-app users (admin)
    #[command(subcommand)]
    User(UserCommand),
    /// client accounts
    #[command(subcommand)]
    Account(AccountCommand),
    /// fund banks
    #[command(subcommand)]
    Bank(BankCommand),
    /// allocations and recalls between a bank and its accounts
    #[command(subcommand)]
    Transfer(TransferCommand),
    /// the ledger of the fund banks
    #[command(subcommand)]
    Ledger(LedgerCommand),
    /// PnL of the funds and accounts, from kunlun-position
    #[command(subcommand)]
    Pnl(PnlCommand),
    /// the day's trading limits and inventory levels of the accounts
    #[command(subcommand)]
    Risk(RiskCommand),
    /// tasks: goals in one symbol by a deadline, judged every day for each account
    #[command(subcommand)]
    Task(TaskCommand),
    /// kunlun-quote's A-share trading calendar
    #[command(subcommand)]
    Calendar(CalendarCommand),
    /// the daily A-share instrument master (商品档)
    #[command(subcommand)]
    Instrument(InstrumentCommand),
    /// kunlun-quote's bar fetching (行情订阅, admin)
    #[command(subcommand)]
    Quote(QuoteCommand),
    /// the system announcements (系统公告), read only
    #[command(subcommand)]
    Announcement(AnnouncementCommand),
    /// the system store (admin)
    #[command(subcommand)]
    Store(StoreCommand),
    /// the audit trail
    #[command(subcommand)]
    Audit(AuditCommand),
}

/// `fund …`
#[derive(Debug, Subcommand)]
pub enum FundCommand {
    /// list funds
    List {
        /// only this status (active, closed)
        #[arg(long, value_parser = serde_arg::<FundStatus>)]
        status: Option<FundStatus>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// one fund
    Get {
        /// fund code
        code: String,
    },
    /// create a fund (admin)
    Create {
        /// new fund code: four uppercase letters or digits
        code: String,
        /// name
        name: String,
        /// username of a new first manager
        #[arg(long, conflicts_with = "manager_id")]
        manager: Option<String>,
        /// password of the new first manager (default: a one-time password)
        #[arg(long, requires = "manager")]
        manager_password: Option<String>,
        /// user id of an existing manager to assign
        #[arg(long)]
        manager_id: Option<u64>,
    },
    /// change a fund (admin; a manager may rename its funds)
    Update {
        /// fund code
        code: String,
        /// the version the change is based on
        #[arg(long)]
        version: u64,
        /// new name
        #[arg(long)]
        name: Option<String>,
        /// new status (active, closed)
        #[arg(long, value_parser = serde_arg::<FundStatus>)]
        status: Option<FundStatus>,
    },
}

/// `user …`
#[derive(Debug, Subcommand)]
pub enum UserCommand {
    /// list users
    List {
        /// only this role (admin, manager)
        #[arg(long, value_parser = serde_arg::<Role>)]
        role: Option<Role>,
        /// only this status (active, disabled)
        #[arg(long, value_parser = serde_arg::<UserStatus>)]
        status: Option<UserStatus>,
        /// only users assigned to this fund
        #[arg(long)]
        fund: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// one user
    Get {
        /// user id
        id: u64,
    },
    /// create a user
    Create {
        /// username
        username: String,
        /// role (manager, admin)
        #[arg(long, default_value = "manager", value_parser = serde_arg::<Role>)]
        role: Role,
        /// display name
        #[arg(long, default_value = "")]
        display_name: String,
        /// fund assigned to a manager (repeatable)
        #[arg(long = "fund")]
        funds: Vec<String>,
        /// password (default: a one-time password)
        #[arg(long)]
        new_password: Option<String>,
    },
    /// change a user
    Update {
        /// user id
        id: u64,
        /// the version the change is based on
        #[arg(long)]
        version: u64,
        /// new display name
        #[arg(long)]
        display_name: Option<String>,
        /// new status (active, disabled)
        #[arg(long, value_parser = serde_arg::<UserStatus>)]
        status: Option<UserStatus>,
    },
    /// set a new password (the user changes it at the next login)
    ResetPassword {
        /// user id
        id: u64,
        /// password (default: a one-time password)
        #[arg(long)]
        new_password: Option<String>,
    },
    /// assign a fund to a manager
    Assign {
        /// user id
        id: u64,
        /// fund code
        fund: String,
    },
    /// take a fund from a manager
    Unassign {
        /// user id
        id: u64,
        /// fund code
        fund: String,
    },
}

/// `account …`
#[derive(Debug, Subcommand)]
pub enum AccountCommand {
    /// list accounts
    List {
        /// only this fund
        #[arg(long)]
        fund: Option<String>,
        /// only this status (active, suspended, closed)
        #[arg(long, value_parser = serde_arg::<AccountStatus>)]
        status: Option<AccountStatus>,
        /// account number prefix or part of the name
        #[arg(long)]
        search: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// one account
    Get {
        /// account (4-character fund code + 7 digits)
        account: FullAccount,
    },
    /// open an account; kunlun-system assigns the number
    Create {
        /// fund code
        fund: String,
        /// name
        name: String,
        /// markets the account may trade, comma separated (cna, fx)
        #[arg(long, value_delimiter = ',')]
        markets: Vec<Market>,
        /// password (default: a one-time password)
        #[arg(long)]
        new_password: Option<String>,
    },
    /// change an account
    Update {
        /// account
        account: FullAccount,
        /// the version the change is based on
        #[arg(long)]
        version: u64,
        /// new name
        #[arg(long)]
        name: Option<String>,
        /// new markets, comma separated
        #[arg(long, value_delimiter = ',')]
        markets: Option<Vec<Market>>,
        /// new status (active, suspended)
        #[arg(long, value_parser = serde_arg::<AccountStatus>)]
        status: Option<AccountStatus>,
    },
    /// set a new password
    ResetPassword {
        /// account
        account: FullAccount,
        /// password (default: a one-time password)
        #[arg(long)]
        new_password: Option<String>,
    },
    /// close an account without cash or shares
    Close {
        /// account
        account: FullAccount,
        /// the version the change is based on
        #[arg(long)]
        version: u64,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// suspend an active account at once (admin); while kunlun-data is down it is pushed to the
    /// trading services from kunlun-system's emergency journal and written to the database later
    EmergencySuspend {
        /// account
        account: FullAccount,
        /// reason (required)
        #[arg(long)]
        reason: String,
    },
}

/// The asset of a bank or transfer command: cash of a currency or shares of an A-share symbol.
#[derive(Debug, Clone, Args)]
#[group(required = true, multiple = false)]
pub struct AssetArgs {
    /// cash of this currency (CNY, USD, …)
    #[arg(long)]
    pub ccy: Option<Ccy>,
    /// shares of this A-share symbol
    #[arg(long)]
    pub symbol: Option<String>,
}

impl AssetArgs {
    fn asset(&self) -> Asset {
        match (&self.ccy, &self.symbol) {
            (Some(c), _) => Asset::cash(*c),
            (None, Some(s)) => Asset::stock(s.clone()),
            (None, None) => Asset::cash(Ccy::CNY),
        }
    }
}

/// `bank …`
#[derive(Debug, Subcommand)]
pub enum BankCommand {
    /// the bank of a fund: cash per currency, share batches
    Get {
        /// fund code
        fund: String,
    },
    /// inject cash or shares from outside (admin)
    Fund {
        /// fund code
        fund: String,
        #[command(flatten)]
        asset: AssetArgs,
        /// cash in minor units
        #[arg(long, requires = "ccy", conflicts_with = "qty")]
        amount: Option<i64>,
        /// shares
        #[arg(long, requires = "symbol")]
        qty: Option<i64>,
        /// cost price per share
        #[arg(long, requires = "symbol")]
        px: Option<String>,
        /// fee of the batch
        #[arg(long, default_value = "0")]
        fee: String,
        /// tax of the batch
        #[arg(long, default_value = "0")]
        tax: String,
        /// acquisition day (YYYYMMDD; default the trading day before today)
        #[arg(long)]
        origin_day: Option<u32>,
        /// reason (required)
        #[arg(long)]
        reason: String,
    },
    /// take cash or shares out of the free bank (admin)
    Defund {
        /// fund code
        fund: String,
        #[command(flatten)]
        asset: AssetArgs,
        /// cash in minor units
        #[arg(long, conflicts_with_all = ["qty", "zeroing"])]
        amount: Option<i64>,
        /// shares
        #[arg(long, conflicts_with = "zeroing")]
        qty: Option<i64>,
        /// everything free
        #[arg(long)]
        zeroing: bool,
        /// reason (required)
        #[arg(long)]
        reason: String,
    },
    /// correct a fund or defund with the opposite postings (admin)
    Reverse {
        /// transaction
        txn_uid: String,
        /// reason (required)
        #[arg(long)]
        reason: String,
    },
}

/// `transfer …`
#[derive(Debug, Subcommand)]
pub enum TransferCommand {
    /// bank → account, effective with the next publication (shares only before the cutoff)
    Allocate {
        /// account
        account: FullAccount,
        #[command(flatten)]
        asset: AssetArgs,
        /// cash in minor units
        #[arg(long, conflicts_with = "qty")]
        amount: Option<i64>,
        /// shares
        #[arg(long)]
        qty: Option<i64>,
        /// cost basis (成本计价) per share, required for shares: above 0 with at most 4 decimals,
        /// without fee or tax; the account opens the shares at it, and the difference to the cost
        /// of the bank batches is the fund's bank transfer PnL
        #[arg(long, value_name = "PX", value_parser = cost_basis_arg, required_unless_present = "ccy", conflicts_with = "ccy")]
        cost_basis: Option<String>,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// account → bank; position decides at the next publication how much can be taken back
    Recall {
        /// account
        account: FullAccount,
        #[command(flatten)]
        asset: AssetArgs,
        /// cash in minor units
        #[arg(long, conflicts_with_all = ["qty", "zeroing"])]
        amount: Option<i64>,
        /// shares
        #[arg(long, conflicts_with = "zeroing")]
        qty: Option<i64>,
        /// everything recallable
        #[arg(long)]
        zeroing: bool,
        /// take back nothing when the account holds less than requested
        #[arg(long)]
        deny_partial: bool,
        /// cost basis (成本计价) per share, required for shares (with --zeroing too): above 0 with at
        /// most 4 decimals, without fee or tax; the account closes the shares at it and the bank
        /// takes them back at it
        #[arg(long, value_name = "PX", value_parser = cost_basis_arg, required_unless_present = "ccy", conflicts_with = "ccy")]
        cost_basis: Option<String>,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// cancel a pending transfer no publication carried yet
    Cancel {
        /// transaction
        txn_uid: String,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// transfers, newest first
    List {
        /// only this fund
        #[arg(long)]
        fund: Option<String>,
        /// only this account
        #[arg(long)]
        account: Option<FullAccount>,
        /// only this kind (fund, defund, allocate, recall, reverse)
        #[arg(long, value_parser = serde_arg::<TransferKind>)]
        kind: Option<TransferKind>,
        /// only this state (pending, effective, partial, rejected, cancelled)
        #[arg(long, value_parser = serde_arg::<TransferState>)]
        state: Option<TransferState>,
        #[command(flatten)]
        page: PageArgs,
    },
}

/// `ledger …`
#[derive(Debug, Subcommand)]
pub enum LedgerCommand {
    /// ledger events, newest first
    List {
        /// only this fund
        #[arg(long)]
        fund: Option<String>,
        /// only this account
        #[arg(long)]
        account: Option<FullAccount>,
        /// only this transaction kind
        #[arg(long, value_parser = serde_arg::<TransferKind>)]
        kind: Option<TransferKind>,
        /// only events leading to this state
        #[arg(long, value_parser = serde_arg::<TransferState>)]
        state: Option<TransferState>,
        /// only this currency
        #[arg(long)]
        ccy: Option<Ccy>,
        /// only this symbol
        #[arg(long)]
        symbol: Option<String>,
        /// only this publication
        #[arg(long)]
        generation: Option<u64>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// one transaction with its events, postings and lot movements
    Get {
        /// transaction
        txn_uid: String,
    },
}

/// Market and currency filters of a PnL command.
#[derive(Debug, Clone, Args)]
pub struct PnlFilterArgs {
    /// only this market (cna, fx)
    #[arg(long)]
    pub market: Option<Market>,
    /// only this currency (CNY, USD, …)
    #[arg(long)]
    pub ccy: Option<Ccy>,
}

impl PnlFilterArgs {
    fn filter(&self) -> PnlFilter {
        PnlFilter {
            market: self.market,
            ccy: self.ccy,
        }
    }
}

/// `pnl …`
#[derive(Debug, Subcommand)]
pub enum PnlCommand {
    /// one row per fund and (market, currency): every fund the user reaches, or one
    Fund {
        /// only this fund
        #[arg(long)]
        fund: Option<String>,
        #[command(flatten)]
        filter: PnlFilterArgs,
    },
    /// one row per account and (market, currency)
    Accounts {
        /// only the accounts of this fund
        #[arg(long)]
        fund: Option<String>,
        #[command(flatten)]
        filter: PnlFilterArgs,
    },
    /// one account: its rows, its symbols, its lots and its cash
    AccountDetail {
        /// account
        account: FullAccount,
        #[command(flatten)]
        filter: PnlFilterArgs,
    },
    /// one fund in one market, today: its fund rows, the cash of its accounts per currency, its symbol rows (pnl.fund_board)
    Board {
        /// fund
        fund: String,
        /// market (cna, fx)
        #[arg(long, default_value = "cna")]
        market: Market,
        /// only this currency (CNY, USD, …)
        #[arg(long)]
        ccy: Option<Ccy>,
        /// every track of the fund, flat ones without activity on the day included
        #[arg(long)]
        all: bool,
    },
    /// the ended days of one fund in one market and currency, one row per calendar day (pnl.fund_days)
    Days {
        /// fund
        fund: String,
        /// market (cna, fx)
        #[arg(long, default_value = "cna")]
        market: Market,
        /// currency (default CNY in the A-share market; required in the FX market)
        #[arg(long)]
        ccy: Option<Ccy>,
        /// first day, YYYYMMDD (default: three years before --to)
        #[arg(long)]
        from: Option<u32>,
        /// last day, YYYYMMDD (default: the day before today)
        #[arg(long)]
        to: Option<u32>,
    },
    /// the ended days of one account in one market and currency, one row per calendar day (pnl.account_days)
    AccountDays {
        /// account
        account: FullAccount,
        /// market (cna, fx)
        #[arg(long, default_value = "cna")]
        market: Market,
        /// currency (default CNY in the A-share market; required in the FX market)
        #[arg(long)]
        ccy: Option<Ccy>,
        /// first day, YYYYMMDD (default: three years before --to)
        #[arg(long)]
        from: Option<u32>,
        /// last day, YYYYMMDD (default: the day before today)
        #[arg(long)]
        to: Option<u32>,
    },
}

/// `risk …`
#[derive(Debug, Subcommand)]
pub enum RiskCommand {
    /// risk settings of the accounts: one row per account and currency
    List {
        /// only accounts of this fund
        #[arg(long)]
        fund: Option<String>,
        /// only accounts with a pool of this currency (CNY, USD, …)
        #[arg(long)]
        ccy: Option<Ccy>,
        /// only accounts that may trade this market (cna, fx)
        #[arg(long)]
        market: Option<Market>,
        /// account number prefix or part of the name
        #[arg(long)]
        search: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// one account: the day's limit per currency and the inventory levels per market
    Get {
        /// account
        account: FullAccount,
    },
    /// set the day's trading limit of one currency
    #[command(group(clap::ArgGroup::new("limit").required(true).args(["pct", "amount"])))]
    SetLimit {
        /// account
        account: FullAccount,
        /// currency of the pool (CNY, USD, …)
        #[arg(long)]
        ccy: Ccy,
        /// share of the baseline cash in percent, 0-100 with at most two decimals (12.5 is 12.5 %)
        #[arg(long, value_parser = limit_pct_arg)]
        pct: Option<u32>,
        /// amount of the currency (decimal, e.g. 500000.00)
        #[arg(long, value_parser = limit_amount_arg)]
        amount: Option<Amount>,
        /// the settings version the change is based on (default: read with risk.get)
        #[arg(long)]
        version: Option<u64>,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// set the inventory levels of symbols of one market (one version for all of them)
    #[command(group(clap::ArgGroup::new("levels").required(true).multiple(true).args(["lower", "upper"])))]
    SetLevel {
        /// account
        account: FullAccount,
        /// market of the symbols (cna, fx)
        #[arg(long)]
        market: Market,
        /// symbol (repeatable; the levels apply to each)
        #[arg(long = "symbol", required = true)]
        symbols: Vec<String>,
        /// lower level: a signed percentage of the baseline position (-50%), a quantity (1000), or none
        #[arg(long, allow_hyphen_values = true, value_parser = level_arg)]
        lower: Option<LevelBound>,
        /// upper level: a signed percentage of the baseline position (+50%), a quantity (3000), or none
        #[arg(long, allow_hyphen_values = true, value_parser = level_arg)]
        upper: Option<LevelBound>,
        /// the settings version the change is based on (default: read with risk.get)
        #[arg(long)]
        version: Option<u64>,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// set limits or levels back to the defaults
    #[command(group(clap::ArgGroup::new("what").required(true).multiple(true).args(["ccys", "market", "all"])))]
    Reset {
        /// account
        account: FullAccount,
        /// currency whose limit resets (repeatable)
        #[arg(long = "ccy")]
        ccys: Vec<Ccy>,
        /// market whose levels reset (every symbol of it without --symbol)
        #[arg(long)]
        market: Option<Market>,
        /// symbol of the market whose levels reset (repeatable)
        #[arg(long = "symbol", requires = "market")]
        symbols: Vec<String>,
        /// every limit and every level
        #[arg(long, conflicts_with_all = ["ccys", "market", "symbols"])]
        all: bool,
        /// the settings version the change is based on (default: read with risk.get)
        #[arg(long)]
        version: Option<u64>,
        /// reason
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// changes of the risk settings, newest first
    History {
        /// only this account
        #[arg(long)]
        account: Option<FullAccount>,
        /// only this fund
        #[arg(long)]
        fund: Option<String>,
        /// only limits of this currency
        #[arg(long)]
        ccy: Option<Ccy>,
        /// only levels of this market
        #[arg(long)]
        market: Option<Market>,
        /// only levels of this symbol
        #[arg(long)]
        symbol: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
}

/// The goals of a task command: up to one of each kind.
#[derive(Debug, Clone, Default, Args)]
pub struct GoalArgs {
    /// quantity goal: >=20000, <=0, or a value alone (at least)
    #[arg(long, allow_hyphen_values = true, value_parser = goal_arg::<i64>)]
    pub qty: Option<(Option<GoalCmp>, i64)>,
    /// market value goal in the symbol's currency: >=30000000, or a value alone (at least)
    #[arg(long, allow_hyphen_values = true, value_parser = goal_arg::<Amount>)]
    pub value: Option<(Option<GoalCmp>, Amount)>,
    /// average cost goal: <=1650.00, or a value alone (at most)
    #[arg(long, allow_hyphen_values = true, value_parser = goal_arg::<Price>)]
    pub avg_cost: Option<(Option<GoalCmp>, Price)>,
}

impl GoalArgs {
    /// The goals given; `None` when none is.
    fn goals(&self) -> Option<TaskGoals> {
        let goal = |kind: GoalKind, cmp: Option<GoalCmp>| cmp.unwrap_or(kind.default_cmp());
        let g = TaskGoals {
            qty: self.qty.map(|(c, v)| Goal::new(goal(GoalKind::Qty, c), v)),
            value: self.value.map(|(c, v)| Goal::new(goal(GoalKind::Value, c), v)),
            avg_cost: self.avg_cost.map(|(c, v)| Goal::new(goal(GoalKind::AvgCost, c), v)),
        };
        if g.is_empty() {
            None
        } else {
            Some(g)
        }
    }
}

/// `task …`
#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// tasks, nearest deadline first
    List {
        /// only tasks of this fund
        #[arg(long)]
        fund: Option<String>,
        /// only tasks in this state (open, closed, removed)
        #[arg(long, value_parser = serde_arg::<TaskState>)]
        state: Option<TaskState>,
        /// only tasks with an account of this status (in_progress, achieved, missed)
        #[arg(long, value_parser = serde_arg::<TaskStatus>)]
        status: Option<TaskStatus>,
        /// only tasks of this account
        #[arg(long)]
        account: Option<FullAccount>,
        /// only tasks of this market (cna, fx)
        #[arg(long)]
        market: Option<Market>,
        /// only tasks of this symbol
        #[arg(long)]
        symbol: Option<String>,
        /// part of the symbol, the symbol name or an account number
        #[arg(long)]
        search: Option<String>,
        /// only deadlines on or after this day (YYYY-MM-DD)
        #[arg(long)]
        deadline_from: Option<TaskDay>,
        /// only deadlines on or before this day (YYYY-MM-DD)
        #[arg(long)]
        deadline_to: Option<TaskDay>,
        /// also removed tasks
        #[arg(long)]
        include_removed: bool,
        #[command(flatten)]
        page: PageArgs,
    },
    /// one task with its accounts
    Get {
        /// task
        task_id: u64,
        /// also every account's position now, from kunlun-position
        #[arg(long)]
        live: bool,
        /// also the accounts removed from the task
        #[arg(long)]
        include_removed: bool,
    },
    /// a task of one fund for some of its accounts
    #[command(group(clap::ArgGroup::new("goal").required(true).multiple(true).args(["qty", "value", "avg_cost"])))]
    Create {
        /// fund
        #[arg(long)]
        fund: String,
        /// market (cna, fx)
        #[arg(long)]
        market: Market,
        /// symbol
        #[arg(long)]
        symbol: String,
        /// name of the symbol
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        goals: GoalArgs,
        /// last day, Asia/Shanghai (YYYY-MM-DD, inclusive)
        #[arg(long)]
        deadline: TaskDay,
        /// account of the fund (repeatable)
        #[arg(long = "account", required = true)]
        accounts: Vec<FullAccount>,
        /// note
        #[arg(long)]
        note: Option<String>,
        /// reason
        #[arg(long)]
        reason: Option<String>,
    },
    /// change a task as one new revision (goals given replace every goal)
    Update {
        /// task
        #[arg(long)]
        task: u64,
        /// the revision the change is based on (default: read with task.get)
        #[arg(long)]
        rev: Option<u32>,
        /// new market (cna, fx)
        #[arg(long)]
        market: Option<Market>,
        /// new symbol
        #[arg(long)]
        symbol: Option<String>,
        /// new symbol name; empty clears it
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        goals: GoalArgs,
        /// new deadline (YYYY-MM-DD)
        #[arg(long)]
        deadline: Option<TaskDay>,
        /// new note; empty clears it
        #[arg(long)]
        note: Option<String>,
        /// account of the fund to add (repeatable)
        #[arg(long = "add-account")]
        add_accounts: Vec<FullAccount>,
        /// account to remove from the task (repeatable)
        #[arg(long = "remove-account")]
        remove_accounts: Vec<FullAccount>,
        /// reason
        #[arg(long)]
        reason: Option<String>,
    },
    /// remove some accounts from a task, or the whole task
    Remove {
        /// task
        #[arg(long)]
        task: u64,
        /// the revision the change is based on (default: read with task.get)
        #[arg(long)]
        rev: Option<u32>,
        /// account to remove (repeatable; none: the whole task)
        #[arg(long = "account")]
        accounts: Vec<FullAccount>,
        /// reason
        #[arg(long)]
        reason: Option<String>,
    },
    /// revisions or daily judgements of tasks, newest first
    History {
        /// only this task
        #[arg(long)]
        task: Option<u64>,
        /// only tasks of this fund
        #[arg(long)]
        fund: Option<String>,
        /// only rows of this account
        #[arg(long)]
        account: Option<FullAccount>,
        /// revisions or evals (the daily judgements)
        #[arg(long, default_value = "revisions", value_parser = serde_arg::<TaskHistoryKind>)]
        kind: TaskHistoryKind,
        #[command(flatten)]
        page: PageArgs,
    },
}

/// `calendar …`
#[derive(Debug, Subcommand)]
pub enum CalendarCommand {
    /// the effective calendar, pending versions, the latest crawl and the coming holidays
    Status,
}

/// `instrument …`
#[derive(Debug, Subcommand)]
pub enum InstrumentCommand {
    /// the stored days, newest first, with the newest day's state
    Days,
    /// the instruments of a day in code order (default: the newest ready day)
    List {
        /// trading day YYYYMMDD
        #[arg(long)]
        day: Option<u32>,
        /// the revision of the earlier pages (the first page's rev)
        #[arg(long)]
        rev: Option<u32>,
        /// cursor from the previous page (next_cursor)
        #[arg(long)]
        cursor: Option<String>,
        /// rows per page (1-2000)
        #[arg(long)]
        limit: Option<u32>,
        /// only the codes starting with this prefix (reads every page)
        #[arg(long)]
        symbol: Option<String>,
        /// every page of the day
        #[arg(long)]
        all: bool,
    },
}

impl InstrumentCommand {
    /// The prefix the rows are kept by, when every page is read (`--all`, `--symbol`).
    fn reads_every_page(&self) -> Option<&str> {
        match self {
            InstrumentCommand::List {
                symbol: Some(prefix), ..
            } => Some(prefix),
            InstrumentCommand::List { all: true, .. } => Some(""),
            _ => None,
        }
    }
}

/// `quote …`
#[derive(Debug, Subcommand)]
pub enum QuoteCommand {
    /// the fetch schedule's settings and capacity, the rounds, the sources and every symbol with its tier and reasons
    FetchStatus {
        /// market (cna, the only one with a fetch status; default cna)
        #[arg(long)]
        market: Option<Market>,
    },
}

/// `announcement …`
#[derive(Debug, Subcommand)]
pub enum AnnouncementCommand {
    /// the announcements kept, newest first
    List {
        /// only these: all (default), current (scheduled or active), scheduled, active, ended, expired
        #[arg(long, value_parser = serde_arg::<AnnouncementListState>)]
        state: Option<AnnouncementListState>,
        #[command(flatten)]
        page: PageArgs,
    },
}

/// `store …`
#[derive(Debug, Subcommand)]
pub enum StoreCommand {
    /// kunlun-system's store mode and kunlun-data's storage state
    Status,
}

/// `audit …`
#[derive(Debug, Subcommand)]
pub enum AuditCommand {
    /// audit rows, newest first
    List {
        /// only this fund
        #[arg(long)]
        fund: Option<String>,
        /// only this acting user id
        #[arg(long)]
        actor: Option<u64>,
        /// only this operation
        #[arg(long)]
        op: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
}

/// A value of a serde enum given by its wire name (`active`, `manager`, …).
fn serde_arg<T: DeserializeOwned>(s: &str) -> Result<T, String> {
    serde_json::from_value(Value::String(s.to_string())).map_err(|_| format!("{s:?} is not a valid value"))
}

fn secret(s: &Option<String>) -> Option<Secret> {
    s.as_ref().map(Secret::new)
}

/// A percentage with at most two decimals (`50`, `12.5`, `-20%`, `+20%`) in basis points.
fn pct_bp(s: &str) -> Result<i64, String> {
    let bad = || format!("{s:?} is not a percentage with at most two decimals");
    let amount: Amount = s
        .trim()
        .trim_end_matches('%')
        .replace('_', "")
        .parse()
        .map_err(|_| bad())?;
    if !amount.is_multiple_of_unit(2) {
        return Err(bad());
    }
    i64::try_from(amount.0 / Amount::unit(2).0).map_err(|_| bad())
}

/// `--pct`: a share of the baseline cash, 0–100 %, in basis points.
fn limit_pct_arg(s: &str) -> Result<u32, String> {
    u32::try_from(pct_bp(s)?)
        .ok()
        .filter(|bp| *bp <= BP_WHOLE)
        .ok_or_else(|| format!("{s:?} is not a percentage of 0-100"))
}

/// `--amount` of a limit: a decimal amount, not below zero.
fn limit_amount_arg(s: &str) -> Result<Amount, String> {
    let amount: Amount = s
        .trim()
        .replace('_', "")
        .parse()
        .map_err(|_| format!("{s:?} is not a decimal amount"))?;
    if amount.is_negative() {
        return Err(format!("{s:?} is below zero"));
    }
    Ok(amount)
}

/// `--cost-basis`: a price per share above 0 with at most four decimals, checked as kunlun-system
/// checks it (E4005 `cost_basis_invalid` otherwise); surrounding spaces are dropped.
fn cost_basis_arg(s: &str) -> Result<String, String> {
    let t = s.trim();
    check_cost_basis("cost basis", t)?;
    Ok(t.to_string())
}

/// `--lower` and `--upper`: a signed percentage of the baseline position (`-50%`, `+20%`,
/// `12.5%`), a signed quantity (`3000`, `-1000`), or `none` for no level on that side (sent as a
/// quantity of 0, which `0` and `0%` mean as well).
fn level_arg(s: &str) -> Result<LevelBound, String> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") {
        return Ok(LevelBound::NONE);
    }
    if t.ends_with('%') {
        let bp = pct_bp(t)?;
        return i32::try_from(bp)
            .map(|bp| LevelBound::Pct { bp })
            .map_err(|_| format!("{s:?} is out of range"));
    }
    t.replace('_', "")
        .parse::<i64>()
        .map(|qty| LevelBound::Qty { qty })
        .map_err(|_| format!("{s:?} is neither a percentage (-50%) nor a quantity (3000)"))
}

/// A task goal: `>=20000`, `<=1650.00`, `≥…`, `≤…`, or a value alone (no direction: the kind's
/// usual one). `_` may group digits.
fn goal_arg<V: GoalValue + std::str::FromStr>(s: &str) -> Result<(Option<GoalCmp>, V), String> {
    let t = s.trim();
    let (cmp, rest) = if let Some(r) = t.strip_prefix(">=").or_else(|| t.strip_prefix('≥')) {
        (Some(GoalCmp::Gte), r)
    } else if let Some(r) = t.strip_prefix("<=").or_else(|| t.strip_prefix('≤')) {
        (Some(GoalCmp::Lte), r)
    } else {
        (None, t)
    };
    let value = rest
        .trim()
        .replace('_', "")
        .parse::<V>()
        .map_err(|_| format!("{s:?} is not a goal such as >=20000 or <=1650.00"))?;
    Ok((cmp, value))
}

impl ManagerCommand {
    /// The account of a risk write given without `--version`: its current settings version is
    /// read first (`risk.get`).
    pub fn risk_version_to_read(&self) -> Option<FullAccount> {
        match self {
            ManagerCommand::Risk(
                RiskCommand::SetLimit {
                    account, version: None, ..
                }
                | RiskCommand::SetLevel {
                    account, version: None, ..
                }
                | RiskCommand::Reset {
                    account, version: None, ..
                },
            ) => Some(*account),
            _ => None,
        }
    }

    /// Sets the settings version a risk write is based on.
    pub fn set_risk_version(&mut self, v: u64) {
        if let ManagerCommand::Risk(
            RiskCommand::SetLimit { version, .. }
            | RiskCommand::SetLevel { version, .. }
            | RiskCommand::Reset { version, .. },
        ) = self
        {
            *version = Some(v);
        }
    }

    /// The task of a task write given without `--rev`: its current revision is read first
    /// (`task.get`).
    pub fn task_rev_to_read(&self) -> Option<u64> {
        match self {
            ManagerCommand::Task(
                TaskCommand::Update { task, rev: None, .. } | TaskCommand::Remove { task, rev: None, .. },
            ) => Some(*task),
            _ => None,
        }
    }

    /// Sets the revision a task write is based on.
    pub fn set_task_rev(&mut self, v: u32) {
        if let ManagerCommand::Task(TaskCommand::Update { rev, .. } | TaskCommand::Remove { rev, .. }) = self {
            *rev = Some(v);
        }
    }
}

/// The operation of a command.
pub fn operation(cmd: &ManagerCommand) -> Op {
    match cmd {
        ManagerCommand::Whoami => Op::SessionInfo(NoParams {}),
        ManagerCommand::Fund(b) => match b {
            FundCommand::List { status, page } => Op::FundList(FundList {
                status: *status,
                paging: page.paging(),
            }),
            FundCommand::Get { code } => Op::FundGet(FundKey { code: code.clone() }),
            FundCommand::Create {
                code,
                name,
                manager,
                manager_password,
                manager_id,
            } => {
                let first_manager = match (manager, manager_id) {
                    (Some(username), _) => Some(FirstManager::New {
                        username: username.clone(),
                        display_name: String::new(),
                        password: secret(manager_password),
                    }),
                    (None, Some(id)) => Some(FirstManager::Existing { user_id: *id }),
                    (None, None) => None,
                };
                Op::FundCreate(FundCreate {
                    code: code.clone(),
                    name: name.clone(),
                    first_manager,
                    initial_bank: Vec::new(),
                })
            }
            FundCommand::Update {
                code,
                version,
                name,
                status,
            } => Op::FundUpdate(FundUpdate {
                code: code.clone(),
                version: *version,
                name: name.clone(),
                status: *status,
            }),
        },
        ManagerCommand::User(u) => match u {
            UserCommand::List {
                role,
                status,
                fund,
                page,
            } => Op::UserList(UserList {
                role: *role,
                status: *status,
                fund: fund.clone(),
                paging: page.paging(),
            }),
            UserCommand::Get { id } => Op::UserGet(UserKey { user_id: *id }),
            UserCommand::Create {
                username,
                role,
                display_name,
                funds,
                new_password,
            } => Op::UserCreate(UserCreate {
                username: username.clone(),
                display_name: display_name.clone(),
                role: *role,
                password: secret(new_password),
                funds: funds.clone(),
            }),
            UserCommand::Update {
                id,
                version,
                display_name,
                status,
            } => Op::UserUpdate(UserUpdate {
                user_id: *id,
                version: *version,
                display_name: display_name.clone(),
                status: *status,
            }),
            UserCommand::ResetPassword { id, new_password } => Op::UserResetPassword(UserResetPassword {
                user_id: *id,
                password: secret(new_password),
            }),
            UserCommand::Assign { id, fund } => Op::UserAssignFund(UserFund {
                user_id: *id,
                fund_code: fund.clone(),
            }),
            UserCommand::Unassign { id, fund } => Op::UserUnassignFund(UserFund {
                user_id: *id,
                fund_code: fund.clone(),
            }),
        },
        ManagerCommand::Account(a) => match a {
            AccountCommand::List {
                fund,
                status,
                search,
                page,
            } => Op::AccountList(AccountList {
                fund: fund.clone(),
                status: *status,
                search: search.clone(),
                paging: page.paging(),
            }),
            AccountCommand::Get { account } => Op::AccountGet(AccountKey { full_account: *account }),
            AccountCommand::Create {
                fund,
                name,
                markets,
                new_password,
            } => Op::AccountCreate(AccountCreate {
                fund_code: fund.clone(),
                name: name.clone(),
                markets: markets.clone(),
                password: secret(new_password),
            }),
            AccountCommand::Update {
                account,
                version,
                name,
                markets,
                status,
            } => Op::AccountUpdate(AccountUpdate {
                full_account: *account,
                version: *version,
                name: name.clone(),
                markets: markets.clone(),
                status: *status,
            }),
            AccountCommand::ResetPassword { account, new_password } => Op::AccountResetPassword(AccountResetPassword {
                full_account: *account,
                password: secret(new_password),
            }),
            AccountCommand::Close {
                account,
                version,
                reason,
            } => Op::AccountClose(AccountClose {
                full_account: *account,
                version: *version,
                reason: reason.clone(),
            }),
            AccountCommand::EmergencySuspend { account, reason } => Op::AccountEmergencySuspend(EmergencySuspend {
                full_account: *account,
                reason: reason.clone(),
            }),
        },
        ManagerCommand::Bank(w) => match w {
            BankCommand::Get { fund } => Op::BankGet(BankKey {
                fund_code: fund.clone(),
            }),
            BankCommand::Fund {
                fund,
                asset,
                amount,
                qty,
                px,
                fee,
                tax,
                origin_day,
                reason,
            } => {
                let cost = px.as_ref().map(|px| CostLot {
                    px: px.clone(),
                    fee: fee.clone(),
                    tax: tax.clone(),
                    origin_day: *origin_day,
                });
                Op::BankAdjust(BankAdjust {
                    fund_code: fund.clone(),
                    kind: AdjustKind::Fund,
                    asset: asset.asset(),
                    amount_minor: *amount,
                    qty: *qty,
                    zeroing: false,
                    cost,
                    reason: reason.clone(),
                })
            }
            BankCommand::Defund {
                fund,
                asset,
                amount,
                qty,
                zeroing,
                reason,
            } => Op::BankAdjust(BankAdjust {
                fund_code: fund.clone(),
                kind: AdjustKind::Defund,
                asset: asset.asset(),
                amount_minor: *amount,
                qty: *qty,
                zeroing: *zeroing,
                cost: None,
                reason: reason.clone(),
            }),
            BankCommand::Reverse { txn_uid, reason } => Op::BankReverse(BankReverse {
                txn_uid: txn_uid.clone(),
                reason: reason.clone(),
            }),
        },
        ManagerCommand::Transfer(t) => match t {
            TransferCommand::Allocate {
                account,
                asset,
                amount,
                qty,
                cost_basis,
                reason,
            } => Op::TransferAllocate(TransferAllocate {
                full_account: *account,
                asset: asset.asset(),
                amount_minor: *amount,
                qty: *qty,
                cost_basis: cost_basis.clone(),
                reason: reason.clone(),
            }),
            TransferCommand::Recall {
                account,
                asset,
                amount,
                qty,
                zeroing,
                deny_partial,
                cost_basis,
                reason,
            } => Op::TransferRecall(TransferRecall {
                full_account: *account,
                asset: asset.asset(),
                amount_minor: *amount,
                qty: *qty,
                zeroing: *zeroing,
                partial_policy: if *deny_partial {
                    PartialPolicy::Deny
                } else {
                    PartialPolicy::Allow
                },
                cost_basis: cost_basis.clone(),
                reason: reason.clone(),
            }),
            TransferCommand::Cancel { txn_uid, reason } => Op::TransferCancel(TransferCancel {
                txn_uid: txn_uid.clone(),
                reason: reason.clone(),
            }),
            TransferCommand::List {
                fund,
                account,
                kind,
                state,
                page,
            } => Op::TransferList(TransferList {
                fund: fund.clone(),
                account: *account,
                kind: *kind,
                state: *state,
                paging: page.paging(),
            }),
        },
        ManagerCommand::Ledger(l) => match l {
            LedgerCommand::List {
                fund,
                account,
                kind,
                state,
                ccy,
                symbol,
                generation,
                page,
            } => Op::LedgerList(LedgerList {
                fund: fund.clone(),
                account: *account,
                kind: *kind,
                state: *state,
                asset_kind: None,
                ccy: *ccy,
                symbol: symbol.clone(),
                from_us: None,
                to_us: None,
                actor: None,
                generation: *generation,
                paging: page.paging(),
            }),
            LedgerCommand::Get { txn_uid } => Op::LedgerGet(TxnKey {
                txn_uid: txn_uid.clone(),
            }),
        },
        ManagerCommand::Pnl(p) => match p {
            PnlCommand::Fund { fund, filter } => Op::PnlFund(PnlFund {
                fund: fund.clone(),
                filter: filter.filter(),
            }),
            PnlCommand::Accounts { fund, filter } => Op::PnlAccounts(PnlAccounts {
                fund: fund.clone(),
                filter: filter.filter(),
            }),
            PnlCommand::AccountDetail { account, filter } => Op::PnlAccountDetail(PnlAccountDetail {
                full_account: *account,
                filter: filter.filter(),
            }),
            PnlCommand::Board { fund, market, ccy, all } => Op::PnlFundBoard(PnlFundBoard {
                fund: fund.clone(),
                market: *market,
                ccy: *ccy,
                all_symbols: *all,
            }),
            PnlCommand::Days {
                fund,
                market,
                ccy,
                from,
                to,
            } => Op::PnlFundDays(PnlFundDays {
                fund: fund.clone(),
                market: *market,
                ccy: *ccy,
                from_day: *from,
                to_day: *to,
            }),
            PnlCommand::AccountDays {
                account,
                market,
                ccy,
                from,
                to,
            } => Op::PnlAccountDays(PnlAccountDays {
                full_account: *account,
                market: *market,
                ccy: *ccy,
                from_day: *from,
                to_day: *to,
            }),
        },
        ManagerCommand::Risk(r) => risk_operation(r),
        ManagerCommand::Task(t) => task_operation(t),
        ManagerCommand::Calendar(CalendarCommand::Status) => Op::CalendarStatus(NoParams {}),
        ManagerCommand::Instrument(InstrumentCommand::Days) => Op::InstrumentDays(InstrumentDays::default()),
        ManagerCommand::Instrument(InstrumentCommand::List {
            day,
            rev,
            cursor,
            limit,
            ..
        }) => Op::InstrumentList(InstrumentList {
            market: None,
            trading_day: *day,
            rev: *rev,
            cursor: cursor.clone(),
            limit: *limit,
        }),
        ManagerCommand::Quote(QuoteCommand::FetchStatus { market }) => {
            Op::QuoteFetchStatus(QuoteFetchParams { market: *market })
        }
        ManagerCommand::Announcement(AnnouncementCommand::List { state, page }) => {
            Op::AnnouncementList(AnnouncementList {
                state: *state,
                from_us: None,
                to_us: None,
                paging: page.paging(),
            })
        }
        ManagerCommand::Store(StoreCommand::Status) => Op::StoreStatus(NoParams {}),
        ManagerCommand::Audit(AuditCommand::List { fund, actor, op, page }) => Op::AuditList(AuditList {
            fund: fund.clone(),
            actor: *actor,
            op: op.clone(),
            from_us: None,
            to_us: None,
            paging: page.paging(),
        }),
    }
}

/// The operation of a risk command; a write without `--version` is based on version 0 (`run`
/// reads the current one first).
fn risk_operation(cmd: &RiskCommand) -> Op {
    match cmd {
        RiskCommand::List {
            fund,
            ccy,
            market,
            search,
            page,
        } => Op::RiskList(RiskList {
            fund: fund.clone(),
            ccy: *ccy,
            market: *market,
            search: search.clone(),
            paging: page.paging(),
        }),
        RiskCommand::Get { account } => Op::RiskGet(AccountKey { full_account: *account }),
        RiskCommand::SetLimit {
            account,
            ccy,
            pct,
            amount,
            version,
            reason,
        } => {
            let input = match (pct, amount) {
                (Some(bp), _) => LimitInput::Pct { bp: *bp },
                (None, Some(amount)) => LimitInput::Amount { amount: *amount },
                (None, None) => LimitInput::DEFAULT,
            };
            Op::RiskSetLimit(RiskSetLimit {
                full_account: *account,
                version: version.unwrap_or(0),
                ccy: *ccy,
                input,
                reason: reason.clone(),
            })
        }
        RiskCommand::SetLevel {
            account,
            market,
            symbols,
            lower,
            upper,
            version,
            reason,
        } => {
            let rows = symbols
                .iter()
                .map(|s| LevelRow {
                    symbol: s.clone(),
                    lower: *lower,
                    upper: *upper,
                })
                .collect();
            Op::RiskSetLevels(RiskSetLevels {
                full_account: *account,
                version: version.unwrap_or(0),
                market: *market,
                rows,
                reason: reason.clone(),
            })
        }
        RiskCommand::Reset {
            account,
            ccys,
            market,
            symbols,
            all,
            version,
            reason,
        } => Op::RiskReset(RiskReset {
            full_account: *account,
            version: version.unwrap_or(0),
            limits: ccys.clone(),
            market: *market,
            symbols: symbols.clone(),
            all: *all,
            reason: reason.clone(),
        }),
        RiskCommand::History {
            account,
            fund,
            ccy,
            market,
            symbol,
            page,
        } => Op::RiskHistory(RiskHistory {
            full_account: *account,
            fund: fund.clone(),
            ccy: *ccy,
            market: *market,
            symbol: symbol.clone(),
            from_us: None,
            to_us: None,
            paging: page.paging(),
        }),
    }
}

/// The operation of a task command; a write without `--rev` is based on revision 0 (`run`
/// reads the current one first).
fn task_operation(cmd: &TaskCommand) -> Op {
    match cmd {
        TaskCommand::List {
            fund,
            state,
            status,
            account,
            market,
            symbol,
            search,
            deadline_from,
            deadline_to,
            include_removed,
            page,
        } => Op::TaskList(TaskList {
            fund: fund.clone(),
            state: *state,
            status: *status,
            account: *account,
            market: *market,
            symbol: symbol.clone(),
            search: search.clone(),
            deadline_from: *deadline_from,
            deadline_to: *deadline_to,
            include_removed: *include_removed,
            paging: page.paging(),
        }),
        TaskCommand::Get {
            task_id,
            live,
            include_removed,
        } => Op::TaskGet(TaskGet {
            task_id: *task_id,
            live: *live,
            include_removed: *include_removed,
        }),
        TaskCommand::Create {
            fund,
            market,
            symbol,
            name,
            goals,
            deadline,
            accounts,
            note,
            reason,
        } => Op::TaskCreate(TaskCreate {
            fund: fund.clone(),
            market: *market,
            symbol: symbol.clone(),
            symbol_name: name.clone(),
            goals: goals.goals().unwrap_or_default(),
            deadline: *deadline,
            note: note.clone(),
            accounts: accounts.clone(),
            reason: reason.clone(),
        }),
        TaskCommand::Update {
            task,
            rev,
            market,
            symbol,
            name,
            goals,
            deadline,
            note,
            add_accounts,
            remove_accounts,
            reason,
        } => Op::TaskUpdate(TaskUpdate {
            task_id: *task,
            rev: rev.unwrap_or(0),
            market: *market,
            symbol: symbol.clone(),
            symbol_name: name.clone(),
            goals: goals.goals(),
            deadline: *deadline,
            note: note.clone(),
            add_accounts: add_accounts.clone(),
            remove_accounts: remove_accounts.clone(),
            reason: reason.clone(),
        }),
        TaskCommand::Remove {
            task,
            rev,
            accounts,
            reason,
        } => Op::TaskRemove(TaskRemove {
            task_id: *task,
            rev: rev.unwrap_or(0),
            accounts: accounts.clone(),
            reason: reason.clone(),
        }),
        TaskCommand::History {
            task,
            fund,
            account,
            kind,
            page,
        } => Op::TaskHistory(TaskHistory {
            task_id: *task,
            fund: fund.clone(),
            account: *account,
            kind: *kind,
            from_us: None,
            to_us: None,
            paging: page.paging(),
        }),
    }
}

/// The call of a command: a write gets `request_id` (or a new one).
pub fn call(cmd: &ManagerCommand, request_id: Option<String>) -> Call {
    let op = operation(cmd);
    if op.is_write() {
        Call::write(request_id.unwrap_or_else(new_request_id), op)
    } else {
        Call::read(op)
    }
}

fn scalar(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) if s.is_empty() => "-".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) if a.is_empty() => "-".into(),
        Value::Array(a) if a.iter().all(|x| !x.is_object() && !x.is_array()) => {
            a.iter().map(scalar).collect::<Vec<_>>().join(",")
        }
        Value::Array(a) if a.iter().all(|x| x.get("username").is_some()) => {
            a.iter().map(|x| scalar(&x["username"])).collect::<Vec<_>>().join(",")
        }
        other => other.to_string(),
    }
}

/// UTC time of a Unix-microsecond field.
fn time_us(v: &Value) -> String {
    match v.as_i64().and_then(DateTime::<Utc>::from_timestamp_micros) {
        Some(t) => t.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => scalar(v),
    }
}

/// Columns of the rows of a list: header and field.
fn columns(op: &str) -> &'static [(&'static str, &'static str)] {
    match op {
        "fund.list" => &[
            ("CODE", "code"),
            ("NAME", "name"),
            ("STATUS", "status"),
            ("ACCOUNTS", "account_count"),
            ("NEXT_SEQ", "next_account_seq"),
            ("MANAGERS", "managers"),
            ("VERSION", "version"),
        ],
        "user.list" => &[
            ("ID", "id"),
            ("USERNAME", "username"),
            ("ROLE", "role"),
            ("STATUS", "status"),
            ("FUNDS", "funds"),
            ("MUST_CHANGE", "must_change_password"),
            ("VERSION", "version"),
        ],
        "account.list" => &[
            ("ACCOUNT", "full_account"),
            ("NAME", "name"),
            ("STATUS", "status"),
            ("MARKETS", "markets"),
            ("PENDING_PUBLISH", "pending_publish"),
            ("VERSION", "version"),
        ],
        "announcement.list" => &[
            ("ID", "id"),
            ("REV", "rev"),
            ("CODE", "code"),
            ("SLUG", "slug"),
            ("CATEGORY", "category"),
            ("SEVERITY", "severity"),
            ("AUDIENCE", "audience"),
            ("STATE", "state"),
            ("START_UTC", "window.start_us"),
            ("END_UTC", "window.end_us"),
            ("OCC", "window.occ"),
            ("TEXT", "texts.en|texts.zh-CN"),
            ("CREATED_BY", "created_by"),
            ("END_REASON", "end_reason"),
        ],
        "audit.list" => &[
            ("SEQ", "audit_seq"),
            ("TIME_UTC", "ts_us"),
            ("ACTOR", "actor_user_id"),
            ("OP", "op"),
            ("TARGET", "target"),
            ("FUND", "fund_code"),
            ("RESULT", "result"),
            ("REQUEST_ID", "request_id"),
        ],
        "transfer.list" => &[
            ("SEQ", "txn.txn_seq"),
            ("TXN", "txn.txn_uid"),
            ("KIND", "txn.kind"),
            ("FROM", "txn.from_holder"),
            ("TO", "txn.to_holder"),
            ("CCY", "txn.ccy"),
            ("SYMBOL", "txn.symbol"),
            ("AMOUNT", "txn.req_amount_minor"),
            ("QTY", "txn.req_qty"),
            ("BASIS", "txn.basis_px"),
            ("STATE", "state.state"),
            ("TRANSFER_PNL", "state.transfer_pnl"),
            ("GEN", "state.generation"),
        ],
        "ledger.list" => &[
            ("SEQ", "event_seq"),
            ("TIME_UTC", "ts_us"),
            ("TXN", "txn_uid"),
            ("KIND", "txn_kind"),
            ("EVENT", "event_kind"),
            ("STATE", "state_to"),
            ("CCY", "ccy"),
            ("SYMBOL", "symbol"),
            ("APPLIED", "applied_amount_minor|applied_qty"),
            ("CUT", "cut_amount_minor|cut_qty"),
            ("TRANSFER_PNL", "transfer_pnl"),
            ("REASON", "reason_code"),
            ("GEN", "generation"),
        ],
        _ => &[],
    }
}

/// A field of a row: `a.b` reads a nested member, `x|y` the first of two that is set.
fn field_of<'a>(row: &'a Value, field: &str) -> &'a Value {
    for alt in field.split('|') {
        let v = alt.split('.').fold(row, |v, k| &v[k]);
        if !v.is_null() {
            return v;
        }
    }
    &Value::Null
}

fn cell(row: &Value, field: &str) -> String {
    let v = field_of(row, field);
    if field.ends_with("_us") {
        time_us(v)
    } else {
        scalar(v)
    }
}

/// Columns of the PnL tables: fund rows, account rows, symbol rows, lots, cash. The drawdown
/// columns read the texts [`with_drawdown`] puts on the row.
const PNL_FUND: &[(&str, &str)] = &[
    ("FUND", "fund"),
    ("MARKET", "market"),
    ("CCY", "ccy"),
    ("DAY", "trading_day"),
    ("ACCOUNTS", "accounts"),
    ("DAY_PNL", "day_pnl"),
    ("FEE", "fee"),
    ("TAX", "tax"),
    ("DAY_NET", "day_net"),
    ("REALIZED", "realized"),
    ("UNREALIZED", "unrealized"),
    ("MKT_VALUE", "market_value"),
    ("CUM_REALIZED", "cum_realized"),
    ("MDD", "mdd_text"),
    ("MDD_PCT", "mdd_pct_text"),
    ("RF", "rf_text"),
    ("DD_SINCE", "dd_since_text"),
    ("TRANSFER_PNL_DAY", "transfer_pnl.day"),
    ("TRANSFER_PNL_CUM", "transfer_pnl.cum"),
];
const PNL_ACCOUNT: &[(&str, &str)] = &[
    ("ACCOUNT", "full_account"),
    ("MARKET", "market"),
    ("CCY", "ccy"),
    ("DAY", "trading_day"),
    ("DAY_PNL", "day_pnl"),
    ("FEE", "fee"),
    ("TAX", "tax"),
    ("DAY_NET", "day_net"),
    ("REALIZED", "realized"),
    ("UNREALIZED", "unrealized"),
    ("MKT_VALUE", "market_value"),
    ("CUM_REALIZED", "cum_realized"),
    ("MDD", "mdd_text"),
    ("MDD_PCT", "mdd_pct_text"),
    ("RF", "rf_text"),
    ("DD_SINCE", "dd_since_text"),
];
const PNL_SYMBOL: &[(&str, &str)] = &[
    ("SYMBOL", "symbol"),
    ("MARKET", "market"),
    ("CCY", "ccy"),
    ("QTY", "qty"),
    ("AVG_COST", "avg_cost"),
    ("LC", "lc"),
    ("SINCE", "round_since_day"),
    ("ENDED_LC", "ended_lc"),
    ("MARK", "mark"),
    ("MARK_KIND", "mark_kind"),
    ("DAY_PNL", "day_pnl"),
    ("DAY_NET", "day_net"),
    ("REALIZED", "realized"),
    ("UNREALIZED", "unrealized"),
    ("MKT_VALUE", "market_value"),
    ("MDD", "mdd_text"),
    ("MDD_PCT", "mdd_pct_text"),
    ("RF", "rf_text"),
    ("DD_SINCE", "dd_since_text"),
];
const PNL_LOTS: &[(&str, &str)] = &[
    ("SYMBOL", "symbol"),
    ("OPEN_DAY", "open_day"),
    ("QTY", "qty"),
    ("OPEN_PX", "open_px"),
    ("OPEN_FEE", "open_fee"),
    ("OPEN_TAX", "open_tax"),
    ("COST", "cost"),
    ("MARK", "mark"),
    ("OPEN_EXEC_ID", "open_exec_id"),
];
const PNL_CASH: &[(&str, &str)] = &[
    ("CCY", "ccy"),
    ("CASH", "cash"),
    ("TRANSFERS", "transfers"),
    ("FLOWS", "flows"),
    ("ORDERS", "orders"),
    ("MARGIN", "margin"),
    ("RECALLABLE", "recallable"),
];

/// Columns of the fund rows of `pnl board`: those of `pnl fund` and the day's summary.
const PNL_BOARD_SUMMARY: &[(&str, &str)] = &[
    ("CASH", "cash.cash"),
    ("INTRADAY_REALIZED", "intraday_sum.realized"),
    ("INTRADAY_UNREALIZED", "intraday_sum.unrealized"),
    ("SESSION", "session_text"),
];
/// Columns of the cash of `pnl board`.
const PNL_BOARD_CASH: &[(&str, &str)] = &[
    ("CCY", "ccy"),
    ("ACCOUNTS", "accounts"),
    ("TRANSFERS", "transfers"),
    ("FLOWS", "flows"),
    ("CASH", "cash"),
];
/// Columns of `pnl days`.
const PNL_DAYS: &[(&str, &str)] = &[
    ("DAY", "trading_day"),
    ("SESSION", "session_text"),
    ("REV", "revision"),
    ("ACCOUNTS", "accounts"),
    ("CARRY", "figures.carry"),
    ("TRADING", "figures.trading"),
    ("DAY_NET", "figures.day_net"),
    ("REALIZED", "figures.realized"),
    ("UNREALIZED", "figures.unrealized"),
    ("MARKET_VALUE", "figures.market_value"),
    ("CUM_REALIZED", "figures.cum_realized"),
    ("INTRADAY_REALIZED", "intraday.realized"),
    ("INTRADAY_UNREALIZED", "intraday.unrealized"),
    ("TRANSFERS", "cash.transfers"),
    ("FLOWS", "cash.flows"),
    ("CASH", "cash.cash"),
    ("MDD", "drawdown.mdd"),
    ("MDD_CAPITAL", "drawdown.capital"),
    ("TRANSFER_PNL_DAY", "transfer_pnl.day"),
    ("TRANSFER_PNL_CUM", "transfer_pnl.cum"),
    ("DERIVED", "derived"),
];
/// Columns of the check of `pnl days`.
const PNL_DAYS_CHECK: &[(&str, &str)] = &[
    ("ACCOUNT", "full_account"),
    ("FLOWS", "flows"),
    ("POSITION_FLOWS", "position_flows"),
    ("TRANSFERS", "transfers"),
    ("POSITION_TRANSFERS", "position_transfers"),
];

/// `1` for true, `0` for false, `-` otherwise.
fn flag_text(v: &Value) -> String {
    v.as_bool().map_or_else(|| "-".to_string(), |b| u8::from(b).to_string())
}

/// `row` with its `session` as [`flag_text`] in `session_text`.
fn with_session(row: &Value) -> Value {
    with_fields(row, vec![("session_text", flag_text(&row["session"]))])
}

/// `pnl.fund_board` as tables: the fund rows, the cash per currency, the symbol rows.
fn fund_board_tables(v: &Value) -> Vec<String> {
    let mut out = vec!["fund:".to_string()];
    let fund_cols: Vec<(String, String)> = owned(PNL_FUND).into_iter().chain(owned(PNL_BOARD_SUMMARY)).collect();
    let funds: Vec<Value> = rows_of(&v["fund"])
        .iter()
        .map(|r| with_session(&with_drawdown(r)))
        .collect();
    out.extend(grid(&fund_cols, &funds));
    out.push("cash:".into());
    out.extend(grid(&owned(PNL_BOARD_CASH), &rows_of(&v["cash"])));
    out.push("symbols:".into());
    let symbol_cols: Vec<(String, String)> = [("ACCOUNT".to_string(), "full_account".to_string())]
        .into_iter()
        .chain(owned(PNL_SYMBOL))
        .collect();
    let symbols: Vec<Value> = rows_of(&v["symbols"])
        .iter()
        .map(|r| costs_or_zero(&with_drawdown(r)))
        .collect();
    out.extend(grid(&symbol_cols, &symbols));
    let session = v["session"]
        .as_object()
        .map(|m| {
            by_name(m)
                .into_iter()
                .map(|(k, s)| format!("{k}:{}", flag_text(s)))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    out.push(format!(
        "== symbols={} session={}",
        symbols.len(),
        if session.is_empty() { "-".into() } else { session }
    ));
    out
}

/// `pnl.fund_days` and `pnl.account_days` as tables: one row per day, then the check of the
/// derived cash; the account's days name it in the `== days=…` line.
fn fund_days_tables(v: &Value) -> Vec<String> {
    let days: Vec<Value> = rows_of(&v["days"]).iter().map(with_session).collect();
    let mut out = grid(&owned(PNL_DAYS), &days);
    let account = v["full_account"]
        .as_str()
        .map(|a| format!(" account={a}"))
        .unwrap_or_default();
    out.push(format!(
        "== days={} fund={}{account} market={} ccy={} from={} to={}",
        days.len(),
        scalar(&v["fund"]),
        scalar(&v["market"]),
        scalar(&v["ccy"]),
        scalar(&v["from_day"]),
        scalar(&v["to_day"])
    ));
    let check = &v["check"];
    if check.is_object() {
        out.push("check:".into());
        out.extend(grid(&owned(PNL_DAYS_CHECK), &rows_of(&check["accounts"])));
        let detail = check["detail"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(|d| format!(" detail=\"{d}\""))
            .unwrap_or_default();
        out.push(format!(
            "== check flows_match={} transfers_match={} checked={}{detail}",
            flag_text(&check["flows_match"]),
            flag_text(&check["transfers_match"]),
            time_us(&check["checked_us"])
        ));
    }
    out.push(format!("== as_of={}", time_us(&v["as_of_us"])));
    out
}

/// `rows` as aligned lines under `cols` (header first).
fn grid(cols: &[(String, String)], rows: &[Value]) -> Vec<String> {
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|r| cols.iter().map(|(_, f)| cell(r, f)).collect())
        .collect();
    let widths: Vec<usize> = cols
        .iter()
        .enumerate()
        .map(|(i, (h, _))| {
            cells
                .iter()
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or(0)
                .max(h.chars().count())
        })
        .collect();
    let line = |items: Vec<&str>| {
        let mut s = String::new();
        for (i, item) in items.iter().enumerate() {
            if i + 1 == items.len() {
                s.push_str(item);
            } else {
                s.push_str(item);
                s.push_str(&" ".repeat(widths[i] - item.chars().count() + 2));
            }
        }
        s.trim_end().to_string()
    };
    let mut out = vec![line(cols.iter().map(|(h, _)| h.as_str()).collect())];
    for r in &cells {
        out.push(line(r.iter().map(String::as_str).collect()));
    }
    out
}

/// The fields of an object in the order of their names: whether `serde_json` keeps the order of the
/// text or sorts depends on the crates of the build, and the output must not.
fn by_name(m: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut fields: Vec<_> = m.iter().collect();
    fields.sort_by_key(|(name, _)| *name);
    fields
}

fn owned(cols: &[(&str, &str)]) -> Vec<(String, String)> {
    cols.iter().map(|(h, f)| (h.to_string(), f.to_string())).collect()
}

fn rows_of(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

/// A list as an aligned table, then `== rows=… next_cursor=…`.
pub fn table(op: &str, page: &Value) -> String {
    let rows = rows_of(&page["items"]);
    let mut cols = owned(columns(op));
    if cols.is_empty() {
        if let Some(Value::Object(first)) = rows.first() {
            cols = by_name(first)
                .into_iter()
                .map(|(k, _)| (k.to_uppercase(), k.clone()))
                .collect();
        }
    }
    let mut out = grid(&cols, &rows);
    out.push(format!(
        "== rows={} has_more={} next_cursor={}",
        rows.len(),
        page["has_more"].as_bool().unwrap_or(false),
        scalar(&page["next_cursor"])
    ));
    out.join("\n")
}

/// `== as_of=… trading_days=cna:…,fx:…` of a PnL answer.
fn pnl_footer(v: &Value) -> String {
    let days = v["trading_days"]
        .as_object()
        .map(|m| {
            by_name(m)
                .into_iter()
                .map(|(k, d)| format!("{k}:{}", scalar(d)))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_else(|| "-".into());
    format!("== as_of={} trading_days={days}", time_us(&v["as_of_us"]))
}

/// A PnL answer as tables: rows of `pnl.fund` / `pnl.accounts`, the four parts of
/// `pnl.account_detail`, the three of `pnl.fund_board`, or the days of `pnl.fund_days` and
/// `pnl.account_days`.
pub fn pnl_tables(op: &str, v: &Value) -> String {
    let mut out = Vec::new();
    if op == "pnl.fund_days" || op == "pnl.account_days" {
        return fund_days_tables(v).join("\n");
    }
    if op == "pnl.fund_board" {
        out.extend(fund_board_tables(v));
    } else if op == "pnl.account_detail" {
        for (title, key, cols) in [
            ("account", "account", PNL_ACCOUNT),
            ("symbols", "symbols", PNL_SYMBOL),
            ("lots", "lots", PNL_LOTS),
            ("cash", "cash", PNL_CASH),
        ] {
            out.push(format!("{title}:"));
            let mut rows = rows_of(&v[key]);
            if key == "account" {
                rows = rows.iter().map(with_drawdown).collect();
            }
            if key == "symbols" {
                rows = rows.iter().map(|r| costs_or_zero(&with_drawdown(r))).collect();
            }
            out.extend(grid(&owned(cols), &rows));
        }
    } else {
        let rows: Vec<Value> = rows_of(&v["rows"]).iter().map(with_drawdown).collect();
        out.extend(grid(
            &owned(if op == "pnl.fund" { PNL_FUND } else { PNL_ACCOUNT }),
            &rows,
        ));
        out.push(format!("== rows={}", rows.len()));
    }
    out.push(pnl_footer(v));
    out.join("\n")
}

/// `row` with the texts of its drawdown columns, from the row read as a K27 [`PnlRow`] with
/// [`PnlRow::drawdown_shown`] and [`PnlRow::drawdown_window`]: `mdd_text` the max drawdown amount
/// (`0` for a flat position whose round ended on the day), `mdd_pct_text` its percentage of
/// `mdd_capital` (`-` without one above zero), `rf_text` the recovery factor, and `dd_since_text`
/// the window's start day. A row without drawdown figures, or one that does not read as a
/// [`PnlRow`], gets `-` in all four.
fn with_drawdown(row: &Value) -> Value {
    let pnl_row = serde_json::from_value::<PnlRow>(row.clone()).ok();
    let window = pnl_row.as_ref().and_then(PnlRow::drawdown_window);
    let texts = match pnl_row.as_ref().and_then(PnlRow::drawdown_shown) {
        Some(shown) => vec![
            ("mdd_text", window.map_or(Amount::ZERO, |w| w.mdd).to_string()),
            (
                "mdd_pct_text",
                shown.mdd_bp.map_or_else(|| "-".to_string(), bp_pct_text),
            ),
            ("rf_text", centi_text(shown.recovery_centi)),
            (
                "dd_since_text",
                window.map_or_else(|| "-".to_string(), |w| w.since_day.to_string()),
            ),
        ],
        None => ["mdd_text", "mdd_pct_text", "rf_text", "dd_since_text"]
            .into_iter()
            .map(|k| (k, "-".to_string()))
            .collect(),
    };
    with_fields(row, texts)
}

/// The costs of a symbol row of `pnl.account_detail`, `0` where the row has none: the established
/// cost of a flat position, the liquidation cost of a round that closed nothing, and the
/// liquidation cost of a round ended on the day when none did.
const SYMBOL_COSTS: [&str; 3] = ["avg_cost", "lc", "ended_lc"];

/// `row` with `0` in each of [`SYMBOL_COSTS`] it lacks.
fn costs_or_zero(row: &Value) -> Value {
    let missing = SYMBOL_COSTS
        .iter()
        .filter(|k| scalar(&row[**k]) == "-")
        .map(|k| (*k, "0".to_string()))
        .collect();
    with_fields(row, missing)
}

/// A limit as given: `50%`, `12.5%`, or the amount; `-` when absent.
fn limit_input_text(v: &Value) -> String {
    match (v.get("pct_bp").and_then(Value::as_i64), v.get("amount")) {
        (Some(bp), _) => bp_text(bp, false),
        (None, Some(a)) if !a.is_null() => scalar(a),
        _ => "-".into(),
    }
}

/// An inventory level as given: `-50%`, `+20%`, or the quantity; `-` when absent.
fn level_input_text(v: &Value) -> String {
    match (
        v.get("pct_bp").and_then(Value::as_i64),
        v.get("qty").and_then(Value::as_i64),
    ) {
        (Some(bp), _) => bp_text(bp, true),
        (None, Some(q)) => q.to_string(),
        _ => "-".into(),
    }
}

/// `row` with the text fields `extra` added (a row that is not an object becomes one).
fn with_fields(row: &Value, extra: Vec<(&str, String)>) -> Value {
    let mut m = row.as_object().cloned().unwrap_or_else(Map::new);
    for (k, v) in extra {
        m.insert(k.to_string(), Value::String(v));
    }
    Value::Object(m)
}

/// Columns of a pool of `risk.get`.
const RISK_POOLS: &[(&str, &str)] = &[
    ("CCY", "ccy"),
    ("BASE_CASH", "base_cash"),
    ("MARGIN", "adjustments.margin"),
    ("FUNDING_ADJ", "adjustments.funding_adj"),
    ("LIMIT_INPUT", "limit_text"),
    ("LIMIT", "limit"),
    ("CLAMPED", "clamped"),
    ("USED_EST", "used_est"),
    ("SOURCE", "source"),
    ("SET_UTC", "set_us"),
    ("SET_BY", "set_by.username"),
    ("MARKETS", "markets"),
];
/// Columns of an inventory level of `risk.get`.
const RISK_LEVELS: &[(&str, &str)] = &[
    ("SYMBOL", "symbol"),
    ("BASE_QTY", "base_qty"),
    ("QTY_NOW", "qty_now"),
    ("LOWER_INPUT", "lower_text"),
    ("LOWER", "lower"),
    ("UPPER_INPUT", "upper_text"),
    ("UPPER", "upper"),
    ("SOURCE", "source"),
    ("SET_UTC", "set_us"),
    ("SET_BY", "set_by.username"),
];
/// Columns of `risk.list`: one row per account and currency.
const RISK_LIST: &[(&str, &str)] = &[
    ("ACCOUNT", "full_account"),
    ("NAME", "name"),
    ("VERSION", "version"),
    ("DAY", "day"),
    ("CCY", "pool.ccy"),
    ("BASE_CASH", "pool.base_cash"),
    ("LIMIT_INPUT", "limit_text"),
    ("LIMIT", "pool.limit"),
    ("USED_EST", "pool.used_est"),
    ("SOURCE", "pool.source"),
    ("LEVELS", "levels_text"),
    ("LAST_CHANGE_UTC", "last_change_us"),
];
/// Columns of `risk.history`.
const RISK_HISTORY: &[(&str, &str)] = &[
    ("EVENT", "event_id"),
    ("TIME_UTC", "created_us"),
    ("DAY", "day"),
    ("ACCOUNT", "full_account"),
    ("VERSION", "version"),
    ("OP", "op"),
    ("TARGET", "target_key"),
    ("BEFORE", "before_text"),
    ("AFTER", "after_text"),
    ("ACTOR", "actor_text"),
    ("REASON", "reason"),
];

/// The settings of one account (`risk.get` and the writes): the account lines, the limits of
/// its currencies, then the inventory levels of each market.
pub fn risk_view_text(v: &Value) -> String {
    let mut out = Vec::new();
    for k in ["full_account", "fund_code", "version", "day"] {
        out.push(format!("{k}: {}", scalar(&v[k])));
    }
    out.push(format!("synced_us: {}", time_us(&v["synced_us"])));
    out.push("limits:".into());
    let pools: Vec<Value> = rows_of(&v["pools"])
        .iter()
        .map(|p| with_fields(p, vec![("limit_text", limit_input_text(&p["limit_input"]))]))
        .collect();
    out.extend(grid(&owned(RISK_POOLS), &pools));
    for m in rows_of(&v["markets"]) {
        let off = if m["market_off"].as_bool().unwrap_or(false) {
            " market_off=true"
        } else {
            ""
        };
        out.push(format!(
            "levels {} mode={} unit={}{off}:",
            scalar(&m["market"]),
            scalar(&m["mode"]),
            scalar(&m["qty_unit"])
        ));
        let levels: Vec<Value> = rows_of(&m["levels"])
            .iter()
            .map(|l| {
                with_fields(
                    l,
                    vec![
                        ("lower_text", level_input_text(&l["lower_input"])),
                        ("upper_text", level_input_text(&l["upper_input"])),
                    ],
                )
            })
            .collect();
        out.extend(grid(&owned(RISK_LEVELS), &levels));
    }
    out.join("\n")
}

/// `risk.list`: one row per account and currency (an account without a pool has one row), then
/// `== accounts=… has_more=… next_cursor=…`.
pub fn risk_list_table(page: &Value) -> String {
    let items = rows_of(&page["items"]);
    let mut rows = Vec::new();
    for item in &items {
        let levels = rows_of(&item["markets"])
            .iter()
            .map(|m| {
                let off = if m["market_off"].as_bool().unwrap_or(false) {
                    "(off)"
                } else {
                    ""
                };
                format!(
                    "{}:{}/{}{off}",
                    scalar(&m["market"]),
                    m["levels"].as_u64().unwrap_or(0),
                    m["adjusted"].as_u64().unwrap_or(0)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let pools = rows_of(&item["pools"]);
        let pools = if pools.is_empty() { vec![Value::Null] } else { pools };
        for pool in pools {
            let mut row = with_fields(
                item,
                vec![
                    ("limit_text", limit_input_text(&pool["limit_input"])),
                    (
                        "levels_text",
                        if levels.is_empty() { "-".into() } else { levels.clone() },
                    ),
                ],
            );
            row["pool"] = pool;
            rows.push(row);
        }
    }
    let mut out = grid(&owned(RISK_LIST), &rows);
    out.push(format!(
        "== accounts={} has_more={} next_cursor={}",
        items.len(),
        page["has_more"].as_bool().unwrap_or(false),
        scalar(&page["next_cursor"])
    ));
    out.join("\n")
}

/// The `before` or `after` of a `risk.history` row: a limit as `50%(400000)` (as given, then
/// as an amount), levels as `-50%(1000)..+50%(3000)`; `-` for none.
fn risk_state_text(v: &Value) -> String {
    if v.is_null() {
        return "-".into();
    }
    if v.get("lower_input").is_some() || v.get("upper_input").is_some() {
        return format!(
            "{}({})..{}({})",
            level_input_text(&v["lower_input"]),
            scalar(&v["lower"]),
            level_input_text(&v["upper_input"]),
            scalar(&v["upper"])
        );
    }
    format!("{}({})", limit_input_text(v), scalar(&v["limit"]))
}

/// `risk.history` as a table, then `== rows=… has_more=… next_cursor=…`.
pub fn risk_history_table(page: &Value) -> String {
    let rows: Vec<Value> = rows_of(&page["items"])
        .iter()
        .map(|r| {
            let actor = match (&r["actor_username"], &r["actor_role"]) {
                (Value::String(u), _) => u.clone(),
                (_, Value::Null) => "system".into(),
                (_, role) => scalar(role),
            };
            with_fields(
                r,
                vec![
                    ("before_text", risk_state_text(&r["before"])),
                    ("after_text", risk_state_text(&r["after"])),
                    ("actor_text", actor),
                ],
            )
        })
        .collect();
    let mut out = grid(&owned(RISK_HISTORY), &rows);
    out.push(format!(
        "== rows={} has_more={} next_cursor={}",
        rows.len(),
        page["has_more"].as_bool().unwrap_or(false),
        scalar(&page["next_cursor"])
    ));
    out.join("\n")
}

/// Goals of a task in JSON as `qty>=20000,value>=30000000,avg_cost<=1650.00`; `-` for none.
fn task_goals_text(g: &Value) -> String {
    let parts: Vec<String> = ["qty", "value", "avg_cost"]
        .iter()
        .filter_map(|k| {
            let goal = g.get(*k).filter(|v| v.is_object())?;
            let cmp = if goal["cmp"] == "lte" { "<=" } else { ">=" };
            Some(format!("{k}{cmp}{}", scalar(&goal["value"])))
        })
        .collect();
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join(",")
    }
}

/// How the goals stood (a judgement's or the position now's `goals`) as
/// `qty:8000:unmet,avg_cost:19.5925:met`; `-` for none.
fn task_checks_text(g: &Value) -> String {
    let parts: Vec<String> = ["qty", "value", "avg_cost"]
        .iter()
        .filter_map(|k| {
            let c = g.get(*k).filter(|v| v.is_object())?;
            Some(format!(
                "{k}:{}:{}",
                scalar(&c["diff"]),
                if c["met"].as_bool().unwrap_or(false) {
                    "met"
                } else {
                    "unmet"
                }
            ))
        })
        .collect();
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join(",")
    }
}

/// The acting user of a history row: its username, its role, or `system`.
fn actor_text(r: &Value) -> String {
    match (&r["actor_username"], &r["actor_role"]) {
        (Value::String(u), _) => u.clone(),
        (_, Value::Null) => "system".into(),
        (_, role) => scalar(role),
    }
}

/// Columns of `task.list`.
const TASK_LIST: &[(&str, &str)] = &[
    ("TASK", "task_id"),
    ("FUND", "fund"),
    ("REV", "rev"),
    ("MARKET", "market"),
    ("SYMBOL", "symbol"),
    ("NAME", "symbol_name"),
    ("GOALS", "goals_text"),
    ("DEADLINE", "deadline"),
    ("LAST_TRADING_DAY", "last_trading_day"),
    ("DAYS_LEFT", "days_left"),
    ("STATE", "state"),
    ("IN_PROGRESS", "counts.in_progress"),
    ("ACHIEVED", "counts.achieved"),
    ("MISSED", "counts.missed"),
    ("LAST_EVAL", "last_eval_day"),
    ("CREATED_BY", "created_by"),
];
/// Columns of the accounts of a task.
const TASK_ACCOUNTS: &[(&str, &str)] = &[
    ("ACCOUNT", "full_account"),
    ("NAME", "account_name"),
    ("STATUS", "status"),
    ("STATUS_REV", "status_rev"),
    ("JUDGED_FROM", "judged_from"),
    ("EVAL_DAY", "last_eval.day"),
    ("EVAL_QTY", "last_eval.qty"),
    ("EVAL_VALUE", "last_eval.value"),
    ("EVAL_AVG_COST", "last_eval.avg_cost"),
    ("EVAL_GOALS", "eval_text"),
    ("LIVE_QTY", "live.qty"),
    ("LIVE_VALUE", "live.value"),
    ("LIVE_AVG_COST", "live.avg_cost"),
    ("LIVE_GOALS", "live_text"),
    ("ENDED_UTC", "ended_us"),
];
/// Columns of `task.history` with `kind` `revisions`.
const TASK_REVISIONS: &[(&str, &str)] = &[
    ("TASK", "task_id"),
    ("REV", "rev"),
    ("TIME_UTC", "created_us"),
    ("OP", "op"),
    ("CHANGED", "changed"),
    ("SUBSTANTIVE", "substantive"),
    ("GOALS", "goals_text"),
    ("DEADLINE", "content.deadline"),
    ("STATE", "content.state"),
    ("ACCOUNTS", "content.accounts"),
    ("ADDED", "content.added"),
    ("REMOVED", "content.removed"),
    ("REOPENED", "reopened"),
    ("ACTOR", "actor_text"),
    ("REASON", "reason"),
];
/// Columns of `task.history` with `kind` `evals`.
const TASK_EVALS: &[(&str, &str)] = &[
    ("TASK", "task_id"),
    ("ACCOUNT", "full_account"),
    ("EVAL_DAY", "eval_day"),
    ("REV", "rev"),
    ("BEFORE", "status_before"),
    ("AFTER", "status_after"),
    ("CLOSE_DAY", "close_day"),
    ("QTY", "figures.qty"),
    ("VALUE", "figures.value"),
    ("AVG_COST", "figures.avg_cost"),
    ("GOALS", "checks_text"),
    ("LATE", "late"),
    ("COST_EXACT", "cost_exact"),
    ("RUN", "run_id"),
];

/// `task.list` as a table, then `== rows=… has_more=… next_cursor=…`.
pub fn task_list_table(page: &Value) -> String {
    let rows: Vec<Value> = rows_of(&page["items"])
        .iter()
        .map(|r| with_fields(r, vec![("goals_text", task_goals_text(&r["goals"]))]))
        .collect();
    let mut out = grid(&owned(TASK_LIST), &rows);
    out.push(format!(
        "== rows={} has_more={} next_cursor={}",
        rows.len(),
        page["has_more"].as_bool().unwrap_or(false),
        scalar(&page["next_cursor"])
    ));
    out.join("\n")
}

/// One task (`task.get` and the writes): the task lines, then its accounts and the accounts
/// removed from it.
pub fn task_view_text(v: &Value) -> String {
    let mut out = Vec::new();
    for k in [
        "task_id",
        "rev",
        "fund",
        "state",
        "market",
        "symbol",
        "symbol_name",
        "ccy",
    ] {
        out.push(format!("{k}: {}", scalar(&v[k])));
    }
    out.push(format!("goals: {}", task_goals_text(&v["goals"])));
    for k in ["deadline", "last_trading_day", "note", "qty_unit", "created_by"] {
        out.push(format!("{k}: {}", scalar(&v[k])));
    }
    for k in ["created_us", "updated_us", "closed_us"] {
        out.push(format!("{k}: {}", time_us(&v[k])));
    }
    let r = &v["last_revision"];
    out.push(format!(
        "last_revision: rev={} op={} changed={} at={} by={} reason={}",
        scalar(&r["rev"]),
        scalar(&r["op"]),
        scalar(&r["changed"]),
        time_us(&r["at_us"]),
        scalar(&r["by"]),
        scalar(&r["reason"])
    ));
    let c = &v["counts"];
    out.push(format!(
        "counts: in_progress={} achieved={} missed={}",
        scalar(&c["in_progress"]),
        scalar(&c["achieved"]),
        scalar(&c["missed"])
    ));
    let accounts = |key: &str| -> Vec<Value> {
        rows_of(&v[key])
            .iter()
            .map(|a| {
                let live = match (&a["live"], &a["live_error"]) {
                    (Value::Null, Value::String(e)) => e.clone(),
                    (l, _) => task_checks_text(&l["goals"]),
                };
                with_fields(
                    a,
                    vec![
                        ("eval_text", task_checks_text(&a["last_eval"]["goals"])),
                        ("live_text", live),
                    ],
                )
            })
            .collect()
    };
    out.push("accounts:".into());
    out.extend(grid(&owned(TASK_ACCOUNTS), &accounts("accounts")));
    let removed = accounts("removed_accounts");
    if !removed.is_empty() {
        out.push("removed accounts:".into());
        out.extend(grid(&owned(TASK_ACCOUNTS), &removed));
    }
    out.join("\n")
}

/// `task.history` as a table of revisions or of daily judgements (by its rows), then
/// `== rows=… has_more=… next_cursor=…`.
pub fn task_history_table(page: &Value) -> String {
    let items = rows_of(&page["items"]);
    let evals = items.first().is_some_and(|r| r.get("eval_day").is_some());
    let rows: Vec<Value> = items
        .iter()
        .map(|r| {
            if evals {
                with_fields(r, vec![("checks_text", task_checks_text(&r["figures"]["goals"]))])
            } else {
                with_fields(
                    r,
                    vec![
                        ("goals_text", task_goals_text(&r["content"]["goals"])),
                        ("actor_text", actor_text(r)),
                    ],
                )
            }
        })
        .collect();
    let mut out = grid(&owned(if evals { TASK_EVALS } else { TASK_REVISIONS }), &rows);
    out.push(format!(
        "== rows={} has_more={} next_cursor={}",
        rows.len(),
        page["has_more"].as_bool().unwrap_or(false),
        scalar(&page["next_cursor"])
    ));
    out.join("\n")
}

/// Columns of `instrument.days`.
const INSTRUMENT_DAYS: &[(&str, &str)] = &[
    ("DAY", "trading_day"),
    ("STATUS", "status"),
    ("REV", "rev"),
    ("PHASE", "phase"),
    ("ROWS", "rows"),
    ("BOARDS", "boards_text"),
    ("SOURCE", "source"),
    ("COMPUTED", "limit_computed"),
    ("MISMATCH", "mismatch"),
    ("OUTSIDE_GB2312", "name_outside_gb2312"),
    ("ATTEMPTS", "attempts"),
    ("PUBLISHED_UTC", "published_us"),
    ("LAST_ERROR", "last_error"),
];
/// Columns of `instrument.list`.
const INSTRUMENT_LIST: &[(&str, &str)] = &[
    ("CODE", "symbol"),
    ("NAME", "name"),
    ("BOARD", "board_text"),
    ("STATUS", "status_text"),
    ("FLAGS", "flags_text"),
    ("PREV_CLOSE", "prev_close"),
    ("LIMIT_UP", "limit_up"),
    ("LIMIT_DOWN", "limit_down"),
    ("PCT", "limit_pct"),
    ("LIMITS", "limit_source_text"),
    ("MIN_QTY", "min_qty"),
    ("STEP", "qty_step"),
    ("LISTED", "list_date"),
    ("INDUSTRY", "industry"),
];

/// A code of `v` by its name (`name_of` of the code), the number when the code is unknown.
fn code_text(v: &Value, name_of: impl Fn(u8) -> Option<&'static str>) -> String {
    match v.as_u64().and_then(|n| u8::try_from(n).ok()) {
        Some(n) => name_of(n).map_or_else(|| n.to_string(), str::to_string),
        None => scalar(v),
    }
}

/// `instrument.days` as a table, then `== latest_day=… latest_status=… days=…`.
pub fn instrument_days_table(answer: &Value) -> String {
    let rows: Vec<Value> = rows_of(&answer["days"])
        .iter()
        .map(|d| {
            let boards = d["board_counts"]
                .as_object()
                .map(|m| {
                    by_name(m)
                        .into_iter()
                        .map(|(k, v)| format!("{k}:{}", scalar(v)))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            with_fields(d, vec![("boards_text", boards)])
        })
        .collect();
    let mut out = grid(&owned(INSTRUMENT_DAYS), &rows);
    out.push(format!(
        "== latest_day={} latest_status={} days={}",
        scalar(&answer["latest_day"]),
        scalar(&answer["latest_status"]),
        rows.len()
    ));
    out.join("\n")
}

/// `instrument.list` as a table, then `== result=… day=… rev=… phase=… total=… rows=…
/// latest_day=… latest_status=… has_more=… next_cursor=…`.
pub fn instrument_list_table(page: &Value) -> String {
    let rows: Vec<Value> = rows_of(&page["items"])
        .iter()
        .map(|r| {
            let flags = r["flags"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .map_or_else(|| scalar(&r["flags"]), |n| Flags(n).to_string());
            with_fields(
                r,
                vec![
                    (
                        "board_text",
                        code_text(&r["board"], |n| Board::from_u8(n).map(Board::as_str)),
                    ),
                    (
                        "status_text",
                        code_text(&r["status"], |n| {
                            InstrumentStatus::from_u8(n).map(InstrumentStatus::as_str)
                        }),
                    ),
                    ("flags_text", flags),
                    (
                        "limit_source_text",
                        code_text(&r["limit_source"], |n| LimitSource::from_u8(n).map(LimitSource::as_str)),
                    ),
                ],
            )
        })
        .collect();
    let mut out = grid(&owned(INSTRUMENT_LIST), &rows);
    out.push(format!(
        "== result={} day={} rev={} phase={} total={} rows={} latest_day={} latest_status={} has_more={} next_cursor={}",
        scalar(&page["result"]),
        scalar(&page["trading_day"]),
        scalar(&page["rev"]),
        scalar(&page["phase"]),
        scalar(&page["total"]),
        rows.len(),
        scalar(&page["latest_day"]),
        scalar(&page["latest_status"]),
        page["has_more"].as_bool().unwrap_or(false),
        scalar(&page["next_cursor"])
    ));
    out.join("\n")
}

/// Every page of `params`' day, held to the first page's revision, keeping the codes that start
/// with `prefix`: one view with every row kept (the head of the last page). A page answered
/// `changed` starts the reading again once from the first page (without `rev`); any other result
/// than `ok` is answered as it came.
pub async fn instrument_list_all(
    client: &ManagerClient,
    params: &InstrumentList,
    prefix: &str,
) -> Result<InstrumentListView, Error> {
    let mut restarted = false;
    let mut q = InstrumentList {
        limit: params
            .limit
            .or(Some(kunlun_common::manager::ops::MAX_INSTRUMENT_LIST_LIMIT)),
        ..params.clone()
    };
    let mut items = Vec::new();
    loop {
        let page = client.instrument_list(q.clone()).await?;
        match page.result {
            InstrumentsResult::Ok => {}
            InstrumentsResult::Changed if !restarted => {
                eprintln!(
                    "== instruments day={} changed to rev={}; reading again from the first page",
                    page.trading_day, page.rev
                );
                restarted = true;
                items.clear();
                q = InstrumentList {
                    trading_day: params.trading_day,
                    rev: None,
                    cursor: params.cursor.clone(),
                    ..q
                };
                continue;
            }
            _ => {
                return Ok(page);
            }
        }
        items.extend(page.items.iter().filter(|i| i.symbol.starts_with(prefix)).cloned());
        if !page.has_more {
            return Ok(InstrumentListView {
                items,
                next_cursor: None,
                has_more: false,
                ..page
            });
        }
        q = InstrumentList {
            trading_day: Some(page.trading_day),
            rev: Some(page.rev),
            cursor: page.next_cursor.clone(),
            ..q
        };
    }
}

/// Columns of the finished rounds of `quote.fetch_status`.
const FETCH_ROUNDS: &[(&str, &str)] = &[
    ("DAY", "trading_day"),
    ("KIND", "kind"),
    ("AT", "at"),
    ("SYMBOLS", "symbols"),
    ("SPACING_MS", "spacing_ms"),
    ("CYCLE_S", "effective_cycle_s"),
    ("NEED_MS", "need_ms"),
    ("USE", "use_text"),
    ("MAX_LATE_MS", "max_late_ms"),
    ("OK", "ok"),
    ("UNKNOWN", "unknown"),
    ("EMPTY", "empty"),
    ("ANOMALY", "anomaly"),
    ("SKIPPED", "skipped"),
    ("FALLBACK", "fallback"),
    ("FIRST", "first"),
    ("OVERRUN", "overrun_skipped"),
    ("END", "end"),
];
/// Columns of the sources of `quote.fetch_status`, one row per source of the chain in rank order.
const FETCH_SOURCES: &[(&str, &str)] = &[
    ("RANK", "rank"),
    ("NAME", "name"),
    ("ROLE", "role"),
    ("SERVING", "serving"),
    ("BREAKER", "breaker.state"),
    ("UNTIL_UTC", "breaker.until_us"),
    ("TRIPS", "breaker.trips"),
    ("OK", "today.ok"),
    ("UNKNOWN", "today.unknown"),
    ("EMPTY", "today.empty"),
    ("ANOMALY", "today.anomaly"),
    ("BLOCKED", "today.blocked"),
    ("P50_MS", "today.latency_ms.p50"),
    ("P95_MS", "today.latency_ms.p95"),
    ("MAX_MS", "today.latency_ms.max"),
    ("SKEW_MS", "clock_skew_ms"),
    ("LAST_REASON", "breaker.last_reason"),
];
/// Columns of the symbols of `quote.fetch_status`.
const FETCH_SYMBOLS: &[(&str, &str)] = &[
    ("SYMBOL", "symbol"),
    ("EXCH", "exchange"),
    ("ACTIVE", "active"),
    ("TIER", "tier"),
    ("REASONS", "reasons_text"),
    ("LAST_FETCH_UTC", "last_fetch_us"),
    ("OUTCOME", "last_outcome"),
    ("SOURCE", "last_source"),
    ("NEXT_FETCH_UTC", "next_text"),
    ("FETCHES", "today.fetches"),
    ("OK", "today.ok"),
    ("FAILED", "today.failed"),
    ("AVG_MS", "today.avg_ms"),
    ("MAX_MS", "today.max_ms"),
    ("EMPTY_STREAK", "empty_streak"),
    ("HISTORY", "history"),
];

/// `key=value` of the members `keys` of `v` (a `_us` member as a UTC time; `a.b` a nested one).
fn pairs(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| format!("{k}={}", cell(v, k)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `part` of `whole` as a percentage with one decimal (`52.0%`); `-` without a whole.
fn per_mille_text(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "-".into();
    }
    let pm = (u128::from(part) * 1_000 + u128::from(whole) / 2) / u128::from(whole);
    format!("{}.{}%", pm / 10, pm % 10)
}

/// Why a symbol of `quote.fetch_status` is fetched: its subscribers, `watchlist`, and `linger`
/// while it is kept after its last subscriber left; `-` for none.
fn fetch_reasons_text(s: &Value) -> String {
    let mut reasons: Vec<String> = s["subscribers"]
        .as_array()
        .map(|a| a.iter().map(scalar).collect())
        .unwrap_or_default();
    if s["watchlist"].as_bool().unwrap_or(false) {
        reasons.push("watchlist".into());
    }
    if !s["lingering_until_us"].is_null() {
        reasons.push("linger".into());
    }
    if reasons.is_empty() {
        "-".into()
    } else {
        reasons.join(",")
    }
}

/// `quote.fetch_status`: the overview as `key: …` lines (the after-close revision as `revise:`,
/// `-` from a kunlun-quote without it), then the finished rounds, the sources (in rank order: the
/// primary, then the fallbacks) and the symbols as tables, then
/// `== rounds=… sources=… symbols=… active=…`.
pub fn fetch_status_text(v: &Value) -> String {
    let mut out = Vec::new();
    for k in ["market", "trading_day", "state"] {
        out.push(format!("{k}: {}", scalar(&v[k])));
    }
    out.push(format!("as_of_us: {}", time_us(&v["as_of_us"])));
    out.push(format!(
        "settings: {}",
        pairs(
            &v["settings"],
            &[
                "cycle_s",
                "bar_period_s",
                "settle_s",
                "min_interval_ms",
                "jitter_pct",
                "reserve_pct",
                "overflow",
                "max_symbols",
                "request_timeout_ms",
                "history_bars"
            ]
        )
    ));
    out.push(format!(
        "capacity: {}",
        pairs(
            &v["capacity"],
            &[
                "budget_ms",
                "symbols",
                "active",
                "effective_cycle_s",
                "first_queue",
                "history_pending"
            ]
        )
    ));
    let round = &v["round"];
    out.push(if round.is_object() {
        format!(
            "round: {}",
            pairs(
                round,
                &[
                    "kind",
                    "at",
                    "started_us",
                    "done",
                    "total",
                    "spacing_ms",
                    "effective_cycle_s",
                    "need_ms",
                    "late_ms"
                ]
            )
        )
    } else {
        "round: -".into()
    });
    let next = &v["next_round"];
    out.push(if next.is_object() {
        format!("next_round: {}", pairs(next, &["kind", "at", "at_us"]))
    } else {
        "next_round: -".into()
    });
    out.push(format!(
        "today: {}",
        pairs(
            &v["today"],
            &[
                "since_us",
                "requests",
                "overruns",
                "stretched_s",
                "max_active",
                "capacity_high_us",
                "fallback.primary_failed",
                "fallback.primary_paused"
            ]
        )
    ));
    let revise = &v["revise"];
    out.push(if revise.is_object() {
        format!(
            "revise: {}",
            pairs(
                revise,
                &[
                    "state",
                    "source",
                    "at",
                    "day",
                    "symbols",
                    "served",
                    "changed",
                    "relabeled",
                    "inserted",
                    "failed",
                    "attempts",
                    "finished_us"
                ]
            )
        )
    } else {
        "revise: -".into()
    });
    let budget = v["capacity"]["budget_ms"].as_u64().unwrap_or(0);
    let rounds: Vec<Value> = rows_of(&v["rounds"])
        .iter()
        .map(|r| {
            with_fields(
                r,
                vec![(
                    "use_text",
                    r["need_ms"]
                        .as_u64()
                        .map_or_else(|| "-".into(), |n| per_mille_text(n, budget)),
                )],
            )
        })
        .collect();
    out.push("rounds:".into());
    out.extend(grid(&owned(FETCH_ROUNDS), &rounds));
    let mut sources = rows_of(&v["sources"]);
    sources.sort_by_key(|s| s["rank"].as_u64().unwrap_or(0));
    out.push("sources:".into());
    out.extend(grid(&owned(FETCH_SOURCES), &sources));
    let symbols: Vec<Value> = rows_of(&v["symbols"])
        .iter()
        .map(|s| {
            let next = time_us(&s["next_fetch_us"]);
            let next = if s["next_fetch_estimated"].as_bool().unwrap_or(false) && next != "-" {
                format!("~{next}")
            } else {
                next
            };
            with_fields(s, vec![("reasons_text", fetch_reasons_text(s)), ("next_text", next)])
        })
        .collect();
    out.push("symbols:".into());
    out.extend(grid(&owned(FETCH_SYMBOLS), &symbols));
    let active = symbols
        .iter()
        .filter(|s| s["active"].as_bool().unwrap_or(false))
        .count();
    out.push(format!(
        "== rounds={} sources={} symbols={} active={active}",
        rounds.len(),
        sources.len(),
        symbols.len()
    ));
    out.join("\n")
}

/// An object as `key: value` lines; nested objects as indented sections.
pub fn key_values(v: &Value) -> String {
    fn walk(v: &Value, indent: usize, out: &mut Vec<String>) {
        let Value::Object(m) = v else {
            out.push(format!("{}{}", " ".repeat(indent), scalar(v)));
            return;
        };
        for (k, x) in by_name(m) {
            match x {
                Value::Object(inner) if !inner.is_empty() => {
                    out.push(format!("{}{k}:", " ".repeat(indent)));
                    walk(x, indent + 2, out);
                }
                _ if k.ends_with("_us") => out.push(format!("{}{k}: {}", " ".repeat(indent), time_us(x))),
                _ => out.push(format!("{}{k}: {}", " ".repeat(indent), scalar(x))),
            }
        }
    }
    let mut out = Vec::new();
    walk(v, 0, &mut out);
    out.join("\n")
}

/// The result of `op` as text.
pub fn render(op: &str, result: &Value) -> String {
    if op.starts_with("pnl.") {
        pnl_tables(op, result)
    } else if matches!(op, "risk.get" | "risk.set_limit" | "risk.set_levels" | "risk.reset") {
        risk_view_text(result)
    } else if op == "risk.list" {
        risk_list_table(result)
    } else if op == "risk.history" {
        risk_history_table(result)
    } else if matches!(op, "task.get" | "task.create" | "task.update" | "task.remove") {
        task_view_text(result)
    } else if op == "task.list" {
        task_list_table(result)
    } else if op == "task.history" {
        task_history_table(result)
    } else if op == "instrument.days" {
        instrument_days_table(result)
    } else if op == "instrument.list" {
        instrument_list_table(result)
    } else if op == "quote.fetch_status" {
        fetch_status_text(result)
    } else if result.get("items").is_some_and(Value::is_array) {
        table(op, result)
    } else {
        key_values(result)
    }
}

/// The `!!` line of an error.
pub fn error_line(e: &Error) -> String {
    match e.manager_error() {
        Some(m) => {
            let mut s = format!("!! E{:04} {}", m.code, m.slug);
            if let Some(r) = &m.reason {
                s.push_str(&format!(" reason={r}"));
            }
            if let Some(id) = e.request_id() {
                s.push_str(&format!(" request_id={id}"));
            }
            if !m.message.is_empty() {
                s.push_str(&format!(": {}", m.message));
            }
            if matches!(e, Error::RetryTimedOut { .. }) {
                s.push_str(" (not completed within the retry time limit)");
            }
            s
        }
        None => format!("!! {e}"),
    }
}

fn read_password() -> String {
    eprint!("Password: ");
    let _ = std::io::stderr().flush();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    s.trim_end_matches(['\r', '\n']).to_string()
}

/// Notes of the events while the command runs (standard error).
fn note(ev: &ManagerEvent) -> Option<String> {
    match ev {
        ManagerEvent::Server { event } => match &event.body {
            EventBody::StoreMode(m) => {
                let mut s = format!(
                    "== store mode={} reason={}",
                    scalar(&serde_json::to_value(m.mode).unwrap_or_default()),
                    m.reason.map(|r| r.as_str()).unwrap_or("-")
                );
                if m.data_restarts > 0 || m.launcher_gave_up {
                    s.push_str(&format!(
                        " data_restarts={} launcher_gave_up={}",
                        m.data_restarts, m.launcher_gave_up
                    ));
                }
                Some(s)
            }
            EventBody::AccountEmergency(e) => Some(format!(
                "== emergency account={} state={} generation={} record={}",
                e.full_account,
                scalar(&serde_json::to_value(e.state).unwrap_or_default()),
                e.generation,
                e.record_uid
            )),
            EventBody::TransferState(t) => Some(format!(
                "== transfer {} {} state={} event={} applied={} cut={} reason={}",
                t.txn_uid,
                scalar(&serde_json::to_value(t.kind).unwrap_or_default()),
                scalar(&serde_json::to_value(t.state).unwrap_or_default()),
                scalar(&serde_json::to_value(t.event_kind).unwrap_or_default()),
                t.applied_amount_minor
                    .or(t.applied_qty)
                    .map_or("-".into(), |v| v.to_string()),
                t.cut_amount_minor.or(t.cut_qty).map_or("-".into(), |v| v.to_string()),
                t.reason_code.as_deref().unwrap_or("-")
            )),
            EventBody::SessionRevoked(r) => Some(format!("!! session revoked: {}", r.reason)),
            EventBody::Announcement(a) => {
                let key = a
                    .occ
                    .as_ref()
                    .map_or_else(|| format!("#{}", a.id), |d| format!("#{}@{d}", a.id));
                Some(format!(
                    "== announcement {key} {} [{}/{}] state={} rev={}",
                    kunlun_common::announce::code_text(a.code),
                    a.cat.as_str(),
                    a.sev.as_str(),
                    a.state.as_str(),
                    a.rev
                ))
            }
            _ => None,
        },
        ManagerEvent::Queue { change }
            if !change.removed && matches!(change.entry.state, EntryState::Retrying | EntryState::InDoubt) =>
        {
            let e = &change.entry;
            let wait = e.next_at_ms.map(|t| {
                format!(
                    " next_at={}",
                    DateTime::<Utc>::from_timestamp_millis(t)
                        .map(|d| d.format("%H:%M:%S%.3f").to_string())
                        .unwrap_or_default()
                )
            });
            Some(format!(
                ".. {} request_id={} op={} attempt={} reason={}{}",
                if e.state == EntryState::InDoubt {
                    "awaiting confirmation"
                } else {
                    "retrying"
                },
                e.request_id,
                e.op,
                e.attempt,
                e.reason.as_deref().unwrap_or("-"),
                wait.unwrap_or_default()
            ))
        }
        ManagerEvent::Reconnecting { attempt, delay_ms, .. } => {
            Some(format!("== reconnecting attempt={attempt} delay_ms={delay_ms}"))
        }
        ManagerEvent::Disconnected { reason } => Some(format!("!! disconnected: {reason:?}")),
        _ => None,
    }
}

/// Runs one manager command; returns the process exit code.
pub async fn run(args: ManagerArgs) -> ExitCode {
    let backup_ports = || {
        let (ports, notes) = parse_backup_ports(args.backup_ports.as_deref());
        for note in notes {
            eprintln!("warning: --backup-ports: {note}");
        }
        ports
    };
    let (endpoint, how) = match (&args.direct, &args.ca, args.insecure_dev) {
        (Some(addr), _, _) => (Endpoint::Direct { addr: addr.clone() }, "direct"),
        (None, Some(ca), _) => (
            Endpoint::Gateway {
                addr: args.addr.clone(),
                trust: TrustAnchor::CaPemFile(ca.clone()),
                backup_ports: backup_ports(),
            },
            "TLS",
        ),
        (None, None, true) => {
            eprintln!(
                "warning: --insecure-dev skips server certificate verification; use it for local development only"
            );
            (
                Endpoint::Gateway {
                    addr: args.addr.clone(),
                    trust: TrustAnchor::InsecureDev,
                    backup_ports: backup_ports(),
                },
                "TLS",
            )
        }
        (None, None, false) => {
            eprintln!("kunlun-cli manager: TLS requires --ca <pem>, or --insecure-dev for local development, or --direct <addr> on the proxy host");
            return ExitCode::from(EXIT_LOGIN_FAILED);
        }
    };
    let user = args
        .user
        .clone()
        .or_else(|| {
            std::env::var("KUNLUN_MANAGER_USER")
                .ok()
                .filter(|u| !u.trim().is_empty())
        })
        .unwrap_or_else(|| "admin".into());
    let password = args
        .password
        .clone()
        .or_else(|| std::env::var("KUNLUN_MANAGER_PASSWORD").ok())
        .unwrap_or_else(read_password);
    let (client, mut events) = match ManagerClient::builder(endpoint, user.clone(), password)
        .client_version(concat!("kunlun-cli/", env!("CARGO_PKG_VERSION")))
        .no_reconnect()
        .connect()
        .await
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}", error_line(&e));
            return ExitCode::from(EXIT_LOGIN_FAILED);
        }
    };
    if let Some(s) = client.session() {
        let role = scalar(&serde_json::to_value(s.user.role).unwrap_or_default());
        let addr = client.connected_addr().unwrap_or_default();
        eprintln!(
            "== connected to {addr} ({how}) user={} role={role} session={}",
            s.user.username, s.session_id
        );
    }
    let printer = tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            if let Some(line) = note(&ev) {
                eprintln!("{line}");
            }
        }
    });
    let code = execute(&client, args.command, args.request_id, args.json).await;
    client.close().await;
    drop(client);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), printer).await;
    code
}

/// Runs the command on a connected client: reads the settings version a risk write or the
/// revision a task write left out, then sends the call and prints its result; returns the exit
/// code.
async fn execute(
    client: &ManagerClient,
    mut command: ManagerCommand,
    request_id: Option<String>,
    json: bool,
) -> ExitCode {
    if let Some(account) = command.risk_version_to_read() {
        match client.risk_get(AccountKey { full_account: account }).await {
            Ok(view) => {
                eprintln!(
                    "== risk account={account} version={} (read with risk.get)",
                    view.version
                );
                command.set_risk_version(view.version);
            }
            Err(e) => {
                return failed(&e, json);
            }
        }
    }
    if let Some(task_id) = command.task_rev_to_read() {
        match client
            .task_get(TaskGet {
                task_id,
                live: false,
                include_removed: false,
            })
            .await
        {
            Ok(view) => {
                eprintln!("== task task_id={task_id} rev={} (read with task.get)", view.rev);
                command.set_task_rev(view.rev);
            }
            Err(e) => {
                return failed(&e, json);
            }
        }
    }
    if let ManagerCommand::Instrument(cmd) = &command {
        if let (Some(prefix), Op::InstrumentList(params)) = (cmd.reads_every_page(), operation(&command)) {
            return match instrument_list_all(client, &params, prefix).await {
                Ok(view) => {
                    let result = serde_json::to_value(&view).unwrap_or_default();
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
                    } else {
                        println!("{}", instrument_list_table(&result));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => failed(&e, json),
            };
        }
    }
    let call = call(&command, request_id);
    let op = call.op.name();
    match client.request(call).await {
        Ok(answer) => {
            if json {
                println!("{}", serde_json::to_string_pretty(&answer.result).unwrap_or_default());
            } else {
                println!("{}", render(op, &answer.result));
                if answer.replayed {
                    eprintln!(
                        "== replayed: the original result of request_id={}",
                        answer.request_id.as_deref().unwrap_or("-")
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => failed(&e, json),
    }
}

/// Prints the error that ended the command (and its JSON with `--json`); exit code 1.
fn failed(e: &Error, json: bool) -> ExitCode {
    eprintln!("{}", error_line(e));
    if json {
        println!("{}", serde_json::to_string_pretty(e).unwrap_or_default());
    }
    ExitCode::from(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        args: ManagerArgs,
    }

    fn parse(line: &[&str]) -> ManagerArgs {
        let mut argv = vec!["manager"];
        argv.extend_from_slice(line);
        Cli::try_parse_from(argv)
            .unwrap_or_else(|e| panic!("{line:?}: {e}"))
            .args
    }

    fn json_of(line: &[&str]) -> Value {
        let a = parse(line);
        serde_json::from_slice(&call(&a.command, a.request_id).encode().unwrap()).unwrap()
    }

    #[test]
    fn commands_become_calls() {
        let v = json_of(&[
            "--direct",
            "127.0.0.1:7778",
            "account",
            "create",
            "B001",
            "Client one",
            "--markets",
            "cna,fx",
        ]);
        assert_eq!(v["op"], "account.create");
        assert_eq!(
            v["params"],
            json!({"fund_code": "B001", "name": "Client one", "markets": ["cna", "fx"]})
        );
        assert_eq!(
            v["request_id"].as_str().unwrap().len(),
            32,
            "a write gets a new idempotency key"
        );
        let v = json_of(&[
            "--request-id",
            "r-7",
            "fund",
            "create",
            "B002",
            "Two",
            "--manager",
            "mgr02",
        ]);
        assert_eq!(
            (v["request_id"].as_str(), v["params"]["first_manager"].clone()),
            (
                Some("r-7"),
                json!({"kind": "new", "username": "mgr02", "display_name": ""})
            )
        );
        let v = json_of(&[
            "account",
            "list",
            "--fund",
            "B001",
            "--status",
            "suspended",
            "--limit",
            "20",
        ]);
        assert_eq!(
            (v["op"].as_str(), v.get("request_id")),
            (Some("account.list"), None),
            "reads carry no key"
        );
        assert_eq!(v["params"], json!({"fund": "B001", "status": "suspended", "limit": 20}));
        let v = json_of(&[
            "account",
            "close",
            "B0010000001",
            "--version",
            "3",
            "--reason",
            "client left",
        ]);
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "version": 3, "reason": "client left"})
        );
        let v = json_of(&[
            "user",
            "create",
            "mgr03",
            "--fund",
            "B001",
            "--fund",
            "B002",
            "--new-password",
            "a-long-password",
        ]);
        assert_eq!(
            v["params"],
            json!({"username": "mgr03", "display_name": "", "role": "manager", "password": "a-long-password", "funds": ["B001", "B002"]})
        );
        assert_eq!(
            json_of(&["user", "reset-password", "7"])["params"],
            json!({"user_id": 7})
        );
        assert_eq!(json_of(&["store", "status"])["op"], "store.status");
        assert_eq!(
            json_of(&["audit", "list", "--op", "account.create"])["params"],
            json!({"op": "account.create"})
        );
        assert_eq!(json_of(&["whoami"])["op"], "session.info");
        assert_eq!(
            json_of(&["fund", "update", "B001", "--version", "2", "--status", "closed"])["params"],
            json!({"code": "B001", "version": 2, "status": "closed"})
        );
        let v = json_of(&[
            "account",
            "emergency-suspend",
            "B0010000002",
            "--reason",
            "compromised password",
        ]);
        assert_eq!(
            (v["op"].as_str(), v["params"].clone()),
            (
                Some("account.emergency_suspend"),
                json!({"full_account": "B0010000002", "reason": "compromised password"})
            )
        );
        assert!(v["request_id"].is_string(), "a write");
    }

    #[test]
    fn bank_transfer_and_ledger_commands_become_calls() {
        let v = json_of(&[
            "bank", "fund", "B001", "--symbol", "600519", "--qty", "3000000", "--px", "1500.00", "--reason", "initial",
        ]);
        assert_eq!(v["op"], "bank.adjust");
        assert_eq!(
            v["params"],
            json!({"fund_code": "B001", "kind": "fund", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 3000000, "cost": {"px": "1500.00", "fee": "0", "tax": "0"}, "reason": "initial"})
        );
        let v = json_of(&[
            "bank",
            "defund",
            "B001",
            "--ccy",
            "CNY",
            "--zeroing",
            "--reason",
            "take back",
        ]);
        assert_eq!(
            v["params"],
            json!({"fund_code": "B001", "kind": "defund", "asset_kind": "cash", "ccy": "CNY", "zeroing": true, "reason": "take back"})
        );
        assert_eq!(
            json_of(&["bank", "get", "B001"]),
            json!({"op": "bank.get", "params": {"fund_code": "B001"}})
        );
        let v = json_of(&[
            "--request-id",
            "r-77",
            "transfer",
            "allocate",
            "B0010000001",
            "--ccy",
            "CNY",
            "--amount",
            "50000000",
        ]);
        assert_eq!(
            (v["request_id"].as_str(), v["params"].clone()),
            (
                Some("r-77"),
                json!({"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 50000000, "reason": ""})
            )
        );
        let v = json_of(&[
            "transfer",
            "recall",
            "B0010000001",
            "--symbol",
            "600519",
            "--qty",
            "500000",
            "--cost-basis",
            "1712.5",
            "--deny-partial",
        ]);
        assert_eq!(
            (v["params"]["partial_policy"].clone(), v["params"]["cost_basis"].clone()),
            (json!("deny"), json!("1712.5"))
        );
        assert_eq!(
            json_of(&["transfer", "list", "--state", "pending"])["params"],
            json!({"state": "pending"})
        );
        assert_eq!(
            json_of(&["ledger", "get", "01JD00000000000000000000T4"])["op"],
            "ledger.get"
        );
        assert_eq!(
            json_of(&["ledger", "list", "--account", "B0010000001", "--limit", "5"])["params"],
            json!({"account": "B0010000001", "limit": 5})
        );
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(
            bad(&["transfer", "allocate", "B0010000001", "--amount", "1"]),
            "an asset is required"
        );
        assert!(
            bad(&[
                "transfer",
                "allocate",
                "B0010000001",
                "--ccy",
                "CNY",
                "--symbol",
                "600519",
                "--amount",
                "1"
            ]),
            "one asset"
        );
        assert!(
            bad(&["bank", "fund", "B001", "--ccy", "CNY", "--amount", "1"]),
            "a reason is required"
        );
    }

    #[test]
    fn transfers_of_shares_name_their_cost_basis() {
        let v = json_of(&[
            "transfer",
            "allocate",
            "B0010000001",
            "--symbol",
            "600519",
            "--qty",
            "1000",
            "--cost-basis",
            "1500.00",
            "--reason",
            "seed",
        ]);
        assert_eq!(v["op"], "transfer.allocate");
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1000, "cost_basis": "1500.00", "reason": "seed"})
        );
        // Recalling everything recallable names the cost basis too; spaces around it are dropped.
        let v = json_of(&[
            "transfer",
            "recall",
            "B0010000001",
            "--symbol",
            "600519",
            "--zeroing",
            "--cost-basis",
            " 14 ",
        ]);
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "zeroing": true, "partial_policy": "allow", "cost_basis": "14", "reason": ""})
        );
        let v = json_of(&[
            "transfer",
            "recall",
            "B0010000001",
            "--symbol",
            "600519",
            "--qty",
            "500",
            "--cost-basis",
            "0.0001",
        ]);
        assert_eq!(v["params"]["cost_basis"], "0.0001");
        // Cash takes none.
        let v = json_of(&["transfer", "recall", "B0010000001", "--ccy", "CNY", "--amount", "100"]);
        assert!(v["params"].get("cost_basis").is_none(), "{v}");

        let refusal = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv)
                .expect_err("refused by the parser")
                .to_string()
        };
        for line in [
            &[
                "transfer",
                "allocate",
                "B0010000001",
                "--symbol",
                "600519",
                "--qty",
                "1000",
            ][..],
            &[
                "transfer",
                "recall",
                "B0010000001",
                "--symbol",
                "600519",
                "--qty",
                "1000",
            ][..],
            &["transfer", "recall", "B0010000001", "--symbol", "600519", "--zeroing"][..],
        ] {
            let e = refusal(line);
            assert!(e.contains("--cost-basis"), "shares need a cost basis: {line:?}: {e}");
        }
        for line in [
            &[
                "transfer",
                "allocate",
                "B0010000001",
                "--ccy",
                "CNY",
                "--amount",
                "100",
                "--cost-basis",
                "12",
            ][..],
            &[
                "transfer",
                "recall",
                "B0010000001",
                "--ccy",
                "CNY",
                "--zeroing",
                "--cost-basis",
                "12",
            ][..],
        ] {
            let e = refusal(line);
            assert!(
                e.contains("--cost-basis") && e.contains("--ccy"),
                "cash takes no cost basis: {line:?}: {e}"
            );
        }
        for basis in [
            "0", "0.0000", "12.34567", "12.50000", "1e3", ".5", "12.", "-12", "+12", "1,712.5", "abc",
        ] {
            let arg = format!("--cost-basis={basis}");
            let e = refusal(&[
                "transfer",
                "allocate",
                "B0010000001",
                "--symbol",
                "600519",
                "--qty",
                "1000",
                &arg,
            ]);
            assert!(
                e.contains("is not a decimal above 0 with at most 4 decimal places"),
                "{basis}: {e}"
            );
        }
    }

    #[test]
    fn pnl_commands_become_calls() {
        assert_eq!(json_of(&["pnl", "fund"]), json!({"op": "pnl.fund", "params": {}}));
        assert_eq!(
            json_of(&["pnl", "fund", "--fund", "B001", "--market", "fx", "--ccy", "USD"])["params"],
            json!({"fund": "B001", "market": "fx", "ccy": "USD"})
        );
        assert_eq!(
            json_of(&["pnl", "accounts", "--fund", "B002"]),
            json!({"op": "pnl.accounts", "params": {"fund": "B002"}})
        );
        let v = json_of(&["pnl", "account-detail", "B0010000001", "--ccy", "CNY"]);
        assert_eq!(
            (v["op"].as_str(), v["params"].clone(), v.get("request_id")),
            (
                Some("pnl.account_detail"),
                json!({"full_account": "B0010000001", "ccy": "CNY"}),
                None
            )
        );
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["pnl", "account-detail"]), "an account is required");
        assert!(bad(&["pnl", "fund", "--market", "nyse"]));
    }

    #[test]
    fn pnl_answers_print_as_tables_per_currency() {
        let answer = json!({"as_of_us": 1_762_300_800_000_000i64, "trading_days": {"cna": 20261105, "fx": null}, "rows": [
            {"level": "fund", "node_key": "F|B001", "fund": "B001", "market": "cna", "ccy": "CNY", "trading_day": 20261105, "accounts": 2,
             "day_pnl": "1000", "fee": "3.5", "tax": "0", "day_net": "996.5", "realized": "500", "unrealized": "496.5", "market_value": "150000", "cum_realized": "500",
             "transfer_pnl": {"day": "3000", "cum": "-656.24"}},
            {"level": "fund", "node_key": "F|B001", "fund": "B001", "market": "fx", "ccy": "USD", "trading_day": 20261105, "accounts": 1,
             "day_pnl": "-25.5", "fee": "1", "tax": "0", "day_net": "-26.5", "realized": "0", "unrealized": "-26.5", "market_value": "1083.45", "cum_realized": "0"}
        ]});
        let text = render("pnl.fund", &answer);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            [
                "FUND",
                "MARKET",
                "CCY",
                "DAY",
                "ACCOUNTS",
                "DAY_PNL",
                "FEE",
                "TAX",
                "DAY_NET",
                "REALIZED",
                "UNREALIZED",
                "MKT_VALUE",
                "CUM_REALIZED",
                "MDD",
                "MDD_PCT",
                "RF",
                "DD_SINCE",
                "TRANSFER_PNL_DAY",
                "TRANSFER_PNL_CUM"
            ]
        );
        assert_eq!(
            lines[1].split_whitespace().collect::<Vec<_>>(),
            [
                "B001", "cna", "CNY", "20261105", "2", "1000", "3.5", "0", "996.5", "500", "496.5", "150000", "500",
                "-", "-", "-", "-", "3000", "-656.24"
            ],
            "rows of a kunlun-position without drawdowns"
        );
        assert_eq!(lines[2].split_whitespace().nth(2), Some("USD"), "one row per currency");
        assert_eq!(
            lines[2].split_whitespace().skip(17).collect::<Vec<_>>(),
            ["-", "-"],
            "the bank transfer PnL is on the A-share CNY row only"
        );
        assert_eq!(lines[3], "== rows=2");
        assert_eq!(lines[4], "== as_of=2025-11-05 00:00:00 trading_days=cna:20261105,fx:-");
        let detail = json!({"as_of_us": 0, "trading_days": {}, "account": [], "symbols": [{"symbol": "600519", "market": "cna", "ccy": "CNY", "qty": 100}],
            "lots": [{"symbol": "600519", "open_day": 20261104, "qty": 100, "open_px": "1500.00", "cost": "150150", "open_exec_id": "A1"}],
            "cash": [{"ccy": "CNY", "cash": "2000000", "recallable": "2000000"}]});
        let text = render("pnl.account_detail", &detail);
        let titles: Vec<&str> = text.lines().filter(|l| l.ends_with(':')).collect();
        assert_eq!(titles, ["account:", "symbols:", "lots:", "cash:"]);
        assert!(
            text.lines().any(|l| l.starts_with("CNY") && l.contains("2000000")),
            "{text}"
        );
        // Symbol rows show the established cost and the round: a running round with closes, a
        // position held before tracking started, a flat position whose round ended on the day, and
        // a row of a position service without rounds; a cost the row lacks shows 0.
        let detail = json!({"as_of_us": 0, "trading_days": {}, "account": [], "lots": [], "cash": [], "symbols": [
            {"symbol": "600519", "market": "cna", "ccy": "CNY", "qty": 100, "avg_cost": "1701.700000", "lc": "1708.290000", "lc_qty": 100, "round_since_day": 20261104, "ended_qty": 0},
            {"symbol": "300750", "market": "cna", "ccy": "CNY", "qty": 200, "avg_cost": "180.250000", "lc_qty": 0, "round_since_day": 0, "ended_qty": 0},
            {"symbol": "000001", "market": "cna", "ccy": "CNY", "qty": 0, "lc_qty": 0, "ended_lc": "10.497500", "ended_qty": 1000},
            {"symbol": "601318", "market": "cna", "ccy": "CNY", "qty": 300, "avg_cost": "45.100000"}
        ]});
        let text = render("pnl.account_detail", &detail);
        let lines: Vec<Vec<&str>> = text
            .lines()
            .skip_while(|l| *l != "symbols:")
            .skip(1)
            .take(5)
            .map(|l| l.split_whitespace().take(7).collect())
            .collect();
        assert_eq!(
            lines,
            [
                vec!["SYMBOL", "MARKET", "CCY", "QTY", "AVG_COST", "LC", "SINCE"],
                vec!["600519", "cna", "CNY", "100", "1701.700000", "1708.290000", "20261104"],
                vec!["300750", "cna", "CNY", "200", "180.250000", "0", "0"],
                vec!["000001", "cna", "CNY", "0", "0", "0", "-"],
                vec!["601318", "cna", "CNY", "300", "45.100000", "0", "-"]
            ],
            "{text}"
        );
        let ended: Vec<&str> = text
            .lines()
            .skip_while(|l| *l != "symbols:")
            .skip(1)
            .take(5)
            .map(|l| l.split_whitespace().nth(7).unwrap())
            .collect();
        assert_eq!(ended, ["ENDED_LC", "0", "0", "10.497500", "0"], "{text}");
    }

    /// The cells under `names` of the table that follows the line `title` (the first table when
    /// `title` is empty), one list per row.
    fn table_cells(text: &str, title: &str, names: &[&str]) -> Vec<Vec<String>> {
        let mut lines = text
            .lines()
            .skip_while(|l| !title.is_empty() && *l != title)
            .skip(usize::from(!title.is_empty()));
        let header: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
        let at: Vec<usize> = names
            .iter()
            .map(|n| {
                header
                    .iter()
                    .position(|h| h == n)
                    .unwrap_or_else(|| panic!("no column {n}: {text}"))
            })
            .collect();
        lines
            .take_while(|l| !l.ends_with(':') && !l.starts_with("=="))
            .map(|l| {
                let cells: Vec<&str> = l.split_whitespace().collect();
                at.iter().map(|i| cells[*i].to_string()).collect()
            })
            .collect()
    }

    /// `base` with the members of `more`.
    fn merged(base: &Value, more: Value) -> Value {
        let mut m = base.as_object().cloned().unwrap();
        m.extend(more.as_object().cloned().unwrap());
        Value::Object(m)
    }

    #[test]
    fn pnl_rows_show_the_drawdown_the_manager_app_shows() {
        // The rows of the manager-app's PnL table tests, with the texts it shows for them.
        const DD: [&str; 4] = ["MDD", "MDD_PCT", "RF", "DD_SINCE"];
        let symbol =
            json!({"level": "symbol", "full_account": "A0010000001", "fund": "A001", "market": "cna", "ccy": "CNY"});
        let symbols = vec![
            // Held, during the day: the round started at 0, P&L to date -1,040.90.
            merged(
                &symbol,
                json!({"node_key": "S|A0010000001|600000", "symbol": "600000", "qty": 5000, "cum_realized": "1464.1", "unrealized": "-2505",
                "dd_since_day": 20261113, "dd_base": "0", "dd_peak": "5459.1", "mdd": "6500", "mdd_capital": "1000000"}),
            ),
            // Bought again a moment ago: a drawdown of 3.03 rounds to 0.00%.
            merged(
                &symbol,
                json!({"node_key": "S|A0010000001|600001", "symbol": "600001", "qty": 3000, "cum_realized": "1429.1", "unrealized": "-3.03",
                "dd_since_day": 20261119, "dd_base": "1429.1", "dd_peak": "1429.1", "mdd": "3.03", "mdd_capital": "1000000"}),
            ),
            // Flat: its round ended on the trading day.
            merged(
                &symbol,
                json!({"node_key": "S|A0010000001|600002", "symbol": "600002", "qty": 0, "cum_realized": "1429.1", "mdd_capital": "1000000",
                "ended_mdd": "6000", "ended_round_pnl": "1429.1"}),
            ),
            // Held but not measured yet (or a position service without drawdowns).
            merged(
                &symbol,
                json!({"node_key": "S|A0010000001|600003", "symbol": "600003", "qty": 100, "mdd_capital": "1000000"}),
            ),
            // Without a cash record: no percentage, the recovery factor by amount.
            merged(
                &symbol,
                json!({"node_key": "S|A0010000001|600004", "symbol": "600004", "qty": 100, "unrealized": "-3.03",
                "dd_since_day": 20261119, "dd_base": "0", "dd_peak": "0", "mdd": "3.03"}),
            ),
            // A gain since the round started.
            merged(
                &symbol,
                json!({"node_key": "S|A0010000001|600005", "symbol": "600005", "qty": 200, "unrealized": "5459.1",
                "dd_since_day": 20261113, "dd_base": "0", "dd_peak": "5459.1", "mdd": "6000", "mdd_capital": "1000000"}),
            ),
        ];
        let account = json!({"level": "account", "node_key": "A|A0010000001", "fund": "A001", "full_account": "A0010000001", "market": "cna", "ccy": "CNY",
            "cum_realized": "1429.1", "unrealized": "-303.03", "dd_since_day": 20261113, "dd_base": "0", "dd_peak": "5459.1", "mdd": "6000", "mdd_capital": "1000000"});
        let detail = json!({"as_of_us": 0, "trading_days": {}, "account": [account], "symbols": symbols, "lots": [], "cash": []});
        let text = render("pnl.account_detail", &detail);
        assert_eq!(
            table_cells(&text, "symbols:", &DD),
            [
                ["6500", "0.65%", "-0.16", "20261113"],
                ["3.03", "0.00%", "0.00", "20261119"],
                ["0", "0.00%", "0.00", "-"],
                ["-", "-", "-", "-"],
                ["3.03", "-", "-1.00", "20261119"],
                ["6000", "0.60%", "0.91", "20261113"],
            ],
            "{text}"
        );
        let header = |title: &str| -> Vec<String> {
            let line = text.lines().skip_while(|l| *l != title).nth(1).unwrap();
            line.split_whitespace().map(str::to_string).collect()
        };
        assert_eq!(
            header("symbols:")[14..],
            ["MKT_VALUE", "MDD", "MDD_PCT", "RF", "DD_SINCE"],
            "the last columns, after the figures: {text}"
        );
        assert_eq!(
            table_cells(&text, "account:", &DD),
            [["6000", "0.60%", "0.19", "20261113"]],
            "{text}"
        );
        assert_eq!(
            header("account:")[11..],
            ["CUM_REALIZED", "MDD", "MDD_PCT", "RF", "DD_SINCE"],
            "{text}"
        );

        // Accounts: the P&L since the start day over the max drawdown; a kunlun-position without
        // drawdowns shows none.
        let older = json!({"level": "account", "node_key": "A|A0010000002", "fund": "A001", "full_account": "A0010000002", "market": "cna", "ccy": "CNY"});
        let text = render(
            "pnl.accounts",
            &json!({"as_of_us": 0, "trading_days": {}, "rows": [account, older]}),
        );
        assert_eq!(
            table_cells(&text, "", &DD),
            [["6000", "0.60%", "0.19", "20261113"], ["-", "-", "-", "-"]],
            "{text}"
        );

        // Funds: the columns come before the bank transfer PnL; no drawdown since the start day
        // shows 0.00% and 0.00.
        let fund = json!({"level": "fund", "fund": "A001", "node_key": "F|A001", "accounts": 2});
        let rows = json!([
            merged(
                &fund,
                json!({"market": "cna", "ccy": "CNY", "cum_realized": "6000", "dd_since_day": 20261112, "dd_base": "0", "dd_peak": "6000", "mdd": "1500",
                "mdd_capital": "3000000", "transfer_pnl": {"day": "0", "cum": "-656.24"}})
            ),
            merged(
                &fund,
                json!({"market": "fx", "ccy": "USD", "cum_realized": "112", "dd_since_day": 20261112, "dd_base": "100", "dd_peak": "112", "mdd": "0", "mdd_capital": "50000"})
            )
        ]);
        let text = render("pnl.fund", &json!({"as_of_us": 0, "trading_days": {}, "rows": rows}));
        assert_eq!(
            table_cells(&text, "", &["MDD", "MDD_PCT", "RF", "DD_SINCE", "TRANSFER_PNL_CUM"]),
            [
                ["1500", "0.05%", "4.00", "20261112", "-656.24"],
                ["0", "0.00%", "0.00", "20261112", "-"],
            ],
            "{text}"
        );
        let header: Vec<&str> = text.lines().next().unwrap().split_whitespace().collect();
        assert_eq!(
            header[12..],
            [
                "CUM_REALIZED",
                "MDD",
                "MDD_PCT",
                "RF",
                "DD_SINCE",
                "TRANSFER_PNL_DAY",
                "TRANSFER_PNL_CUM"
            ]
        );
    }

    #[test]
    fn the_fund_board_and_days_commands_become_calls() {
        assert_eq!(
            json_of(&["pnl", "board", "A001"]),
            json!({"op": "pnl.fund_board", "params": {"fund": "A001", "market": "cna"}})
        );
        let v = json_of(&["pnl", "board", "A001", "--market", "fx", "--ccy", "USD", "--all"]);
        assert_eq!(
            (v["op"].as_str(), v["params"].clone(), v.get("request_id")),
            (
                Some("pnl.fund_board"),
                json!({"fund": "A001", "market": "fx", "ccy": "USD", "all_symbols": true}),
                None
            )
        );
        assert_eq!(
            json_of(&["pnl", "days", "A001"]),
            json!({"op": "pnl.fund_days", "params": {"fund": "A001", "market": "cna"}})
        );
        let v = json_of(&[
            "pnl", "days", "A001", "--from", "20261105", "--to", "20261124", "--ccy", "CNY",
        ]);
        assert_eq!(
            v["params"],
            json!({"fund": "A001", "market": "cna", "ccy": "CNY", "from_day": 20261105, "to_day": 20261124})
        );
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["pnl", "board"]), "a fund is required");
        assert!(
            bad(&["pnl", "days", "A001", "--from", "2026-11-05"]),
            "days are YYYYMMDD numbers"
        );
        assert!(bad(&["pnl", "board", "A001", "--market", "nyse"]));
    }

    #[test]
    fn the_fund_board_and_days_print_as_tables() {
        let board = json!({"as_of_us": 1_762_300_800_000_000i64, "trading_days": {"cna": 20261125, "fx": 20261124}, "session": {"cna": true},
        "fund": [{"level": "fund", "node_key": "F|A001", "fund": "A001", "market": "cna", "ccy": "CNY", "trading_day": 20261125, "accounts": 2,
                  "day_pnl": "29900", "fee": "0", "tax": "0", "day_net": "29900", "realized": "19500", "unrealized": "123000", "market_value": "5978000",
                  "cum_realized": "19500", "cash": {"transfers": "7900000", "flows": "-5835500", "cash": "2064500"},
                  "intraday_sum": {"realized": "1400", "unrealized": "4500", "partial": false}, "session": true, "transfer_pnl": {"day": "0", "cum": "3000"}}],
        "cash": [{"ccy": "CNY", "accounts": 2, "transfers": "7900000", "flows": "-5835500", "cash": "2064500"}],
        "symbols": [
            {"level": "symbol", "node_key": "S|A0010000001|600519|0", "fund": "A001", "full_account": "A0010000001", "market": "cna", "ccy": "CNY", "symbol": "600519",
             "qty": 2800, "avg_cost": "1678.571428", "mark": "1708", "mark_kind": "quote", "day_pnl": "19800", "day_net": "19800", "realized": "0", "unrealized": "82400", "market_value": "4782400"},
            {"level": "symbol", "node_key": "S|A0010000004|600519|0", "fund": "A001", "full_account": "A0010000004", "market": "cna", "ccy": "CNY", "symbol": "600519",
             "qty": 700, "avg_cost": "1650", "mark": "1708", "mark_kind": "quote", "day_pnl": "10100", "day_net": "10100", "realized": "19500", "unrealized": "40600", "market_value": "1195600"}
        ]});
        let text = render("pnl.fund_board", &board);
        let titles: Vec<&str> = text.lines().filter(|l| l.ends_with(':')).collect();
        assert_eq!(titles, ["fund:", "cash:", "symbols:"], "{text}");
        assert_eq!(
            table_cells(
                &text,
                "fund:",
                &[
                    "FUND",
                    "DAY_NET",
                    "MKT_VALUE",
                    "TRANSFER_PNL_CUM",
                    "CASH",
                    "INTRADAY_REALIZED",
                    "INTRADAY_UNREALIZED",
                    "SESSION"
                ]
            ),
            [["A001", "29900", "5978000", "3000", "2064500", "1400", "4500", "1"]],
            "{text}"
        );
        assert_eq!(
            table_cells(&text, "cash:", &["CCY", "ACCOUNTS", "TRANSFERS", "FLOWS", "CASH"]),
            [["CNY", "2", "7900000", "-5835500", "2064500"]],
            "{text}"
        );
        assert_eq!(
            table_cells(
                &text,
                "symbols:",
                &["ACCOUNT", "SYMBOL", "QTY", "AVG_COST", "LC", "MKT_VALUE", "MDD"]
            ),
            [
                ["A0010000001", "600519", "2800", "1678.571428", "0", "4782400", "-"],
                ["A0010000004", "600519", "700", "1650", "0", "1195600", "-"]
            ],
            "{text}"
        );
        let tail: Vec<&str> = text.lines().rev().take(2).collect();
        assert_eq!(
            tail,
            [
                "== as_of=2025-11-05 00:00:00 trading_days=cna:20261125,fx:20261124",
                "== symbols=2 session=cna:1"
            ],
            "{text}"
        );

        let days = json!({"fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 1_762_300_800_000_000i64, "from_day": 20261120, "to_day": 20261124, "days": [
            {"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": 2,
             "figures": {"carry": "0", "trading": "0", "day_net": "0", "realized": "0", "unrealized": "112600", "market_value": "4782400", "cum_realized": "0"},
             "intraday": null, "cash": {"transfers": "5900000", "flows": null, "cash": null}, "drawdown": null, "transfer_pnl": {"day": "0", "cum": "0"},
             "derived": ["market_value", "transfers", "cash_mismatch"]},
            {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 1, "version": 9, "accounts": 2,
             "figures": {"carry": "0", "trading": "0", "day_net": "0", "realized": "0", "unrealized": "112600", "market_value": "4782400", "cum_realized": "0"},
             "intraday": {"realized": "0", "unrealized": "0", "partial": false}, "cash": {"transfers": "5900000", "flows": "-4700000", "cash": "1200000"},
             "drawdown": {"since_day": 20261105, "base": "0", "peak": "150000", "mdd": "37400", "capital": "5900000"}, "transfer_pnl": {"day": "0", "cum": "0"}, "derived": []}
        ], "check": {"flows_match": false, "transfers_match": true, "checked_us": 1_762_300_800_000_000i64,
                     "accounts": [{"full_account": "A0010000001", "flows": "-4700001", "position_flows": "-4700000", "transfers": "5900000", "position_transfers": "5900000"}]}});
        let text = render("pnl.fund_days", &days);
        let header: Vec<&str> = text.lines().next().unwrap().split_whitespace().collect();
        assert_eq!(
            header,
            [
                "DAY",
                "SESSION",
                "REV",
                "ACCOUNTS",
                "CARRY",
                "TRADING",
                "DAY_NET",
                "REALIZED",
                "UNREALIZED",
                "MARKET_VALUE",
                "CUM_REALIZED",
                "INTRADAY_REALIZED",
                "INTRADAY_UNREALIZED",
                "TRANSFERS",
                "FLOWS",
                "CASH",
                "MDD",
                "MDD_CAPITAL",
                "TRANSFER_PNL_DAY",
                "TRANSFER_PNL_CUM",
                "DERIVED"
            ]
        );
        assert_eq!(
            table_cells(
                &text,
                "",
                &[
                    "DAY",
                    "SESSION",
                    "REV",
                    "INTRADAY_REALIZED",
                    "TRANSFERS",
                    "FLOWS",
                    "CASH",
                    "MDD",
                    "MDD_CAPITAL",
                    "DERIVED"
                ]
            ),
            [
                [
                    "20261121",
                    "0",
                    "0",
                    "-",
                    "5900000",
                    "-",
                    "-",
                    "-",
                    "-",
                    "market_value,transfers,cash_mismatch"
                ],
                ["20261124", "1", "1", "0", "5900000", "-4700000", "1200000", "37400", "5900000", "-"]
            ],
            "{text}"
        );
        assert!(
            text.contains("\n== days=2 fund=A001 market=cna ccy=CNY from=20261120 to=20261124\ncheck:\n"),
            "{text}"
        );
        assert_eq!(
            table_cells(&text, "check:", &["ACCOUNT", "FLOWS", "POSITION_FLOWS"]),
            [["A0010000001", "-4700001", "-4700000"]],
            "{text}"
        );
        assert!(
            text.contains(
                "== check flows_match=0 transfers_match=1 checked=2025-11-05 00:00:00\n== as_of=2025-11-05 00:00:00"
            ),
            "{text}"
        );
        // Without a derived day: no check.
        let plain = json!({"fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 0, "from_day": 20261125, "to_day": 20261125, "days": []});
        let text = render("pnl.fund_days", &plain);
        assert!(
            !text.contains("check") && text.contains("== days=0 fund=A001"),
            "{text}"
        );
    }

    #[test]
    fn the_account_days_command_becomes_a_call_and_prints_like_the_fund_days() {
        assert_eq!(
            json_of(&["pnl", "account-days", "A0010000004"]),
            json!({"op": "pnl.account_days", "params": {"full_account": "A0010000004", "market": "cna"}})
        );
        let v = json_of(&[
            "pnl",
            "account-days",
            "A0010000004",
            "--market",
            "fx",
            "--ccy",
            "USD",
            "--from",
            "20261105",
            "--to",
            "20261124",
        ]);
        assert_eq!(
            (v["op"].as_str(), v.get("request_id")),
            (Some("pnl.account_days"), None)
        );
        assert_eq!(
            v["params"],
            json!({"full_account": "A0010000004", "market": "fx", "ccy": "USD", "from_day": 20261105, "to_day": 20261124})
        );
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["pnl", "account-days"]), "an account is required");
        assert!(bad(&["pnl", "account-days", "A001"]), "an account, not a fund");
        assert!(
            bad(&["pnl", "account-days", "A0010000004", "--to", "2026-11-24"]),
            "days are YYYYMMDD numbers"
        );

        let days = json!({"fund": "A001", "full_account": "A0010000004", "market": "cna", "ccy": "CNY", "as_of_us": 1_762_300_800_000_000i64, "from_day": 20261120, "to_day": 20261124, "days": [
            {"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": null,
             "figures": {"carry": "0", "trading": "0", "day_net": "0", "realized": "0", "unrealized": "12600", "market_value": "1195600", "cum_realized": "0"},
             "intraday": {"realized": "0", "unrealized": "2100", "partial": true}, "cash": {"transfers": "2000000", "flows": "514500", "cash": "2514500"}, "drawdown": null,
             "derived": ["market_value", "intraday", "flows", "transfers"]},
            {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 0, "version": 9, "accounts": null,
             "figures": {"carry": "0", "trading": "0", "day_net": "0", "realized": "0", "unrealized": "12600", "market_value": "1195600", "cum_realized": "0"},
             "intraday": {"realized": "0", "unrealized": "0", "partial": false}, "cash": {"transfers": "2000000", "flows": "514500", "cash": "2514500"},
             "drawdown": {"since_day": 20261105, "base": "0", "peak": "30000", "mdd": "17400", "capital": "2000000"}, "derived": []}
        ], "check": {"flows_match": true, "transfers_match": true, "checked_us": 1_762_300_800_000_000i64,
                     "accounts": [{"full_account": "A0010000004", "flows": "514500", "position_flows": "514500", "transfers": "2000000", "position_transfers": "2000000"}]}});
        let text = render("pnl.account_days", &days);
        let header: Vec<&str> = text.lines().next().unwrap().split_whitespace().collect();
        let fund_header: Vec<String> = render("pnl.fund_days", &json!({"days": []}))
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        assert_eq!(header, fund_header, "the columns of pnl days");
        assert_eq!(
            table_cells(
                &text,
                "",
                &[
                    "DAY",
                    "SESSION",
                    "ACCOUNTS",
                    "MARKET_VALUE",
                    "INTRADAY_UNREALIZED",
                    "CASH",
                    "MDD",
                    "TRANSFER_PNL_DAY",
                    "TRANSFER_PNL_CUM",
                    "DERIVED"
                ]
            ),
            [
                [
                    "20261121",
                    "0",
                    "-",
                    "1195600",
                    "2100",
                    "2514500",
                    "-",
                    "-",
                    "-",
                    "market_value,intraday,flows,transfers"
                ],
                ["20261124", "1", "-", "1195600", "0", "2514500", "17400", "-", "-", "-"]
            ],
            "{text}"
        );
        assert!(
            text.contains(
                "\n== days=2 fund=A001 account=A0010000004 market=cna ccy=CNY from=20261120 to=20261124\ncheck:\n"
            ),
            "{text}"
        );
        assert_eq!(
            table_cells(&text, "check:", &["ACCOUNT", "FLOWS", "POSITION_FLOWS", "TRANSFERS"]),
            [["A0010000004", "514500", "514500", "2000000"]],
            "{text}"
        );
        assert!(
            text.contains(
                "== check flows_match=1 transfers_match=1 checked=2025-11-05 00:00:00\n== as_of=2025-11-05 00:00:00"
            ),
            "{text}"
        );
    }

    #[test]
    fn bad_arguments_are_refused_by_the_parser() {
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["account", "list", "--status", "sleeping"]));
        assert!(bad(&["account", "get", "B01"]));
        assert!(bad(&["account", "close", "B0010000001"]), "a version is required");
        assert!(
            bad(&["account", "emergency-suspend", "B0010000001"]),
            "a reason is required"
        );
        assert!(bad(&["--direct", "127.0.0.1:7778", "--insecure-dev", "whoami"]));
        assert!(bad(&[
            "fund",
            "create",
            "B001",
            "x",
            "--manager",
            "m",
            "--manager-id",
            "3"
        ]));
    }

    #[test]
    fn lists_print_as_tables_and_objects_as_lines() {
        let page = json!({"items": [
            {"full_account": "B0010000001", "name": "Client one", "status": "active", "markets": ["cna"], "pending_publish": true, "version": 1},
            {"full_account": "B0010000002", "name": "Two", "status": "suspended", "markets": [], "pending_publish": false, "version": 4}
        ], "next_cursor": "B0010000002", "has_more": true});
        let text = render("account.list", &page);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "ACCOUNT      NAME        STATUS     MARKETS  PENDING_PUBLISH  VERSION"
        );
        assert_eq!(
            lines[1],
            "B0010000001  Client one  active     cna      true             1"
        );
        assert_eq!(
            lines[2],
            "B0010000002  Two         suspended  -        false            4"
        );
        assert_eq!(lines[3], "== rows=2 has_more=true next_cursor=B0010000002");
        let audit = json!({"items": [{"audit_seq": 9, "ts_us": 1_762_300_800_000_000i64, "actor_user_id": 1, "op": "account.create", "target": "B0010000001", "fund_code": "B001", "result": "ok", "request_id": "r-1"}], "has_more": false});
        assert!(render("audit.list", &audit)
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("9    2025-11-05 00:00:00  1      account.create"));
        let transfers = json!({"items": [{"txn": {"txn_seq": 4, "txn_uid": "T4", "kind": "allocate", "from_holder": "B:B001", "to_holder": "A:B0010000001", "ccy": "CNY", "req_amount_minor": 200000000}, "state": {"state": "pending", "generation": null}}], "has_more": false});
        let line = render("transfer.list", &transfers).lines().nth(1).unwrap().to_string();
        let cells: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(
            cells,
            [
                "4",
                "T4",
                "allocate",
                "B:B001",
                "A:B0010000001",
                "CNY",
                "-",
                "200000000",
                "-",
                "-",
                "pending",
                "-",
                "-"
            ]
        );
        let shares = json!({"items": [
            {"txn": {"txn_seq": 5, "txn_uid": "T5", "kind": "allocate", "from_holder": "B:B001", "to_holder": "A:B0010000001", "market": "cna", "symbol": "600519", "req_qty": 1000, "basis_px": "12"},
             "state": {"state": "effective", "generation": 7, "transfer_pnl": "3000"}},
            {"txn": {"txn_seq": 6, "txn_uid": "T6", "kind": "recall", "from_holder": "A:B0010000001", "to_holder": "B:B001", "market": "cna", "symbol": "600519", "req_qty": 500, "basis_px": "14"},
             "state": {"state": "pending", "generation": null, "transfer_pnl": null}}
        ], "has_more": false});
        let text = render("transfer.list", &shares);
        let rows: Vec<Vec<&str>> = text.lines().take(3).map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            rows[0],
            [
                "SEQ",
                "TXN",
                "KIND",
                "FROM",
                "TO",
                "CCY",
                "SYMBOL",
                "AMOUNT",
                "QTY",
                "BASIS",
                "STATE",
                "TRANSFER_PNL",
                "GEN"
            ]
        );
        assert_eq!(
            rows[1],
            [
                "5",
                "T5",
                "allocate",
                "B:B001",
                "A:B0010000001",
                "-",
                "600519",
                "-",
                "1000",
                "12",
                "effective",
                "3000",
                "7"
            ]
        );
        assert_eq!(
            rows[2],
            [
                "6",
                "T6",
                "recall",
                "A:B0010000001",
                "B:B001",
                "-",
                "600519",
                "-",
                "500",
                "14",
                "pending",
                "-",
                "-"
            ]
        );
        let events = json!({"items": [
            {"event_seq": 9, "ts_us": 0, "txn_uid": "T5", "txn_kind": "allocate", "event_kind": "applied", "state_to": "effective", "symbol": "600519", "applied_qty": 1000, "transfer_pnl": "-656.24", "generation": 7},
            {"event_seq": 8, "ts_us": 0, "txn_uid": "T5", "txn_kind": "allocate", "event_kind": "published", "state_to": "pending", "symbol": "600519", "transfer_pnl": null, "generation": 7}
        ], "has_more": false});
        let text = render("ledger.list", &events);
        let rows: Vec<Vec<&str>> = text
            .lines()
            .take(3)
            .map(|l| l.split("  ").map(str::trim).filter(|c| !c.is_empty()).collect())
            .collect();
        assert_eq!(
            rows[0],
            [
                "SEQ",
                "TIME_UTC",
                "TXN",
                "KIND",
                "EVENT",
                "STATE",
                "CCY",
                "SYMBOL",
                "APPLIED",
                "CUT",
                "TRANSFER_PNL",
                "REASON",
                "GEN"
            ]
        );
        assert_eq!(
            rows[1],
            [
                "9",
                "1970-01-01 00:00:00",
                "T5",
                "allocate",
                "applied",
                "effective",
                "-",
                "600519",
                "1000",
                "-",
                "-656.24",
                "-",
                "7"
            ]
        );
        assert_eq!(rows[2][10], "-", "no transfer PnL on other events");
        // A transfer result names the cost basis of the transaction and the PnL of its state.
        let result = json!({"transfer": {"txn": {"txn_uid": "T5", "kind": "allocate", "basis_px": "12"}, "state": {"state": "effective", "transfer_pnl": "3000"}, "pending_replay": false}});
        let text = render("transfer.allocate", &result);
        assert!(
            text.contains("\n    basis_px: 12") && text.contains("\n    transfer_pnl: 3000"),
            "{text}"
        );
        let created =
            json!({"account": {"full_account": "B0010000003", "created_us": 0}, "temp_password": "one-time-pass-01"});
        assert_eq!(
            render("account.create", &created),
            "account:\n  created_us: 1970-01-01 00:00:00\n  full_account: B0010000003\ntemp_password: one-time-pass-01"
        );
    }

    #[test]
    fn risk_commands_become_calls() {
        let v = json_of(&[
            "risk", "list", "--fund", "B001", "--ccy", "CNY", "--market", "cna", "--search", "Client", "--limit", "50",
        ]);
        assert_eq!((v["op"].as_str(), v.get("request_id")), (Some("risk.list"), None));
        assert_eq!(
            v["params"],
            json!({"fund": "B001", "ccy": "CNY", "market": "cna", "search": "Client", "limit": 50})
        );
        assert_eq!(
            json_of(&["risk", "get", "B0010000001"]),
            json!({"op": "risk.get", "params": {"full_account": "B0010000001"}})
        );

        let v = json_of(&[
            "--request-id",
            "r-1",
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--pct",
            "12.5",
            "--version",
            "7",
            "--reason",
            "cut",
        ]);
        assert_eq!(
            (v["op"].as_str(), v["request_id"].as_str()),
            (Some("risk.set_limit"), Some("r-1"))
        );
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "version": 7, "ccy": "CNY", "mode": "pct", "pct_bp": 1250, "reason": "cut"})
        );
        let v = json_of(&[
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "USD",
            "--amount",
            "500_000.50",
        ]);
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "version": 0, "ccy": "USD", "mode": "amount", "amount": "500000.5", "reason": ""})
        );
        assert_eq!(
            v["request_id"].as_str().map(str::len),
            Some(32),
            "a write gets a new idempotency key"
        );
        assert_eq!(
            json_of(&["risk", "set-limit", "B0010000001", "--ccy", "CNY", "--pct", "100%"])["params"]["pct_bp"],
            10_000
        );

        let v = json_of(&[
            "risk",
            "set-level",
            "B0010000001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--symbol",
            "000001",
            "--lower",
            "-50%",
            "--upper",
            "3000",
            "--version",
            "8",
        ]);
        assert_eq!(v["op"], "risk.set_levels");
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "version": 8, "market": "cna", "reason": "",
                   "rows": [{"symbol": "600519", "lower": {"pct_bp": -5000}, "upper": {"qty": 3000}}, {"symbol": "000001", "lower": {"pct_bp": -5000}, "upper": {"qty": 3000}}]})
        );
        let v = json_of(&[
            "risk",
            "set-level",
            "B0010000001",
            "--market",
            "fx",
            "--symbol",
            "USDJPY",
            "--lower",
            "-1_000_000",
        ]);
        assert_eq!(
            v["params"]["rows"],
            json!([{"symbol": "USDJPY", "lower": {"qty": -1_000_000}}]),
            "a short level and one side only"
        );
        assert_eq!(
            json_of(&[
                "risk",
                "set-level",
                "B0010000001",
                "--market",
                "cna",
                "--symbol",
                "600519",
                "--upper",
                "+12.5%"
            ])["params"]["rows"][0]["upper"],
            json!({"pct_bp": 1250})
        );

        let v = json_of(&[
            "risk",
            "reset",
            "B0010000001",
            "--ccy",
            "CNY",
            "--ccy",
            "USD",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--version",
            "9",
        ]);
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "version": 9, "limits": ["CNY", "USD"], "market": "cna", "symbols": ["600519"], "reason": ""})
        );
        assert_eq!(
            json_of(&["risk", "reset", "B0010000001", "--all", "--version", "2"])["params"],
            json!({"full_account": "B0010000001", "version": 2, "all": true, "reason": ""})
        );
        assert_eq!(
            json_of(&["risk", "reset", "B0010000001", "--market", "fx"])["params"],
            json!({"full_account": "B0010000001", "version": 0, "market": "fx", "reason": ""})
        );

        let v = json_of(&[
            "risk",
            "history",
            "--account",
            "B0010000001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--cursor",
            "41",
        ]);
        assert_eq!((v["op"].as_str(), v.get("request_id")), (Some("risk.history"), None));
        assert_eq!(
            v["params"],
            json!({"full_account": "B0010000001", "market": "cna", "symbol": "600519", "cursor": "41"})
        );
        assert_eq!(
            json_of(&["calendar", "status"]),
            json!({"op": "calendar.status", "params": {}})
        );
    }

    #[test]
    fn instrument_commands_become_calls() {
        assert_eq!(
            json_of(&["instrument", "days"]),
            json!({"op": "instrument.days", "params": {}})
        );
        assert_eq!(
            json_of(&["instrument", "list"]),
            json!({"op": "instrument.list", "params": {}})
        );
        let v = json_of(&[
            "instrument",
            "list",
            "--day",
            "20261112",
            "--rev",
            "2",
            "--cursor",
            "600519",
            "--limit",
            "500",
        ]);
        assert_eq!(
            (v["op"].as_str(), v.get("request_id")),
            (Some("instrument.list"), None),
            "reads carry no key"
        );
        assert_eq!(
            v["params"],
            json!({"trading_day": 20261112, "rev": 2, "cursor": "600519", "limit": 500})
        );
        let all = |line: &[&str]| match parse(line).command {
            ManagerCommand::Instrument(c) => c.reads_every_page().map(str::to_string),
            other => panic!("{other:?}"),
        };
        assert_eq!(all(&["instrument", "list"]), None);
        assert_eq!(all(&["instrument", "list", "--all"]), Some(String::new()));
        assert_eq!(all(&["instrument", "list", "--symbol", "6005"]), Some("6005".into()));
        assert_eq!(all(&["instrument", "days"]), None);
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["instrument"]));
        assert!(bad(&["instrument", "list", "--day", "x"]));
        assert!(bad(&["instrument", "show"]));
    }

    #[test]
    fn quote_commands_become_calls() {
        assert_eq!(
            json_of(&["quote", "fetch-status"]),
            json!({"op": "quote.fetch_status", "params": {}})
        );
        let v = json_of(&["quote", "fetch-status", "--market", "cna"]);
        assert_eq!(
            v,
            json!({"op": "quote.fetch_status", "params": {"market": "cna"}}),
            "a read carries no key"
        );
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["quote"]));
        assert!(bad(&["quote", "fetch-status", "--market", "nyse"]));
        assert!(bad(&["quote", "status"]));
    }

    #[test]
    fn announcement_commands_become_reads_and_print_a_table() {
        assert_eq!(
            json_of(&["announcement", "list"]),
            json!({"op": "announcement.list", "params": {}})
        );
        let v = json_of(&[
            "announcement",
            "list",
            "--state",
            "current",
            "--limit",
            "20",
            "--cursor",
            "17",
        ]);
        assert_eq!(
            v,
            json!({"op": "announcement.list", "params": {"state": "current", "limit": 20, "cursor": "17"}}),
            "a read carries no key"
        );
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(bad(&["announcement"]));
        assert!(bad(&["announcement", "list", "--state", "gone"]));
        assert!(
            bad(&["announcement", "send"]),
            "nothing is created from the manager side"
        );
        let page = json!({"items": [{"id": 17, "rev": 2, "state": "ended", "code": 1001, "slug": "maintenance_upgrade", "category": "maintenance",
            "severity": "warning", "audience": "all", "texts": {"zh-CN": "系统维护升级中", "en": "back soon"},
            "window": {"start_us": 1_794_990_000_000_000i64, "end_us": 1_794_990_300_000_000i64, "occ": null},
            "created_by": "host:ops", "end_reason": "restart"}], "next_cursor": null, "has_more": false});
        let text = render("announcement.list", &page);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("ID  REV  CODE  SLUG") && lines[0].contains("END_REASON"),
            "{text}"
        );
        assert!(
            lines[1].contains("maintenance_upgrade")
                && lines[1].contains("2026-11-18 08:20:00")
                && lines[1].contains("back soon")
                && lines[1].ends_with("restart"),
            "{text}"
        );
        assert_eq!(lines[2], "== rows=1 has_more=false next_cursor=-");
    }

    #[test]
    fn the_fetch_status_prints_an_overview_then_rounds_sources_and_symbols() {
        let status = json!({"market": "cna", "as_of_us": 1_793_586_300_000_000i64, "trading_day": 20261102, "state": "open",
        "settings": {"cycle_s": 300, "bar_period_s": 300, "settle_s": 30, "min_interval_ms": 1000, "jitter_pct": 20, "reserve_pct": 10,
                     "overflow": "stretch", "max_symbols": 0, "request_timeout_ms": 5000, "history_bars": 1536},
        "capacity": {"budget_ms": 270000, "symbols": 270, "active": 2, "effective_cycle_s": 300, "first_queue": 0, "history_pending": 1},
        "round": null,
        "next_round": {"kind": "regular", "at": "10:10:30", "at_us": 1_793_585_430_000_000i64},
        "rounds": [{"trading_day": 20261102, "kind": "regular", "at": "10:00:30", "started_us": 1, "ended_us": 2, "symbols": 2, "spacing_ms": 135000,
                    "effective_cycle_s": 300, "need_ms": 140500, "max_late_ms": 800, "ok": 2, "unknown": 0, "empty": 0, "anomaly": 0,
                    "skipped": 0, "fallback": 1, "first": 0, "overrun_skipped": 0, "end": "done"}],
        "today": {"since_us": 1_793_577_600_000_000i64, "requests": 4321, "overruns": 0, "stretched_s": 0, "max_active": 3,
                  "capacity_high_us": null, "fallback": {"primary_failed": 10, "primary_paused": 0}},
        "revise": {"enabled": true, "source": "sse", "at": "15:20", "day": 20261030, "state": "idle", "symbols": 3, "served": 1,
                   "changed": 12, "relabeled": 36, "inserted": 0, "failed": 0, "attempts": 1, "finished_us": 1_793_344_892_000_000i64},
        "sources": [{"name": "tencent", "role": "primary", "rank": 0, "serving": true,
                     "breaker": {"state": "closed", "until_us": null, "consecutive": 0, "backoff_s": 30, "trips": 0, "last_reason": null},
                     "clock_skew_ms": 812, "today": {"ok": 4300, "unknown": 0, "empty": 3, "anomaly": 10, "blocked": 0, "trips": 0,
                                                      "latency_ms": {"p50": 200, "p95": 1000, "max": 5012, "buckets": []}}},
                    {"name": "sina", "role": "fallback", "rank": 2, "serving": false,
                     "breaker": {"state": "closed", "until_us": null, "consecutive": 0, "backoff_s": 30, "trips": 0, "last_reason": null},
                     "clock_skew_ms": null, "today": {"ok": 3, "unknown": 0, "empty": 0, "anomaly": 0, "blocked": 0, "trips": 0,
                                                      "latency_ms": {"p50": 500, "p95": 500, "max": 410, "buckets": []}}},
                    {"name": "eastmoney", "role": "fallback", "rank": 1, "serving": false,
                     "breaker": {"state": "open", "until_us": 1_793_586_600_000_000i64, "consecutive": 3, "backoff_s": 300, "trips": 1, "last_reason": "connect: error sending request"},
                     "clock_skew_ms": null, "today": {"ok": 0, "unknown": 0, "empty": 0, "anomaly": 3, "blocked": 0, "trips": 1,
                                                      "latency_ms": {"p50": 2000, "p95": 2000, "max": 1490, "buckets": []}}}],
        "symbols": [
            {"symbol": "000002", "exchange": "szse", "active": true, "tier": 4, "subscribers": [], "watchlist": true, "lingering_until_us": null,
             "unknown": false, "empty_streak": 0, "history": "done", "last_fetch_us": 1_793_585_130_000_000i64, "last_success_us": null,
             "last_outcome": "ok", "last_source": "eastmoney", "next_fetch_us": 1_793_585_430_000_000i64, "next_fetch_estimated": true,
             "today": {"fetches": 25, "ok": 25, "failed": 0, "avg_ms": 210, "max_ms": 900}, "recent": []},
            {"symbol": "300750", "exchange": "szse", "active": false, "tier": null, "subscribers": [], "watchlist": false, "lingering_until_us": null,
             "unknown": false, "empty_streak": 0, "history": "done", "last_fetch_us": null, "last_outcome": "-", "last_source": "-",
             "next_fetch_us": null, "next_fetch_estimated": false, "today": {"fetches": 0, "ok": 0, "failed": 0, "avg_ms": null, "max_ms": 0}, "recent": []},
            {"symbol": "600519", "exchange": "sse", "active": true, "tier": 1, "subscribers": ["gateway", "order-cna"], "watchlist": false,
             "lingering_until_us": 1_793_586_900_000_000i64, "unknown": false, "empty_streak": 0, "history": "running", "last_fetch_us": null,
             "last_outcome": "ok", "last_source": "sina", "next_fetch_us": 1_793_585_250_000_000i64, "next_fetch_estimated": false,
             "today": {"fetches": 3, "ok": 2, "failed": 1, "avg_ms": 300, "max_ms": 600}, "recent": []}
        ]});
        let text = render("quote.fetch_status", &status);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[..4],
            [
                "market: cna",
                "trading_day: 20261102",
                "state: open",
                "as_of_us: 2026-11-02 02:25:00"
            ]
        );
        assert_eq!(
            lines[4],
            "settings: cycle_s=300 bar_period_s=300 settle_s=30 min_interval_ms=1000 jitter_pct=20 reserve_pct=10 overflow=stretch max_symbols=0 request_timeout_ms=5000 history_bars=1536"
        );
        assert_eq!(
            lines[5],
            "capacity: budget_ms=270000 symbols=270 active=2 effective_cycle_s=300 first_queue=0 history_pending=1"
        );
        assert_eq!(
            (lines[6], lines[7]),
            (
                "round: -",
                "next_round: kind=regular at=10:10:30 at_us=2026-11-02 02:10:30"
            )
        );
        assert_eq!(
            lines[8],
            "today: since_us=2026-11-02 00:00:00 requests=4321 overruns=0 stretched_s=0 max_active=3 capacity_high_us=- fallback.primary_failed=10 fallback.primary_paused=0"
        );
        assert_eq!(
            lines[9],
            "revise: state=idle source=sse at=15:20 day=20261030 symbols=3 served=1 changed=12 relabeled=36 inserted=0 failed=0 attempts=1 finished_us=2026-10-30 07:21:32"
        );
        assert_eq!(lines[10], "rounds:");
        assert_eq!(
            lines[11].split_whitespace().take(9).collect::<Vec<_>>(),
            [
                "DAY",
                "KIND",
                "AT",
                "SYMBOLS",
                "SPACING_MS",
                "CYCLE_S",
                "NEED_MS",
                "USE",
                "MAX_LATE_MS"
            ]
        );
        assert_eq!(
            lines[12].split_whitespace().take(9).collect::<Vec<_>>(),
            ["20261102", "regular", "10:00:30", "2", "135000", "300", "140500", "52.0%", "800"],
            "{text}"
        );
        assert!(lines[12].ends_with("done"), "{text}");
        assert_eq!(lines[13], "sources:");
        assert!(
            lines[14].starts_with("RANK  NAME       ROLE      SERVING  BREAKER"),
            "{text}"
        );
        assert_eq!(
            lines[15].split_whitespace().collect::<Vec<_>>(),
            [
                "0", "tencent", "primary", "true", "closed", "-", "0", "4300", "0", "3", "10", "0", "200", "1000",
                "5012", "812", "-"
            ]
        );
        assert_eq!(
            lines[16].split_whitespace().take(8).collect::<Vec<_>>(),
            [
                "1",
                "eastmoney",
                "fallback",
                "false",
                "open",
                "2026-11-02",
                "02:30:00",
                "1"
            ],
            "in rank order: {text}"
        );
        assert!(lines[16].ends_with("connect: error sending request"), "{text}");
        assert_eq!(
            lines[17].split_whitespace().take(4).collect::<Vec<_>>(),
            ["2", "sina", "fallback", "false"]
        );
        assert_eq!(lines[18], "symbols:");
        assert!(lines[19].starts_with("SYMBOL  EXCH  ACTIVE  TIER  REASONS"), "{text}");
        let rows: Vec<Vec<&str>> = lines[20..23].iter().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(rows[0][..5], ["000002", "szse", "true", "4", "watchlist"]);
        assert!(
            lines[20].contains("~2026-11-02 02:10:30"),
            "an estimate is marked: {text}"
        );
        assert_eq!(
            rows[1][..6],
            ["300750", "szse", "false", "-", "-", "-"],
            "an inactive symbol has no tier"
        );
        assert_eq!(
            rows[2][..6],
            ["600519", "sse", "true", "1", "gateway,order-cna,linger", "-"]
        );
        assert!(
            lines[22].contains(" 2026-11-02 02:07:30 ") && !lines[22].contains('~'),
            "a slot of the running round: {text}"
        );
        assert_eq!(lines[23], "== rounds=1 sources=3 symbols=3 active=2");
        assert_eq!(lines.len(), 24);
    }

    #[test]
    fn instrument_answers_print_as_tables() {
        let days = json!({"latest_day": 20261113, "latest_status": "pending", "days": [
            {"trading_day": 20261113, "status": "pending", "rev": 0, "phase": null, "rows": 0, "board_counts": {}, "attempts": 0, "updated_us": 1},
            {"trading_day": 20261112, "status": "ready", "rev": 2, "phase": "confirmed", "rows": 5310, "board_counts": {"sse_main": 1700, "star": 590},
             "source": "eastmoney", "limit_computed": 0, "mismatch": 3, "name_outside_gb2312": 0, "attempts": 2, "published_us": 1_794_446_400_000_000i64, "updated_us": 1}]});
        let text = render("instrument.days", &days);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("DAY       STATUS   REV  PHASE      ROWS  BOARDS"),
            "{text}"
        );
        assert!(
            lines[2].starts_with("20261112  ready    2    confirmed  5310  sse_main:1700,star:590  eastmoney"),
            "{text}"
        );
        assert!(lines[2].contains("2026-11-12 01:20:00"), "{text}");
        assert_eq!(lines[3], "== latest_day=20261113 latest_status=pending days=2");

        let page = json!({"result": "ok", "trading_day": 20261112, "rev": 2, "phase": "confirmed", "total": 5310, "px_scale": 2, "published_us": 1,
            "latest_day": 20261113, "latest_status": "pending", "next_cursor": "603061", "has_more": true, "items": [
            {"symbol": "000010", "exchange": 2, "board": 3, "name": "*ST美丽", "status": 1, "flags": 3, "prev_close": "1.12", "limit_up": "1.23",
             "limit_down": "1.01", "limit_source": 2, "limit_pct": 10, "min_qty": 100, "qty_step": 100, "list_date": 19921023, "industry": "环保行业"},
            {"symbol": "603061", "exchange": 1, "board": 1, "name": "C金海通", "status": 1, "flags": 264, "prev_close": "45.00", "limit_up": null,
             "limit_down": null, "limit_source": 1, "limit_pct": null, "min_qty": 100, "qty_step": 100, "list_date": null, "industry": null},
            {"symbol": "920002", "exchange": 3, "board": 9, "name": "新股", "status": 7, "flags": 0, "limit_source": 1, "min_qty": 100, "qty_step": 1}]});
        let text = render("instrument.list", &page);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("CODE    NAME   BOARD      STATUS  FLAGS"),
            "{text}"
        );
        assert!(
            lines[1].starts_with("000010  *ST美丽  szse_main  normal  risk_warning,delisting_risk  1.12"),
            "{text}"
        );
        assert!(
            lines[2].contains("new_listing,no_limit") && lines[2].contains("computed"),
            "{text}"
        );
        assert!(
            lines[3].starts_with("920002  新股     9          7       -"),
            "unknown codes print as numbers: {text}"
        );
        assert_eq!(
            lines[4],
            "== result=ok day=20261112 rev=2 phase=confirmed total=5310 rows=3 latest_day=20261113 latest_status=pending has_more=true next_cursor=603061"
        );
        let changed = render(
            "instrument.list",
            &json!({"result": "changed", "trading_day": 20261112, "rev": 3, "items": [], "has_more": false}),
        );
        assert!(changed.ends_with("== result=changed day=20261112 rev=3 phase=- total=- rows=0 latest_day=- latest_status=- has_more=false next_cursor=-"), "{changed}");
    }

    #[test]
    fn risk_writes_without_a_version_read_it_first() {
        let mut a = parse(&["risk", "set-limit", "B0010000001", "--ccy", "CNY", "--pct", "50"]);
        let account: FullAccount = "B0010000001".parse().unwrap();
        assert_eq!(a.command.risk_version_to_read(), Some(account));
        a.command.set_risk_version(12);
        assert_eq!(a.command.risk_version_to_read(), None);
        assert_eq!(
            call(&a.command, None)
                .encode()
                .map(|b| serde_json::from_slice::<Value>(&b).unwrap()["params"]["version"].clone())
                .unwrap(),
            12
        );
        for line in [
            &[
                "risk",
                "set-level",
                "B0010000001",
                "--market",
                "cna",
                "--symbol",
                "600519",
                "--lower",
                "0",
            ][..],
            &["risk", "reset", "B0010000001", "--all"],
        ] {
            assert_eq!(parse(line).command.risk_version_to_read(), Some(account), "{line:?}");
        }
        for line in [
            &[
                "risk",
                "set-limit",
                "B0010000001",
                "--ccy",
                "CNY",
                "--pct",
                "50",
                "--version",
                "3",
            ][..],
            &["risk", "get", "B0010000001"],
            &["risk", "list"],
            &["account", "get", "B0010000001"],
        ] {
            assert_eq!(parse(line).command.risk_version_to_read(), None, "{line:?}");
        }
    }

    #[test]
    fn bad_risk_arguments_are_refused_by_the_parser() {
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        assert!(
            bad(&["risk", "set-limit", "B0010000001", "--ccy", "CNY"]),
            "a limit is required"
        );
        assert!(
            bad(&[
                "risk",
                "set-limit",
                "B0010000001",
                "--ccy",
                "CNY",
                "--pct",
                "50",
                "--amount",
                "1"
            ]),
            "one limit"
        );
        assert!(
            bad(&["risk", "set-limit", "B0010000001", "--pct", "50"]),
            "a currency is required"
        );
        assert!(bad(&[
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--pct",
            "100.01"
        ]));
        assert!(bad(&[
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--pct",
            "12.345"
        ]));
        assert!(bad(&[
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--pct",
            "-5"
        ]));
        assert!(bad(&[
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--amount",
            "-5"
        ]));
        assert!(bad(&["risk", "set-limit", "B0010000001", "--ccy", "cny", "--pct", "5"]));
        assert!(
            bad(&[
                "risk",
                "set-level",
                "B0010000001",
                "--market",
                "cna",
                "--symbol",
                "600519"
            ]),
            "a level is required"
        );
        assert!(
            bad(&["risk", "set-level", "B0010000001", "--market", "cna", "--lower", "0"]),
            "a symbol is required"
        );
        assert!(
            bad(&["risk", "set-level", "B0010000001", "--symbol", "600519", "--lower", "0"]),
            "a market is required"
        );
        assert!(bad(&[
            "risk",
            "set-level",
            "B0010000001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--lower",
            "half"
        ]));
        assert!(bad(&[
            "risk",
            "set-level",
            "B0010000001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--lower",
            "1.5"
        ]));
        assert!(bad(&["risk", "reset", "B0010000001"]), "something to reset");
        assert!(
            bad(&["risk", "reset", "B0010000001", "--all", "--ccy", "CNY"]),
            "all stands alone"
        );
        assert!(
            bad(&["risk", "reset", "B0010000001", "--symbol", "600519"]),
            "symbols need their market"
        );
        assert!(bad(&["risk", "history", "--market", "nyse"]));
        assert!(bad(&["calendar"]));
        assert_eq!(level_arg("-50%"), Ok(LevelBound::Pct { bp: -5000 }));
        assert_eq!(level_arg("0%"), Ok(LevelBound::Pct { bp: 0 }));
        assert_eq!(level_arg("-1000"), Ok(LevelBound::Qty { qty: -1000 }));
        assert_eq!(
            (level_arg("none"), level_arg(" None ")),
            (Ok(LevelBound::NONE), Ok(LevelBound::NONE))
        );
        assert!(level_arg("0%").unwrap().is_unbounded() && level_arg("0").unwrap().is_unbounded());
        assert_eq!(limit_pct_arg("12.5"), Ok(1250));
        assert_eq!(limit_pct_arg("0.01"), Ok(1));
        assert_eq!(limit_amount_arg("0"), Ok(Amount::ZERO));
    }

    fn risk_view() -> Value {
        json!({
            "full_account": "B0010000001", "fund_code": "B001", "version": 7, "day": "2026-11-10", "synced_us": 1_762_300_800_000_000i64,
            "pools": [{"ccy": "CNY", "base_cash": "1000000", "adjustments": {"margin": "0", "funding_adj": "-200000"},
                       "limit_input": {"mode": "pct", "pct_bp": 5000}, "limit": "400000", "clamped": false, "used_est": "120000.5",
                       "source": "manager", "set_us": 1_762_300_800_000_000i64, "set_by": {"id": 2, "username": "mgr01"}, "markets": ["cna"]}],
            "markets": [{"market": "cna", "mode": "shadow", "market_off": false, "qty_unit": "shares",
                         "levels": [{"symbol": "600519", "base_qty": 2000, "qty_now": 2300, "lower_input": {"pct_bp": -5000}, "lower": 1000,
                                     "upper_input": {"qty": 3000}, "upper": 3000, "source": "manager", "set_us": null, "set_by": null}]},
                        {"market": "fx", "mode": null, "market_off": true, "qty_unit": "base_units", "levels": []}]
        })
    }

    #[test]
    fn risk_settings_print_as_limits_and_levels() {
        let text = render("risk.get", &risk_view());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[..5],
            [
                "full_account: B0010000001",
                "fund_code: B001",
                "version: 7",
                "day: 2026-11-10",
                "synced_us: 2025-11-05 00:00:00"
            ]
        );
        assert_eq!(lines[5], "limits:");
        assert_eq!(
            lines[6].split_whitespace().collect::<Vec<_>>(),
            [
                "CCY",
                "BASE_CASH",
                "MARGIN",
                "FUNDING_ADJ",
                "LIMIT_INPUT",
                "LIMIT",
                "CLAMPED",
                "USED_EST",
                "SOURCE",
                "SET_UTC",
                "SET_BY",
                "MARKETS"
            ]
        );
        assert_eq!(
            lines[7].split_whitespace().collect::<Vec<_>>(),
            [
                "CNY",
                "1000000",
                "0",
                "-200000",
                "50%",
                "400000",
                "false",
                "120000.5",
                "manager",
                "2025-11-05",
                "00:00:00",
                "mgr01",
                "cna"
            ]
        );
        assert_eq!(lines[8], "levels cna mode=shadow unit=shares:");
        assert_eq!(
            lines[10].split_whitespace().collect::<Vec<_>>(),
            ["600519", "2000", "2300", "-50%", "1000", "3000", "3000", "manager", "-", "-"]
        );
        assert_eq!(lines[11], "levels fx mode=- unit=base_units market_off=true:");
        assert!(lines[12].starts_with("SYMBOL") && lines.len() == 13, "{text}");
        assert_eq!(
            render("risk.set_levels", &risk_view()),
            text,
            "a write prints the settings after it"
        );
    }

    #[test]
    fn risk_lists_print_one_row_per_currency() {
        let mut usd = risk_view()["pools"][0].clone();
        usd["ccy"] = json!("USD");
        usd["limit_input"] = json!({"mode": "amount", "amount": "50000"});
        let page = json!({"items": [
            {"full_account": "B0010000001", "fund_code": "B001", "name": "Client one", "version": 7, "day": "2026-11-10",
             "pools": [risk_view()["pools"][0].clone(), usd], "markets": [{"market": "cna", "levels": 3, "adjusted": 1}, {"market": "fx", "market_off": true, "levels": 0, "adjusted": 0}],
             "last_change_us": 1_762_300_800_000_000i64},
            {"full_account": "B0010000002", "fund_code": "B001", "name": "Two", "version": 0, "pools": [], "markets": []}
        ], "next_cursor": null, "has_more": false});
        let text = render("risk.list", &page);
        let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            lines[0],
            [
                "ACCOUNT",
                "NAME",
                "VERSION",
                "DAY",
                "CCY",
                "BASE_CASH",
                "LIMIT_INPUT",
                "LIMIT",
                "USED_EST",
                "SOURCE",
                "LEVELS",
                "LAST_CHANGE_UTC"
            ]
        );
        assert_eq!(
            lines[1],
            [
                "B0010000001",
                "Client",
                "one",
                "7",
                "2026-11-10",
                "CNY",
                "1000000",
                "50%",
                "400000",
                "120000.5",
                "manager",
                "cna:3/1,fx:0/0(off)",
                "2025-11-05",
                "00:00:00"
            ]
        );
        assert_eq!(lines[2][5..8], ["USD", "1000000", "50000"]);
        assert_eq!(
            lines[3],
            ["B0010000002", "Two", "0", "-", "-", "-", "-", "-", "-", "-", "-", "-"]
        );
        assert_eq!(text.lines().last(), Some("== accounts=2 has_more=false next_cursor=-"));
    }

    #[test]
    fn risk_history_prints_the_change_of_each_row() {
        let page = json!({"items": [
            {"event_id": 42, "day": "2026-11-10", "full_account": "B0010000001", "fund_code": "B001", "version": 8, "op": "risk.set_levels",
             "target_kind": "level", "market": "cna", "symbol": "600519", "target_key": "level:cna:600519",
             "before": {"lower_input": {"pct_bp": -5000}, "lower": 1000, "upper_input": {"pct_bp": 5000}, "upper": 3000, "source": "default"},
             "after": {"lower_input": {"qty": 0}, "lower": 0, "upper_input": {"pct_bp": 2000}, "upper": 2400, "source": "manager"},
             "reason": "earnings", "actor_role": "manager", "actor_username": "mgr01", "request_id": "r-42", "created_us": 1_762_300_800_000_000i64},
            {"event_id": 41, "day": "2026-11-10", "full_account": "B0010000001", "fund_code": "B001", "version": 7, "op": "system.funding_adj",
             "target_kind": "limit", "ccy": "CNY", "target_key": "limit:CNY", "before": null,
             "after": {"mode": "pct", "pct_bp": 10000, "limit": null, "source": "default"}, "actor_role": null, "request_id": "r-41", "created_us": 0}
        ], "next_cursor": "41", "has_more": true});
        let text = render("risk.history", &page);
        let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            lines[0],
            ["EVENT", "TIME_UTC", "DAY", "ACCOUNT", "VERSION", "OP", "TARGET", "BEFORE", "AFTER", "ACTOR", "REASON"]
        );
        assert_eq!(
            lines[1],
            [
                "42",
                "2025-11-05",
                "00:00:00",
                "2026-11-10",
                "B0010000001",
                "8",
                "risk.set_levels",
                "level:cna:600519",
                "-50%(1000)..+50%(3000)",
                "0(0)..+20%(2400)",
                "mgr01",
                "earnings"
            ]
        );
        assert_eq!(
            lines[2][6..],
            ["system.funding_adj", "limit:CNY", "-", "100%(-)", "system", "-"]
        );
        assert_eq!(text.lines().last(), Some("== rows=2 has_more=true next_cursor=41"));
    }

    #[test]
    fn task_commands_become_calls() {
        let v = json_of(&[
            "task",
            "list",
            "--fund",
            "B001",
            "--state",
            "open",
            "--status",
            "missed",
            "--deadline-from",
            "2026-11-01",
            "--include-removed",
            "--limit",
            "20",
        ]);
        assert_eq!((v["op"].as_str(), v.get("request_id")), (Some("task.list"), None));
        assert_eq!(
            v["params"],
            json!({"fund": "B001", "state": "open", "status": "missed", "deadline_from": "2026-11-01", "include_removed": true, "limit": 20})
        );
        assert_eq!(
            json_of(&["task", "get", "12", "--live"]),
            json!({"op": "task.get", "params": {"task_id": 12, "live": true}})
        );

        let v = json_of(&[
            "--request-id",
            "r-1",
            "task",
            "create",
            "--fund",
            "B001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--name",
            "贵州茅台",
            "--qty",
            ">=20000",
            "--value",
            "≥30_000_000",
            "--avg-cost",
            "<=1650.00",
            "--deadline",
            "2026-11-15",
            "--account",
            "B0010000001",
            "--account",
            "B0010000002",
            "--note",
            "分三天建仓",
        ]);
        assert_eq!(
            (v["op"].as_str(), v["request_id"].as_str()),
            (Some("task.create"), Some("r-1"))
        );
        assert_eq!(
            v["params"],
            json!({"fund": "B001", "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台",
                   "goals": {"qty": {"cmp": "gte", "value": 20000}, "value": {"cmp": "gte", "value": "30000000"}, "avg_cost": {"cmp": "lte", "value": "1650.00"}},
                   "deadline": "2026-11-15", "note": "分三天建仓", "accounts": ["B0010000001", "B0010000002"]})
        );
        // A value alone takes the kind's usual direction; a short position is a negative quantity.
        let v = json_of(&[
            "task",
            "create",
            "--fund",
            "B001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--avg-cost",
            "1650",
            "--deadline",
            "2026-11-15",
            "--account",
            "B0010000001",
        ]);
        assert_eq!(
            v["params"]["goals"],
            json!({"avg_cost": {"cmp": "lte", "value": "1650"}})
        );
        assert_eq!(
            v["request_id"].as_str().map(str::len),
            Some(32),
            "a write gets a new idempotency key"
        );
        let v = json_of(&[
            "task",
            "create",
            "--fund",
            "B001",
            "--market",
            "fx",
            "--symbol",
            "USDJPY",
            "--qty",
            "<=-100000",
            "--deadline",
            "2026-11-15",
            "--account",
            "B0010000001",
        ]);
        assert_eq!(v["params"]["goals"], json!({"qty": {"cmp": "lte", "value": -100000}}));

        let v = json_of(&[
            "task",
            "update",
            "--task",
            "12",
            "--rev",
            "3",
            "--deadline",
            "2026-11-20",
            "--qty",
            ">=25000",
            "--add-account",
            "B0010000003",
            "--remove-account",
            "B0010000002",
            "--note",
            "",
            "--reason",
            "延期",
        ]);
        assert_eq!(v["op"], "task.update");
        assert_eq!(
            v["params"],
            json!({"task_id": 12, "rev": 3, "goals": {"qty": {"cmp": "gte", "value": 25000}}, "deadline": "2026-11-20", "note": "",
                   "add_accounts": ["B0010000003"], "remove_accounts": ["B0010000002"], "reason": "延期"})
        );
        assert_eq!(
            json_of(&["task", "update", "--task", "12", "--rev", "3", "--name", "茅台"])["params"],
            json!({"task_id": 12, "rev": 3, "symbol_name": "茅台"}),
            "no goal given keeps the goals"
        );
        assert_eq!(
            json_of(&["task", "remove", "--task", "12", "--rev", "4"])["params"],
            json!({"task_id": 12, "rev": 4})
        );
        assert_eq!(
            json_of(&[
                "task",
                "remove",
                "--task",
                "12",
                "--rev",
                "4",
                "--account",
                "B0010000001"
            ])["params"],
            json!({"task_id": 12, "rev": 4, "accounts": ["B0010000001"]})
        );

        assert_eq!(
            json_of(&["task", "history", "--task", "12"]),
            json!({"op": "task.history", "params": {"task_id": 12, "kind": "revisions"}})
        );
        assert_eq!(
            json_of(&[
                "task",
                "history",
                "--account",
                "B0010000001",
                "--kind",
                "evals",
                "--cursor",
                "20261112.12.B0010000001"
            ])["params"],
            json!({"account": "B0010000001", "kind": "evals", "cursor": "20261112.12.B0010000001"})
        );
    }

    #[test]
    fn task_writes_without_a_revision_read_it_first() {
        let mut a = parse(&["task", "update", "--task", "12", "--deadline", "2026-11-20"]);
        assert_eq!(a.command.task_rev_to_read(), Some(12));
        a.command.set_task_rev(5);
        assert_eq!(a.command.task_rev_to_read(), None);
        assert_eq!(
            serde_json::from_slice::<Value>(&call(&a.command, None).encode().unwrap()).unwrap()["params"]["rev"],
            5
        );
        assert_eq!(
            parse(&["task", "remove", "--task", "9"]).command.task_rev_to_read(),
            Some(9)
        );
        for line in [
            &["task", "remove", "--task", "9", "--rev", "2"][..],
            &["task", "get", "9"],
            &["task", "list"],
            &["risk", "get", "B0010000001"],
        ] {
            assert_eq!(parse(line).command.task_rev_to_read(), None, "{line:?}");
        }
        assert_eq!(
            parse(&["risk", "reset", "B0010000001", "--all"])
                .command
                .task_rev_to_read(),
            None
        );
        assert_eq!(
            parse(&["task", "update", "--task", "12"])
                .command
                .risk_version_to_read(),
            None
        );
    }

    #[test]
    fn bad_task_arguments_are_refused_by_the_parser() {
        let bad = |line: &[&str]| {
            let mut argv = vec!["manager"];
            argv.extend_from_slice(line);
            Cli::try_parse_from(argv).is_err()
        };
        let create = |extra: &[&'static str]| {
            let mut line = vec![
                "task",
                "create",
                "--fund",
                "B001",
                "--market",
                "cna",
                "--symbol",
                "600519",
                "--deadline",
                "2026-11-15",
                "--account",
                "B0010000001",
            ];
            line.extend_from_slice(extra);
            line
        };
        assert!(!bad(&create(&["--qty", "100"])));
        assert!(bad(&create(&[])), "a goal is required");
        assert!(bad(&create(&["--qty", ">=1.5"])), "a quantity is whole");
        assert!(bad(&create(&["--qty", "=>100"])));
        assert!(bad(&create(&["--value", "lots"])));
        assert!(
            bad(&[
                "task",
                "create",
                "--fund",
                "B001",
                "--market",
                "cna",
                "--symbol",
                "600519",
                "--qty",
                "100",
                "--account",
                "B0010000001"
            ]),
            "a deadline is required"
        );
        assert!(
            bad(&[
                "task",
                "create",
                "--fund",
                "B001",
                "--market",
                "cna",
                "--symbol",
                "600519",
                "--qty",
                "100",
                "--deadline",
                "2026-11-15"
            ]),
            "an account is required"
        );
        assert!(bad(&create(&["--qty", "100", "--deadline", "15/11/2026"])));
        assert!(
            bad(&["task", "update", "--deadline", "2026-11-20"]),
            "a task is required"
        );
        assert!(bad(&["task", "get"]));
        assert!(bad(&["task", "list", "--state", "cancelled"]));
        assert!(bad(&["task", "history", "--kind", "changes"]));
        assert_eq!(goal_arg::<i64>(" <= 0 "), Ok((Some(GoalCmp::Lte), 0)));
        assert_eq!(goal_arg::<i64>("≤-100"), Ok((Some(GoalCmp::Lte), -100)));
        assert_eq!(
            goal_arg::<Price>(">=1650.00").map(|(c, p)| (c, p.to_string())),
            Ok((Some(GoalCmp::Gte), "1650.00".to_string()))
        );
        assert_eq!(
            goal_arg::<Amount>("30_000_000.5"),
            Ok((None, "30000000.5".parse().unwrap()))
        );
    }

    fn task_view() -> Value {
        let mut v = json!({
            "task_id": 12, "rev": 3, "fund": "B001", "state": "open", "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
            "goals": {"qty": {"cmp": "gte", "value": 20000}, "avg_cost": {"cmp": "lte", "value": "1650.00"}},
            "deadline": "2026-11-15", "note": "分三天建仓", "qty_unit": "shares", "last_trading_day": "2026-11-13",
            "created_us": 1_762_300_800_000_000i64, "created_by": "mgr01", "updated_us": 1_762_300_800_000_000i64, "updated_by": "mgr01", "closed_us": null,
            "last_revision": {"rev": 3, "op": "update", "changed": ["goals", "deadline"], "at_us": 1_762_300_800_000_000i64, "by": "mgr01", "reason": "延期"},
            "counts": {"in_progress": 1, "achieved": 0, "missed": 0}
        });
        v["accounts"] = json!([{"full_account": "B0010000001", "account_name": "张三", "status": "in_progress", "assigned_rev": 1, "status_rev": 3,
                                "judged_from": "2026-11-12", "assigned_us": 1, "ended_us": null, "baseline": null,
                                "last_eval": {"day": "2026-11-12", "rev": 2, "qty": 12000, "value": "20400000", "avg_cost": "1630.407500", "status": "in_progress",
                                              "goals": {"qty": {"diff": 8000, "met": false}, "avg_cost": {"diff": "19.592500", "met": true}}},
                                "live": null, "live_error": "position_unavailable"}]);
        v["removed_accounts"] = json!([{"full_account": "B0010000002", "account_name": "李四", "status": "in_progress", "assigned_rev": 1, "status_rev": 1,
                                        "judged_from": "2026-11-11", "assigned_us": 1, "ended_us": 1_762_300_800_000_000i64, "removed": true, "removed_rev": 2,
                                        "live": {"qty": 300, "value": "510000", "avg_cost": "1600.0000", "goals": {"qty": {"diff": 19700, "met": false}}}}]);
        v
    }

    #[test]
    fn a_task_prints_its_lines_then_its_accounts() {
        let text = render("task.get", &task_view());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[..9],
            [
                "task_id: 12",
                "rev: 3",
                "fund: B001",
                "state: open",
                "market: cna",
                "symbol: 600519",
                "symbol_name: 贵州茅台",
                "ccy: CNY",
                "goals: qty>=20000,avg_cost<=1650.00"
            ]
        );
        assert!(
            text.contains(
                "\nlast_revision: rev=3 op=update changed=goals,deadline at=2025-11-05 00:00:00 by=mgr01 reason=延期\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("\ncounts: in_progress=1 achieved=0 missed=0\naccounts:\n"),
            "{text}"
        );
        let at = lines.iter().position(|l| *l == "accounts:").unwrap();
        assert_eq!(
            lines[at + 1].split_whitespace().collect::<Vec<_>>(),
            [
                "ACCOUNT",
                "NAME",
                "STATUS",
                "STATUS_REV",
                "JUDGED_FROM",
                "EVAL_DAY",
                "EVAL_QTY",
                "EVAL_VALUE",
                "EVAL_AVG_COST",
                "EVAL_GOALS",
                "LIVE_QTY",
                "LIVE_VALUE",
                "LIVE_AVG_COST",
                "LIVE_GOALS",
                "ENDED_UTC"
            ]
        );
        assert_eq!(
            lines[at + 2].split_whitespace().collect::<Vec<_>>(),
            [
                "B0010000001",
                "张三",
                "in_progress",
                "3",
                "2026-11-12",
                "2026-11-12",
                "12000",
                "20400000",
                "1630.407500",
                "qty:8000:unmet,avg_cost:19.592500:met",
                "-",
                "-",
                "-",
                "position_unavailable",
                "-"
            ]
        );
        assert_eq!(lines[at + 3], "removed accounts:");
        assert_eq!(lines[at + 5].split_whitespace().nth(13), Some("qty:19700:unmet"));
        assert_eq!(
            render("task.update", &task_view()),
            text,
            "a write prints the task after it"
        );
    }

    #[test]
    fn task_lists_and_history_print_as_tables() {
        let page = json!({"items": [{"task_id": 12, "fund": "B001", "rev": 3, "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
            "goals": {"qty": {"cmp": "gte", "value": 20000}, "value": {"cmp": "gte", "value": "30000000"}}, "deadline": "2026-11-15", "last_trading_day": null,
            "days_left": 3, "state": "open", "counts": {"in_progress": 1, "achieved": 1, "missed": 0}, "last_eval_day": "2026-11-12", "created_by": "mgr01",
            "created_us": 1, "updated_us": 2}], "next_cursor": "12", "has_more": true});
        let text = render("task.list", &page);
        let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            lines[0],
            [
                "TASK",
                "FUND",
                "REV",
                "MARKET",
                "SYMBOL",
                "NAME",
                "GOALS",
                "DEADLINE",
                "LAST_TRADING_DAY",
                "DAYS_LEFT",
                "STATE",
                "IN_PROGRESS",
                "ACHIEVED",
                "MISSED",
                "LAST_EVAL",
                "CREATED_BY"
            ]
        );
        assert_eq!(
            lines[1],
            [
                "12",
                "B001",
                "3",
                "cna",
                "600519",
                "贵州茅台",
                "qty>=20000,value>=30000000",
                "2026-11-15",
                "-",
                "3",
                "open",
                "1",
                "1",
                "0",
                "2026-11-12",
                "mgr01"
            ]
        );
        assert_eq!(text.lines().last(), Some("== rows=1 has_more=true next_cursor=12"));

        let revisions = json!({"items": [
            {"task_id": 12, "rev": 2, "fund_code": "B001", "op": "update", "changed": ["goals", "accounts"], "substantive": true,
             "content": {"market": "cna", "symbol": "600519", "ccy": "CNY", "goals": {"qty": {"cmp": "gte", "value": 25000}}, "deadline": "2026-11-20", "state": "open",
                         "accounts": ["B0010000001", "B0010000003"], "added": ["B0010000003"]},
             "reopened": ["B0010000001"], "reason": "提高目标", "actor_role": "manager", "actor_username": "mgr01", "created_us": 1_762_300_800_000_000i64},
            {"task_id": 12, "rev": 3, "fund_code": "B001", "op": "system", "changed": ["accounts"], "substantive": false,
             "content": {"market": "cna", "symbol": "600519", "ccy": "CNY", "goals": {"qty": {"cmp": "gte", "value": 25000}}, "deadline": "2026-11-20", "state": "closed",
                         "accounts": [], "removed": ["B0010000001"]},
             "reopened": [], "reason": "account_closed", "actor_role": null, "created_us": 0}
        ], "next_cursor": null, "has_more": false});
        let text = render("task.history", &revisions);
        let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            lines[0],
            [
                "TASK",
                "REV",
                "TIME_UTC",
                "OP",
                "CHANGED",
                "SUBSTANTIVE",
                "GOALS",
                "DEADLINE",
                "STATE",
                "ACCOUNTS",
                "ADDED",
                "REMOVED",
                "REOPENED",
                "ACTOR",
                "REASON"
            ]
        );
        assert_eq!(
            lines[1],
            [
                "12",
                "2",
                "2025-11-05",
                "00:00:00",
                "update",
                "goals,accounts",
                "true",
                "qty>=25000",
                "2026-11-20",
                "open",
                "B0010000001,B0010000003",
                "B0010000003",
                "-",
                "B0010000001",
                "mgr01",
                "提高目标"
            ]
        );
        assert_eq!(lines[2][14..], ["system", "account_closed"]);
        assert_eq!(text.lines().last(), Some("== rows=2 has_more=false next_cursor=-"));

        let evals = json!({"items": [{"task_id": 12, "full_account": "B0010000001", "eval_day": "2026-11-12", "fund_code": "B001", "rev": 2,
            "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "status_before": "in_progress", "status_after": "missed",
            "basis": "day_open", "close_day": "2026-11-11", "cost_exact": false, "late": true,
            "figures": {"q_open": 12000, "qty": 12000, "value": null, "avg_cost": "1630.407500", "as_of_us": 1, "goals": {"qty": {"diff": 8000, "met": false}}},
            "run_id": "2026-11-12T08:00:00+08:00#1", "created_us": 5}], "next_cursor": "20261112.12.B0010000001", "has_more": true});
        let text = render("task.history", &evals);
        let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            lines[0],
            [
                "TASK",
                "ACCOUNT",
                "EVAL_DAY",
                "REV",
                "BEFORE",
                "AFTER",
                "CLOSE_DAY",
                "QTY",
                "VALUE",
                "AVG_COST",
                "GOALS",
                "LATE",
                "COST_EXACT",
                "RUN"
            ]
        );
        assert_eq!(
            lines[1],
            [
                "12",
                "B0010000001",
                "2026-11-12",
                "2",
                "in_progress",
                "missed",
                "2026-11-11",
                "12000",
                "-",
                "1630.407500",
                "qty:8000:unmet",
                "true",
                "false",
                "2026-11-12T08:00:00+08:00#1"
            ]
        );
        assert_eq!(
            text.lines().last(),
            Some("== rows=1 has_more=true next_cursor=20261112.12.B0010000001")
        );
        assert_eq!(
            render("task.history", &json!({"items": [], "has_more": false}))
                .lines()
                .last(),
            Some("== rows=0 has_more=false next_cursor=-")
        );
    }

    #[test]
    fn error_lines_name_the_code_reason_and_key() {
        let e = kunlun_common::manager::ManagerError::new(
            kunlun_common::manager::ManagerErrorCode::StaleVersion,
            "version 2 is not 3",
        )
        .with_request_id("r-9");
        assert_eq!(
            error_line(&Error::Server(Box::new(e))),
            "!! E4103 stale_version request_id=r-9: version 2 is not 3"
        );
        assert_eq!(
            error_line(&Error::QueueFull { limit: 20 }),
            "!! system paused, try later: 20 writes are already waiting for a retry"
        );
        let e = kunlun_common::manager::ManagerError::new(
            kunlun_common::manager::ManagerErrorCode::TaskInvalid,
            "account B0010000002 has task 9 open",
        )
        .with_reason("overlap");
        assert_eq!(
            error_line(&Error::Server(Box::new(e))),
            "!! E4106 task_invalid reason=overlap: account B0010000002 has task 9 open"
        );
    }
}
