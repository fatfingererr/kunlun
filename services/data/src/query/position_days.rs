//! [`FundDaysStore`]: where fund days queries (`position_fund_days`, K12 from kunlun-system for
//! `pnl.fund_days` and `pnl.account_days`) read the ended days of a fund or of one account, and one
//! keyset page of them.
//!
//! The rows are kunlun-position's, in this service's own database (`position_pnl` and
//! `position_fill`, written by the log writer from kunlun-position's records), so the store reads
//! with the pool the supervisor publishes: while the database is not connected every query is
//! `unavailable`. Amounts are read as decimal text (`CAST(col AS CHAR)`: SQLite keeps the text,
//! MySQL pads its `DECIMAL(38,10)` to ten places) and added up exactly in Rust; integers are read
//! from integer columns of at least `SMALLINT` (the `Any` driver reads no MySQL `TINYINT` or
//! `DECIMAL`).
//!
//! # Node
//!
//! | Query | Node rows | Symbol rows | Fills |
//! |---|---|---|---|
//! | without `full_account` | `level = 1 AND fund = ?` (`idx_pnl_fund_day`) | `level = 3 AND fund = ?` | `full_account >= '{fund}0000000' AND full_account <= '{fund}9999999' AND fund = ?` |
//! | with `full_account` | `level = 2 AND full_account = ?` (`idx_pnl_account_day`) | `level = 3 AND full_account = ?` | `full_account >= ?account AND full_account <= ?account AND fund = ?` |
//!
//! # Page
//!
//! ```sql
//! SELECT trading_day, revision, version, accounts, CAST(carry AS CHAR) AS carry, …, session_open, …
//!   FROM position_pnl
//!  WHERE fund = ? AND trading_day >= ?from AND trading_day <= ?to AND trading_day > ?cursor
//!    AND level = 1 AND market = ? AND ccy = ? AND is_final = 1
//!  ORDER BY trading_day LIMIT ?n+1
//! ```
//!
//! The rows are found through the node's index (`fund, trading_day` or `full_account,
//! trading_day`); a node has one row per day (the `position_pnl` key), and the newest `version` is
//! kept should a day come twice. An account's rows carry no `accounts`.
//!
//! # Days without a day summary
//!
//! A day whose row has `session_open` NULL (or `market_value` NULL) is completed from the node's
//! final symbol rows of the same days and its fills, read once for the page:
//!
//! ```sql
//! SELECT trading_day, full_account, symbol, trade_class, qty, CAST(mark AS CHAR) AS mark, intraday_round_qty, …
//!   FROM position_pnl
//!  WHERE fund = ? AND trading_day >= ?first AND trading_day <= ?last AND level = 3
//!    AND market = ? AND ccy = ? AND is_final = 1
//! SELECT trading_day, full_account, symbol, trade_class, side, CAST(amount AS CHAR) AS amount, …
//!   FROM position_fill
//!  WHERE full_account >= '{fund}0000000' AND full_account <= '{fund}9999999' AND fund = ?
//!    AND market = ? AND ccy = ? AND trading_day <= ?bound
//! ```
//!
//! The fills are found through `idx_fill_account_day` (`full_account, trading_day`): the accounts
//! of a fund are the account numbers under its code, an account's the one number. `bound` is the
//! last day completed on the page, or every fill on the last page of an A-share range with a day
//! without a day summary, whose `account_flows` take all of them (whether the range has such a day
//! is a count of its node rows with `session_open` NULL, asked only when the page itself has none).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::position::{
    AccountFlows, DayCash, DayDrawdown, Derived, FundDayRecord, FundDaysPage, FundDaysQuery, FundDaysResult,
    FUND_DAYS_MAX_LIMIT,
};
use kunlun_common::position::admin::PnlFigures;
use kunlun_common::position::data::IntradaySum;
use kunlun_common::position::{Amount, IntradayFigures};
use sqlx::any::AnyRow;
use sqlx::{AssertSqlSafe, Row};

use crate::db::pool::{DbPool, PoolHandle};
use crate::store::from_db_u64;
use crate::store::position::{FILL_TABLE, PNL_TABLE};

/// Market code of A-shares, whose fills settle in cash.
const CNA_MARKET: u8 = 2;
/// Side code of a sell in `position_fill`.
const SELL: i64 = 2;

/// Reads the ended days of a fund, or of one account, from this service's database.
pub struct FundDaysStore {
    pool: PoolHandle,
}

impl std::fmt::Debug for FundDaysStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FundDaysStore")
            .field("connected", &self.pool.get().is_some())
            .finish()
    }
}

impl FundDaysStore {
    /// Store reading with the pool `pool` publishes.
    pub fn new(pool: PoolHandle) -> Arc<Self> {
        Arc::new(Self { pool })
    }

    /// One page of days for `q`, a query that passed [`FundDaysQuery::check`].
    pub async fn page(&self, q: &FundDaysQuery) -> FundDaysPage {
        let Some(db) = self.pool.get() else {
            return FundDaysPage::empty(
                q,
                FundDaysResult::Unavailable,
                "the database of kunlun-data is not connected",
            );
        };
        match read_page(&db, q).await {
            Ok(page) => page,
            Err(e) => FundDaysPage::empty(
                q,
                FundDaysResult::Unavailable,
                format!("reading the fund days failed: {e}"),
            ),
        }
    }
}

/// A decimal text column as an amount; `None` for NULL. Text that is not an amount is a decode
/// error.
fn amount(row: &AnyRow, col: &str) -> Result<Option<Amount>, sqlx::Error> {
    row.try_get::<Option<String>, _>(col)?
        .map(|s| {
            s.trim()
                .parse::<Amount>()
                .map_err(|e| sqlx::Error::Decode(format!("{col} {s:?}: {e}").into()))
        })
        .transpose()
}

/// A NOT NULL decimal text column as an amount.
fn amount0(row: &AnyRow, col: &str) -> Result<Amount, sqlx::Error> {
    Ok(amount(row, col)?.unwrap_or(Amount::ZERO))
}

/// An integer column as a day or count; `None` for NULL or a value that is not one.
fn small(row: &AnyRow, col: &str) -> Result<Option<u32>, sqlx::Error> {
    Ok(row.try_get::<Option<i64>, _>(col)?.and_then(|v| u32::try_from(v).ok()))
}

/// The node a query reads: the fund's (without `full_account`) or one account's.
struct Node {
    /// Level of the node's rows (1 a fund, 2 an account).
    level: u8,
    /// Column of `position_pnl` that names the node (`fund` or `full_account`).
    column: &'static str,
    /// The node's fund code or account number.
    key: String,
    /// Lowest and highest account number of the node's fills.
    accounts: (String, String),
}

impl Node {
    fn of(q: &FundDaysQuery) -> Self {
        match q.full_account {
            Some(a) => {
                let a = a.to_string();
                Node {
                    level: 2,
                    column: "full_account",
                    key: a.clone(),
                    accounts: (a.clone(), a),
                }
            }
            None => Node {
                level: 1,
                column: "fund",
                key: q.fund.clone(),
                accounts: (format!("{}0000000", q.fund), format!("{}9999999", q.fund)),
            },
        }
    }
}

/// The node's row of one day as read.
struct DayRow {
    record: FundDayRecord,
    /// The row has no day summary (`session_open` NULL).
    no_summary: bool,
    /// The row has no `market_value`.
    no_market_value: bool,
}

/// The columns of a node's row.
const DAY_SELECT: &str = "trading_day, revision, version, accounts, CAST(carry AS CHAR) AS carry, CAST(trading AS CHAR) AS trading, \
     CAST(day_pnl AS CHAR) AS day_pnl, CAST(fee AS CHAR) AS fee, CAST(tax AS CHAR) AS tax, CAST(day_net AS CHAR) AS day_net, \
     CAST(realized AS CHAR) AS realized, CAST(unrealized AS CHAR) AS unrealized, CAST(cum_realized AS CHAR) AS cum_realized, \
     CAST(cum_fee AS CHAR) AS cum_fee, CAST(cum_tax AS CHAR) AS cum_tax, CAST(market_value AS CHAR) AS market_value, \
     CAST(cash_transfers AS CHAR) AS cash_transfers, CAST(cash_flows AS CHAR) AS cash_flows, CAST(cash AS CHAR) AS cash, \
     CAST(intraday_realized AS CHAR) AS intraday_realized, CAST(intraday_unrealized AS CHAR) AS intraday_unrealized, \
     intraday_partial, session_open, dd_since_day, CAST(dd_base AS CHAR) AS dd_base, CAST(dd_peak AS CHAR) AS dd_peak, \
     CAST(mdd AS CHAR) AS mdd, CAST(mdd_capital AS CHAR) AS mdd_capital";

fn day_row(row: &AnyRow) -> Result<DayRow, sqlx::Error> {
    let market_value = amount(row, "market_value")?;
    let figures = PnlFigures {
        carry: amount0(row, "carry")?,
        trading: amount0(row, "trading")?,
        day_pnl: amount0(row, "day_pnl")?,
        fee: amount0(row, "fee")?,
        tax: amount0(row, "tax")?,
        day_net: amount0(row, "day_net")?,
        realized: amount0(row, "realized")?,
        unrealized: amount0(row, "unrealized")?,
        market_value: market_value.unwrap_or(Amount::ZERO),
        cum_realized: amount0(row, "cum_realized")?,
        cum_fee: amount0(row, "cum_fee")?,
        cum_tax: amount0(row, "cum_tax")?,
    };
    let cash = amount(row, "cash")?.map(|cash| -> Result<DayCash, sqlx::Error> {
        Ok(DayCash {
            transfers: amount(row, "cash_transfers")?,
            flows: amount(row, "cash_flows")?,
            cash: Some(cash),
        })
    });
    let intraday = amount(row, "intraday_realized")?.map(|realized| -> Result<IntradaySum, sqlx::Error> {
        Ok(IntradaySum {
            realized,
            unrealized: amount0(row, "intraday_unrealized")?,
            partial: row.try_get::<Option<i64>, _>("intraday_partial")?.unwrap_or(0) != 0,
        })
    });
    let drawdown = DayDrawdown {
        since_day: small(row, "dd_since_day")?,
        base: amount(row, "dd_base")?,
        peak: amount(row, "dd_peak")?,
        mdd: amount(row, "mdd")?,
        capital: amount(row, "mdd_capital")?,
    };
    let session = row.try_get::<Option<i64>, _>("session_open")?.map(|s| s != 0);
    let record = FundDayRecord {
        trading_day: small(row, "trading_day")?.unwrap_or(0),
        revision: small(row, "revision")?.unwrap_or(0),
        version: from_db_u64(row.try_get("version")?),
        accounts: small(row, "accounts")?,
        figures,
        intraday: intraday.transpose()?,
        cash: cash.transpose()?,
        drawdown: (!drawdown.is_empty()).then_some(drawdown),
        session,
        derived: Vec::new(),
    };
    Ok(DayRow {
        record,
        no_summary: session.is_none(),
        no_market_value: market_value.is_none(),
    })
}

/// A final symbol row of a day, as far as a day without a day summary needs it.
struct SymbolRow {
    day: u32,
    track: Track,
    qty: i64,
    mark: Option<Amount>,
    intraday: Option<IntradayFigures>,
}

/// A track: account, symbol and trade class.
type Track = (String, String, i64);

/// The columns of a symbol row.
const SYMBOL_SELECT: &str = "trading_day, full_account, symbol, trade_class, qty, CAST(mark AS CHAR) AS mark, intraday_round_qty, \
     CAST(intraday_round_buy_amt AS CHAR) AS intraday_round_buy_amt, CAST(intraday_round_sell_amt AS CHAR) AS intraday_round_sell_amt, \
     intraday_open_qty, CAST(intraday_open_cost AS CHAR) AS intraday_open_cost";

fn symbol_row(row: &AnyRow) -> Result<SymbolRow, sqlx::Error> {
    let intraday = match row.try_get::<Option<i64>, _>("intraday_round_qty")? {
        Some(round_qty) => Some(IntradayFigures {
            round_qty,
            round_buy_amt: amount0(row, "intraday_round_buy_amt")?,
            round_sell_amt: amount0(row, "intraday_round_sell_amt")?,
            open_qty: row.try_get::<Option<i64>, _>("intraday_open_qty")?.unwrap_or(0),
            open_cost: amount0(row, "intraday_open_cost")?,
        }),
        None => None,
    };
    Ok(SymbolRow {
        day: small(row, "trading_day")?.unwrap_or(0),
        track: (
            row.try_get::<Option<String>, _>("full_account")?.unwrap_or_default(),
            row.try_get::<Option<String>, _>("symbol")?.unwrap_or_default(),
            row.try_get::<Option<i64>, _>("trade_class")?.unwrap_or(0),
        ),
        qty: row.try_get::<Option<i64>, _>("qty")?.unwrap_or(0),
        mark: amount(row, "mark")?,
        intraday,
    })
}

/// A fill, as far as the derived flows and the tracks that traded need it.
struct Fill {
    day: u32,
    track: Track,
    /// `±amount − fee − tax`: the cash the fill moved.
    cash: Amount,
}

fn fill_of(row: &AnyRow) -> Result<Fill, sqlx::Error> {
    let gross = amount0(row, "amount")?;
    let signed = if row.try_get::<i64, _>("side")? == SELL {
        gross
    } else {
        -gross
    };
    Ok(Fill {
        day: small(row, "trading_day")?.unwrap_or(0),
        track: (
            row.try_get::<String, _>("full_account")?,
            row.try_get::<String, _>("symbol")?,
            row.try_get::<i64, _>("trade_class")?,
        ),
        cash: signed - amount0(row, "fee")? - amount0(row, "tax")?,
    })
}

/// The days of `q` after its cursor, then the completion of those without a day summary.
async fn read_page(db: &DbPool, q: &FundDaysQuery) -> Result<FundDaysPage, sqlx::Error> {
    let node = Node::of(q);
    let limit = q.effective_limit(FUND_DAYS_MAX_LIMIT);
    let sql = format!(
        "SELECT {DAY_SELECT} FROM {PNL_TABLE} WHERE {} = ? AND trading_day >= ? AND trading_day <= ? AND trading_day > ? \
         AND level = {} AND market = ? AND ccy = ? AND is_final = 1 ORDER BY trading_day LIMIT ?",
        node.column,
        node.level
    );
    let found = sqlx::query(AssertSqlSafe(sql))
        .bind(node.key.as_str())
        .bind(i64::from(q.from_day))
        .bind(i64::from(q.to_day))
        .bind(i64::from(q.cursor_day))
        .bind(i64::from(q.market))
        .bind(q.ccy.as_str())
        .bind(i64::from(limit) + 1)
        .fetch_all(db.pool())
        .await?;
    let mut by_day: BTreeMap<u32, DayRow> = BTreeMap::new();
    for r in &found {
        let row = day_row(r)?;
        match by_day.get(&row.record.trading_day) {
            Some(kept) if kept.record.version >= row.record.version => {}
            _ => {
                by_day.insert(row.record.trading_day, row);
            }
        }
    }
    let rows: Vec<DayRow> = by_day.into_values().collect();
    let has_more = rows.len() > limit as usize;
    let mut rows: Vec<DayRow> = rows.into_iter().take(limit as usize).collect();
    let cash_settled = q.market == CNA_MARKET;
    let open: Vec<u32> = rows
        .iter()
        .filter(|r| r.no_summary || r.no_market_value)
        .map(|r| r.record.trading_day)
        .collect();
    let flows_wanted = cash_settled
        && !has_more
        && (rows.iter().any(|r| r.no_summary) || range_has_days_without_summary(db, q, &node).await?);
    let mut flows_of_accounts = Vec::new();
    if !open.is_empty() || flows_wanted {
        let bound = if flows_wanted { None } else { open.iter().copied().max() };
        let fills = read_fills(db, q, &node, bound).await?;
        let symbols = match (open.first(), open.last()) {
            (Some(first), Some(last)) => read_symbols(db, q, &node, *first, *last).await?,
            _ => Vec::new(),
        };
        for r in rows.iter_mut().filter(|r| r.no_summary || r.no_market_value) {
            complete(r, &symbols, &fills, cash_settled);
        }
        if flows_wanted {
            flows_of_accounts = account_flows(&fills);
        }
    }
    let days: Vec<FundDayRecord> = rows.into_iter().map(|r| r.record).collect();
    let mut page = FundDaysPage::from_days(q, days, limit);
    page.has_more = has_more;
    page.account_flows = flows_of_accounts;
    Ok(page)
}

/// Whether a row of the node in the range of `q` has no day summary.
async fn range_has_days_without_summary(db: &DbPool, q: &FundDaysQuery, node: &Node) -> Result<bool, sqlx::Error> {
    let sql = format!(
        "SELECT COUNT(*) FROM {PNL_TABLE} WHERE {} = ? AND trading_day >= ? AND trading_day <= ? AND level = {} AND market = ? \
         AND ccy = ? AND is_final = 1 AND session_open IS NULL",
        node.column,
        node.level
    );
    let n: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(node.key.as_str())
        .bind(i64::from(q.from_day))
        .bind(i64::from(q.to_day))
        .bind(i64::from(q.market))
        .bind(q.ccy.as_str())
        .fetch_one(db.pool())
        .await?;
    Ok(n > 0)
}

/// The node's final symbol rows of the days `first` to `last`.
async fn read_symbols(
    db: &DbPool,
    q: &FundDaysQuery,
    node: &Node,
    first: u32,
    last: u32,
) -> Result<Vec<SymbolRow>, sqlx::Error> {
    let sql = format!(
        "SELECT {SYMBOL_SELECT} FROM {PNL_TABLE} WHERE {} = ? AND trading_day >= ? AND trading_day <= ? AND level = 3 \
         AND market = ? AND ccy = ? AND is_final = 1",
        node.column
    );
    let found = sqlx::query(AssertSqlSafe(sql))
        .bind(node.key.as_str())
        .bind(i64::from(first))
        .bind(i64::from(last))
        .bind(i64::from(q.market))
        .bind(q.ccy.as_str())
        .fetch_all(db.pool())
        .await?;
    found.iter().map(symbol_row).collect()
}

/// The node's fills in the market and currency of `q`, up to and including `bound` (every fill
/// without one), oldest day first.
async fn read_fills(db: &DbPool, q: &FundDaysQuery, node: &Node, bound: Option<u32>) -> Result<Vec<Fill>, sqlx::Error> {
    let sql = format!(
        "SELECT trading_day, full_account, symbol, trade_class, side, CAST(amount AS CHAR) AS amount, CAST(fee AS CHAR) AS fee, \
         CAST(tax AS CHAR) AS tax FROM {FILL_TABLE} WHERE full_account >= ? AND full_account <= ? AND fund = ? AND market = ? \
         AND ccy = ? AND trading_day <= ?"
    );
    let (low, high) = &node.accounts;
    let found = sqlx::query(AssertSqlSafe(sql))
        .bind(low.as_str())
        .bind(high.as_str())
        .bind(q.fund.as_str())
        .bind(i64::from(q.market))
        .bind(q.ccy.as_str())
        .bind(bound.map_or(i64::MAX, i64::from))
        .fetch_all(db.pool())
        .await?;
    let mut fills: Vec<Fill> = found.iter().map(fill_of).collect::<Result<_, _>>()?;
    fills.sort_by_key(|f| f.day);
    Ok(fills)
}

/// Completes the day of `row` from the node's symbol rows and fills: the market value when the row
/// has none; for a day without a day summary also the matched fills and, in a cash-settled market,
/// the flows of every fill up to the day.
fn complete(row: &mut DayRow, symbols: &[SymbolRow], fills: &[Fill], cash_settled: bool) {
    let day = row.record.trading_day;
    let of_day: Vec<&SymbolRow> = symbols.iter().filter(|s| s.day == day).collect();
    let r = &mut row.record;
    if row.no_market_value {
        r.figures.market_value = of_day
            .iter()
            .filter_map(|s| s.mark.map(|m| m.saturating_mul_qty(s.qty)))
            .sum();
        r.derived.push(Derived::MarketValue);
    }
    if !row.no_summary {
        return;
    }
    if r.intraday.is_none() && of_day.iter().any(|s| s.intraday.is_some()) {
        let traded: BTreeSet<&Track> = fills.iter().filter(|f| f.day == day).map(|f| &f.track).collect();
        let mut sum = IntradaySum::default();
        for s in &of_day {
            match &s.intraday {
                Some(f) => sum.add(Some(f), s.mark.unwrap_or(Amount::ZERO)),
                None if traded.contains(&s.track) => sum.add(None, Amount::ZERO),
                None => {}
            }
        }
        r.intraday = Some(sum);
        r.derived.push(Derived::Intraday);
    }
    if cash_settled && r.cash.is_none() {
        let flows: Amount = fills.iter().take_while(|f| f.day <= day).map(|f| f.cash).sum();
        r.cash = Some(DayCash {
            transfers: None,
            flows: Some(flows),
            cash: None,
        });
        r.derived.push(Derived::Flows);
    }
}

/// The flows of all of `fills` per account, in account order.
fn account_flows(fills: &[Fill]) -> Vec<AccountFlows> {
    let mut by: BTreeMap<&str, Amount> = BTreeMap::new();
    for f in fills {
        *by.entry(f.track.0.as_str()).or_default() += f.cash;
    }
    by.into_iter()
        .filter_map(|(a, flows)| {
            a.parse::<FullAccount>()
                .ok()
                .map(|full_account| AccountFlows { full_account, flows })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn track(account: &str, symbol: &str) -> Track {
        (account.into(), symbol.into(), 0)
    }

    fn fill(day: u32, account: &str, symbol: &str, cash: &str) -> Fill {
        Fill {
            day,
            track: track(account, symbol),
            cash: a(cash),
        }
    }

    #[test]
    fn an_account_query_reads_the_account_node_and_its_own_fills() {
        let fund = FundDaysQuery {
            request_id: 1,
            fund: "A001".into(),
            full_account: None,
            market: 2,
            ccy: kunlun_common::position::Ccy::CNY,
            from_day: 20261120,
            to_day: 20261126,
            cursor_day: 0,
            limit: 0,
        };
        let n = Node::of(&fund);
        assert_eq!((n.level, n.column, n.key.as_str()), (1, "fund", "A001"));
        assert_eq!(
            n.accounts,
            ("A0010000000".to_string(), "A0019999999".to_string()),
            "every account number under the fund"
        );
        let n = Node::of(&FundDaysQuery {
            full_account: Some("A0010000004".parse().unwrap()),
            ..fund
        });
        assert_eq!((n.level, n.column, n.key.as_str()), (2, "full_account", "A0010000004"));
        assert_eq!(
            n.accounts,
            ("A0010000004".to_string(), "A0010000004".to_string()),
            "the account's own fills"
        );
    }

    fn old_day(day: u32) -> DayRow {
        let record = FundDayRecord {
            trading_day: day,
            revision: 0,
            version: 1,
            accounts: Some(2),
            figures: PnlFigures::default(),
            intraday: None,
            cash: None,
            drawdown: None,
            session: None,
            derived: Vec::new(),
        };
        DayRow {
            record,
            no_summary: true,
            no_market_value: true,
        }
    }

    #[test]
    fn a_day_without_its_summary_is_worked_out_from_the_symbol_rows_and_fills() {
        let figures = |round_buy: &str, round_sell: &str, open_qty: i64, open_cost: &str| IntradayFigures {
            round_qty: 0,
            round_buy_amt: a(round_buy),
            round_sell_amt: a(round_sell),
            open_qty,
            open_cost: a(open_cost),
        };
        // Account A0010000001: 2,800 at 1,708 after a round trip and 800 bought; A0010000004
        // sold 300 at 1,715; a third track traded without its matched fills; a fourth held quietly.
        let symbols = vec![
            SymbolRow {
                day: 20261125,
                track: track("A0010000001", "600519"),
                qty: 2_800,
                mark: Some(a("1708")),
                intraday: Some(figures("341000", "342400", 800, "1364000")),
            },
            SymbolRow {
                day: 20261125,
                track: track("A0010000004", "600519"),
                qty: 700,
                mark: Some(a("1708")),
                intraday: Some(figures("0", "0", -300, "-514500")),
            },
            SymbolRow {
                day: 20261125,
                track: track("A0010000004", "000001"),
                qty: 0,
                mark: Some(a("12.5")),
                intraday: None,
            },
            SymbolRow {
                day: 20261125,
                track: track("A0010000004", "601899"),
                qty: 100,
                mark: Some(a("20")),
                intraday: None,
            },
            SymbolRow {
                day: 20261124,
                track: track("A0010000001", "600519"),
                qty: 2_000,
                mark: Some(a("1700")),
                intraday: None,
            },
        ];
        let fills = vec![
            fill(20261124, "A0010000001", "600519", "-3337400"),
            fill(20261125, "A0010000001", "600519", "-1705000"),
            fill(20261125, "A0010000001", "600519", "342400"),
            fill(20261125, "A0010000004", "600519", "514500"),
            fill(20261125, "A0010000004", "000001", "0"),
            fill(20261126, "A0010000001", "600519", "-100"),
        ];
        let mut day = old_day(20261125);
        complete(&mut day, &symbols, &fills, true);
        let r = &day.record;
        assert_eq!(
            r.figures.market_value,
            a("5980000"),
            "2,800 + 700 at 1,708 and 100 at 20"
        );
        assert_eq!(
            r.intraday,
            Some(IntradaySum {
                realized: a("1400"),
                unrealized: a("4500"),
                partial: true
            }),
            "000001 traded without its matched fills"
        );
        assert_eq!(
            r.cash,
            Some(DayCash {
                transfers: None,
                flows: Some(a("-4185500")),
                cash: None
            }),
            "the fills up to the day"
        );
        assert_eq!(r.derived, [Derived::MarketValue, Derived::Intraday, Derived::Flows]);

        // A day before any symbol row had matched fills: no intraday; outside the A-shares no flows.
        let mut early = old_day(20261124);
        complete(&mut early, &symbols, &fills, false);
        assert_eq!(
            (
                early.record.figures.market_value,
                early.record.intraday,
                early.record.cash
            ),
            (a("3400000"), None, None)
        );
        assert_eq!(early.record.derived, [Derived::MarketValue]);

        // A day with its summary but without a market value takes only that.
        let mut summed = old_day(20261125);
        summed.no_summary = false;
        complete(&mut summed, &symbols, &fills, true);
        assert_eq!(
            (summed.record.derived.clone(), summed.record.cash),
            (vec![Derived::MarketValue], None)
        );

        let flows = account_flows(&fills);
        assert_eq!(
            flows
                .iter()
                .map(|f| (f.full_account.to_string(), f.flows))
                .collect::<Vec<_>>(),
            [
                ("A0010000001".to_string(), a("-4700100")),
                ("A0010000004".to_string(), a("514500"))
            ]
        );
    }
}
