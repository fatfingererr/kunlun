//! Positions, PnL, and target changes from kunlun-position: `position_fill`,
//! `position_fifo_match`, `position_pnl`, `position_pnl_history`, `position_mark`,
//! `position_lot_eod`, and `position_target_event`.
//!
//! [`PositionStore`] is what the writer depends on; [`SqlPositionStore`] implements it on the
//! shared pool and [`crate::store::memory::MemoryStore`] in memory.
//!
//! | Table | Row | Write |
//! |---|---|---|
//! | `position_fill` | [`FillRow`] | insert-ignore on `exec_id` |
//! | `position_fifo_match` | [`MatchRow`] | insert-ignore on `(close_exec_id, open_exec_id, rev)` |
//! | `position_pnl` | [`PnlRow`] | upsert on `(trading_day, market, level, node_key, ccy)` that replaces a row only with a greater `version` |
//! | `position_pnl_history` | [`HistoryRow`] | insert-ignore on the `position_pnl` key and `as_of_us` |
//! | `position_mark` | [`MarkRow`] | upsert on `(trading_day, market, symbol)` that replaces a row only with a greater `ts_us` |
//! | `position_lot_eod` | [`LotRow`] | insert-ignore on `(trading_day, market, full_account, symbol, trade_class, open_exec_id, revision)` |
//! | `position_target_event` | [`TargetEventRow`] | insert-ignore on `(full_account, market, symbol, rev, revision)` |
//!
//! Every call is one transaction of multi-row statements of at most [`Dialect::batch_rows`]
//! rows. Amounts are bound as their exact decimal strings (MySQL converts them to `DECIMAL`
//! exactly; SQLite keeps the text); read them back with `CAST(col AS CHAR)`, which yields a
//! decimal string on both backends. The target event's `rev`, `revision`, `base_rev`, and
//! `request_id` are bound as 64-bit integers, which its `INT UNSIGNED` columns (MySQL) and
//! `INTEGER` columns (SQLite) hold whole. A row that is already stored (or, for the two upserts, an
//! offer that is not newer) counts as a duplicate. MySQL reports a replaced row of an upsert as
//! two affected rows, so on that backend the split between stored and duplicate rows of an
//! upsert call is approximate; the stored data is not.
//!
//! # Rounds
//!
//! A symbol row (level 3) of `position_pnl` and `position_pnl_history` carries the round of its
//! track from the record's `round`: `round_since_day`, `lc`, `lc_qty`, `lc_amt`, `lc_fee`,
//! `lc_tax`, `ended_lc`, and `ended_qty`, all NULL when the record has none. The liquidation costs
//! `lc` and `ended_lc` are bound like amounts, cut toward zero beyond ten decimal places; the
//! established cost of the round is `avg_cost`. A track's costs of a trading day are those of its
//! row with `is_final = 1`; `position_pnl_history` keeps how they moved during the day.
//!
//! The closes of a running round (`qty <> 0`) that started on a known day (`round_since_day > 0`)
//! are the FIFO matches of the track from that day on, each day at the revision its symbol row
//! names, as long as no other round ended on the first day (that day's row has `ended_qty = 0`)
//! and no shares of the track were recalled at their own cost during the round (a recall without
//! a cost basis closes lots at their cost without a match): `lc_qty` = Σ `qty`, `lc_amt` =
//! Σ `close_px × qty`, and `lc_fee + lc_tax` = Σ `close_fee + close_tax`. A recall at a cost basis
//! has one match per lot it took (`close_exec_id` `RECALL-{txn_uid}`, `close_order_id` 0,
//! `close_px` the basis, no closing fee or tax, `realized` = `close_px × qty − cost`), so it
//! enters these sums like a sale; its realized PnL is booked with the earlier days, in
//! `cum_realized` but not in the day's `realized`. On MySQL, where these sums are exact:
//!
//! ```sql
//! SELECT p.lc_qty, p.lc_amt, p.lc_fee + p.lc_tax AS lc_charges,
//!        SUM(m.qty) AS qty, SUM(m.close_px * m.qty) AS amt, SUM(m.close_fee + m.close_tax) AS charges
//! FROM position_pnl p
//! JOIN position_pnl d ON d.level = 3 AND d.market = p.market AND d.node_key = p.node_key
//!  AND d.ccy = p.ccy AND d.trading_day BETWEEN p.round_since_day AND p.trading_day
//! JOIN position_fifo_match m ON m.trading_day = d.trading_day AND m.market = d.market
//!  AND m.full_account = d.full_account AND m.symbol = d.symbol AND m.trade_class = d.trade_class
//!  AND m.rev = d.fifo_rev
//! WHERE p.level = 3 AND p.market = 2 AND p.trading_day = 20261105
//!  AND p.node_key = 'S|A0010000001|600519|0' AND p.qty <> 0 AND p.round_since_day > 0
//! GROUP BY p.id, p.lc_qty, p.lc_amt, p.lc_fee, p.lc_tax
//! ```
//!
//! # Drawdown
//!
//! A row of the total, a fund, an account, or a symbol (levels 0 to 3) of `position_pnl` and
//! `position_pnl_history` carries the drawdown of its node's P&L to date
//! (`cum_realized + unrealized`) from the record's `drawdown`: the window `dd_since_day`,
//! `dd_base`, `dd_peak`, and `mdd` (the row's own point included: the close on `is_final` rows,
//! the row's mark on the others), `mdd_capital`, the denominator of the max drawdown percentage
//! `mdd / mdd_capital`, and on symbol rows `ended_mdd` and `ended_round_pnl`, the round that ended
//! on the row's trading day. A column is NULL when the record leaves its field out; order rows
//! (level 4) have none. A symbol row's window is the running round of its track; the window of an
//! account, a fund, or the total never resets. A node's drawdown of a trading day is that of its
//! row with `is_final = 1`.
//!
//! The max drawdown percentage of an account's position rounds day by day, on MySQL, whose `ROUND`
//! of a `DECIMAL` rounds half away from zero (SQLite keeps the amounts as text and divides two
//! whole numbers as integers; cast `mdd` and `mdd_capital` to `REAL` there for a look):
//!
//! ```sql
//! SELECT trading_day, node_key, mdd, mdd_capital,
//!        ROUND(mdd * 100 / mdd_capital, 2) AS mdd_pct
//! FROM position_pnl
//! WHERE level = 3 AND is_final = 1 AND full_account = 'A0010000001' AND market = 2 AND ccy = 'CNY'
//! ORDER BY trading_day, node_key
//! ```
//!
//! An account's window takes its closes and, before each close, the day's adverse point: the sum of
//! its positions' P&L to date at the day's low (long) or high (short), which no column holds. The
//! running high takes the closes only, so the largest fall of the closing P&L to date below the
//! running high since `dd_since_day`, which the closes alone give, is a lower bound of the `mdd`
//! of its last final row (window functions: MySQL 8, SQLite 3.25; SQLite computes amounts with
//! decimals in floating point):
//!
//! ```sql
//! WITH s AS (
//!   SELECT trading_day, cum_realized + unrealized AS s
//!   FROM position_pnl
//!   WHERE level = 2 AND is_final = 1 AND node_key = 'A|A0010000001' AND market = 2 AND ccy = 'CNY'
//!     AND trading_day >= (SELECT MIN(dd_since_day) FROM position_pnl
//!                         WHERE level = 2 AND is_final = 1 AND node_key = 'A|A0010000001'
//!                           AND market = 2 AND ccy = 'CNY')
//! ), p AS (
//!   SELECT trading_day, s, MAX(s) OVER (ORDER BY trading_day) AS peak FROM s
//! )
//! SELECT MAX(peak - s) AS mdd_recomputed FROM p
//! ```
//!
//! # Day summary
//!
//! Every row of `position_pnl` and `position_pnl_history` carries `market_value` from the
//! record's `market_value`, the signed value of the node's position at the row's mark. A row of
//! the total, a fund, or an account (levels 0 to 2) carries the summary of its day: the cash of
//! the node's accounts in the row's currency from the record's `cash` (`cash_transfers`,
//! `cash_flows`, `cash`), the day's fills of the node's tracks matched and added up from its
//! `intraday_sum` (`intraday_realized`, `intraday_unrealized`, and `intraday_partial` 1 or 0),
//! and from its `session` whether the row's trading day is a trading day of its market
//! (`session_open` 1 or 0). A column is NULL when the record leaves its field out, as on symbol
//! and order rows. A fund's summary of a trading day is that of its row with `is_final = 1`:
//!
//! ```sql
//! SELECT trading_day, session_open, CAST(market_value AS CHAR) AS market_value,
//!        CAST(cash AS CHAR) AS cash, CAST(cash_transfers AS CHAR) AS transfers,
//!        CAST(intraday_realized AS CHAR) AS intraday_realized,
//!        CAST(intraday_unrealized AS CHAR) AS intraday_unrealized, intraday_partial
//! FROM position_pnl
//! WHERE level = 1 AND fund = 'A001' AND market = 2 AND ccy = 'CNY' AND is_final = 1
//! ORDER BY trading_day
//! ```
//!
//! [`Dialect::batch_rows`]: crate::db::dialect::Dialect::batch_rows

use async_trait::async_trait;
use kunlun_common::market::Price;
use kunlun_common::position::data::mark_kind_code;
use kunlun_common::position::{
    Amount, FillRecord, HistoryRecord, LotRecord, MarkRecord, MatchRecord, PnlRecord, TargetEventRecord,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sqlx::query_builder::Separated;
use sqlx::{Any, QueryBuilder};

use crate::db::dialect::Dialect;
use crate::db::pool::PoolHandle;
use crate::store::{to_db_u32, to_db_u64, InsertOutcome, StoreError};

/// `position_fill`
pub const FILL_TABLE: &str = "position_fill";
/// `position_fifo_match`
pub const MATCH_TABLE: &str = "position_fifo_match";
/// `position_pnl`
pub const PNL_TABLE: &str = "position_pnl";
/// `position_pnl_history`
pub const HISTORY_TABLE: &str = "position_pnl_history";
/// `position_mark`
pub const MARK_TABLE: &str = "position_mark";
/// `position_lot_eod`
pub const LOT_TABLE: &str = "position_lot_eod";
/// `position_target_event`
pub const TARGET_EVENT_TABLE: &str = "position_target_event";

/// The seven tables, in the order the writer stores them.
pub const TABLES: [&str; 7] = [
    FILL_TABLE,
    MATCH_TABLE,
    PNL_TABLE,
    HISTORY_TABLE,
    MARK_TABLE,
    LOT_TABLE,
    TARGET_EVENT_TABLE,
];

/// Columns of `position_fill`, in bind order.
pub const FILL_COLUMNS: [&str; 19] = [
    "exec_id",
    "trading_day",
    "market",
    "fund",
    "full_account",
    "symbol",
    "trade_class",
    "order_id",
    "side",
    "qty",
    "px",
    "amount",
    "fee",
    "tax",
    "ch_source",
    "ccy",
    "transact_us",
    "applied_us",
    "source",
];

/// Columns of `position_fifo_match`, in bind order.
pub const MATCH_COLUMNS: [&str; 20] = [
    "close_exec_id",
    "open_exec_id",
    "rev",
    "trading_day",
    "market",
    "full_account",
    "symbol",
    "trade_class",
    "close_order_id",
    "open_order_id",
    "open_day",
    "qty",
    "open_px",
    "close_px",
    "open_fee",
    "open_tax",
    "close_fee",
    "close_tax",
    "cost",
    "realized",
];

/// Key columns of `position_pnl`.
pub const PNL_KEY: [&str; 5] = ["trading_day", "market", "level", "node_key", "ccy"];

/// Columns of a PnL node after its key, shared by `position_pnl` and `position_pnl_history`, in
/// bind order.
pub const PNL_FIGURE_COLUMNS: [&str; 53] = [
    "fund",
    "full_account",
    "symbol",
    "trade_class",
    "order_id",
    "q_open",
    "qty",
    "cost",
    "avg_cost",
    "avg_px",
    "mark",
    "mark_kind",
    "mark_ts_us",
    "carry",
    "trading",
    "day_pnl",
    "fee",
    "tax",
    "day_net",
    "realized",
    "unrealized",
    "cum_realized",
    "cum_fee",
    "cum_tax",
    "accounts",
    "intraday_round_qty",
    "intraday_round_buy_amt",
    "intraday_round_sell_amt",
    "intraday_open_qty",
    "intraday_open_cost",
    "round_since_day",
    "lc",
    "lc_qty",
    "lc_amt",
    "lc_fee",
    "lc_tax",
    "ended_lc",
    "ended_qty",
    "dd_since_day",
    "dd_base",
    "dd_peak",
    "mdd",
    "mdd_capital",
    "ended_mdd",
    "ended_round_pnl",
    "market_value",
    "cash_transfers",
    "cash_flows",
    "cash",
    "intraday_realized",
    "intraday_unrealized",
    "intraday_partial",
    "session_open",
];

/// Columns of `position_pnl` after the key and the figures, in bind order; `version` decides the
/// upsert.
pub const PNL_TAIL_COLUMNS: [&str; 5] = ["is_final", "revision", "fifo_rev", "updated_us", "version"];

/// Key columns of `position_mark`.
pub const MARK_KEY: [&str; 3] = ["trading_day", "market", "symbol"];

/// Columns of `position_mark` after the key, in bind order; `ts_us` decides the upsert.
pub const MARK_VALUE_COLUMNS: [&str; 5] = ["mark", "kind", "prev_close", "close", "ts_us"];

/// Columns of `position_lot_eod`, in bind order.
pub const LOT_COLUMNS: [&str; 14] = [
    "trading_day",
    "market",
    "full_account",
    "symbol",
    "trade_class",
    "open_exec_id",
    "revision",
    "open_day",
    "open_order_id",
    "qty",
    "open_px",
    "open_fee",
    "open_tax",
    "close_mark",
];

/// Columns of `position_target_event`, in bind order.
pub const TARGET_EVENT_COLUMNS: [&str; 23] = [
    "full_account",
    "fund",
    "market",
    "symbol",
    "ccy",
    "rev",
    "revision",
    "base_rev",
    "trading_day",
    "action",
    "side",
    "amount",
    "prev_side",
    "prev_amount",
    "source",
    "session_id",
    "request_id",
    "note",
    "day_buy_qty",
    "day_buy_amt",
    "day_sell_qty",
    "day_sell_amt",
    "ts_us",
];

/// A position record as the writer stores it: the record with its batch's identity and the time
/// kunlun-data received it. On the spool, the identity sits next to the record's own fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored<R> {
    /// Sender process identity of the batch.
    pub boot_id: u64,
    /// Sending service of the batch.
    pub service: String,
    /// Number of the batch within `boot_id`.
    pub batch_seq: u64,
    /// Time kunlun-data received the batch (UTC unix microseconds).
    pub received_us: i64,
    /// The record.
    #[serde(flatten)]
    pub record: R,
}

/// One `position_fill` row.
pub type FillRow = Stored<FillRecord>;
/// One `position_fifo_match` row.
pub type MatchRow = Stored<MatchRecord>;
/// One `position_pnl` row.
pub type PnlRow = Stored<PnlRecord>;
/// One `position_pnl_history` row.
pub type HistoryRow = Stored<HistoryRecord>;
/// One `position_mark` row.
pub type MarkRow = Stored<MarkRecord>;
/// One `position_lot_eod` row.
pub type LotRow = Stored<LotRecord>;
/// One `position_target_event` row.
pub type TargetEventRow = Stored<TargetEventRecord>;

/// What every position record offers the store and the writer.
pub trait PositionRecord: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {
    /// Table of the record.
    const TABLE: &'static str;

    /// Check the record rules.
    fn check(&self) -> Result<(), String>;

    /// Natural key as text, for logs, tests, and fault injection.
    fn natural_key(&self) -> String;
}

impl PositionRecord for FillRecord {
    const TABLE: &'static str = FILL_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        self.exec_id.clone()
    }
}

impl PositionRecord for MatchRecord {
    const TABLE: &'static str = MATCH_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        format!("{}|{}|{}", self.close_exec_id, self.open_exec_id, self.rev)
    }
}

impl PositionRecord for PnlRecord {
    const TABLE: &'static str = PNL_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.trading_day, self.market, self.level, self.node_key, self.ccy
        )
    }
}

impl PositionRecord for HistoryRecord {
    const TABLE: &'static str = HISTORY_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        format!("{}@{}", self.pnl.natural_key(), self.as_of_us)
    }
}

impl PositionRecord for MarkRecord {
    const TABLE: &'static str = MARK_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        format!("{}|{}|{}", self.trading_day, self.market, self.symbol)
    }
}

impl PositionRecord for LotRecord {
    const TABLE: &'static str = LOT_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}",
            self.trading_day,
            self.market,
            self.full_account,
            self.symbol,
            self.trade_class,
            self.open_exec_id,
            self.revision
        )
    }
}

impl PositionRecord for TargetEventRecord {
    const TABLE: &'static str = TARGET_EVENT_TABLE;
    fn check(&self) -> Result<(), String> {
        self.validate()
    }
    fn natural_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.full_account, self.market, self.symbol, self.rev, self.revision
        )
    }
}

/// Rows of the seven tables, from one batch or merged from several.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionRows {
    /// `position_fill`
    pub fills: Vec<FillRow>,
    /// `position_fifo_match`
    pub matches: Vec<MatchRow>,
    /// `position_pnl`
    pub pnl: Vec<PnlRow>,
    /// `position_pnl_history`
    pub history: Vec<HistoryRow>,
    /// `position_mark`
    pub marks: Vec<MarkRow>,
    /// `position_lot_eod`
    pub lots: Vec<LotRow>,
    /// `position_target_event`
    pub target_events: Vec<TargetEventRow>,
}

impl PositionRows {
    /// Number of rows.
    pub fn len(&self) -> usize {
        self.fills.len()
            + self.matches.len()
            + self.pnl.len()
            + self.history.len()
            + self.marks.len()
            + self.lots.len()
            + self.target_events.len()
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Move every row of `other` behind these.
    pub fn append(&mut self, other: &mut PositionRows) {
        self.fills.append(&mut other.fills);
        self.matches.append(&mut other.matches);
        self.pnl.append(&mut other.pnl);
        self.history.append(&mut other.history);
        self.marks.append(&mut other.marks);
        self.lots.append(&mut other.lots);
        self.target_events.append(&mut other.target_events);
    }
}

/// Storage of the position tables.
#[async_trait]
pub trait PositionStore: Send + Sync {
    /// Insert fills; fills already stored count as duplicates.
    async fn insert_fills(&self, rows: &[FillRow]) -> Result<InsertOutcome, StoreError>;

    /// Insert FIFO matches; matches already stored count as duplicates.
    async fn insert_matches(&self, rows: &[MatchRow]) -> Result<InsertOutcome, StoreError>;

    /// Store PnL nodes; a stored node is replaced only by a greater `version`, otherwise the offer
    /// counts as a duplicate.
    async fn upsert_pnl(&self, rows: &[PnlRow]) -> Result<InsertOutcome, StoreError>;

    /// Insert history samples; samples already stored count as duplicates.
    async fn insert_history(&self, rows: &[HistoryRow]) -> Result<InsertOutcome, StoreError>;

    /// Store marks; a stored mark is replaced only by a greater `ts_us`, otherwise the offer counts
    /// as a duplicate.
    async fn upsert_marks(&self, rows: &[MarkRow]) -> Result<InsertOutcome, StoreError>;

    /// Insert end-of-day lots; lots already stored count as duplicates.
    async fn insert_lots(&self, rows: &[LotRow]) -> Result<InsertOutcome, StoreError>;

    /// Insert target events; events already stored count as duplicates.
    async fn insert_target_events(&self, rows: &[TargetEventRow]) -> Result<InsertOutcome, StoreError>;

    /// Delete at most `limit` of the oldest history samples with `as_of_us` below `as_of_us`;
    /// returns how many were deleted. Callers repeat until it returns less than `limit`.
    async fn purge_history_before(&self, as_of_us: i64, limit: u32) -> Result<u64, StoreError>;
}

/// [`PositionStore`] on the shared pool.
#[derive(Debug, Clone)]
pub struct SqlPositionStore {
    pool: PoolHandle,
}

impl SqlPositionStore {
    /// Store on `pool`.
    pub fn new(pool: PoolHandle) -> Self {
        Self { pool }
    }

    /// Run `rows` through multi-row statements in one transaction; returns the affected rows.
    /// `statement` gives the text before `VALUES` and the text after the value tuples for the
    /// backend; `push` binds one row.
    async fn write<R, S, P>(&self, rows: &[R], columns: usize, statement: S, push: P) -> Result<u64, StoreError>
    where
        R: Sync,
        S: FnOnce(&dyn Dialect) -> (String, String),
        P: Fn(&mut Separated<'_, Any, &'static str>, &R) + Send + Sync,
    {
        if rows.is_empty() {
            return Ok(0);
        }
        let db = self.pool.get().ok_or_else(StoreError::not_ready)?;
        let dialect = db.dialect();
        let (head, tail) = statement(dialect);
        let per_statement = dialect.batch_rows(columns);
        let mut tx = db.pool().begin().await?;
        let mut affected = 0u64;
        for chunk in rows.chunks(per_statement) {
            let mut q = QueryBuilder::<Any>::new(&head);
            q.push_values(chunk, |mut b, r| push(&mut b, r));
            q.push(&tail);
            affected += q.build().execute(&mut *tx).await?.rows_affected();
        }
        tx.commit().await?;
        Ok(affected)
    }

    async fn insert_ignore<R, P>(
        &self,
        table: &str,
        columns: &[&str],
        rows: &[R],
        push: P,
    ) -> Result<InsertOutcome, StoreError>
    where
        R: Sync,
        P: Fn(&mut Separated<'_, Any, &'static str>, &R) + Send + Sync,
    {
        let cols = columns.join(", ");
        let affected = self
            .write(
                rows,
                columns.len(),
                |d| (format!("{} INTO {table} ({cols}) ", d.insert_ignore()), String::new()),
                push,
            )
            .await?;
        Ok(InsertOutcome::of(rows.len(), affected))
    }

    async fn upsert_newer<R, P>(
        &self,
        table: &str,
        key: &[&str],
        columns: &[&str],
        version: &str,
        rows: &[R],
        push: P,
    ) -> Result<InsertOutcome, StoreError>
    where
        R: Sync,
        P: Fn(&mut Separated<'_, Any, &'static str>, &R) + Send + Sync,
    {
        let all = key.iter().chain(columns.iter()).copied().collect::<Vec<_>>().join(", ");
        let affected = self
            .write(
                rows,
                key.len() + columns.len(),
                |d| {
                    (
                        format!("INSERT INTO {table} ({all}) "),
                        d.upsert_if_newer_suffix(table, key, columns, version),
                    )
                },
                push,
            )
            .await?;
        Ok(InsertOutcome::of(rows.len(), affected.min(rows.len() as u64)))
    }
}

fn amount(a: &Amount) -> String {
    a.to_string()
}

fn opt_amount(a: &Option<Amount>) -> Option<String> {
    a.as_ref().map(Amount::to_string)
}

/// A price as an amount string: exact up to ten decimal places, cut toward zero beyond them.
fn price(p: &Price) -> String {
    Amount::per_unit(p).to_string()
}

fn kind_code(name: &str) -> i16 {
    i16::from(mark_kind_code(name).unwrap_or(0))
}

/// Bind the figure columns ([`PNL_FIGURE_COLUMNS`]) of a PnL node.
fn push_figures(b: &mut Separated<'_, Any, &'static str>, r: &PnlRecord) {
    b.push_bind(r.fund.as_deref())
        .push_bind(r.full_account.as_deref())
        .push_bind(r.symbol.as_deref())
        .push_bind(r.trade_class.map(i16::from))
        .push_bind(r.order_id.map(to_db_u64))
        .push_bind(r.q_open)
        .push_bind(r.qty)
        .push_bind(opt_amount(&r.cost))
        .push_bind(opt_amount(&r.avg_cost))
        .push_bind(opt_amount(&r.avg_px))
        .push_bind(opt_amount(&r.mark))
        .push_bind(kind_code(&r.mark_kind))
        .push_bind(r.mark_ts_us)
        .push_bind(amount(&r.carry))
        .push_bind(amount(&r.trading))
        .push_bind(amount(&r.day_pnl))
        .push_bind(amount(&r.fee))
        .push_bind(amount(&r.tax))
        .push_bind(amount(&r.day_net))
        .push_bind(amount(&r.realized))
        .push_bind(amount(&r.unrealized))
        .push_bind(amount(&r.cum_realized))
        .push_bind(amount(&r.cum_fee))
        .push_bind(amount(&r.cum_tax))
        .push_bind(r.accounts.map(to_db_u32))
        .push_bind(r.intraday.map(|i| i.round_qty))
        .push_bind(r.intraday.map(|i| amount(&i.round_buy_amt)))
        .push_bind(r.intraday.map(|i| amount(&i.round_sell_amt)))
        .push_bind(r.intraday.map(|i| i.open_qty))
        .push_bind(r.intraday.map(|i| amount(&i.open_cost)))
        .push_bind(r.round.map(|c| to_db_u32(c.since_day)))
        .push_bind(r.round.and_then(|c| c.lc).map(|p| price(&p)))
        .push_bind(r.round.map(|c| c.lc_qty))
        .push_bind(r.round.map(|c| amount(&c.lc_amt)))
        .push_bind(r.round.map(|c| amount(&c.lc_fee)))
        .push_bind(r.round.map(|c| amount(&c.lc_tax)))
        .push_bind(r.round.and_then(|c| c.ended_lc).map(|p| price(&p)))
        .push_bind(r.round.map(|c| c.ended_qty))
        .push_bind(r.drawdown.and_then(|d| d.since_day).map(to_db_u32))
        .push_bind(opt_amount(&r.drawdown.and_then(|d| d.base)))
        .push_bind(opt_amount(&r.drawdown.and_then(|d| d.peak)))
        .push_bind(opt_amount(&r.drawdown.and_then(|d| d.mdd)))
        .push_bind(opt_amount(&r.drawdown.and_then(|d| d.capital)))
        .push_bind(opt_amount(&r.drawdown.and_then(|d| d.ended_mdd)))
        .push_bind(opt_amount(&r.drawdown.and_then(|d| d.ended_pnl)))
        .push_bind(opt_amount(&r.market_value))
        .push_bind(r.cash.map(|c| amount(&c.transfers)))
        .push_bind(r.cash.map(|c| amount(&c.flows)))
        .push_bind(r.cash.map(|c| amount(&c.cash)))
        .push_bind(r.intraday_sum.map(|i| amount(&i.realized)))
        .push_bind(r.intraday_sum.map(|i| amount(&i.unrealized)))
        .push_bind(r.intraday_sum.map(|i| i16::from(i.partial)))
        .push_bind(r.session.map(i16::from));
}

/// Bind the key columns ([`PNL_KEY`]) of a PnL node.
fn push_pnl_key(b: &mut Separated<'_, Any, &'static str>, r: &PnlRecord) {
    b.push_bind(to_db_u32(r.trading_day))
        .push_bind(i16::from(r.market))
        .push_bind(i16::from(r.level))
        .push_bind(r.node_key.as_str())
        .push_bind(r.ccy.as_str());
}

#[async_trait]
impl PositionStore for SqlPositionStore {
    async fn insert_fills(&self, rows: &[FillRow]) -> Result<InsertOutcome, StoreError> {
        self.insert_ignore(FILL_TABLE, &FILL_COLUMNS, rows, |b, row| {
            let r = &row.record;
            b.push_bind(r.exec_id.as_str())
                .push_bind(to_db_u32(r.trading_day))
                .push_bind(i16::from(r.market))
                .push_bind(r.fund.as_str())
                .push_bind(r.full_account.as_str())
                .push_bind(r.symbol.as_str())
                .push_bind(i16::from(r.trade_class))
                .push_bind(to_db_u64(r.order_id))
                .push_bind(i16::from(r.side))
                .push_bind(r.qty)
                .push_bind(amount(&r.px))
                .push_bind(amount(&r.amount))
                .push_bind(amount(&r.fee))
                .push_bind(amount(&r.tax))
                .push_bind(r.ch_source.as_str())
                .push_bind(r.ccy.as_str())
                .push_bind(r.transact_us)
                .push_bind(r.applied_us)
                .push_bind(r.source.as_str());
        })
        .await
    }

    async fn insert_matches(&self, rows: &[MatchRow]) -> Result<InsertOutcome, StoreError> {
        self.insert_ignore(MATCH_TABLE, &MATCH_COLUMNS, rows, |b, row| {
            let r = &row.record;
            b.push_bind(r.close_exec_id.as_str())
                .push_bind(r.open_exec_id.as_str())
                .push_bind(to_db_u32(r.rev))
                .push_bind(to_db_u32(r.trading_day))
                .push_bind(i16::from(r.market))
                .push_bind(r.full_account.as_str())
                .push_bind(r.symbol.as_str())
                .push_bind(i16::from(r.trade_class))
                .push_bind(to_db_u64(r.close_order_id))
                .push_bind(to_db_u64(r.open_order_id))
                .push_bind(to_db_u32(r.open_day))
                .push_bind(r.qty)
                .push_bind(amount(&r.open_px))
                .push_bind(amount(&r.close_px))
                .push_bind(amount(&r.open_fee))
                .push_bind(amount(&r.open_tax))
                .push_bind(amount(&r.close_fee))
                .push_bind(amount(&r.close_tax))
                .push_bind(amount(&r.cost))
                .push_bind(amount(&r.realized));
        })
        .await
    }

    async fn upsert_pnl(&self, rows: &[PnlRow]) -> Result<InsertOutcome, StoreError> {
        let columns: Vec<&str> = PNL_FIGURE_COLUMNS
            .iter()
            .chain(PNL_TAIL_COLUMNS.iter())
            .copied()
            .collect();
        self.upsert_newer(PNL_TABLE, &PNL_KEY, &columns, "version", rows, |b, row| {
            let r = &row.record;
            push_pnl_key(b, r);
            push_figures(b, r);
            b.push_bind(i16::from(r.is_final))
                .push_bind(to_db_u32(r.revision))
                .push_bind(to_db_u32(r.fifo_rev))
                .push_bind(row.received_us)
                .push_bind(to_db_u64(r.version));
        })
        .await
    }

    async fn insert_history(&self, rows: &[HistoryRow]) -> Result<InsertOutcome, StoreError> {
        let columns: Vec<&str> = PNL_KEY
            .iter()
            .chain(["as_of_us"].iter())
            .chain(PNL_FIGURE_COLUMNS.iter())
            .chain(["version"].iter())
            .copied()
            .collect();
        self.insert_ignore(HISTORY_TABLE, &columns, rows, |b, row| {
            let r = &row.record;
            push_pnl_key(b, &r.pnl);
            b.push_bind(r.as_of_us);
            push_figures(b, &r.pnl);
            b.push_bind(to_db_u64(r.pnl.version));
        })
        .await
    }

    async fn upsert_marks(&self, rows: &[MarkRow]) -> Result<InsertOutcome, StoreError> {
        self.upsert_newer(MARK_TABLE, &MARK_KEY, &MARK_VALUE_COLUMNS, "ts_us", rows, |b, row| {
            let r = &row.record;
            b.push_bind(to_db_u32(r.trading_day))
                .push_bind(i16::from(r.market))
                .push_bind(r.symbol.as_str())
                .push_bind(amount(&r.mark))
                .push_bind(kind_code(&r.kind))
                .push_bind(opt_amount(&r.prev_close))
                .push_bind(opt_amount(&r.close))
                .push_bind(r.ts_us);
        })
        .await
    }

    async fn insert_lots(&self, rows: &[LotRow]) -> Result<InsertOutcome, StoreError> {
        self.insert_ignore(LOT_TABLE, &LOT_COLUMNS, rows, |b, row| {
            let r = &row.record;
            b.push_bind(to_db_u32(r.trading_day))
                .push_bind(i16::from(r.market))
                .push_bind(r.full_account.as_str())
                .push_bind(r.symbol.as_str())
                .push_bind(i16::from(r.trade_class))
                .push_bind(r.open_exec_id.as_str())
                .push_bind(to_db_u32(r.revision))
                .push_bind(to_db_u32(r.open_day))
                .push_bind(to_db_u64(r.open_order_id))
                .push_bind(r.qty)
                .push_bind(amount(&r.open_px))
                .push_bind(amount(&r.open_fee))
                .push_bind(amount(&r.open_tax))
                .push_bind(opt_amount(&r.close_mark));
        })
        .await
    }

    async fn insert_target_events(&self, rows: &[TargetEventRow]) -> Result<InsertOutcome, StoreError> {
        self.insert_ignore(TARGET_EVENT_TABLE, &TARGET_EVENT_COLUMNS, rows, |b, row| {
            let r = &row.record;
            b.push_bind(r.full_account.as_str())
                .push_bind(r.fund.as_str())
                .push_bind(i16::from(r.market))
                .push_bind(r.symbol.as_str())
                .push_bind(r.ccy.as_str())
                .push_bind(i64::from(r.rev))
                .push_bind(i64::from(r.revision))
                .push_bind(i64::from(r.base_rev))
                .push_bind(to_db_u32(r.trading_day))
                .push_bind(r.action.as_str())
                .push_bind(r.side.map(i16::from))
                .push_bind(opt_amount(&r.amount))
                .push_bind(r.prev_side.map(i16::from))
                .push_bind(opt_amount(&r.prev_amount))
                .push_bind(r.source.as_str())
                .push_bind(r.session_id.map(to_db_u64))
                .push_bind(r.request_id.map(i64::from))
                .push_bind(r.note.as_deref())
                .push_bind(r.day_buy_qty)
                .push_bind(opt_amount(&r.day_buy_amt))
                .push_bind(r.day_sell_qty)
                .push_bind(opt_amount(&r.day_sell_amt))
                .push_bind(r.ts_us);
        })
        .await
    }

    async fn purge_history_before(&self, as_of_us: i64, limit: u32) -> Result<u64, StoreError> {
        let db = self.pool.get().ok_or_else(StoreError::not_ready)?;
        let sql = db.dialect().purge_sql_on(HISTORY_TABLE, "as_of_us");
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(as_of_us)
            .bind(i64::from(limit))
            .execute(db.pool())
            .await?;
        Ok(done.rows_affected())
    }
}

/// One row of every table, as kunlun-position would send them, for the crate's tests.
#[cfg(test)]
pub(crate) fn test_rows(boot_id: u64, batch_seq: u64) -> PositionRows {
    let mut v: serde_json::Value = serde_json::json!({
        "boot_id": boot_id, "service": "position", "batch_seq": batch_seq,
        "fills": [{ "exec_id": "A20261030000000123", "trading_day": 20261030, "market": 2,
            "full_account": "A0010000001", "fund": "A001", "symbol": "600519", "trade_class": 0,
            "order_id": 9002, "side": 2, "qty": 1000, "px": "110", "amount": "110000", "fee": "110",
            "tax": "0", "ch_source": "config", "ccy": "CNY", "transact_us": 1, "applied_us": 2, "source": "live" }],
        "matches": [{ "close_exec_id": "A20261030000000123", "open_exec_id": "A20261030000000121",
            "trading_day": 20261030, "market": 2, "full_account": "A0010000001", "symbol": "600519",
            "trade_class": 0, "close_order_id": 9002, "open_order_id": 9001, "open_day": 20261030,
            "qty": 1000, "open_px": "100", "close_px": "110", "open_fee": "100", "open_tax": "0",
            "close_fee": "110", "close_tax": "0", "cost": "100100", "realized": "9790" }],
        "pnl": [{ "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": 3,
            "node_key": "S|A0010000001|600519|0", "fund": "A001", "full_account": "A0010000001",
            "symbol": "600519", "trade_class": 0, "version": 1, "q_open": 0, "qty": 0, "cost": "0",
            "mark": "110", "mark_kind": "last_trade", "mark_ts_us": 1, "carry": "0", "trading": "10000",
            "day_pnl": "10000", "fee": "210", "tax": "0", "day_net": "9790", "realized": "9790",
            "unrealized": "0", "cum_realized": "9790", "cum_fee": "210", "cum_tax": "0" }],
        "history": [{ "as_of_us": 60, "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": 0,
            "node_key": "T", "version": 1, "mark_kind": "none", "carry": "0", "trading": "10000",
            "day_pnl": "10000", "fee": "210", "tax": "0", "day_net": "9790", "realized": "9790",
            "unrealized": "0", "cum_realized": "9790", "cum_fee": "210", "cum_tax": "0", "accounts": 1 }],
        "marks": [{ "trading_day": 20261030, "market": 2, "symbol": "600519", "mark": "110",
            "kind": "last_trade", "ts_us": 1, "prev_close": "105" }],
        "lots": [{ "trading_day": 20261030, "market": 2, "full_account": "A0010000001", "symbol": "600519",
            "trade_class": 0, "open_exec_id": "A20261030000000122", "open_day": 20261030, "open_order_id": 9001,
            "qty": 500, "open_px": "100.5", "open_fee": "50.25", "open_tax": "0", "close_mark": "110" }],
        "target_events": [{ "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519",
            "ccy": "CNY", "rev": 1, "base_rev": 0, "trading_day": 20261030, "action": "set", "side": 1,
            "amount": "300000", "source": "client", "session_id": 7, "request_id": 12, "note": "建仓", "ts_us": 3 }]
    });
    // The flat symbol row keeps the round that ended on its day, with the round's drawdown; the
    // total's sample carries its window.
    v["pnl"][0]["round"] = serde_json::json!({ "since_day": 0, "lc_qty": 0, "lc_amt": "0", "lc_fee": "0", "lc_tax": "0",
        "ended_lc": "109.890000", "ended_qty": 1000 });
    v["pnl"][0]["drawdown"] = serde_json::json!({ "capital": "1000000", "ended_mdd": "0", "ended_pnl": "9790" });
    v["history"][0]["drawdown"] = serde_json::json!({ "since_day": 20261029, "base": "-120.5", "peak": "9790",
        "mdd": "350.25", "capital": "1000000" });
    let batch: kunlun_common::position::PositionBatch = serde_json::from_value(v).expect("test batch");
    fn wrap<R>(boot_id: u64, batch_seq: u64, rows: Vec<R>) -> Vec<Stored<R>> {
        rows.into_iter()
            .map(|record| Stored {
                boot_id,
                service: "position".into(),
                batch_seq,
                received_us: 100,
                record,
            })
            .collect()
    }
    PositionRows {
        fills: wrap(boot_id, batch_seq, batch.fills),
        matches: wrap(boot_id, batch_seq, batch.matches),
        pnl: wrap(boot_id, batch_seq, batch.pnl),
        history: wrap(boot_id, batch_seq, batch.history),
        marks: wrap(boot_id, batch_seq, batch.marks),
        lots: wrap(boot_id, batch_seq, batch.lots),
        target_events: wrap(boot_id, batch_seq, batch.target_events),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_keep_the_batch_identity_next_to_the_record() {
        let rows = test_rows(9, 4);
        assert_eq!(rows.len(), 7);
        assert!(!rows.is_empty());
        let json = serde_json::to_value(&rows.history[0]).unwrap();
        assert_eq!(json["boot_id"], 9);
        assert_eq!(json["batch_seq"], 4);
        assert_eq!(json["as_of_us"], 60);
        assert_eq!(json["node_key"], "T");
        let back: HistoryRow = serde_json::from_value(json).unwrap();
        assert_eq!(back, rows.history[0]);
        for r in &rows.fills {
            r.record.check().unwrap();
        }
        assert_eq!(
            rows.pnl[0].record.natural_key(),
            "20261030|2|3|S|A0010000001|600519|0|CNY"
        );
        // The flat symbol row keeps the round that ended on its day.
        rows.pnl[0].record.check().unwrap();
        let round = serde_json::to_value(&rows.pnl[0]).unwrap()["round"].clone();
        assert_eq!(
            (round["ended_lc"].as_str(), round["ended_qty"].as_i64(), round.get("lc")),
            (Some("109.890000"), Some(1000), None)
        );
        let dd = rows.pnl[0].record.drawdown.unwrap();
        assert_eq!(
            (
                dd.window(),
                dd.ended().map(|e| e.pnl.to_string()),
                dd.capital.map(|c| c.to_string())
            ),
            (None, Some("9790".into()), Some("1000000".into()))
        );
        rows.history[0].record.check().unwrap();
        let w = rows.history[0].record.pnl.drawdown.and_then(|d| d.window()).unwrap();
        assert_eq!(
            (w.since_day, w.base.to_string(), w.mdd.to_string()),
            (20261029, "-120.5".into(), "350.25".into())
        );
        assert_eq!(rows.history[0].record.natural_key(), "20261030|2|0|T|CNY@60");
        assert_eq!(
            rows.matches[0].record.natural_key(),
            "A20261030000000123|A20261030000000121|0"
        );
        assert_eq!(rows.target_events[0].record.natural_key(), "A0010000001|2|600519|1|0");
        rows.target_events[0].record.check().unwrap();
        let mut all = PositionRows::default();
        all.append(&mut rows.clone());
        all.append(&mut test_rows(9, 5));
        assert_eq!(all.len(), 14);
    }
}
