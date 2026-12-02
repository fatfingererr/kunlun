//! Store contract of the position tables: every check takes an open, migrated pool, empties the
//! tables first, and exercises `SqlPositionStore` through its trait. Amounts are read back with
//! `CAST(col AS CHAR)`, which yields their decimal text on both backends.

use std::sync::Arc;

use kunlun_common::market::Price;
use kunlun_common::position::data::{
    CashSums, DrawdownRecord, FillRecord, HistoryRecord, IntradaySum, LotRecord, MarkRecord, MatchRecord, PnlRecord,
    TargetEventRecord,
};
use kunlun_common::position::{Amount, IntradayFigures, RoundCosts};
use kunlun_data::config::DbBackend;
use kunlun_data::db::pool::{DbPool, PoolHandle};
use kunlun_data::log::dead_letter::DeadLetterWriter;
use kunlun_data::log::replay::Replayer;
use kunlun_data::log::spool::{encode_batch, Spool, SpoolSettings};
use kunlun_data::log::writer::DbTurn;
use kunlun_data::log::Stores;
use kunlun_data::metrics::DataMetrics;
use kunlun_data::store::position::{PositionRows, PositionStore, SqlPositionStore, Stored, TABLES};
use kunlun_data::store::InsertOutcome;
use sqlx::{AssertSqlSafe, Row};
use tokio::sync::watch;

/// Empty the position tables.
pub async fn reset(db: &DbPool) {
    for table in TABLES {
        let sql = match db.backend() {
            DbBackend::MySql => format!("TRUNCATE TABLE {table}"),
            DbBackend::Sqlite => format!("DELETE FROM {table}"),
        };
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(db.pool()).await.unwrap();
    }
}

fn store(db: &DbPool) -> SqlPositionStore {
    SqlPositionStore::new(PoolHandle::fixed(db.clone()))
}

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn stored<R>(record: R) -> Stored<R> {
    Stored {
        boot_id: 77,
        service: "position".into(),
        batch_seq: 1,
        received_us: 1_793_334_000_900_000,
        record,
    }
}

fn fill(exec_id: &str) -> FillRecord {
    FillRecord {
        exec_id: exec_id.into(),
        trading_day: 20261030,
        market: 1,
        full_account: "A0010000001".into(),
        fund: "A001".into(),
        symbol: "EURUSD".into(),
        trade_class: 0,
        order_id: i64::MAX as u64,
        side: 2,
        qty: 120_000,
        px: a("1.08500"),
        amount: a("130200"),
        fee: a("130.2"),
        tax: a("0.01"),
        ch_source: "config".into(),
        ccy: "USD".into(),
        transact_us: 1_793_334_000_000_000,
        applied_us: 1_793_334_000_001_200,
        source: "live".into(),
    }
}

fn matched(close: &str, open: &str, rev: u32) -> MatchRecord {
    MatchRecord {
        close_exec_id: close.into(),
        open_exec_id: open.into(),
        rev,
        trading_day: 20261030,
        market: 1,
        full_account: "A0010000001".into(),
        symbol: "EURUSD".into(),
        trade_class: 0,
        close_order_id: 3,
        open_order_id: 1,
        open_day: 20261029,
        qty: 100_000,
        open_px: a("1.08345"),
        close_px: a("1.085"),
        open_fee: a("108.35"),
        open_tax: a("0"),
        close_fee: a("108.5"),
        close_tax: a("0"),
        cost: a("108453.35"),
        realized: a("-61.85"),
    }
}

fn pnl(node: &str, version: u64) -> PnlRecord {
    PnlRecord {
        trading_day: 20261030,
        market: 1,
        ccy: "USD".into(),
        level: 3,
        node_key: format!("S|A0010000001|{node}|0"),
        fund: Some("A001".into()),
        full_account: Some("A0010000001".into()),
        symbol: Some(node.into()),
        trade_class: Some(0),
        order_id: None,
        version,
        is_final: false,
        revision: 0,
        fifo_rev: 1,
        q_open: Some(0),
        qty: Some(30_000),
        cost: Some(a("32522.49")),
        avg_cost: Some(a("1.084083")),
        avg_px: Some(a("1.083")),
        mark: Some(a("1.085")),
        mark_kind: "last_trade".into(),
        mark_ts_us: Some(1_793_334_000_000_000),
        carry: a("0"),
        trading: a("255"),
        day_pnl: a("255"),
        fee: a("292.7"),
        tax: a("0"),
        day_net: a("-37.7"),
        realized: a("-65.21"),
        unrealized: a("27.51"),
        cum_realized: a("-65.21"),
        cum_fee: a("292.7"),
        cum_tax: a("0"),
        market_value: Some(a("32550")),
        accounts: None,
        intraday: Some(IntradayFigures {
            round_qty: 10_000,
            round_buy_amt: a("10830"),
            round_sell_amt: a("10845.5"),
            open_qty: 30_000,
            open_cost: a("32490.0123456789"),
        }),
        round: Some(running()),
        drawdown: Some(round_window()),
        cash: None,
        intraday_sum: None,
        session: None,
    }
}

/// The drawdown of the round of [`running`]: it started at a P&L to date of 0.5, rose to
/// 102.3000000001 and fell 140.0123456789 from it at most; the row's own point is its P&L to date
/// −37.7 (`cum_realized + unrealized`).
fn round_window() -> DrawdownRecord {
    DrawdownRecord {
        since_day: Some(20261029),
        base: Some(a("0.5")),
        peak: Some(a("102.3000000001")),
        mdd: Some(a("140.0123456789")),
        capital: Some(a("250000")),
        ended_mdd: None,
        ended_pnl: None,
    }
}

/// A long round since the day before that sold 10,000 at 1.08455 with a fee of 10.85; its costs
/// carry the price scale (5) plus four places, as kunlun-position sends them.
fn running() -> RoundCosts {
    RoundCosts {
        since_day: 20261029,
        lc: Some(px("1.083465000")),
        lc_qty: 10_000,
        lc_amt: a("10845.5"),
        lc_fee: a("10.85"),
        lc_tax: a("0"),
        ended_lc: None,
        ended_qty: 0,
    }
}

/// A price as the database keeps it: cut toward zero beyond ten decimal places, in its shortest
/// form (how [`fetch_pnl`] reads it back on either backend).
fn stored_px(p: Price) -> Price {
    Amount::per_unit(&p).to_string().parse().unwrap()
}

/// `r` as the database keeps it: the round's costs as [`stored_px`].
fn as_stored(r: &PnlRecord) -> PnlRecord {
    let mut r = r.clone();
    if let Some(c) = r.round.as_mut() {
        c.lc = c.lc.map(stored_px);
        c.ended_lc = c.ended_lc.map(stored_px);
    }
    r
}

fn total(version: u64) -> PnlRecord {
    PnlRecord {
        level: 0,
        node_key: "T".into(),
        fund: None,
        full_account: None,
        symbol: None,
        trade_class: None,
        q_open: None,
        qty: None,
        cost: None,
        avg_cost: None,
        avg_px: None,
        mark: None,
        mark_kind: "none".into(),
        mark_ts_us: None,
        accounts: Some(1),
        fifo_rev: 0,
        round: None,
        drawdown: Some(DrawdownRecord {
            since_day: Some(20261027),
            base: Some(a("-12.5")),
            peak: Some(a("0")),
            mdd: Some(a("37.7")),
            capital: Some(a("1000000.25")),
            ended_mdd: None,
            ended_pnl: None,
        }),
        cash: Some(CashSums {
            transfers: a("1000000.25"),
            flows: a("0"),
            cash: a("999934.79"),
        }),
        intraday_sum: Some(IntradaySum {
            realized: a("15.5"),
            unrealized: a("59.9876543211"),
            partial: false,
        }),
        session: Some(true),
        ..pnl("EURUSD", version)
    }
}

fn mark(ts_us: i64, px: &str) -> MarkRecord {
    MarkRecord {
        trading_day: 20261030,
        market: 1,
        symbol: "EURUSD".into(),
        mark: a(px),
        kind: "last_trade".into(),
        ts_us,
        prev_close: Some(a("1.08")),
        close: None,
    }
}

fn lot(exec: &str) -> LotRecord {
    LotRecord {
        trading_day: 20261030,
        market: 1,
        full_account: "A0010000001".into(),
        symbol: "EURUSD".into(),
        trade_class: 0,
        open_exec_id: exec.into(),
        revision: 0,
        open_day: 20261030,
        open_order_id: 2,
        qty: -30_000,
        open_px: a("1.083"),
        open_fee: a("32.49"),
        open_tax: a("0"),
        close_mark: Some(a("1.085")),
    }
}

/// One change of the target of 600519: a client's set or clear, or the rollover's expire or
/// revise with the day's totals.
fn target_event(action: &str, rev: u32, revision: u32) -> TargetEventRecord {
    let client = matches!(action, "set" | "clear");
    let set = action == "set";
    TargetEventRecord {
        full_account: "A0010000001".into(),
        fund: "A001".into(),
        market: 2,
        symbol: "600519".into(),
        ccy: "CNY".into(),
        rev,
        revision,
        base_rev: rev - 1,
        trading_day: 20261030,
        action: action.into(),
        side: set.then_some(1),
        amount: set.then(|| a("3000000.0000000001")),
        prev_side: (!set).then_some(1),
        prev_amount: (!set).then(|| a("2999999.5")),
        source: if client { "client" } else { "rollover" }.into(),
        session_id: client.then_some(i64::MAX as u64),
        request_id: client.then_some(u32::MAX),
        note: client.then(|| "\u{5206}\u{4e09}\u{5929}\u{5efa}\u{4ed3} \u{1f680}".into()),
        ts_us: 1_793_334_000_000_000 + i64::from(rev * 10 + revision),
        day_buy_qty: (!client).then_some(1_800 + 100 * i64::from(revision)),
        day_buy_amt: (!client).then(|| a("3072600.25")),
        day_sell_qty: (!client).then_some(200),
        day_sell_amt: (!client).then(|| a("-0.0000000001")),
    }
}

/// One row of every table.
pub fn rows() -> PositionRows {
    PositionRows {
        fills: vec![stored(fill("F1"))],
        matches: vec![stored(matched("F3", "F1", 0))],
        pnl: vec![stored(pnl("EURUSD", 10)), stored(total(10))],
        history: vec![stored(HistoryRecord {
            as_of_us: 1_793_334_060_000_000,
            pnl: total(10),
        })],
        marks: vec![stored(mark(1_793_334_000_000_000, "1.085"))],
        lots: vec![stored(lot("F2"))],
        target_events: vec![stored(target_event("set", 1, 0))],
    }
}

async fn insert_all(s: &SqlPositionStore, rows: &PositionRows) -> [InsertOutcome; 7] {
    [
        s.insert_fills(&rows.fills).await.unwrap(),
        s.insert_matches(&rows.matches).await.unwrap(),
        s.upsert_pnl(&rows.pnl).await.unwrap(),
        s.insert_history(&rows.history).await.unwrap(),
        s.upsert_marks(&rows.marks).await.unwrap(),
        s.insert_lots(&rows.lots).await.unwrap(),
        s.insert_target_events(&rows.target_events).await.unwrap(),
    ]
}

async fn count(db: &DbPool, table: &str) -> i64 {
    sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(db.pool())
        .await
        .unwrap()
}

fn amt(r: &sqlx::any::AnyRow, col: &str) -> Option<Amount> {
    r.get::<Option<String>, _>(col)
        .map(|s| s.parse().unwrap_or_else(|e| panic!("{col} = {s:?}: {e}")))
}

/// A price column in its shortest form (MySQL pads `DECIMAL(38,10)` to ten places).
fn price(r: &sqlx::any::AnyRow, col: &str) -> Option<Price> {
    r.get::<Option<String>, _>(col).map(|s| {
        s.parse::<Price>()
            .unwrap_or_else(|e| panic!("{col} = {s:?}: {e}"))
            .normalized()
    })
}

/// The round columns of a PnL row, read with [`ROUND_SELECT`]; `None` when `round_since_day` is
/// NULL, and then every round column is NULL.
fn round_of(r: &sqlx::any::AnyRow) -> Option<RoundCosts> {
    let Some(since_day) = r.get::<Option<i64>, _>("round_since_day") else {
        let rest = ["lc", "lc_amt", "lc_fee", "lc_tax", "ended_lc"].map(|c| r.get::<Option<String>, _>(c));
        assert!(rest.iter().all(Option::is_none), "{rest:?}");
        assert_eq!(
            (r.get::<Option<i64>, _>("lc_qty"), r.get::<Option<i64>, _>("ended_qty")),
            (None, None)
        );
        return None;
    };
    Some(RoundCosts {
        since_day: since_day as u32,
        lc: price(r, "lc"),
        lc_qty: r.get("lc_qty"),
        lc_amt: amt(r, "lc_amt").unwrap(),
        lc_fee: amt(r, "lc_fee").unwrap(),
        lc_tax: amt(r, "lc_tax").unwrap(),
        ended_lc: price(r, "ended_lc"),
        ended_qty: r.get("ended_qty"),
    })
}

/// The round columns of `position_pnl` and `position_pnl_history`, for [`round_of`].
const ROUND_SELECT: &str =
    "round_since_day, CAST(lc AS CHAR) AS lc, lc_qty, CAST(lc_amt AS CHAR) AS lc_amt, CAST(lc_fee AS CHAR) AS lc_fee, \
     CAST(lc_tax AS CHAR) AS lc_tax, CAST(ended_lc AS CHAR) AS ended_lc, ended_qty";

/// The drawdown columns of a PnL row, read with [`DRAWDOWN_SELECT`]; `None` when every one of them
/// is NULL.
fn drawdown_of(r: &sqlx::any::AnyRow) -> Option<DrawdownRecord> {
    let d = DrawdownRecord {
        since_day: r
            .get::<Option<i64>, _>("dd_since_day")
            .map(|v| u32::try_from(v).unwrap()),
        base: amt(r, "dd_base"),
        peak: amt(r, "dd_peak"),
        mdd: amt(r, "mdd"),
        capital: amt(r, "mdd_capital"),
        ended_mdd: amt(r, "ended_mdd"),
        ended_pnl: amt(r, "ended_round_pnl"),
    };
    (d != DrawdownRecord::default()).then_some(d)
}

/// The drawdown columns of `position_pnl` and `position_pnl_history`, for [`drawdown_of`].
const DRAWDOWN_SELECT: &str =
    "dd_since_day, CAST(dd_base AS CHAR) AS dd_base, CAST(dd_peak AS CHAR) AS dd_peak, CAST(mdd AS CHAR) AS mdd, \
     CAST(mdd_capital AS CHAR) AS mdd_capital, CAST(ended_mdd AS CHAR) AS ended_mdd, \
     CAST(ended_round_pnl AS CHAR) AS ended_round_pnl";

/// The day summary columns of a PnL row, read with [`DAY_SUMMARY_SELECT`]: `market_value`, the
/// cash (`None` when `cash` is NULL, and then every cash column is NULL), the intraday sums (`None`
/// when `intraday_realized` is NULL, and then every intraday column is NULL), and the session.
type DaySummaryColumns = (Option<Amount>, Option<CashSums>, Option<IntradaySum>, Option<bool>);

fn day_summary_of(r: &sqlx::any::AnyRow) -> DaySummaryColumns {
    let cash = match amt(r, "cash") {
        Some(cash) => Some(CashSums {
            transfers: amt(r, "cash_transfers").unwrap(),
            flows: amt(r, "cash_flows").unwrap(),
            cash,
        }),
        None => {
            assert_eq!((amt(r, "cash_transfers"), amt(r, "cash_flows")), (None, None));
            None
        }
    };
    let intraday = match amt(r, "intraday_realized") {
        Some(realized) => Some(IntradaySum {
            realized,
            unrealized: amt(r, "intraday_unrealized").unwrap(),
            partial: r.get::<i64, _>("intraday_partial") != 0,
        }),
        None => {
            assert_eq!(
                (
                    amt(r, "intraday_unrealized"),
                    r.get::<Option<i64>, _>("intraday_partial")
                ),
                (None, None)
            );
            None
        }
    };
    (
        amt(r, "market_value"),
        cash,
        intraday,
        r.get::<Option<i64>, _>("session_open").map(|s| s != 0),
    )
}

/// The day summary columns of `position_pnl` and `position_pnl_history`, for [`day_summary_of`].
const DAY_SUMMARY_SELECT: &str =
    "CAST(market_value AS CHAR) AS market_value, CAST(cash_transfers AS CHAR) AS cash_transfers, \
     CAST(cash_flows AS CHAR) AS cash_flows, CAST(cash AS CHAR) AS cash, CAST(intraday_realized AS CHAR) AS intraday_realized, \
     CAST(intraday_unrealized AS CHAR) AS intraday_unrealized, intraday_partial, session_open";

/// The PnL nodes in the database, as records.
pub async fn fetch_pnl(db: &DbPool) -> Vec<(PnlRecord, i64)> {
    let sql = format!(
        "SELECT trading_day, market, level, node_key, ccy, fund, full_account, symbol, trade_class, order_id, q_open, qty, \
         CAST(cost AS CHAR) AS cost, CAST(avg_cost AS CHAR) AS avg_cost, CAST(avg_px AS CHAR) AS avg_px, CAST(mark AS CHAR) AS mark, \
         mark_kind, mark_ts_us, CAST(carry AS CHAR) AS carry, CAST(trading AS CHAR) AS trading, CAST(day_pnl AS CHAR) AS day_pnl, \
         CAST(fee AS CHAR) AS fee, CAST(tax AS CHAR) AS tax, CAST(day_net AS CHAR) AS day_net, CAST(realized AS CHAR) AS realized, \
         CAST(unrealized AS CHAR) AS unrealized, CAST(cum_realized AS CHAR) AS cum_realized, CAST(cum_fee AS CHAR) AS cum_fee, \
         CAST(cum_tax AS CHAR) AS cum_tax, accounts, intraday_round_qty, CAST(intraday_round_buy_amt AS CHAR) AS intraday_round_buy_amt, \n         CAST(intraday_round_sell_amt AS CHAR) AS intraday_round_sell_amt, intraday_open_qty, \n         CAST(intraday_open_cost AS CHAR) AS intraday_open_cost, {ROUND_SELECT}, {DRAWDOWN_SELECT}, {DAY_SUMMARY_SELECT}, \
         version, is_final, revision, fifo_rev, updated_us \
         FROM position_pnl ORDER BY trading_day, level, node_key"
    );
    let rows = sqlx::query(AssertSqlSafe(sql)).fetch_all(db.pool()).await.unwrap();
    let kinds = ["none", "last_trade", "manual", "prev_close", "close", "quote", "seed"];
    rows.iter()
        .map(|r| {
            let (market_value, cash, intraday_sum, session) = day_summary_of(r);
            let rec = PnlRecord {
                trading_day: r.get::<i64, _>("trading_day") as u32,
                market: r.get::<i64, _>("market") as u8,
                ccy: r.get("ccy"),
                level: r.get::<i64, _>("level") as u8,
                node_key: r.get("node_key"),
                fund: r.get("fund"),
                full_account: r.get("full_account"),
                symbol: r.get("symbol"),
                trade_class: r.get::<Option<i64>, _>("trade_class").map(|v| v as u8),
                order_id: r.get::<Option<i64>, _>("order_id").map(|v| v as u64),
                version: r.get::<i64, _>("version") as u64,
                is_final: r.get::<i64, _>("is_final") != 0,
                revision: r.get::<i64, _>("revision") as u32,
                fifo_rev: r.get::<i64, _>("fifo_rev") as u32,
                q_open: r.get("q_open"),
                qty: r.get("qty"),
                cost: amt(r, "cost"),
                avg_cost: amt(r, "avg_cost"),
                avg_px: amt(r, "avg_px"),
                mark: amt(r, "mark"),
                mark_kind: kinds[r.get::<i64, _>("mark_kind") as usize].to_string(),
                mark_ts_us: r.get("mark_ts_us"),
                carry: amt(r, "carry").unwrap(),
                trading: amt(r, "trading").unwrap(),
                day_pnl: amt(r, "day_pnl").unwrap(),
                fee: amt(r, "fee").unwrap(),
                tax: amt(r, "tax").unwrap(),
                day_net: amt(r, "day_net").unwrap(),
                realized: amt(r, "realized").unwrap(),
                unrealized: amt(r, "unrealized").unwrap(),
                cum_realized: amt(r, "cum_realized").unwrap(),
                cum_fee: amt(r, "cum_fee").unwrap(),
                cum_tax: amt(r, "cum_tax").unwrap(),
                market_value,
                accounts: r.get::<Option<i64>, _>("accounts").map(|v| v as u32),
                intraday: r
                    .get::<Option<i64>, _>("intraday_round_qty")
                    .map(|round_qty| IntradayFigures {
                        round_qty,
                        round_buy_amt: amt(r, "intraday_round_buy_amt").unwrap(),
                        round_sell_amt: amt(r, "intraday_round_sell_amt").unwrap(),
                        open_qty: r.get("intraday_open_qty"),
                        open_cost: amt(r, "intraday_open_cost").unwrap(),
                    }),
                round: round_of(r),
                drawdown: drawdown_of(r),
                cash,
                intraday_sum,
                session,
            };
            (rec, r.get::<i64, _>("updated_us"))
        })
        .collect()
}

/// Every table takes its rows, they read back exactly (amounts to the last of ten decimals,
/// NULLs, the largest order ID), and a resend is duplicates only.
pub async fn position_rows_round_trip_and_resends_are_duplicates(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let rows = rows();
    let first = insert_all(&s, &rows).await;
    assert_eq!(first.map(|o| o.inserted), [1, 1, 2, 1, 1, 1, 1]);
    for table in TABLES {
        assert!(count(db, table).await >= 1, "{table}");
    }

    let pnl = fetch_pnl(db).await;
    assert_eq!(pnl.len(), 2);
    assert_eq!(pnl[0].0, rows.pnl[1].record, "total node: NULL figures stay NULL");
    assert_eq!(
        pnl[1].0,
        as_stored(&rows.pnl[0].record),
        "symbol node, with its round and its drawdown"
    );
    assert!(pnl[0].0.drawdown.is_some() && pnl[1].0.drawdown.is_some());
    let lc = pnl[1].0.round.unwrap().lc.unwrap();
    assert!(
        lc.eq_value(&px("1.083465000")) && lc != px("1.083465000"),
        "the cost keeps its value, not its scale: {lc:?}"
    );
    assert_eq!(pnl[1].1, 1_793_334_000_900_000, "updated_us is the receive time");

    let f = sqlx::query(
        "SELECT exec_id, order_id, side, qty, CAST(px AS CHAR) AS px, CAST(amount AS CHAR) AS amount, CAST(fee AS CHAR) AS fee, \
         CAST(tax AS CHAR) AS tax, ch_source, ccy, fund, applied_us FROM position_fill"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(f.get::<String, _>("exec_id"), "F1");
    assert_eq!(f.get::<i64, _>("order_id"), i64::MAX);
    assert_eq!((f.get::<i64, _>("side"), f.get::<i64, _>("qty")), (2, 120_000));
    assert_eq!(
        (amt(&f, "px"), amt(&f, "amount"), amt(&f, "fee"), amt(&f, "tax")),
        (Some(a("1.085")), Some(a("130200")), Some(a("130.2")), Some(a("0.01")))
    );
    assert_eq!(
        (
            f.get::<String, _>("ch_source"),
            f.get::<String, _>("ccy"),
            f.get::<String, _>("fund")
        ),
        ("config".into(), "USD".into(), "A001".into())
    );

    let m = sqlx::query(
        "SELECT CAST(cost AS CHAR) AS cost, CAST(realized AS CHAR) AS realized, open_day, rev FROM position_fifo_match",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        (amt(&m, "cost"), amt(&m, "realized")),
        (Some(a("108453.35")), Some(a("-61.85")))
    );
    assert_eq!((m.get::<i64, _>("open_day"), m.get::<i64, _>("rev")), (20261029, 0));
    let l = sqlx::query(
        "SELECT qty, CAST(open_fee AS CHAR) AS open_fee, CAST(close_mark AS CHAR) AS close_mark FROM position_lot_eod",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        (l.get::<i64, _>("qty"), amt(&l, "open_fee"), amt(&l, "close_mark")),
        (-30_000, Some(a("32.49")), Some(a("1.085")))
    );
    let h = sqlx::query("SELECT as_of_us, accounts, CAST(day_net AS CHAR) AS day_net FROM position_pnl_history")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        (
            h.get::<i64, _>("as_of_us"),
            h.get::<i64, _>("accounts"),
            amt(&h, "day_net")
        ),
        (1_793_334_060_000_000, 1, Some(a("-37.7")))
    );

    // The same rows again: nothing changes. (MySQL may count an upsert that changed nothing as
    // an affected row, so the split is checked on SQLite.)
    let again = insert_all(&s, &rows).await;
    if db.backend() == DbBackend::Sqlite {
        assert_eq!(again.map(|o| o.inserted), [0; 7]);
        assert_eq!(again.map(|o| o.duplicates), [1, 1, 2, 1, 1, 1, 1]);
    } else {
        assert_eq!(
            [again[0], again[1], again[3], again[5], again[6]].map(|o| o.inserted),
            [0; 5]
        );
    }
    assert_eq!(count(db, "position_fill").await, 1);
    assert_eq!(fetch_pnl(db).await, pnl);

    // A new FIFO revision of the same match is a new row; readers take the revision the symbol
    // row names (fifo_rev 1 here).
    s.insert_matches(&[stored(matched("F3", "F1", 1))]).await.unwrap();
    assert_eq!(count(db, "position_fifo_match").await, 2);
    let current: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM position_fifo_match m JOIN position_pnl p ON p.level = 3 AND p.trading_day = m.trading_day \
         AND p.market = m.market AND p.full_account = m.full_account AND p.symbol = m.symbol AND p.trade_class = m.trade_class \
         AND m.rev = p.fifo_rev"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(current, 1, "one match of the revision the symbol row names");
    reset(db).await;
}

/// A PnL node is replaced only by a newer version, whatever the order of the offers, including
/// offers for the same node within one statement; every column follows the newer version.
pub async fn pnl_nodes_keep_the_newest_version(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let at = |mut r: PnlRecord, day_net: &str, received_us: i64| {
        r.day_net = a(day_net);
        Stored {
            received_us,
            ..stored(r)
        }
    };
    s.upsert_pnl(&[at(pnl("EURUSD", 100), "1", 1)]).await.unwrap();
    // Older and equal versions leave the row alone.
    let o = s
        .upsert_pnl(&[at(pnl("EURUSD", 50), "2", 2), at(pnl("EURUSD", 100), "3", 3)])
        .await
        .unwrap();
    if db.backend() == DbBackend::Sqlite {
        assert_eq!(o.inserted, 0, "{o:?}");
    }
    let rows = fetch_pnl(db).await;
    assert_eq!((rows[0].0.version, rows[0].0.day_net, rows[0].1), (100, a("1"), 1));

    // A newer version replaces every column, the final flag included.
    let mut fin = pnl("EURUSD", 200);
    fin.is_final = true;
    fin.revision = 1;
    fin.fifo_rev = 3;
    fin.qty = None;
    fin.mark = Some(a("1.09999"));
    fin.round = Some(RoundCosts {
        ended_lc: Some(px("1.084950000")),
        ended_qty: 30_000,
        ..RoundCosts::default()
    });
    fin.drawdown = Some(DrawdownRecord {
        capital: Some(a("250000")),
        ended_mdd: Some(a("140.0123456789")),
        ended_pnl: Some(a("-38.2")),
        ..DrawdownRecord::default()
    });
    s.upsert_pnl(&[at(fin.clone(), "4", 4)]).await.unwrap();
    let rows = fetch_pnl(db).await;
    let mut want = fin;
    want.day_net = a("4");
    assert_eq!(rows[0].0, as_stored(&want));
    assert_eq!(rows[0].1, 4);

    // Several offers in one call: the greatest version wins, not the last one.
    s.upsert_pnl(&[at(pnl("EURUSD", 400), "6", 6), at(pnl("EURUSD", 300), "5", 5)])
        .await
        .unwrap();
    let rows = fetch_pnl(db).await;
    assert_eq!((rows[0].0.version, rows[0].0.day_net, rows[0].1), (400, a("6"), 6));
    assert!(!rows[0].0.is_final);
    assert_eq!(
        rows[0].0.round,
        as_stored(&pnl("EURUSD", 400)).round,
        "the round follows the newer version"
    );
    assert_eq!(rows[0].0.drawdown, Some(round_window()), "so does the drawdown");
    // A newer version without a round or a drawdown clears their columns.
    let mut bare = pnl("EURUSD", 500);
    bare.round = None;
    bare.drawdown = None;
    s.upsert_pnl(&[at(bare, "8", 8)]).await.unwrap();
    assert_eq!(
        (fetch_pnl(db).await[0].0.round, fetch_pnl(db).await[0].0.drawdown),
        (None, None)
    );
    // Another node is a separate row.
    s.upsert_pnl(&[at(total(1), "7", 7)]).await.unwrap();
    assert_eq!(count(db, "position_pnl").await, 2);
    reset(db).await;
}

/// A mark is replaced only by a newer `ts_us`.
pub async fn marks_keep_the_newest_time(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    s.upsert_marks(&[stored(mark(200, "1.1"))]).await.unwrap();
    s.upsert_marks(&[stored(mark(100, "1.2")), stored(mark(200, "1.3"))])
        .await
        .unwrap();
    let px = || async {
        let r = sqlx::query(
            "SELECT CAST(mark AS CHAR) AS mark, ts_us, kind, CAST(close AS CHAR) AS close FROM position_mark",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        (
            amt(&r, "mark"),
            r.get::<i64, _>("ts_us"),
            r.get::<i64, _>("kind"),
            amt(&r, "close"),
        )
    };
    assert_eq!(px().await, (Some(a("1.1")), 200, 1, None));
    let mut close = mark(300, "1.4");
    close.kind = "close".into();
    close.close = Some(a("1.4"));
    s.upsert_marks(&[stored(close)]).await.unwrap();
    assert_eq!(px().await, (Some(a("1.4")), 300, 4, Some(a("1.4"))));
    reset(db).await;
}

/// Amounts at the edges of `DECIMAL(38,10)` come back exactly.
pub async fn amounts_keep_every_decimal(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let values = [
        "0.0000000001",
        "-0.0000000001",
        "9999999999999999999999999999.9999999999",
        "-1234567890123456789.0123456789",
        "0",
    ];
    let mut nodes = Vec::new();
    for (i, v) in values.iter().enumerate() {
        let mut r = pnl(&format!("S{i}"), 1);
        r.realized = a(v);
        r.cost = Some(a(v));
        nodes.push(stored(r));
    }
    s.upsert_pnl(&nodes).await.unwrap();
    let back = fetch_pnl(db).await;
    assert_eq!(back.len(), values.len());
    for (i, v) in values.iter().enumerate() {
        let r = back
            .iter()
            .find(|(r, _)| r.symbol.as_deref() == Some(&format!("S{i}")))
            .unwrap();
        assert_eq!(r.0.realized, a(v), "{v}");
        assert_eq!(r.0.cost, Some(a(v)), "{v}");
    }
    reset(db).await;
}

/// The round of a symbol row in `position_pnl` and `position_pnl_history`: a running round, one
/// held before tracking started with a negative cost, a round that ended on the day of a flat
/// track, a symbol row without a round, and a total row (NULL columns). Costs keep their value to
/// the tenth decimal place and are cut beyond it.
pub async fn symbol_rows_keep_their_round(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let mut ended = pnl("GBPUSD", 1);
    ended.qty = Some(0);
    ended.round = Some(RoundCosts {
        ended_lc: Some(px("1.270000000123")),
        ended_qty: 30_000,
        ..RoundCosts::default()
    });
    // One sold below a minimum fee: a long round's cost is then negative.
    let mut held = pnl("USDCNH", 1);
    held.round = Some(RoundCosts {
        since_day: 0,
        lc: Some(px("-0.040000000")),
        lc_qty: 1,
        lc_amt: a("7.1"),
        lc_fee: a("7.14"),
        ..RoundCosts::default()
    });
    let mut bare = pnl("USDJPY", 1);
    bare.round = None;
    let mut records = vec![pnl("EURUSD", 1), ended, held, bare, total(1)];
    for r in &records {
        r.validate().unwrap();
    }
    assert_eq!(
        s.upsert_pnl(&records.iter().cloned().map(stored).collect::<Vec<_>>())
            .await
            .unwrap()
            .inserted,
        5
    );
    let samples: Vec<_> = records
        .iter()
        .cloned()
        .map(|pnl| {
            stored(HistoryRecord {
                as_of_us: 1_793_334_060_000_000,
                pnl,
            })
        })
        .collect();
    assert_eq!(s.insert_history(&samples).await.unwrap().inserted, 5);

    records.sort_by(|x, y| (x.level, &x.node_key).cmp(&(y.level, &y.node_key)));
    let back: Vec<PnlRecord> = fetch_pnl(db).await.into_iter().map(|(r, _)| r).collect();
    assert_eq!(back, records.iter().map(as_stored).collect::<Vec<_>>());
    assert_eq!(
        back[1].round.unwrap().lc.map(|p| p.to_string()),
        Some("1.083465".to_string()),
        "EURUSD"
    );
    assert_eq!(
        back[2].round.unwrap().ended_lc,
        Some(px("1.2700000001")),
        "GBPUSD: cut after the tenth place"
    );
    assert_eq!(
        (back[2].round.unwrap().since_day, back[2].round.unwrap().lc),
        (0, None),
        "GBPUSD: flat, no running round"
    );
    assert_eq!(back[3].round.unwrap().lc, Some(px("-0.04")), "USDCNH");
    let nulls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM position_pnl WHERE round_since_day IS NULL AND lc IS NULL AND lc_qty IS NULL AND lc_amt IS NULL \
         AND lc_fee IS NULL AND lc_tax IS NULL AND ended_lc IS NULL AND ended_qty IS NULL"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(nulls, 2, "the symbol row without a round and the total row");

    let sql = format!("SELECT node_key, {ROUND_SELECT} FROM position_pnl_history ORDER BY level, node_key");
    let history: Vec<(String, Option<RoundCosts>)> = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(db.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get("node_key"), round_of(r)))
        .collect();
    let want: Vec<(String, Option<RoundCosts>)> = records
        .iter()
        .map(|r| (r.node_key.clone(), as_stored(r).round))
        .collect();
    assert_eq!(history, want, "history samples carry the same round");

    if db.backend() == DbBackend::Sqlite {
        // SQLite keeps the text kunlun-data bound: the shortest form, cut after the tenth place.
        let text: Vec<String> = sqlx::query(
            "SELECT symbol, round_since_day, lc, ended_lc FROM position_pnl WHERE level = 3 ORDER BY symbol",
        )
        .fetch_all(db.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let shown = |v: Option<String>| v.unwrap_or_else(|| "NULL".into());
            let since = r.get::<Option<i64>, _>("round_since_day").map(|d| d.to_string());
            format!(
                "{} {} {} {}",
                r.get::<String, _>("symbol"),
                shown(since),
                shown(r.get("lc")),
                shown(r.get("ended_lc"))
            )
        })
        .collect();
        assert_eq!(
            text,
            [
                "EURUSD 20261029 1.083465 NULL",
                "GBPUSD 0 NULL 1.2700000001",
                "USDCNH 0 -0.04 NULL",
                "USDJPY NULL NULL NULL",
            ]
        );
    }
    reset(db).await;
}

/// The running round of a symbol row reconciles with the FIFO matches of its days, each day at the
/// revision that day's symbol row names (the query of the store's module documentation): a long
/// round of 600519 since 2026-10-29 sold 300 at 10.5 that day; on the 30th 100 were recalled at a
/// cost basis of 12 (a `RECALL-` match without fee or tax, closing order 0) and 200 sold at 11.25
/// (two matches). An older revision of the 29th, the match of an earlier round on the 28th, and
/// another symbol stay out.
pub async fn running_rounds_reconcile_with_the_fifo_matches(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let row = |day: u32, fifo_rev: u32, round: Option<RoundCosts>| PnlRecord {
        trading_day: day,
        market: 2,
        ccy: "CNY".into(),
        fifo_rev,
        qty: Some(1_000),
        round,
        ..pnl("600519", 1)
    };
    let first = RoundCosts {
        since_day: 20261029,
        lc: Some(px("10.494166")),
        lc_qty: 300,
        lc_amt: a("3150"),
        lc_fee: a("0.5"),
        lc_tax: a("1.25"),
        ..RoundCosts::default()
    };
    let now = RoundCosts {
        lc: Some(px("10.995416")),
        lc_qty: 600,
        lc_amt: a("6600"),
        lc_fee: a("0.75"),
        lc_tax: a("2"),
        ..first
    };
    let rows = [
        row(20261028, 0, None),
        row(20261029, 1, Some(first)),
        row(20261030, 2, Some(now)),
    ];
    s.upsert_pnl(&rows.iter().cloned().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
    let close = |close: &str, open: &str, rev: u32, day: u32, qty: i64, close_px: &str, ch: (&str, &str)| MatchRecord {
        trading_day: day,
        market: 2,
        symbol: "600519".into(),
        qty,
        close_px: a(close_px),
        close_fee: a(ch.0),
        close_tax: a(ch.1),
        ..matched(close, open, rev)
    };
    let mut other = close("X1", "X0", 2, 20261030, 50, "9", ("1", "1"));
    other.symbol = "000001".into();
    let recall = MatchRecord {
        close_order_id: 0,
        ..close(
            "RECALL-01JD00000000000000000000T7",
            "O1",
            2,
            20261030,
            100,
            "12",
            ("0", "0"),
        )
    };
    recall.validate().unwrap();
    let matches = [
        close("E1", "E0", 0, 20261028, 400, "9.75", ("0.25", "0.5")),
        close("C0", "O1", 0, 20261029, 999, "10", ("1", "1")),
        close("C1", "O1", 1, 20261029, 300, "10.5", ("0.5", "1.25")),
        recall,
        close("C2", "O1", 2, 20261030, 100, "11.25", ("0.125", "0.375")),
        close("C2", "O2", 2, 20261030, 100, "11.25", ("0.125", "0.375")),
        other,
    ];
    s.insert_matches(&matches.into_iter().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
    // No other round ended on the round's first day.
    assert_eq!(fetch_pnl(db).await[1].0.round.map(|c| c.ended_qty), Some(0));

    let check = sqlx::query(
        "SELECT p.lc_qty, CAST(p.lc_amt AS CHAR) AS lc_amt, CAST(p.lc_fee + p.lc_tax AS CHAR) AS lc_charges, \
         CAST(SUM(m.qty) AS CHAR) AS qty, CAST(SUM(m.close_px * m.qty) AS CHAR) AS amt, \
         CAST(SUM(m.close_fee + m.close_tax) AS CHAR) AS charges \
         FROM position_pnl p \
         JOIN position_pnl d ON d.level = 3 AND d.market = p.market AND d.node_key = p.node_key \
          AND d.ccy = p.ccy AND d.trading_day BETWEEN p.round_since_day AND p.trading_day \
         JOIN position_fifo_match m ON m.trading_day = d.trading_day AND m.market = d.market \
          AND m.full_account = d.full_account AND m.symbol = d.symbol AND m.trade_class = d.trade_class \
          AND m.rev = d.fifo_rev \
         WHERE p.level = 3 AND p.market = 2 AND p.trading_day = 20261030 \
          AND p.node_key = 'S|A0010000001|600519|0' AND p.qty <> 0 AND p.round_since_day > 0 \
         GROUP BY p.id, p.lc_qty, p.lc_amt, p.lc_fee, p.lc_tax",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(check.len(), 1);
    let r = &check[0];
    let qty: i64 = r.get::<String, _>("qty").parse().unwrap();
    assert_eq!(
        (r.get::<i64, _>("lc_qty"), amt(r, "lc_amt"), amt(r, "lc_charges")),
        (qty, amt(r, "amt"), amt(r, "charges"))
    );
    assert_eq!(
        (qty, amt(r, "amt"), amt(r, "charges")),
        (600, Some(a("6600")), Some(a("2.75")))
    );
    reset(db).await;
}

/// An account row of `day` whose P&L to date (`cum_realized + unrealized`) is `s`, with `drawdown`.
fn account_row(day: u32, s: &str, is_final: bool, drawdown: Option<DrawdownRecord>) -> PnlRecord {
    PnlRecord {
        trading_day: day,
        market: 2,
        ccy: "CNY".into(),
        level: 2,
        node_key: "A|A0010000001".into(),
        symbol: None,
        trade_class: None,
        q_open: None,
        qty: None,
        cost: None,
        avg_cost: None,
        avg_px: None,
        mark: None,
        mark_kind: "none".into(),
        mark_ts_us: None,
        fifo_rev: 0,
        is_final,
        cum_realized: a("10"),
        unrealized: a(s) - a("10"),
        intraday: None,
        round: None,
        drawdown,
        ..pnl("EURUSD", 1)
    }
}

/// The drawdown of PnL rows in `position_pnl` and `position_pnl_history`: a running round's window,
/// a flat track whose round ended on the day (no window), a track whose round ended and whose next
/// one started on the same day without a cash record (no `mdd_capital`), a held track without a
/// window yet (every column NULL), an account at the edges of `DECIMAL(38,10)` with a denominator
/// of zero, and the total. Every amount keeps its value to the tenth decimal place.
pub async fn pnl_rows_keep_their_drawdown(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let mut ended = pnl("GBPUSD", 1);
    ended.qty = Some(0);
    ended.round = Some(RoundCosts {
        ended_lc: Some(px("1.27")),
        ended_qty: 30_000,
        ..RoundCosts::default()
    });
    ended.drawdown = Some(DrawdownRecord {
        capital: Some(a("250000")),
        ended_mdd: Some(a("0")),
        ended_pnl: Some(a("-0.0000000001")),
        ..DrawdownRecord::default()
    });
    let mut crossed = pnl("USDCNH", 1);
    crossed.drawdown = Some(DrawdownRecord {
        since_day: Some(20261030),
        base: Some(a("-38.2")),
        peak: Some(a("-37.7")),
        mdd: Some(a("0")),
        capital: None,
        ended_mdd: Some(a("12.34")),
        ended_pnl: Some(a("-38.7")),
    });
    let mut pending = pnl("USDJPY", 1);
    pending.drawdown = None;
    let edge = DrawdownRecord {
        since_day: Some(20261028),
        base: Some(a("-1234567890123456789.0123456789")),
        peak: Some(a("9999999999999999999999999999.9999999999")),
        mdd: Some(a("0.0000000001")),
        capital: Some(a("0")),
        ended_mdd: None,
        ended_pnl: None,
    };
    let mut records = vec![
        pnl("EURUSD", 1),
        ended,
        crossed,
        pending,
        account_row(20261030, "-37.7", false, Some(edge)),
        total(1),
    ];
    for r in &records {
        r.validate().unwrap();
    }
    assert_eq!(
        s.upsert_pnl(&records.iter().cloned().map(stored).collect::<Vec<_>>())
            .await
            .unwrap()
            .inserted,
        6
    );
    let samples: Vec<_> = records
        .iter()
        .cloned()
        .map(|pnl| {
            stored(HistoryRecord {
                as_of_us: 1_793_334_060_000_000,
                pnl,
            })
        })
        .collect();
    assert_eq!(s.insert_history(&samples).await.unwrap().inserted, 6);

    records.sort_by(|x, y| (x.level, &x.node_key).cmp(&(y.level, &y.node_key)));
    let back: Vec<PnlRecord> = fetch_pnl(db).await.into_iter().map(|(r, _)| r).collect();
    assert_eq!(back, records.iter().map(as_stored).collect::<Vec<_>>());
    let nulls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM position_pnl WHERE dd_since_day IS NULL AND dd_base IS NULL AND dd_peak IS NULL AND mdd IS NULL \
         AND mdd_capital IS NULL AND ended_mdd IS NULL AND ended_round_pnl IS NULL"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(nulls, 1, "the held track without a window");

    let sql = format!("SELECT node_key, {DRAWDOWN_SELECT} FROM position_pnl_history ORDER BY level, node_key");
    let history: Vec<(String, Option<DrawdownRecord>)> = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(db.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get("node_key"), drawdown_of(r)))
        .collect();
    let want: Vec<(String, Option<DrawdownRecord>)> =
        records.iter().map(|r| (r.node_key.clone(), r.drawdown)).collect();
    assert_eq!(history, want, "history samples carry the same drawdown");

    if db.backend() == DbBackend::Sqlite {
        // SQLite keeps the text kunlun-data bound: the shortest exact decimal.
        let text: Vec<String> = sqlx
            ::query("SELECT node_key, dd_since_day, dd_base, mdd, mdd_capital, ended_mdd, ended_round_pnl FROM position_pnl ORDER BY level, node_key")
            .fetch_all(db.pool()).await
            .unwrap()
            .iter()
            .map(|r| {
                let shown = |v: Option<String>| v.unwrap_or_else(|| "NULL".into());
                let since = r.get::<Option<i64>, _>("dd_since_day").map(|d| d.to_string());
                let cols = ["dd_base", "mdd", "mdd_capital", "ended_mdd", "ended_round_pnl"].map(|c| shown(r.get(c)));
                format!("{} {} {}", r.get::<String, _>("node_key"), shown(since), cols.join(" "))
            })
            .collect();
        assert_eq!(
            text,
            [
                "T 20261027 -12.5 37.7 1000000.25 NULL NULL",
                "A|A0010000001 20261028 -1234567890123456789.0123456789 0.0000000001 0 NULL NULL",
                "S|A0010000001|EURUSD|0 20261029 0.5 140.0123456789 250000 NULL NULL",
                "S|A0010000001|GBPUSD|0 NULL NULL NULL 250000 0 -0.0000000001",
                "S|A0010000001|USDCNH|0 20261030 -38.2 0 NULL 12.34 -38.7",
                "S|A0010000001|USDJPY|0 NULL NULL NULL NULL NULL NULL",
            ]
        );
    }
    reset(db).await;
}

/// The day summary of PnL rows in `position_pnl` and `position_pnl_history`: the total, a fund's
/// final row of a trading day and of a weekend day (no session), an account whose accounts have no
/// cash record and whose intraday sums are partial, every amount at the edges of `DECIMAL(38,10)`,
/// a symbol row (`market_value` only), and a row of a sender without the summary (every column
/// NULL). A newer version without the summary clears the columns.
pub async fn pnl_rows_keep_their_day_summary(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let fund = |day: u32, session: bool| PnlRecord {
        trading_day: day,
        market: 2,
        ccy: "CNY".into(),
        level: 1,
        node_key: "F|A001".into(),
        fund: Some("A001".into()),
        is_final: true,
        accounts: Some(2),
        market_value: Some(a("5978000")),
        cash: Some(CashSums {
            transfers: a("7900000"),
            flows: a("-5835500"),
            cash: a("2064500"),
        }),
        intraday_sum: Some(IntradaySum {
            realized: a("1400"),
            unrealized: a("4500"),
            partial: false,
        }),
        session: Some(session),
        drawdown: None,
        ..total(1)
    };
    let mut account = account_row(20261127, "0", false, None);
    account.market_value = Some(a("-9999999999999999999999999999.9999999999"));
    account.cash = None;
    account.intraday_sum = Some(IntradaySum {
        realized: a("0.0000000001"),
        unrealized: a("-1234567890123456789.0123456789"),
        partial: true,
    });
    account.session = Some(false);
    let mut older = fund(20261104, true);
    (older.market_value, older.cash, older.intraday_sum, older.session) = (None, None, None, None);
    let mut records = vec![
        total(1),
        fund(20261127, true),
        fund(20261128, false),
        account,
        pnl("EURUSD", 1),
        older,
    ];
    for r in &records {
        r.validate().unwrap();
    }
    assert_eq!(
        s.upsert_pnl(&records.iter().cloned().map(stored).collect::<Vec<_>>())
            .await
            .unwrap()
            .inserted,
        6
    );
    let samples: Vec<_> = records
        .iter()
        .cloned()
        .map(|pnl| {
            stored(HistoryRecord {
                as_of_us: 1_793_334_060_000_000,
                pnl,
            })
        })
        .collect();
    assert_eq!(s.insert_history(&samples).await.unwrap().inserted, 6);

    records.sort_by(|x, y| (x.trading_day, x.level, &x.node_key).cmp(&(y.trading_day, y.level, &y.node_key)));
    let back: Vec<PnlRecord> = fetch_pnl(db).await.into_iter().map(|(r, _)| r).collect();
    assert_eq!(back, records.iter().map(as_stored).collect::<Vec<_>>());
    let nulls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM position_pnl WHERE market_value IS NULL AND cash_transfers IS NULL AND cash_flows IS NULL AND cash IS NULL \
         AND intraday_realized IS NULL AND intraday_unrealized IS NULL AND intraday_partial IS NULL AND session_open IS NULL"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(nulls, 1, "the row of a sender without the summary");
    let symbol_only: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM position_pnl WHERE level = 3 AND market_value IS NOT NULL AND cash IS NULL AND intraday_realized IS NULL AND session_open IS NULL"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(symbol_only, 1, "a symbol row carries its market value only");

    let sql = format!("SELECT trading_day, node_key, {DAY_SUMMARY_SELECT} FROM position_pnl_history ORDER BY trading_day, level, node_key");
    let history: Vec<(String, DaySummaryColumns)> = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(db.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| {
            (
                format!("{} {}", r.get::<i64, _>("trading_day"), r.get::<String, _>("node_key")),
                day_summary_of(r),
            )
        })
        .collect();
    let want: Vec<(String, DaySummaryColumns)> = records
        .iter()
        .map(|r| {
            (
                format!("{} {}", r.trading_day, r.node_key),
                (r.market_value, r.cash, r.intraday_sum, r.session),
            )
        })
        .collect();
    assert_eq!(history, want, "history samples carry the same summary");

    // The fund's final rows of the trading days, as the store's module documentation reads them:
    // (trading_day, session_open, market_value, cash).
    type Day = (i64, Option<i64>, Option<Amount>, Option<Amount>);
    let days: Vec<Day> = sqlx
        ::query(
            "SELECT trading_day, session_open, CAST(market_value AS CHAR) AS market_value, CAST(cash AS CHAR) AS cash \
             FROM position_pnl WHERE level = 1 AND fund = 'A001' AND market = 2 AND ccy = 'CNY' AND is_final = 1 ORDER BY trading_day"
        )
        .fetch_all(db.pool()).await
        .unwrap()
        .iter()
        .map(|r| (r.get("trading_day"), r.get("session_open"), amt(r, "market_value"), amt(r, "cash")))
        .collect();
    assert_eq!(
        days,
        [
            (20261104, None, None, None),
            (20261127, Some(1), Some(a("5978000")), Some(a("2064500"))),
            (20261128, Some(0), Some(a("5978000")), Some(a("2064500"))),
        ]
    );

    if db.backend() == DbBackend::Sqlite {
        // SQLite keeps the text kunlun-data bound: the shortest exact decimal.
        let text: Vec<String> = sqlx
            ::query(
                "SELECT node_key, market_value, cash_flows, intraday_unrealized, intraday_partial, session_open FROM position_pnl \
                 WHERE trading_day = 20261127 ORDER BY level, node_key"
            )
            .fetch_all(db.pool()).await
            .unwrap()
            .iter()
            .map(|r| {
                let shown = |v: Option<String>| v.unwrap_or_else(|| "NULL".into());
                let flag = |v: Option<i64>| v.map_or_else(|| "NULL".into(), |v| v.to_string());
                format!(
                    "{} {} {} {} {} {}",
                    r.get::<String, _>("node_key"),
                    shown(r.get("market_value")),
                    shown(r.get("cash_flows")),
                    shown(r.get("intraday_unrealized")),
                    flag(r.get("intraday_partial")),
                    flag(r.get("session_open"))
                )
            })
            .collect();
        assert_eq!(
            text,
            [
                "F|A001 5978000 -5835500 4500 0 1",
                "A|A0010000001 -9999999999999999999999999999.9999999999 NULL -1234567890123456789.0123456789 1 0",
            ]
        );
    }

    // A newer version without the summary clears its columns.
    let mut bare = fund(20261127, true);
    (
        bare.version,
        bare.market_value,
        bare.cash,
        bare.intraday_sum,
        bare.session,
    ) = (2, None, None, None, None);
    s.upsert_pnl(&[stored(bare.clone())]).await.unwrap();
    let back = fetch_pnl(db)
        .await
        .into_iter()
        .map(|(r, _)| r)
        .find(|r| r.trading_day == 20261127 && r.level == 1)
        .unwrap();
    assert_eq!(back, bare);
    reset(db).await;
}

/// The checks of the store's module documentation: an account's window takes only its closes, so
/// the `mdd` of its last final row is the largest fall of its closing P&L to date below the running
/// high since `dd_since_day` — a day before the window, a live row, and another account stay out;
/// on MySQL the max drawdown percentage rounds half away from zero.
pub async fn drawdown_columns_reconcile_with_the_closes(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let window = |since: u32, base: &str, peak: &str, mdd: &str| {
        Some(DrawdownRecord {
            since_day: Some(since),
            base: Some(a(base)),
            peak: Some(a(peak)),
            mdd: Some(a(mdd)),
            capital: Some(a("1000000")),
            ended_mdd: None,
            ended_pnl: None,
        })
    };
    let mut other = account_row(20261029, "-5000", true, window(20261027, "0", "0", "5000"));
    other.node_key = "A|A0010000002".into();
    other.full_account = Some("A0010000002".into());
    let rows = [
        account_row(20261026, "999", true, None),
        account_row(20261027, "100.5", true, window(20261027, "100.5", "100.5", "0")),
        account_row(20261028, "250.25", true, window(20261027, "100.5", "250.25", "0")),
        account_row(20261029, "-50", true, window(20261027, "100.5", "250.25", "300.25")),
        account_row(20261030, "180", true, window(20261027, "100.5", "250.25", "300.25")),
        account_row(20261031, "120.75", true, window(20261027, "100.5", "250.25", "300.25")),
        account_row(20261101, "-1000", false, window(20261027, "100.5", "250.25", "1250.25")),
        other,
    ];
    for r in &rows {
        r.validate().unwrap();
    }
    s.upsert_pnl(&rows.iter().cloned().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();

    let account = "level = 2 AND is_final = 1 AND node_key = 'A|A0010000001' AND market = 2 AND ccy = 'CNY'";
    let series = format!(
        "WITH s AS (\n  SELECT trading_day, cum_realized + unrealized AS s\n  FROM position_pnl\n  WHERE {account}\n    \
         AND trading_day >= (SELECT MIN(dd_since_day) FROM position_pnl\n                        WHERE {account})\n\
         ), p AS (\n  SELECT trading_day, s, MAX(s) OVER (ORDER BY trading_day) AS peak FROM s\n)\n"
    );
    let recomputed: String = sqlx::query_scalar(AssertSqlSafe(format!(
        "{series}SELECT CAST(MAX(peak - s) AS CHAR) AS mdd_recomputed FROM p"
    )))
    .fetch_one(db.pool())
    .await
    .unwrap();
    let last: String = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT CAST(mdd AS CHAR) FROM position_pnl WHERE {account} ORDER BY trading_day DESC LIMIT 1"
    )))
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(recomputed.parse::<Amount>().unwrap(), a("300.25"), "{recomputed}");
    assert_eq!(last.parse::<Amount>().unwrap(), a("300.25"), "{last}");

    // The max drawdown percentage of symbol rows.
    reset(db).await;
    let symbol = |name: &str, mdd: &str, capital: &str| PnlRecord {
        market: 2,
        ccy: "CNY".into(),
        is_final: true,
        drawdown: Some(DrawdownRecord {
            mdd: Some(a(mdd)),
            capital: Some(a(capital)),
            ..round_window()
        }),
        ..pnl(name, 1)
    };
    let rows = [
        symbol("600000", "6500", "1000000"),
        symbol("600519", "10", "200000"),
        symbol("601318", "3.03", "1000000"),
    ];
    s.upsert_pnl(&rows.iter().cloned().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
    let pct = if db.backend() == DbBackend::MySql {
        "ROUND(mdd * 100 / mdd_capital, 2)"
    } else {
        // SQLite divides the whole numbers of its text amounts as integers; as floating point for a
        // look.
        "ROUND(CAST(mdd AS REAL) * 100 / CAST(mdd_capital AS REAL), 2)"
    };
    let shown: Vec<(String, String)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT node_key, CAST({pct} AS CHAR) AS mdd_pct FROM position_pnl \
             WHERE level = 3 AND is_final = 1 AND full_account = 'A0010000001' AND market = 2 AND ccy = 'CNY' \
             ORDER BY trading_day, node_key"
    )))
    .fetch_all(db.pool())
    .await
    .unwrap();
    let shown: Vec<(&str, Amount)> = shown.iter().map(|(k, v)| (k.as_str(), v.parse().unwrap())).collect();
    if db.backend() == DbBackend::MySql {
        assert_eq!(
            shown,
            [
                ("S|A0010000001|600000|0", a("0.65")),
                ("S|A0010000001|600519|0", a("0.01")),
                ("S|A0010000001|601318|0", a("0")),
            ],
            "half away from zero"
        );
    } else {
        assert_eq!(
            (shown[0], shown[2]),
            (
                ("S|A0010000001|600000|0", a("0.65")),
                ("S|A0010000001|601318|0", a("0"))
            )
        );
    }
    reset(db).await;
}

/// History samples are deleted by their sample time, the oldest first, in batches.
pub async fn history_purge_deletes_old_samples(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let samples: Vec<_> = (1..=25)
        .map(|i| {
            stored(HistoryRecord {
                as_of_us: i * 1_000,
                pnl: total(1),
            })
        })
        .collect();
    assert_eq!(s.insert_history(&samples).await.unwrap().inserted, 25);
    assert_eq!(s.purge_history_before(20_500, 8).await.unwrap(), 8);
    assert_eq!(s.purge_history_before(20_500, 8).await.unwrap(), 8);
    assert_eq!(s.purge_history_before(20_500, 8).await.unwrap(), 4);
    assert_eq!(s.purge_history_before(20_500, 8).await.unwrap(), 0);
    let left: Vec<i64> = sqlx::query_scalar("SELECT as_of_us FROM position_pnl_history ORDER BY as_of_us")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert_eq!(left, (21..=25).map(|i| i * 1_000).collect::<Vec<_>>());
    reset(db).await;
}

/// Rows that went to the spool and were replayed are exactly the rows a direct write stores.
pub async fn spooled_position_rows_land_like_direct_writes(db: &DbPool) {
    reset(db).await;
    let rows = rows();
    insert_all(&store(db), &rows).await;
    let direct = fetch_pnl(db).await;
    let mut direct_counts = Vec::new();
    for table in TABLES {
        direct_counts.push(count(db, table).await);
    }
    reset(db).await;

    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(DataMetrics::default());
    let spool = Spool::open(
        SpoolSettings {
            dir: dir.path().join("spool"),
            enabled: true,
            max_bytes: 1 << 30,
        },
        metrics.clone(),
    )
    .unwrap();
    for _ in 0..2 {
        let lines = encode_batch(&[], &[], &rows).unwrap();
        spool.append_blocking(&lines, rows.len() as u64).unwrap();
        spool.seal();
    }
    let stores = Stores::sql(PoolHandle::fixed(db.clone()), true);
    let dead_letter = Arc::new(DeadLetterWriter::new(dir.path().join("dead-letter")));
    let (_ready, ready_rx) = watch::channel(true);
    let mut replayer = Replayer::new(
        spool.clone(),
        stores,
        DbTurn::default(),
        dead_letter,
        ready_rx,
        3,
        metrics.clone(),
    );
    let (_stop, mut stop) = watch::channel(false);
    assert_eq!(replayer.pass(&mut stop).await, Ok(true));
    assert_eq!(spool.status().files(), 0);
    assert_eq!(fetch_pnl(db).await, direct);
    let mut counts = Vec::new();
    for table in TABLES {
        counts.push(count(db, table).await);
    }
    assert_eq!(counts, direct_counts);
    if db.backend() == DbBackend::Sqlite {
        assert_eq!(metrics.position_totals(), (8, 8), "the second copy is duplicates");
    }
    reset(db).await;
}

/// The target events of one target read back exactly: every column, NULLs, amounts to the last
/// of ten decimals, the largest session and request IDs, a note with a character beyond the BMP.
/// The natural key keeps every revision of an expiry apart, a resend is duplicates only, and the
/// final day totals are those of the highest revision of the expiry's version.
pub async fn target_events_keep_every_revision_and_read_back_exactly(db: &DbPool) {
    reset(db).await;
    let s = store(db);
    let events = [
        target_event("set", 1, 0),
        target_event("expire", 2, 0),
        target_event("revise", 2, 1),
    ];
    let rows: Vec<_> = events.iter().cloned().map(stored).collect();
    assert_eq!(
        s.insert_target_events(&rows).await.unwrap(),
        InsertOutcome {
            inserted: 3,
            duplicates: 0
        }
    );
    // Sent again with a second revision: only the revision is new, on either backend.
    let mut again = rows.clone();
    again.push(stored(target_event("revise", 2, 2)));
    assert_eq!(
        s.insert_target_events(&again).await.unwrap(),
        InsertOutcome {
            inserted: 1,
            duplicates: 3
        }
    );
    assert_eq!(count(db, "position_target_event").await, 4);

    let sql =
        "SELECT full_account, fund, market, symbol, ccy, rev, revision, base_rev, trading_day, action, side, \
         CAST(amount AS CHAR) AS amount, prev_side, CAST(prev_amount AS CHAR) AS prev_amount, source, session_id, request_id, note, \
         day_buy_qty, CAST(day_buy_amt AS CHAR) AS day_buy_amt, day_sell_qty, CAST(day_sell_amt AS CHAR) AS day_sell_amt, ts_us \
         FROM position_target_event ORDER BY rev, revision";
    let back: Vec<TargetEventRecord> = sqlx::query(sql)
        .fetch_all(db.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| TargetEventRecord {
            full_account: r.get("full_account"),
            fund: r.get("fund"),
            market: r.get::<i64, _>("market") as u8,
            symbol: r.get("symbol"),
            ccy: r.get("ccy"),
            rev: r.get::<i64, _>("rev") as u32,
            revision: r.get::<i64, _>("revision") as u32,
            base_rev: r.get::<i64, _>("base_rev") as u32,
            trading_day: r.get::<i64, _>("trading_day") as u32,
            action: r.get("action"),
            side: r.get::<Option<i64>, _>("side").map(|v| v as u8),
            amount: amt(r, "amount"),
            prev_side: r.get::<Option<i64>, _>("prev_side").map(|v| v as u8),
            prev_amount: amt(r, "prev_amount"),
            source: r.get("source"),
            session_id: r.get::<Option<i64>, _>("session_id").map(|v| v as u64),
            request_id: r.get::<Option<i64>, _>("request_id").map(|v| v as u32),
            note: r.get("note"),
            ts_us: r.get("ts_us"),
            day_buy_qty: r.get("day_buy_qty"),
            day_buy_amt: amt(r, "day_buy_amt"),
            day_sell_qty: r.get("day_sell_qty"),
            day_sell_amt: amt(r, "day_sell_amt"),
        })
        .collect();
    let want: Vec<TargetEventRecord> = again.iter().map(|r| r.record.clone()).collect();
    assert_eq!(back, want);
    if db.backend() == DbBackend::Sqlite {
        // SQLite keeps the decimal text kunlun-position sent.
        let text: Vec<Option<String>> =
            sqlx::query_scalar("SELECT amount FROM position_target_event ORDER BY rev, revision")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert_eq!(text[0].as_deref(), Some("3000000.0000000001"));
        let text: String = sqlx::query_scalar("SELECT day_sell_amt FROM position_target_event WHERE revision = 2")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(text, "-0.0000000001");
    }

    // The final totals of a fund's day: per (account, symbol, rev) the expire or revise row with
    // the highest revision.
    let finals: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT e.symbol, e.rev, e.day_buy_qty FROM position_target_event e \
         WHERE e.fund = 'A001' AND e.trading_day = 20261030 AND e.action IN ('expire', 'revise') \
         AND e.revision = (SELECT MAX(x.revision) FROM position_target_event x \
         WHERE x.full_account = e.full_account AND x.market = e.market AND x.symbol = e.symbol AND x.rev = e.rev)",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(finals, vec![("600519".to_string(), 2, 2_000)]);
    reset(db).await;
}

/// The fill history pages the gateway reads (`cna_fills`): only the account's A-share fills in the
/// symbol and the range, oldest first, keyset pages after the cursor (fills of one microsecond
/// told apart by their ExecID), the price as its decimal text.
pub async fn fill_history_pages_follow_the_account_symbol_and_cursor(db: &DbPool) {
    use kunlun_common::data_query::fills::{FillsQuery, FillsResult};
    use kunlun_data::query::FillStore;

    reset(db).await;
    let cna = |exec_id: &str, account: &str, symbol: &str, side: u8, px: &str, transact_us: i64| FillRecord {
        exec_id: exec_id.into(),
        trading_day: 20261102,
        market: 2,
        full_account: account.into(),
        fund: "A001".into(),
        symbol: symbol.into(),
        trade_class: 0,
        order_id: 7,
        side,
        qty: 300,
        px: a(px),
        amount: a("436500"),
        fee: a("5"),
        tax: a("0"),
        ch_source: "config".into(),
        ccy: "CNY".into(),
        transact_us,
        applied_us: transact_us + 1_000,
        source: "live".into(),
    };
    const T: i64 = 1_793_584_000_000_000;
    let rows: Vec<_> = [
        cna("A202611020000000004", "A0010000001", "600519", 2, "1460.5", T + 3_000),
        cna("A202611020000000001", "A0010000001", "600519", 1, "1455", T + 1_000),
        // Two fills of one microsecond: in ExecID order.
        cna("A202611020000000003", "A0010000001", "600519", 1, "1455.01", T + 2_000),
        cna("A202611020000000002", "A0010000001", "600519", 1, "1455.02", T + 2_000),
        cna("A202611020000000009", "A0010000001", "600519", 1, "1450", T + 9_000),
        // Another account, another symbol, another market.
        cna("A202611020000000006", "A0010000002", "600519", 1, "1455", T + 1_500),
        cna("A202611020000000007", "A0010000001", "000001", 1, "11", T + 1_500),
        FillRecord {
            market: 1,
            ..cna("F202611020000000008", "A0010000001", "600519", 1, "1.08", T + 1_500)
        },
    ]
    .into_iter()
    .map(stored)
    .collect();
    store(db).insert_fills(&rows).await.unwrap();

    let fills = FillStore::new(PoolHandle::fixed(db.clone()));
    let q = |cursor: &str, limit: u32| FillsQuery {
        request_id: 5,
        full_account: "A0010000001".parse().unwrap(),
        symbol: "600519".into(),
        from_us: T,
        to_us: T + 9_000,
        cursor: cursor.into(),
        limit,
        max_bytes: 0,
    };
    let ids =
        |p: &kunlun_common::data_query::fills::FillsPage| p.rows.iter().map(|r| r.exec_id.clone()).collect::<Vec<_>>();
    let first = fills.page(&q("", 2)).await;
    assert_eq!(
        (first.result, ids(&first), first.has_more),
        (
            FillsResult::Ok,
            vec!["A202611020000000001".to_string(), "A202611020000000002".into()],
            true
        )
    );
    assert_eq!(first.next_cursor, format!("{}:A202611020000000002", T + 2_000));
    let r = &first.rows[0];
    assert_eq!(
        (r.side, r.trade_class, r.qty, r.order_id, r.transact_us),
        (1, 0, 300, 7, T + 1_000)
    );
    assert_eq!(r.px.parse::<Price>().unwrap().normalized(), px("1455"), "{}", r.px);
    // The next page starts after the cursor; the range ends before F9.
    let second = fills.page(&q(&first.next_cursor, 2)).await;
    assert_eq!(
        (ids(&second), second.has_more),
        (
            vec!["A202611020000000003".to_string(), "A202611020000000004".into()],
            false
        )
    );
    assert_eq!(second.rows[1].side, 2);
    // A range without fills, and another account.
    let none = fills
        .page(&FillsQuery {
            from_us: T + 10_000,
            to_us: T + 20_000,
            ..q("", 0)
        })
        .await;
    assert_eq!(
        (none.result, none.rows.len(), none.has_more),
        (FillsResult::Ok, 0, false)
    );
    let other = fills
        .page(&FillsQuery {
            full_account: "A0010000002".parse().unwrap(),
            ..q("", 0)
        })
        .await;
    assert_eq!(ids(&other), vec!["A202611020000000006".to_string()]);
    reset(db).await;
}

/// A final fund row of the days fixture without a day summary.
fn days_fund_row(fund: &str, day: u32, version: u64) -> PnlRecord {
    PnlRecord {
        trading_day: day,
        market: 2,
        ccy: "CNY".into(),
        level: 1,
        node_key: format!("F|{fund}"),
        fund: Some(fund.into()),
        is_final: true,
        accounts: Some(2),
        drawdown: None,
        market_value: None,
        cash: None,
        intraday_sum: None,
        session: None,
        unrealized: a("112600"),
        cum_realized: a("0"),
        ..total(version)
    }
}

/// A final account row of fund `A001` of the days fixture without a day summary, `unrealized` its
/// P&L figure.
fn days_account_row(account: &str, day: u32, version: u64, unrealized: &str) -> PnlRecord {
    PnlRecord {
        level: 2,
        node_key: format!("A|{account}"),
        full_account: Some(account.into()),
        accounts: None,
        unrealized: a(unrealized),
        ..days_fund_row("A001", day, version)
    }
}

/// A final symbol row of the days fixture.
fn days_symbol_row(
    day: u32,
    account: &str,
    symbol: &str,
    qty: i64,
    mark: &str,
    intraday: Option<IntradayFigures>,
) -> PnlRecord {
    PnlRecord {
        trading_day: day,
        market: 2,
        ccy: "CNY".into(),
        level: 3,
        node_key: format!("S|{account}|{symbol}|0"),
        fund: Some(account[..4].into()),
        full_account: Some(account.into()),
        symbol: Some(symbol.into()),
        is_final: true,
        qty: Some(qty),
        mark: Some(a(mark)),
        intraday,
        round: None,
        drawdown: None,
        ..pnl(symbol, 1)
    }
}

/// The matched fills of a symbol row of the days fixture.
fn days_figures(buy: &str, sell: &str, open_qty: i64, open_cost: &str) -> IntradayFigures {
    IntradayFigures {
        round_qty: 200,
        round_buy_amt: a(buy),
        round_sell_amt: a(sell),
        open_qty,
        open_cost: a(open_cost),
    }
}

/// The days fixture: fund `A001` on 20261121 (a Saturday without a day summary: two tracks with
/// matched fills, one that traded without them), 20261124 (no matched fills on its symbol rows),
/// 20261126 (with its summary) and a live row of 20261125; fund `B001` and a USD row; the A-share
/// fills of the accounts of both funds.
async fn seed_days(s: &SqlPositionStore) {
    let mut summed = days_fund_row("A001", 20261126, 9);
    summed.market_value = Some(a("5978000"));
    summed.cash = Some(CashSums {
        transfers: a("7900000"),
        flows: a("-5835500"),
        cash: a("2064500"),
    });
    summed.intraday_sum = Some(IntradaySum {
        realized: a("1400"),
        unrealized: a("4500"),
        partial: false,
    });
    summed.session = Some(true);
    summed.drawdown = Some(DrawdownRecord {
        since_day: Some(20261105),
        base: Some(a("0")),
        peak: Some(a("150000")),
        mdd: Some(a("7500")),
        capital: Some(a("7900000")),
        ended_mdd: None,
        ended_pnl: None,
    });
    let live = PnlRecord {
        is_final: false,
        ..days_fund_row("A001", 20261125, 10)
    };
    let records = vec![
        days_fund_row("A001", 20261121, 3),
        days_fund_row("A001", 20261124, 4),
        summed,
        live,
        days_fund_row("B001", 20261121, 5),
        PnlRecord {
            ccy: "USD".into(),
            market: 1,
            ..days_fund_row("A001", 20261121, 6)
        },
        days_symbol_row(
            20261121,
            "A0010000001",
            "600519",
            2_800,
            "1708",
            Some(days_figures("341000", "342400", 800, "1364000")),
        ),
        days_symbol_row(
            20261121,
            "A0010000004",
            "600519",
            700,
            "1708",
            Some(days_figures("0", "0", -300, "-514500")),
        ),
        days_symbol_row(20261121, "A0010000004", "000001", 0, "12.5", None),
        days_symbol_row(20261124, "A0010000001", "600519", 2_000, "1700.5", None),
        days_symbol_row(20261121, "B0010000001", "600519", 100, "1708", None),
    ];
    s.upsert_pnl(&records.into_iter().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
    let cna_fill = |exec: &str, day: u32, account: &str, symbol: &str, side: u8, amount: &str, fee: &str| FillRecord {
        exec_id: exec.into(),
        trading_day: day,
        market: 2,
        full_account: account.into(),
        fund: account[..4].into(),
        symbol: symbol.into(),
        side,
        qty: 100,
        px: a("1"),
        amount: a(amount),
        fee: a(fee),
        tax: a("0"),
        ccy: "CNY".into(),
        ..fill(exec)
    };
    let fills = vec![
        cna_fill("A1", 20261120, "A0010000001", "600519", 1, "3337400", "0"),
        cna_fill("A2", 20261121, "A0010000001", "600519", 1, "1705000", "0"),
        cna_fill("A3", 20261121, "A0010000001", "600519", 2, "342400", "0"),
        cna_fill("A4", 20261121, "A0010000004", "600519", 2, "514500", "0"),
        cna_fill("A5", 20261121, "A0010000004", "000001", 1, "1250", "5"),
        cna_fill("A6", 20261121, "A0010000004", "000001", 2, "1255.5", "0.5"),
        cna_fill("A7", 20261127, "A0010000001", "600519", 1, "170800", "170.8"),
        cna_fill("B1", 20261121, "B0010000001", "600519", 1, "170800", "0"),
    ];
    s.insert_fills(&fills.into_iter().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();
}

/// The ended days of a fund (`position_fund_days`, kunlun-system's K12 query for
/// `pnl.fund_days`): only the fund's final rows of its node in the market and currency and the
/// range, oldest first, in keyset pages; a day with its summary as stored, a day without one
/// completed from the fund's symbol rows and fills (the market value at the closes, the matched
/// fills with `partial` for a track that traded without them, the flows of every fill up to the
/// day), and on the last page the flows of every account up to now.
pub async fn fund_days_pages_complete_the_days_without_a_summary(db: &DbPool) {
    use kunlun_common::data_query::position::{DayCash, DayDrawdown, Derived, FundDaysQuery, FundDaysResult};
    use kunlun_common::position::Ccy;
    use kunlun_data::query::FundDaysStore;

    reset(db).await;
    seed_days(&store(db)).await;

    let days = FundDaysStore::new(PoolHandle::fixed(db.clone()));
    let q = |cursor_day: u32, limit: u32| FundDaysQuery {
        request_id: 41,
        fund: "A001".into(),
        full_account: None,
        market: 2,
        ccy: Ccy::CNY,
        from_day: 20261120,
        to_day: 20261126,
        cursor_day,
        limit,
    };
    let first = days.page(&q(0, 2)).await;
    assert_eq!(
        (first.result, first.has_more, first.next_cursor_day),
        (FundDaysResult::Ok, true, 20261124),
        "{first:?}"
    );
    assert_eq!((first.fund.as_str(), first.market, first.ccy), ("A001", 2, Ccy::CNY));
    assert!(
        first.account_flows.is_empty(),
        "only the last page carries the accounts' flows"
    );
    let sat = &first.days[0];
    assert_eq!(
        (sat.trading_day, sat.version, sat.accounts, sat.session, sat.drawdown),
        (20261121, 3, Some(2), None, None)
    );
    assert_eq!(
        (sat.figures.unrealized, sat.figures.market_value),
        (a("112600"), a("5978000")),
        "2,800 + 700 at 1,708"
    );
    assert_eq!(
        sat.intraday,
        Some(IntradaySum {
            realized: a("1400"),
            unrealized: a("4500"),
            partial: true
        }),
        "000001 traded without its matched fills"
    );
    assert_eq!(
        sat.cash,
        Some(DayCash {
            transfers: None,
            flows: Some(a("-4185500")),
            cash: None
        }),
        "the fills up to 20261121 (000001's round trip nets 0)"
    );
    assert_eq!(sat.derived, [Derived::MarketValue, Derived::Intraday, Derived::Flows]);
    let tue = &first.days[1];
    assert_eq!(
        (tue.trading_day, tue.figures.market_value, tue.intraday),
        (20261124, a("3401000"), None),
        "no matched fills stored that day"
    );
    assert_eq!(tue.cash.and_then(|c| c.flows), Some(a("-4185500")));
    assert_eq!(tue.derived, [Derived::MarketValue, Derived::Flows]);

    let last = days.page(&q(first.next_cursor_day, 2)).await;
    assert_eq!(
        (last.has_more, last.next_cursor_day, last.days.len()),
        (false, 20261126, 1),
        "{last:?}"
    );
    let wed = &last.days[0];
    assert_eq!(
        (
            wed.trading_day,
            wed.session,
            wed.figures.market_value,
            wed.derived.clone()
        ),
        (20261126, Some(true), a("5978000"), vec![])
    );
    assert_eq!(
        wed.cash,
        Some(DayCash {
            transfers: Some(a("7900000")),
            flows: Some(a("-5835500")),
            cash: Some(a("2064500"))
        })
    );
    assert_eq!(
        wed.intraday,
        Some(IntradaySum {
            realized: a("1400"),
            unrealized: a("4500"),
            partial: false
        })
    );
    assert_eq!(
        wed.drawdown,
        Some(DayDrawdown {
            since_day: Some(20261105),
            base: Some(a("0")),
            peak: Some(a("150000")),
            mdd: Some(a("7500")),
            capital: Some(a("7900000"))
        })
    );
    let flows: Vec<(String, Amount)> = last
        .account_flows
        .iter()
        .map(|f| (f.full_account.to_string(), f.flows))
        .collect();
    assert_eq!(
        flows,
        [
            ("A0010000001".to_string(), a("-4870970.8")),
            ("A0010000004".to_string(), a("514500"))
        ],
        "every fill up to now, today's included"
    );

    // One page of everything; a range without a day lacking its summary has no accounts' flows.
    let all = days.page(&q(0, 0)).await;
    assert_eq!(
        (all.days.iter().map(|d| d.trading_day).collect::<Vec<_>>(), all.has_more),
        (vec![20261121, 20261124, 20261126], false)
    );
    assert_eq!(all.account_flows.len(), 2);
    let recent = days
        .page(&FundDaysQuery {
            from_day: 20261125,
            ..q(0, 0)
        })
        .await;
    assert_eq!((recent.days.len(), recent.account_flows.len()), (1, 0));
    // Another fund, another currency, no days.
    let other = days
        .page(&FundDaysQuery {
            fund: "B001".into(),
            ..q(0, 0)
        })
        .await;
    assert_eq!(
        (
            other.days.len(),
            other.days[0].figures.market_value,
            other.account_flows.len()
        ),
        (1, a("170800"), 1)
    );
    let usd = days
        .page(&FundDaysQuery {
            market: 1,
            ccy: Ccy::USD,
            ..q(0, 0)
        })
        .await;
    assert_eq!(
        (usd.days.len(), usd.days[0].cash, usd.account_flows.len()),
        (1, None, 0),
        "no cash-settled flows outside the A-shares"
    );
    let none = days
        .page(&FundDaysQuery {
            from_day: 20261101,
            to_day: 20261110,
            ..q(0, 0)
        })
        .await;
    assert_eq!(
        (none.result, none.days.len(), none.has_more),
        (FundDaysResult::Ok, 0, false)
    );
    reset(db).await;
}

/// The ended days of one account (`position_fund_days` with `full_account`, kunlun-system's K12
/// query for `pnl.account_days`): only the account's final rows (level 2) in the market and
/// currency and the range, the fund's and the other account's rows left out; a day without a day
/// summary completed from the account's own symbol rows and fills only (its market value, its
/// matched fills, not `partial` for another account's track, the flows of its own fills); the last
/// page carries the account's flows alone. The two accounts' additive figures of a derived day add
/// up to the fund's day.
pub async fn account_days_pages_complete_the_days_from_the_accounts_own_rows(db: &DbPool) {
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::data_query::position::{DayCash, Derived, FundDaysQuery, FundDaysResult};
    use kunlun_common::position::Ccy;
    use kunlun_data::query::FundDaysStore;

    reset(db).await;
    let s = store(db);
    seed_days(&s).await;
    // The account rows: A0010000001 on 20261121 and 20261124 without a summary, on 20261126 with
    // it, live on 20261125, and in USD; A0010000004 on 20261121 without a summary.
    let mut summed = days_account_row("A0010000001", 20261126, 9, "100000");
    summed.market_value = Some(a("4782400"));
    summed.cash = Some(CashSums {
        transfers: a("5900000"),
        flows: a("-4700000"),
        cash: a("1200000"),
    });
    summed.intraday_sum = Some(IntradaySum {
        realized: a("1400"),
        unrealized: a("2400"),
        partial: false,
    });
    summed.session = Some(true);
    summed.drawdown = Some(DrawdownRecord {
        since_day: Some(20261105),
        base: Some(a("0")),
        peak: Some(a("120000")),
        mdd: Some(a("20000")),
        capital: Some(a("5900000")),
        ended_mdd: None,
        ended_pnl: None,
    });
    let accounts = vec![
        days_account_row("A0010000001", 20261121, 3, "100000"),
        days_account_row("A0010000001", 20261124, 4, "100000"),
        summed,
        PnlRecord {
            is_final: false,
            ..days_account_row("A0010000001", 20261125, 10, "100000")
        },
        PnlRecord {
            ccy: "USD".into(),
            market: 1,
            ..days_account_row("A0010000001", 20261121, 6, "1")
        },
        days_account_row("A0010000004", 20261121, 3, "12600"),
    ];
    s.upsert_pnl(&accounts.into_iter().map(stored).collect::<Vec<_>>())
        .await
        .unwrap();

    let days = FundDaysStore::new(PoolHandle::fixed(db.clone()));
    let one: FullAccount = "A0010000001".parse().unwrap();
    let four: FullAccount = "A0010000004".parse().unwrap();
    let q = |account: FullAccount, cursor_day: u32, limit: u32| FundDaysQuery {
        request_id: 42,
        fund: "A001".into(),
        full_account: Some(account),
        market: 2,
        ccy: Ccy::CNY,
        from_day: 20261120,
        to_day: 20261126,
        cursor_day,
        limit,
    };
    let first = days.page(&q(one, 0, 2)).await;
    assert_eq!(
        (first.result, first.has_more, first.next_cursor_day, first.full_account),
        (FundDaysResult::Ok, true, 20261124, Some(one)),
        "{first:?}"
    );
    assert!(
        first.account_flows.is_empty(),
        "only the last page carries the account's flows"
    );
    let sat = &first.days[0];
    assert_eq!(
        (sat.trading_day, sat.version, sat.accounts, sat.session, sat.drawdown),
        (20261121, 3, None, None, None),
        "{sat:?}"
    );
    assert_eq!(
        (sat.figures.unrealized, sat.figures.market_value),
        (a("100000"), a("4782400")),
        "the account's row; 2,800 at 1,708"
    );
    assert_eq!(
        sat.intraday,
        Some(IntradaySum {
            realized: a("1400"),
            unrealized: a("2400"),
            partial: false
        }),
        "the other account's track is not this account's"
    );
    assert_eq!(
        sat.cash,
        Some(DayCash {
            transfers: None,
            flows: Some(a("-4700000")),
            cash: None
        }),
        "the account's own fills up to 20261121"
    );
    assert_eq!(sat.derived, [Derived::MarketValue, Derived::Intraday, Derived::Flows]);
    let tue = &first.days[1];
    assert_eq!(
        (
            tue.trading_day,
            tue.figures.market_value,
            tue.intraday,
            tue.cash.and_then(|c| c.flows)
        ),
        (20261124, a("3401000"), None, Some(a("-4700000")))
    );
    let last = days.page(&q(one, first.next_cursor_day, 2)).await;
    assert_eq!(
        (last.has_more, last.days.len(), last.full_account),
        (false, 1, Some(one)),
        "{last:?}"
    );
    let wed = &last.days[0];
    assert_eq!(
        (
            wed.trading_day,
            wed.session,
            wed.figures.market_value,
            wed.derived.clone()
        ),
        (20261126, Some(true), a("4782400"), vec![])
    );
    assert_eq!(
        wed.cash,
        Some(DayCash {
            transfers: Some(a("5900000")),
            flows: Some(a("-4700000")),
            cash: Some(a("1200000"))
        })
    );
    assert_eq!(wed.drawdown.and_then(|d| d.mdd), Some(a("20000")));
    let flows: Vec<(String, Amount)> = last
        .account_flows
        .iter()
        .map(|f| (f.full_account.to_string(), f.flows))
        .collect();
    assert_eq!(
        flows,
        [("A0010000001".to_string(), a("-4870970.8"))],
        "the account's fills up to now, today's included"
    );

    // The other account: its own day, `partial` for its track that traded without matched fills.
    let other = days.page(&q(four, 0, 0)).await;
    assert_eq!((other.days.len(), other.full_account), (1, Some(four)), "{other:?}");
    let o = &other.days[0];
    assert_eq!(
        (o.figures.unrealized, o.figures.market_value),
        (a("12600"), a("1195600")),
        "700 at 1,708 and none of 000001"
    );
    assert_eq!(
        o.intraday,
        Some(IntradaySum {
            realized: a("0"),
            unrealized: a("2100"),
            partial: true
        })
    );
    assert_eq!(
        o.cash.and_then(|c| c.flows),
        Some(a("514500")),
        "000001's round trip nets 0"
    );
    assert_eq!(
        other
            .account_flows
            .iter()
            .map(|f| (f.full_account, f.flows))
            .collect::<Vec<_>>(),
        [(four, a("514500"))]
    );

    // The two accounts add up to the fund's derived Saturday.
    let fund = days
        .page(&FundDaysQuery {
            full_account: None,
            ..q(one, 0, 0)
        })
        .await;
    assert_eq!(fund.full_account, None);
    let f = fund
        .days
        .iter()
        .find(|d| d.trading_day == 20261121)
        .expect("the fund's Saturday");
    assert_eq!(
        (f.figures.unrealized, f.figures.market_value),
        (
            o.figures.unrealized + sat.figures.unrealized,
            o.figures.market_value + sat.figures.market_value
        )
    );
    let (fi, si, oi) = (f.intraday.unwrap(), sat.intraday.unwrap(), o.intraday.unwrap());
    assert_eq!(
        (fi.realized, fi.unrealized, fi.partial),
        (
            si.realized + oi.realized,
            si.unrealized + oi.unrealized,
            si.partial || oi.partial
        )
    );
    assert_eq!(f.cash.and_then(|c| c.flows), Some(a("-4185500")));
    assert_eq!(
        f.cash.and_then(|c| c.flows),
        Some(sat.cash.and_then(|c| c.flows).unwrap() + o.cash.and_then(|c| c.flows).unwrap())
    );

    // A range of days with their summary only: no flows; another currency: no cash-settled flows;
    // an account without rows: no days.
    let recent = days
        .page(&FundDaysQuery {
            from_day: 20261125,
            ..q(one, 0, 0)
        })
        .await;
    assert_eq!((recent.days.len(), recent.account_flows.len()), (1, 0));
    let usd = days
        .page(&FundDaysQuery {
            market: 1,
            ccy: Ccy::USD,
            ..q(one, 0, 0)
        })
        .await;
    assert_eq!(
        (
            usd.days.len(),
            usd.days[0].figures.unrealized,
            usd.days[0].cash,
            usd.account_flows.len()
        ),
        (1, a("1"), None, 0)
    );
    let none = days.page(&q("A0010000009".parse().unwrap(), 0, 0)).await;
    assert_eq!(
        (none.result, none.days.len(), none.account_flows.len()),
        (FundDaysResult::Ok, 0, 0)
    );
    reset(db).await;
}
