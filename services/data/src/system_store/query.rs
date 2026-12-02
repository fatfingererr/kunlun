//! The `system_*` queries: reads of the system store for kunlun-system.
//!
//! A query reads the primary (the NAS or the local SQLite file) and, while write sets wait in the
//! buffer, the buffer too, and merges the two:
//!
//! | Kind | Merge |
//! |---|---|
//! | `system_state` | rows by key from both, the buffer's row winning, keys deleted while buffering left out; ascending by key; `complete` only when the primary was read |
//! | `system_ledger_events`, `system_audit`, `system_publications` | rows from both, one per uid (the primary's when both have it), newest first; rows only in the buffer are `pending_replay` |
//! | `system_ledger_txn`, `system_publication` | the record from either, its events, postings, lot movements or acknowledgments from both |
//! | `system_digest` | sums from the primary plus the buffer's rows the primary does not hold yet; `partial` when the primary cannot be read |
//! | `system_risk_events` | rows from both, one per `event_id` (the primary's when both have it), newest first; rows only in the buffer are `pending_replay` |
//! | `system_risk_baseline` | the newest day of either source when the query names none; rows of the day by account from both, the buffer's row winning; `complete` only when the primary was read |
//! | `system_task_revisions`, `system_task_evals` | rows from both, one per key (the primary's when both have it), descending by the page key; rows only in the buffer are `pending_replay` |
//!
//! A buffered ledger event whose transaction is only on an unreadable NAS cannot be put in its
//! fund and is left out of the page (the page's `detail` says so); the same holds for any
//! filter on the transaction. Fund scopes are applied in SQL on the primary and in code on
//! the buffer's rows, with the same rules: `Only` with an empty list sees nothing, audit rows
//! without a fund are visible only with `All`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::data_query::system::{
    AuditPage, AuditQuery, DigestAnswer, DigestBalance, DigestLot, DigestTxnState, LedgerEventsPage, LedgerEventsQuery,
    LedgerTxnAnswer, LedgerTxnQuery, PublicationAnswer, PublicationQuery, PublicationsPage, PublicationsQuery,
    RiskBaselinePage, RiskBaselineQuery, RiskEventsPage, RiskEventsQuery, SystemQueryResult, SystemStatePage,
    SystemStateQuery, TaskEvalCursor, TaskEvalsPage, TaskEvalsQuery, TaskRevisionCursor, TaskRevisionsPage,
    TaskRevisionsQuery,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::{DirectoryPush, ViewDigests};
use kunlun_common::manager::model::{
    AckRow, AuditRow, LedgerEventRow, LedgerLotRow, LedgerPostingRow, LedgerTxnDetail, LedgerTxnRow, PublicationRow,
    TransferState, TxnStateRow,
};
use kunlun_common::manager::model::{RiskEventRow, TaskEvalRow, TaskRevisionRow};
use kunlun_common::position::FundScope;
use kunlun_common::risk::RiskDay;
use kunlun_common::system_store::Row;
use kunlun_db::pool::DbPool;
use kunlun_system_schema::catalog::{table, Column, Table};
use kunlun_system_schema::compare_keys;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::Row as _;

use super::sql::{self, bind_of, columns_json, q, row_json, select_columns, select_list, stmt, Bind};

/// Where a query reads.
#[derive(Debug, Clone)]
pub struct Sources {
    /// The primary, when it can be read.
    pub primary: Option<DbPool>,
    /// The buffer, while write sets wait in it.
    pub buffer: Option<DbPool>,
    /// The store's head.
    pub head_seq: u64,
}

/// Answer `query`: its result (for counters) and the reply bytes.
pub async fn answer(src: &Sources, query: &DataQuery) -> (SystemQueryResult, Vec<u8>) {
    match query {
        DataQuery::SystemState(q) => encode(state(src, q).await, |a| a.result),
        DataQuery::SystemLedgerEvents(q) => encode(ledger_events(src, q).await, |a| a.result),
        DataQuery::SystemLedgerTxn(q) => encode(ledger_txn(src, q).await, |a| a.result),
        DataQuery::SystemAudit(q) => encode(audit(src, q).await, |a| a.result),
        DataQuery::SystemPublications(q) => encode(publications(src, q).await, |a| a.result),
        DataQuery::SystemPublication(q) => encode(publication(src, q).await, |a| a.result),
        DataQuery::SystemDigest(q) => encode(digest(src, q.request_id).await, |a| a.result),
        DataQuery::SystemRiskEvents(q) => encode(risk_events(src, q).await, |a| a.result),
        DataQuery::SystemRiskBaseline(q) => encode(risk_baseline(src, q).await, |a| a.result),
        DataQuery::SystemTaskRevisions(q) => encode(task_revisions(src, q).await, |a| a.result),
        DataQuery::SystemTaskEvals(q) => encode(task_evals(src, q).await, |a| a.result),
        DataQuery::CnaBars(_)
        | DataQuery::CnaInstrumentDays(_)
        | DataQuery::CnaInstruments(_)
        | DataQuery::CnaFills(_)
        | DataQuery::PositionFundDays(_) => {
            let detail = format!("{} is not a system query", query.kind_name());
            (
                SystemQueryResult::Invalid,
                unavailable_bytes(query.request_id(), SystemQueryResult::Invalid, &detail),
            )
        }
    }
}

/// The answer of the query's kind with `result` and `detail` and nothing else.
pub fn refusal(query: &DataQuery, result: SystemQueryResult, detail: &str) -> Vec<u8> {
    unavailable_bytes(query.request_id(), result, detail)
}

fn unavailable_bytes(request_id: u64, result: SystemQueryResult, detail: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({ "request_id": request_id, "result": result, "detail": detail })).unwrap_or_default()
}

fn encode<T: Serialize>(answer: T, result: impl Fn(&T) -> SystemQueryResult) -> (SystemQueryResult, Vec<u8>) {
    let r = result(&answer);
    match serde_json::to_vec(&answer) {
        Ok(b) => (r, b),
        Err(e) => (
            SystemQueryResult::Unavailable,
            unavailable_bytes(
                0,
                SystemQueryResult::Unavailable,
                &format!("cannot encode the answer: {e}"),
            ),
        ),
    }
}

fn catalog(name: &str) -> &'static Table {
    table(name).unwrap_or_else(|| panic!("{name} is a catalog table"))
}

/// Rows of both sources: the primary's (`None` when it could not be read, with the reason) and
/// the buffer's.
struct Both<T> {
    primary: Option<T>,
    buffer: Option<T>,
    note: Option<String>,
}

/// Read `f` from the primary and the buffer. `Err` when nothing could be read: no source, or
/// the buffer failed (a buffer that cannot be read leaves the answer without its newest rows).
async fn read_both<T, F, Fut>(src: &Sources, f: F) -> Result<Both<T>, String>
where
    F: Fn(DbPool) -> Fut,
    Fut: std::future::Future<Output = Result<T, sqlx::Error>>,
{
    let mut out = Both {
        primary: None,
        buffer: None,
        note: None,
    };
    if let Some(p) = &src.primary {
        match f(p.clone()).await {
            Ok(v) => {
                out.primary = Some(v);
            }
            Err(e) => {
                out.note = Some(format!("the primary database could not be read: {e}"));
            }
        }
    } else if src.buffer.is_some() {
        out.note = Some("the NAS cannot be read; only buffered rows are shown".into());
    }
    if let Some(b) = &src.buffer {
        out.buffer = Some(
            f(b.clone())
                .await
                .map_err(|e| format!("the buffer could not be read: {e}"))?,
        );
    }
    if out.primary.is_none() && out.buffer.is_none() {
        return Err(out.note.unwrap_or_else(|| "the system store cannot be read".into()));
    }
    Ok(out)
}

fn typed<T: DeserializeOwned>(what: &str, row: Row) -> Result<T, String> {
    serde_json::from_value(Value::Object(row)).map_err(|e| format!("a stored {what} row does not decode: {e}"))
}

fn text<'a>(row: &'a Row, k: &str) -> &'a str {
    row.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn int(row: &Row, k: &str) -> i64 {
    row.get(k).and_then(Value::as_i64).unwrap_or_default()
}

fn enum_text<T: Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// `fund_code IN (…)` for `scope` on `column`; `None` for every fund.
fn scope_sql(scope: &FundScope, column: &str, binds: &mut Vec<Bind>) -> Option<String> {
    match scope {
        FundScope::All => None,
        FundScope::Only(list) => {
            binds.extend(list.iter().map(|b| Bind::Text(b.clone())));
            Some(format!("{column} IN ({})", placeholders(list.len())))
        }
    }
}

fn where_sql(conds: &[String]) -> String {
    if conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conds.join(" AND "))
    }
}

fn scope_is_empty(scope: &FundScope) -> bool {
    matches!(scope, FundScope::Only(list) if list.is_empty())
}

// ---------------------------------------------------------------- system_state

/// Rows of `t` after `cursor` in key order, at most `limit`.
async fn state_rows(
    pool: DbPool,
    t: &'static Table,
    cursor: Option<Vec<Value>>,
    limit: usize,
) -> Result<Vec<Row>, sqlx::Error> {
    let keys = t.key_columns();
    let mut binds = Vec::new();
    let mut cond = String::new();
    if let Some(cur) = &cursor {
        let mut ors = Vec::new();
        for n in 0..keys.len() {
            let mut ands = Vec::new();
            for (k, c) in keys.iter().enumerate().take(n) {
                ands.push(format!("{} = ?", q(c.name)));
                binds.push(bind_of(c.ty, Some(&cur[k])));
            }
            ands.push(format!("{} > ?", q(keys[n].name)));
            binds.push(bind_of(keys[n].ty, Some(&cur[n])));
            ors.push(format!("({})", ands.join(" AND ")));
        }
        cond = format!(" WHERE {}", ors.join(" OR "));
    }
    let order = keys.iter().map(|c| q(c.name)).collect::<Vec<_>>().join(", ");
    binds.push(Bind::Int(limit as i64));
    let sql = format!(
        "SELECT {} FROM {}{cond} ORDER BY {order} LIMIT ?",
        select_list(t, None),
        q(t.name)
    );
    let rows = stmt(sql, binds).fetch_all(pool.pool()).await?;
    rows.iter().map(|r| row_json(t, r, 0)).collect()
}

async fn state(src: &Sources, qy: &SystemStateQuery) -> SystemStatePage {
    let page = |result, detail: String| SystemStatePage {
        request_id: qy.request_id,
        result,
        table: qy.table.clone(),
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        complete: false,
        as_of_seq: src.head_seq,
        detail,
    };
    let Some(t) = table(&qy.table) else {
        return page(
            SystemQueryResult::Invalid,
            format!("table {} is not in the system store's catalog", qy.table),
        );
    };
    let cursor = match qy.cursor.as_deref().map(|c| t.parse_key_text(c)) {
        None => None,
        Some(Ok(v)) => Some(v),
        Some(Err(e)) => {
            return page(SystemQueryResult::Invalid, e);
        }
    };
    let limit = qy.effective_limit() as usize;
    let tombstones: BTreeSet<String> = match &src.buffer {
        Some(b) if t.deletable => {
            let mut c = match b.pool().acquire().await {
                Ok(c) => c,
                Err(e) => {
                    return page(
                        SystemQueryResult::Unavailable,
                        format!("the buffer could not be read: {e}"),
                    );
                }
            };
            match sql::tombstones(&mut c, t.name).await {
                Ok(v) => v.into_iter().collect(),
                Err(e) => {
                    return page(
                        SystemQueryResult::Unavailable,
                        format!("the buffer could not be read: {e}"),
                    );
                }
            }
        }
        _ => BTreeSet::new(),
    };
    let read = read_both(src, |p| state_rows(p, t, cursor.clone(), limit + 1 + tombstones.len())).await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let complete = both.primary.is_some();
    let mut merged: BTreeMap<String, (Vec<Value>, Row)> = BTreeMap::new();
    for row in both
        .primary
        .into_iter()
        .flatten()
        .chain(both.buffer.into_iter().flatten())
    {
        let (Ok(key), Ok(values)) = (t.key_text(&row), t.key_of(&row)) else {
            continue;
        };
        merged.insert(key, (values, row));
    }
    let mut rows: Vec<(String, Vec<Value>, Row)> = merged
        .into_iter()
        .filter(|(k, _)| !tombstones.contains(k))
        .map(|(k, (v, r))| (k, v, r))
        .collect();
    rows.sort_by(|a, b| compare_keys(&a.1, &b.1));
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    SystemStatePage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        table: qy.table.clone(),
        next_cursor: rows.last().map(|(k, _, _)| k.clone()),
        rows: rows.into_iter().map(|(_, _, r)| r).collect(),
        has_more,
        complete,
        as_of_seq: src.head_seq,
        detail: if complete {
            String::new()
        } else {
            both.note.unwrap_or_default()
        },
    }
}

// ---------------------------------------------------------------- ledger events

/// A ledger event row with the summary of its transaction.
fn event_row(event: &Row, txn: &Row, pending: bool) -> Result<LedgerEventRow, String> {
    let mut m = event.clone();
    m.insert("txn_kind".into(), txn.get("kind").cloned().unwrap_or(Value::Null));
    for k in [
        "fund_code",
        "from_holder",
        "to_holder",
        "asset_kind",
        "ccy",
        "market",
        "symbol",
        "req_amount_minor",
        "req_qty",
    ] {
        if let Some(v) = txn.get(k) {
            m.insert(k.into(), v.clone());
        }
    }
    m.insert("pending_replay".into(), Value::Bool(pending));
    typed("ledger_event", m)
}

/// Whether `ev` passes the filters of `qy` (the same rules as the SQL of [`events_sql`]).
fn event_matches(qy: &LedgerEventsQuery, ev: &LedgerEventRow) -> bool {
    use kunlun_common::manager::model::{Asset, Holder};
    let account = qy.account.map(Holder::Account);
    qy.funds.allows(&ev.fund_code)
        && account.is_none_or(|a| ev.from_holder == a || ev.to_holder == a)
        && qy.txn_kind.is_none_or(|k| ev.txn_kind == k)
        && qy.state.is_none_or(|s| ev.state_to == s)
        && qy.asset_kind.is_none_or(|k| ev.asset.kind() == k)
        && qy
            .ccy
            .is_none_or(|c| matches!(ev.asset, Asset::Cash { ccy } if ccy == c))
        && qy
            .symbol
            .as_ref()
            .is_none_or(|s| matches!(&ev.asset, Asset::Stock { symbol, .. } if symbol == s))
        && qy.from_us.is_none_or(|f| ev.ts_us >= f)
        && qy.to_us.is_none_or(|t| ev.ts_us <= t)
        && qy.actor.is_none_or(|a| ev.actor_user_id == Some(a))
        && qy.generation.is_none_or(|g| ev.generation == Some(g))
        && qy.cursor.is_none_or(|c| ev.event_seq < c)
}

/// Conditions and binds of the filters of `qy` on `ledger_event e JOIN ledger_txn t`.
fn events_sql(qy: &LedgerEventsQuery) -> (Vec<String>, Vec<Bind>) {
    let mut conds = Vec::new();
    let mut binds = Vec::new();
    if let Some(c) = scope_sql(&qy.funds, "t.`fund_code`", &mut binds) {
        conds.push(c);
    }
    if let Some(a) = &qy.account {
        conds.push("(t.`from_holder` = ? OR t.`to_holder` = ?)".into());
        binds.push(Bind::Text(format!("A:{a}")));
        binds.push(Bind::Text(format!("A:{a}")));
    }
    let mut eq = |cond: &str, b: Bind| {
        conds.push(cond.to_string());
        binds.push(b);
    };
    if let Some(k) = qy.txn_kind {
        eq("t.`kind` = ?", Bind::Text(enum_text(k)));
    }
    if let Some(s) = qy.state {
        eq("e.`state_to` = ?", Bind::Text(enum_text(s)));
    }
    if let Some(k) = qy.asset_kind {
        eq("t.`asset_kind` = ?", Bind::Text(enum_text(k)));
    }
    if let Some(c) = qy.ccy {
        eq("t.`ccy` = ?", Bind::Text(c.as_str().to_string()));
    }
    if let Some(s) = &qy.symbol {
        eq("t.`symbol` = ?", Bind::Text(s.clone()));
    }
    if let Some(f) = qy.from_us {
        eq("e.`ts_us` >= ?", Bind::Int(f));
    }
    if let Some(t) = qy.to_us {
        eq("e.`ts_us` <= ?", Bind::Int(t));
    }
    if let Some(a) = qy.actor {
        eq("e.`actor_user_id` = ?", Bind::Int(i64::try_from(a).unwrap_or(i64::MAX)));
    }
    if let Some(g) = qy.generation {
        eq("e.`generation` = ?", Bind::Int(i64::try_from(g).unwrap_or(i64::MAX)));
    }
    if let Some(c) = qy.cursor {
        eq("e.`event_seq` < ?", Bind::Int(i64::try_from(c).unwrap_or(i64::MAX)));
    }
    (conds, binds)
}

/// Events with their transactions from one source: `(event, Some(txn))`, or `(event, None)`
/// when the source does not hold the transaction (`left_join`).
async fn event_pairs(
    pool: DbPool,
    conds: Vec<String>,
    mut binds: Vec<Bind>,
    limit: Option<usize>,
    left_join: bool,
) -> Result<Vec<(Row, Option<Row>)>, sqlx::Error> {
    let (e, t) = (catalog("ledger_event"), catalog("ledger_txn"));
    let limit_sql = match limit {
        Some(n) => {
            binds.push(Bind::Int(n as i64));
            " LIMIT ?"
        }
        None => "",
    };
    let sql = format!(
        "SELECT {}, {} FROM `ledger_event` e {} JOIN `ledger_txn` t ON t.`txn_uid` = e.`txn_uid`{} ORDER BY e.`event_seq` DESC{limit_sql}",
        select_list(e, Some("e")),
        select_list(t, Some("t")),
        if left_join { "LEFT" } else { "" },
        where_sql(&conds)
    );
    let rows = stmt(sql, binds).fetch_all(pool.pool()).await?;
    rows.iter()
        .map(|r| {
            let ev = row_json(e, r, 0)?;
            let txn = row_json(t, r, e.columns.len())?;
            Ok((ev, (!txn.is_empty()).then_some(txn)))
        })
        .collect()
}

/// Transactions by uid from one source.
async fn txns_by_uid(pool: DbPool, uids: Vec<String>) -> Result<Vec<Row>, sqlx::Error> {
    let t = catalog("ledger_txn");
    let mut out = Vec::new();
    for chunk in uids.chunks(500) {
        let sql = format!(
            "SELECT {} FROM `ledger_txn` WHERE `txn_uid` IN ({})",
            select_list(t, None),
            placeholders(chunk.len())
        );
        let binds = chunk.iter().map(|u| Bind::Text(u.clone())).collect();
        for r in stmt(sql, binds).fetch_all(pool.pool()).await? {
            out.push(row_json(t, &r, 0)?);
        }
    }
    Ok(out)
}

async fn ledger_events(src: &Sources, qy: &LedgerEventsQuery) -> LedgerEventsPage {
    let page = |result, detail: String| LedgerEventsPage {
        request_id: qy.request_id,
        result,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        detail,
    };
    let limit = qy.effective_limit() as usize;
    if scope_is_empty(&qy.funds) {
        return page(SystemQueryResult::Ok, String::new());
    }
    let mut detail = Vec::new();
    let mut found: BTreeMap<String, LedgerEventRow> = BTreeMap::new();
    let mut primary_read = false;
    if src.primary.is_none() && src.buffer.is_some() {
        detail.push("the NAS cannot be read; only buffered rows are shown".to_string());
    }
    if let Some(p) = &src.primary {
        let (conds, binds) = events_sql(qy);
        match event_pairs(p.clone(), conds, binds, Some(limit + 1), false).await {
            Ok(pairs) => {
                primary_read = true;
                for (ev, txn) in pairs {
                    let Some(txn) = txn else {
                        continue;
                    };
                    match event_row(&ev, &txn, false) {
                        Ok(r) => {
                            found.insert(r.event_uid.clone(), r);
                        }
                        Err(e) => {
                            return page(SystemQueryResult::Unavailable, e);
                        }
                    }
                }
            }
            Err(e) => detail.push(format!("the primary database could not be read: {e}")),
        }
    }
    if let Some(b) = &src.buffer {
        let mut conds = Vec::new();
        let mut binds = Vec::new();
        if let Some(c) = qy.cursor {
            conds.push("e.`event_seq` < ?".to_string());
            binds.push(Bind::Int(i64::try_from(c).unwrap_or(i64::MAX)));
        }
        let pairs = match event_pairs(b.clone(), conds, binds, None, true).await {
            Ok(p) => p,
            Err(e) => {
                return page(
                    SystemQueryResult::Unavailable,
                    format!("the buffer could not be read: {e}"),
                );
            }
        };
        let missing: BTreeSet<String> = pairs
            .iter()
            .filter(|(_, t)| t.is_none())
            .map(|(e, _)| text(e, "txn_uid").to_string())
            .collect();
        let mut from_primary: BTreeMap<String, Row> = BTreeMap::new();
        if !missing.is_empty() {
            if let Some(p) = src.primary.as_ref().filter(|_| primary_read) {
                match txns_by_uid(p.clone(), missing.iter().cloned().collect()).await {
                    Ok(rows) => {
                        from_primary = rows.into_iter().map(|r| (text(&r, "txn_uid").to_string(), r)).collect();
                    }
                    Err(e) => detail.push(format!("the primary database could not be read: {e}")),
                }
            }
        }
        let mut hidden = 0;
        for (ev, txn) in pairs {
            let uid = text(&ev, "event_uid").to_string();
            if found.contains_key(&uid) {
                continue;
            }
            let Some(txn) = txn.or_else(|| from_primary.get(text(&ev, "txn_uid")).cloned()) else {
                hidden += 1;
                continue;
            };
            let row = match event_row(&ev, &txn, true) {
                Ok(r) => r,
                Err(e) => {
                    return page(SystemQueryResult::Unavailable, e);
                }
            };
            if event_matches(qy, &row) {
                found.insert(uid, row);
            }
        }
        if hidden > 0 {
            detail.push(format!(
                "{hidden} buffered events are left out: their transactions are on the NAS, which cannot be read"
            ));
        }
    } else if !primary_read {
        return page(
            SystemQueryResult::Unavailable,
            detail.pop().unwrap_or_else(|| "the system store cannot be read".into()),
        );
    }
    let mut rows: Vec<LedgerEventRow> = found.into_values().collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.event_seq));
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    LedgerEventsPage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        next_cursor: rows.last().map(|r| r.event_seq),
        rows,
        has_more,
        detail: detail.join("; "),
    }
}

// ---------------------------------------------------------------- ledger transaction

async fn rows_where(
    pool: DbPool,
    t: &'static Table,
    cond: String,
    binds: Vec<Bind>,
    order: &'static str,
) -> Result<Vec<Row>, sqlx::Error> {
    let sql = format!(
        "SELECT {} FROM {} WHERE {cond} ORDER BY {order}",
        select_list(t, None),
        q(t.name)
    );
    let rows = stmt(sql, binds).fetch_all(pool.pool()).await?;
    rows.iter().map(|r| row_json(t, r, 0)).collect()
}

/// Rows of both sources merged by `uid`, the primary's first, each with whether it is only in
/// the buffer; in the order of `seq` ascending.
fn merge_by_uid(both: Both<Vec<Row>>, uid: &str, seq: &str) -> Vec<(Row, bool)> {
    let id = |r: &Row| match r.get(uid) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => String::new(),
    };
    let mut out: BTreeMap<String, (Row, bool)> = BTreeMap::new();
    for r in both.primary.into_iter().flatten() {
        out.insert(id(&r), (r, false));
    }
    for r in both.buffer.into_iter().flatten() {
        out.entry(id(&r)).or_insert((r, true));
    }
    let mut v: Vec<(Row, bool)> = out.into_values().collect();
    v.sort_by_key(|(r, _)| int(r, seq));
    v
}

async fn ledger_txn(src: &Sources, qy: &LedgerTxnQuery) -> LedgerTxnAnswer {
    let answer = |result, detail: String| LedgerTxnAnswer {
        request_id: qy.request_id,
        result,
        txn: None,
        detail,
    };
    match ledger_txn_detail(src, qy).await {
        Ok(Some(d)) => LedgerTxnAnswer {
            request_id: qy.request_id,
            result: SystemQueryResult::Ok,
            txn: Some(d),
            detail: String::new(),
        },
        Ok(None) => answer(
            SystemQueryResult::NotFound,
            format!("no transaction {} in the fund scope", qy.txn_uid),
        ),
        Err(e) => answer(SystemQueryResult::Unavailable, e),
    }
}

async fn ledger_txn_detail(src: &Sources, qy: &LedgerTxnQuery) -> Result<Option<LedgerTxnDetail>, String> {
    let uid = qy.txn_uid.clone();
    let by_txn = |t: &'static str, order: &'static str| {
        let uid = uid.clone();
        move |p: DbPool| {
            rows_where(
                p,
                catalog(t),
                "`txn_uid` = ?".into(),
                vec![Bind::Text(uid.clone())],
                order,
            )
        }
    };
    let txns = merge_by_uid(
        read_both(src, by_txn("ledger_txn", "`txn_seq`")).await?,
        "txn_uid",
        "txn_seq",
    );
    let Some((txn, txn_pending)) = txns.into_iter().next() else {
        return Ok(None);
    };
    if !qy.funds.allows(text(&txn, "fund_code")) {
        return Ok(None);
    }
    let events = merge_by_uid(
        read_both(src, by_txn("ledger_event", "`event_seq`")).await?,
        "event_uid",
        "event_seq",
    );
    let postings = merge_by_uid(
        read_both(src, by_txn("ledger_posting", "`posting_seq`")).await?,
        "posting_uid",
        "posting_seq",
    );
    let posting_uids: Vec<String> = postings
        .iter()
        .map(|(r, _)| text(r, "posting_uid").to_string())
        .collect();
    let lots = if posting_uids.is_empty() {
        Vec::new()
    } else {
        let read = read_both(src, |p| {
            let uids = posting_uids.clone();
            async move {
                let mut out = Vec::new();
                for chunk in uids.chunks(500) {
                    let binds = chunk.iter().map(|u| Bind::Text(u.clone())).collect();
                    out.extend(
                        rows_where(
                            p.clone(),
                            catalog("ledger_lot"),
                            format!("`posting_uid` IN ({})", placeholders(chunk.len())),
                            binds,
                            "`lot_seq`",
                        )
                        .await?,
                    );
                }
                Ok(out)
            }
        })
        .await?;
        merge_by_uid(read, "lot_move_uid", "lot_seq")
    };
    let states = read_both(src, by_txn("ledger_txn_state", "`txn_uid`")).await?;
    let state_row = states
        .buffer
        .into_iter()
        .flatten()
        .next()
        .or_else(|| states.primary.into_iter().flatten().next());
    let event_rows: Vec<LedgerEventRow> = events
        .iter()
        .map(|(e, p)| event_row(e, &txn, *p))
        .collect::<Result<_, _>>()?;
    let state = match state_row {
        Some(r) => typed::<TxnStateRow>("ledger_txn_state", r)?,
        None => derived_state(&txn, &event_rows),
    };
    let pending = txn_pending
        || events.iter().any(|(_, p)| *p)
        || postings.iter().any(|(_, p)| *p)
        || lots.iter().any(|(_, p)| *p);
    Ok(Some(LedgerTxnDetail {
        txn: typed::<LedgerTxnRow>("ledger_txn", txn)?,
        state,
        events: event_rows,
        postings: postings
            .into_iter()
            .map(|(r, _)| typed::<LedgerPostingRow>("ledger_posting", r))
            .collect::<Result<_, _>>()?,
        lots: lots
            .into_iter()
            .map(|(r, _)| typed::<LedgerLotRow>("ledger_lot", r))
            .collect::<Result<_, _>>()?,
        pending_replay: pending,
    }))
}

/// The state of a transaction without a projection row: its newest event's, with the transfer PnL
/// of the event that applied it.
fn derived_state(txn: &Row, events: &[LedgerEventRow]) -> TxnStateRow {
    let txn_uid = text(txn, "txn_uid").to_string();
    match events.last() {
        Some(e) => TxnStateRow {
            txn_uid,
            state: e.state_to,
            applied_amount_minor: e.applied_amount_minor,
            applied_qty: e.applied_qty,
            cut_amount_minor: e.cut_amount_minor,
            cut_qty: e.cut_qty,
            generation: e.generation,
            last_event_seq: e.event_seq,
            updated_us: e.ts_us,
            transfer_pnl: events.iter().rev().find_map(|e| e.transfer_pnl.clone()),
        },
        None => TxnStateRow {
            txn_uid,
            state: TransferState::Requested,
            applied_amount_minor: None,
            applied_qty: None,
            cut_amount_minor: None,
            cut_qty: None,
            generation: None,
            last_event_seq: 0,
            updated_us: int(txn, "created_us"),
            transfer_pnl: None,
        },
    }
}

// ---------------------------------------------------------------- audit

async fn audit(src: &Sources, qy: &AuditQuery) -> AuditPage {
    let page = |result, detail: String| AuditPage {
        request_id: qy.request_id,
        result,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        detail,
    };
    if scope_is_empty(&qy.funds) {
        return page(SystemQueryResult::Ok, String::new());
    }
    let limit = qy.effective_limit() as usize;
    let mut conds = Vec::new();
    let mut binds = Vec::new();
    if let Some(c) = scope_sql(&qy.funds, "`fund_code`", &mut binds) {
        conds.push(c);
    }
    if let Some(a) = qy.actor {
        conds.push("`actor_user_id` = ?".into());
        binds.push(Bind::Int(i64::try_from(a).unwrap_or(i64::MAX)));
    }
    if let Some(op) = &qy.op {
        conds.push("`op` = ?".into());
        binds.push(Bind::Text(op.clone()));
    }
    if let Some(f) = qy.from_us {
        conds.push("`ts_us` >= ?".into());
        binds.push(Bind::Int(f));
    }
    if let Some(t) = qy.to_us {
        conds.push("`ts_us` <= ?".into());
        binds.push(Bind::Int(t));
    }
    if let Some(c) = qy.cursor {
        conds.push("`audit_seq` < ?".into());
        binds.push(Bind::Int(i64::try_from(c).unwrap_or(i64::MAX)));
    }
    let t = catalog("audit_log");
    let sql = format!(
        "SELECT {} FROM `audit_log`{} ORDER BY `audit_seq` DESC LIMIT ?",
        select_list(t, None),
        where_sql(&conds)
    );
    binds.push(Bind::Int((limit + 1) as i64));
    let read = read_both(src, |p| {
        let (sql, binds) = (sql.clone(), binds.clone());
        async move {
            let rows = stmt(sql, binds).fetch_all(p.pool()).await?;
            rows.iter().map(|r| row_json(t, r, 0)).collect::<Result<Vec<Row>, _>>()
        }
    })
    .await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let note = both.note.clone().unwrap_or_default();
    let mut rows = Vec::new();
    for (mut r, pending) in merge_by_uid(both, "audit_uid", "audit_seq").into_iter().rev() {
        r.insert("pending_replay".into(), Value::Bool(pending));
        match typed::<AuditRow>("audit_log", r) {
            Ok(a) => rows.push(a),
            Err(e) => {
                return page(SystemQueryResult::Unavailable, e);
            }
        }
    }
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    AuditPage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        next_cursor: rows.last().map(|r| r.audit_seq),
        rows,
        has_more,
        detail: note,
    }
}

// ---------------------------------------------------------------- publications

/// Columns of `directory_publication` without the payloads.
fn publication_columns() -> Vec<Column> {
    catalog("directory_publication")
        .columns
        .iter()
        .filter(|c| !c.name.starts_with("payload_"))
        .copied()
        .collect()
}

fn publication_row(mut r: Row, pending: bool) -> Result<PublicationRow, String> {
    let digests = ViewDigests {
        auth: text(&r, "digest_auth").to_string(),
        trading: text(&r, "digest_trading").to_string(),
        funding: text(&r, "digest_funding").to_string(),
    };
    r.insert("digests".into(), serde_json::to_value(digests).unwrap_or(Value::Null));
    r.insert("pending_replay".into(), Value::Bool(pending));
    typed("directory_publication", r)
}

async fn publications(src: &Sources, qy: &PublicationsQuery) -> PublicationsPage {
    let page = |result, detail: String| PublicationsPage {
        request_id: qy.request_id,
        result,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        detail,
    };
    let limit = qy.effective_limit() as usize;
    let cols = publication_columns();
    let mut binds = Vec::new();
    let cond = match qy.cursor {
        Some(c) => {
            binds.push(Bind::Int(i64::try_from(c).unwrap_or(i64::MAX)));
            " WHERE `generation` < ?"
        }
        None => "",
    };
    binds.push(Bind::Int((limit + 1) as i64));
    let sql = format!(
        "SELECT {} FROM `directory_publication`{cond} ORDER BY `generation` DESC LIMIT ?",
        select_columns(&cols, None)
    );
    let t = catalog("directory_publication");
    let read = read_both(src, |p| {
        let (sql, binds, cols) = (sql.clone(), binds.clone(), cols.clone());
        async move {
            let rows = stmt(sql, binds).fetch_all(p.pool()).await?;
            rows.iter()
                .map(|r| columns_json(t, &cols, r, 0))
                .collect::<Result<Vec<Row>, _>>()
        }
    })
    .await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let note = both.note.clone().unwrap_or_default();
    let mut rows = Vec::new();
    for (r, pending) in merge_by_uid(both, "generation", "generation").into_iter().rev() {
        match publication_row(r, pending) {
            Ok(p) => rows.push(p),
            Err(e) => {
                return page(SystemQueryResult::Unavailable, e);
            }
        }
    }
    rows.sort_by_key(|a| std::cmp::Reverse(a.generation));
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    PublicationsPage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        next_cursor: rows.last().map(|r| r.generation),
        rows,
        has_more,
        detail: note,
    }
}

async fn publication(src: &Sources, qy: &PublicationQuery) -> PublicationAnswer {
    let answer = |result, detail: String| PublicationAnswer {
        request_id: qy.request_id,
        result,
        publication: None,
        pushes: Vec::new(),
        acks: Vec::new(),
        detail,
    };
    let generation = i64::try_from(qy.generation).unwrap_or(i64::MAX);
    let read = read_both(src, |p| {
        rows_where(
            p,
            catalog("directory_publication"),
            "`generation` = ?".into(),
            vec![Bind::Int(generation)],
            "`generation`",
        )
    })
    .await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return answer(SystemQueryResult::Unavailable, e);
        }
    };
    let Some((row, pending)) = merge_by_uid(both, "generation", "generation").into_iter().next() else {
        return answer(SystemQueryResult::NotFound, format!("no publication {}", qy.generation));
    };
    let mut pushes = Vec::new();
    for v in &qy.views {
        let Some(payload) = row.get(&format!("payload_{}", v.as_str())) else {
            continue;
        };
        match serde_json::from_value::<DirectoryPush>(payload.clone()) {
            Ok(p) => pushes.push(p),
            Err(e) => {
                return answer(
                    SystemQueryResult::Unavailable,
                    format!(
                        "the stored {} push of generation {} does not decode: {e}",
                        v.as_str(),
                        qy.generation
                    ),
                );
            }
        }
    }
    let read = read_both(src, |p| {
        rows_where(
            p,
            catalog("directory_ack"),
            "`generation` = ?".into(),
            vec![Bind::Int(generation)],
            "`ts_us`, `ack_uid`",
        )
    })
    .await;
    let acks_both = match read {
        Ok(b) => b,
        Err(e) => {
            return answer(SystemQueryResult::Unavailable, e);
        }
    };
    let mut acks = Vec::new();
    for (r, _) in merge_by_uid(acks_both, "ack_uid", "ts_us") {
        match typed::<AckRow>("directory_ack", r) {
            Ok(a) => acks.push(a),
            Err(e) => {
                return answer(SystemQueryResult::Unavailable, e);
            }
        }
    }
    let publication = match publication_row(row, pending) {
        Ok(p) => p,
        Err(e) => {
            return answer(SystemQueryResult::Unavailable, e);
        }
    };
    PublicationAnswer {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        publication: Some(publication),
        pushes,
        acks,
        detail: String::new(),
    }
}

// ---------------------------------------------------------------- risk

/// A `risk_setting_event` row as the manager protocol shows it: the JSON columns under their
/// field names, the role `system` as no role.
fn risk_event_row(mut r: Row, pending: bool) -> Result<RiskEventRow, String> {
    for (column, field) in [
        ("before_json", "before"),
        ("after_json", "after"),
        ("base_json", "base"),
    ] {
        if let Some(v) = r.remove(column) {
            r.insert(field.into(), v);
        }
    }
    if r.get("actor_role").and_then(Value::as_str) == Some("system") {
        r.remove("actor_role");
    }
    r.insert("pending_replay".into(), Value::Bool(pending));
    typed("risk_setting_event", r)
}

/// Conditions and binds of the filters of `qy` on `risk_setting_event`.
fn risk_events_sql(qy: &RiskEventsQuery) -> (Vec<String>, Vec<Bind>) {
    let mut conds = Vec::new();
    let mut binds = Vec::new();
    if let Some(c) = scope_sql(&qy.funds, "`fund_code`", &mut binds) {
        conds.push(c);
    }
    if let Some(a) = &qy.account {
        conds.push("`full_account` = ?".into());
        binds.push(Bind::Text(a.to_string()));
    }
    let mut kinds = Vec::new();
    if let Some(c) = qy.ccy {
        kinds.push("(`target_kind` = 'limit' AND `ccy` = ?)".to_string());
        binds.push(Bind::Text(c.as_str().to_string()));
    }
    if qy.market.is_some() || qy.symbol.is_some() {
        let mut level = vec!["`target_kind` = 'level'".to_string()];
        if let Some(m) = qy.market {
            level.push("`market` = ?".into());
            binds.push(Bind::Text(m.as_str().to_string()));
        }
        if let Some(s) = &qy.symbol {
            level.push("`symbol` = ?".into());
            binds.push(Bind::Text(s.clone()));
        }
        kinds.push(format!("({})", level.join(" AND ")));
    }
    if !kinds.is_empty() {
        conds.push(format!("({})", kinds.join(" OR ")));
    }
    if let Some(f) = qy.from_us {
        conds.push("`created_us` >= ?".into());
        binds.push(Bind::Int(f));
    }
    if let Some(t) = qy.to_us {
        conds.push("`created_us` <= ?".into());
        binds.push(Bind::Int(t));
    }
    if let Some(c) = qy.cursor {
        conds.push("`event_id` < ?".into());
        binds.push(Bind::Int(i64::try_from(c).unwrap_or(i64::MAX)));
    }
    (conds, binds)
}

async fn risk_events(src: &Sources, qy: &RiskEventsQuery) -> RiskEventsPage {
    let page = |result, detail: String| RiskEventsPage {
        request_id: qy.request_id,
        result,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        detail,
    };
    if scope_is_empty(&qy.funds) {
        return page(SystemQueryResult::Ok, String::new());
    }
    let limit = qy.effective_limit() as usize;
    let (conds, mut binds) = risk_events_sql(qy);
    let t = catalog("risk_setting_event");
    let sql = format!(
        "SELECT {} FROM `risk_setting_event`{} ORDER BY `event_id` DESC LIMIT ?",
        select_list(t, None),
        where_sql(&conds)
    );
    binds.push(Bind::Int((limit + 1) as i64));
    let read = read_both(src, |p| {
        let (sql, binds) = (sql.clone(), binds.clone());
        async move {
            let rows = stmt(sql, binds).fetch_all(p.pool()).await?;
            rows.iter().map(|r| row_json(t, r, 0)).collect::<Result<Vec<Row>, _>>()
        }
    })
    .await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let note = both.note.clone().unwrap_or_default();
    let mut rows = Vec::new();
    for (r, pending) in merge_by_uid(both, "event_id", "event_id").into_iter().rev() {
        match risk_event_row(r, pending) {
            Ok(e) => rows.push(e),
            Err(e) => {
                return page(SystemQueryResult::Unavailable, e);
            }
        }
    }
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    RiskEventsPage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        next_cursor: rows.last().map(|r| r.event_id),
        rows,
        has_more,
        detail: note,
    }
}

/// The newest day of `risk_baseline` in one source.
async fn newest_risk_day(pool: DbPool) -> Result<Option<String>, sqlx::Error> {
    let row = stmt("SELECT MAX(`day`) FROM `risk_baseline`".into(), vec![])
        .fetch_one(pool.pool())
        .await?;
    row.try_get::<Option<String>, _>(0)
}

async fn risk_baseline(src: &Sources, qy: &RiskBaselineQuery) -> RiskBaselinePage {
    let page = |result, detail: String| RiskBaselinePage {
        request_id: qy.request_id,
        result,
        day: None,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        complete: false,
        detail,
    };
    let day = match qy.day {
        Some(d) => d,
        None => {
            let newest = match read_both(src, newest_risk_day).await {
                Ok(b) => b,
                Err(e) => {
                    return page(SystemQueryResult::Unavailable, e);
                }
            };
            let complete = newest.primary.is_some();
            let found = newest
                .primary
                .flatten()
                .into_iter()
                .chain(newest.buffer.flatten())
                .max();
            match found.map(|d| d.parse::<RiskDay>()) {
                None => {
                    let mut p = page(SystemQueryResult::Ok, newest.note.unwrap_or_default());
                    p.complete = complete;
                    return p;
                }
                Some(Ok(d)) => d,
                Some(Err(e)) => {
                    return page(
                        SystemQueryResult::Unavailable,
                        format!("a stored risk_baseline day does not read: {e}"),
                    );
                }
            }
        }
    };
    let limit = qy.effective_limit() as usize;
    let t = catalog("risk_baseline");
    let mut conds = vec!["`day` = ?".to_string()];
    let mut binds = vec![Bind::Text(day.to_string())];
    if let Some(c) = &qy.cursor {
        conds.push("`full_account` > ?".into());
        binds.push(Bind::Text(c.to_string()));
    }
    binds.push(Bind::Int((limit + 1) as i64));
    let sql = format!(
        "SELECT {} FROM `risk_baseline`{} ORDER BY `full_account` LIMIT ?",
        select_list(t, None),
        where_sql(&conds)
    );
    let read = read_both(src, |p| {
        let (sql, binds) = (sql.clone(), binds.clone());
        async move {
            let rows = stmt(sql, binds).fetch_all(p.pool()).await?;
            rows.iter().map(|r| row_json(t, r, 0)).collect::<Result<Vec<Row>, _>>()
        }
    })
    .await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let complete = both.primary.is_some();
    let note = if complete {
        String::new()
    } else {
        both.note.clone().unwrap_or_default()
    };
    let mut merged: BTreeMap<String, Row> = BTreeMap::new();
    for r in both
        .primary
        .into_iter()
        .flatten()
        .chain(both.buffer.into_iter().flatten())
    {
        merged.insert(text(&r, "full_account").to_string(), r);
    }
    let mut rows: Vec<(String, Row)> = merged.into_iter().collect();
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = rows.last().and_then(|(k, _)| k.parse().ok());
    RiskBaselinePage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        day: Some(day),
        rows: rows.into_iter().map(|(_, r)| r).collect(),
        next_cursor,
        has_more,
        complete,
        detail: note,
    }
}

// ---------------------------------------------------------------- tasks

/// The rows after a descending page key: `(c1, c2, …) < (v1, v2, …)` in the order of
/// `ORDER BY c1 DESC, c2 DESC, …`.
fn key_before(key: &[(&str, Bind)], binds: &mut Vec<Bind>) -> String {
    let mut ors = Vec::new();
    for (n, (column, value)) in key.iter().enumerate() {
        let mut ands = Vec::new();
        for (c, v) in &key[..n] {
            ands.push(format!("{} = ?", q(c)));
            binds.push(v.clone());
        }
        ands.push(format!("{} < ?", q(column)));
        binds.push(value.clone());
        ors.push(format!("({})", ands.join(" AND ")));
    }
    format!("({})", ors.join(" OR "))
}

fn id_bind(v: u64) -> Bind {
    Bind::Int(i64::try_from(v).unwrap_or(i64::MAX))
}

/// Rows of both sources by `key`, the primary's when both have it, each with whether it is only
/// in the buffer; descending by key.
fn merge_desc<K: Ord>(both: Both<Vec<Row>>, key: impl Fn(&Row) -> K) -> Vec<(Row, bool)> {
    let mut out: BTreeMap<K, (Row, bool)> = BTreeMap::new();
    for r in both.primary.into_iter().flatten() {
        out.insert(key(&r), (r, false));
    }
    for r in both.buffer.into_iter().flatten() {
        out.entry(key(&r)).or_insert((r, true));
    }
    out.into_values().rev().collect()
}

/// Page key of a stored `task_revision` row.
fn revision_key(r: &Row) -> TaskRevisionCursor {
    TaskRevisionCursor {
        created_us: int(r, "created_us"),
        task_id: u64::try_from(int(r, "task_id")).unwrap_or(0),
        rev: u32::try_from(int(r, "rev")).unwrap_or(0),
    }
}

/// Whether the content of a stored `task_revision` row lists `account` among the accounts on the
/// task, added or removed.
fn lists_account(r: &Row, account: &str) -> bool {
    let content = r.get("content");
    ["accounts", "added", "removed"].iter().any(|k| {
        content
            .and_then(|c| c.get(k))
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(account)))
    })
}

/// Conditions and binds of the filters of `qy` on `task_revision`, with the rows after `cursor`.
/// An account narrows the rows to its fund and to contents holding its text; [`lists_account`]
/// decides.
fn task_revisions_sql(qy: &TaskRevisionsQuery, cursor: Option<TaskRevisionCursor>) -> (Vec<String>, Vec<Bind>) {
    let mut conds = Vec::new();
    let mut binds = Vec::new();
    if let Some(c) = scope_sql(&qy.funds, "`fund_code`", &mut binds) {
        conds.push(c);
    }
    if let Some(id) = qy.task_id {
        conds.push("`task_id` = ?".into());
        binds.push(id_bind(id));
    }
    if let Some(a) = &qy.account {
        conds.push("`fund_code` = ?".into());
        binds.push(Bind::Text(a.fund_str().to_string()));
        conds.push("`content` LIKE ?".into());
        binds.push(Bind::Text(format!("%\"{a}\"%")));
    }
    if let Some(f) = qy.from_us {
        conds.push("`created_us` >= ?".into());
        binds.push(Bind::Int(f));
    }
    if let Some(t) = qy.to_us {
        conds.push("`created_us` <= ?".into());
        binds.push(Bind::Int(t));
    }
    if let Some(c) = cursor {
        let key = [
            ("created_us", Bind::Int(c.created_us)),
            ("task_id", id_bind(c.task_id)),
            ("rev", Bind::Int(i64::from(c.rev))),
        ];
        conds.push(key_before(&key, &mut binds));
    }
    (conds, binds)
}

/// At least `want` rows of `task_revision` of one source matching `qy`, newest first, or every
/// matching row when fewer exist. With an account the statement may return rows whose content
/// only mentions it; those are dropped and the reading goes on after them.
async fn revision_rows(pool: DbPool, qy: TaskRevisionsQuery, want: usize) -> Result<Vec<Row>, sqlx::Error> {
    let t = catalog("task_revision");
    let account = qy.account.map(|a| a.to_string());
    let mut cursor = qy.cursor;
    let mut out = Vec::new();
    loop {
        let (conds, mut binds) = task_revisions_sql(&qy, cursor);
        binds.push(Bind::Int(want as i64));
        let sql = format!(
            "SELECT {} FROM `task_revision`{} ORDER BY `created_us` DESC, `task_id` DESC, `rev` DESC LIMIT ?",
            select_list(t, None),
            where_sql(&conds)
        );
        let rows = stmt(sql, binds).fetch_all(pool.pool()).await?;
        for r in &rows {
            let row = row_json(t, r, 0)?;
            cursor = Some(revision_key(&row));
            if account.as_deref().is_none_or(|a| lists_account(&row, a)) {
                out.push(row);
            }
        }
        if rows.len() < want || out.len() >= want {
            return Ok(out);
        }
    }
}

/// A `task_revision` row as the manager protocol shows it: the role `system` as no role.
fn task_revision_row(mut r: Row, pending: bool) -> Result<TaskRevisionRow, String> {
    if r.get("actor_role").and_then(Value::as_str) == Some("system") {
        r.remove("actor_role");
    }
    r.insert("pending_replay".into(), Value::Bool(pending));
    typed("task_revision", r)
}

async fn task_revisions(src: &Sources, qy: &TaskRevisionsQuery) -> TaskRevisionsPage {
    let page = |result, detail: String| TaskRevisionsPage {
        request_id: qy.request_id,
        result,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        detail,
    };
    if scope_is_empty(&qy.funds) {
        return page(SystemQueryResult::Ok, String::new());
    }
    let limit = qy.effective_limit() as usize;
    let both = match read_both(src, |p| revision_rows(p, qy.clone(), limit + 1)).await {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let note = both.note.clone().unwrap_or_default();
    let mut rows = Vec::new();
    for (r, pending) in merge_desc(both, revision_key).into_iter().take(limit + 1) {
        match task_revision_row(r, pending) {
            Ok(row) => rows.push(row),
            Err(e) => {
                return page(SystemQueryResult::Unavailable, e);
            }
        }
    }
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    TaskRevisionsPage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        next_cursor: rows.last().map(TaskRevisionCursor::of),
        rows,
        has_more,
        detail: note,
    }
}

/// Page key of a stored `task_eval` row: evaluation day, task, account (days and accounts order
/// as their text).
fn eval_key(r: &Row) -> (String, i64, String) {
    (
        text(r, "eval_day").to_string(),
        int(r, "task_id"),
        text(r, "full_account").to_string(),
    )
}

/// Conditions and binds of the filters of `qy` on `task_eval`.
fn task_evals_sql(qy: &TaskEvalsQuery) -> (Vec<String>, Vec<Bind>) {
    let mut conds = Vec::new();
    let mut binds = Vec::new();
    if let Some(c) = scope_sql(&qy.funds, "`fund_code`", &mut binds) {
        conds.push(c);
    }
    if let Some(id) = qy.task_id {
        conds.push("`task_id` = ?".into());
        binds.push(id_bind(id));
    }
    if let Some(a) = &qy.account {
        conds.push("`full_account` = ?".into());
        binds.push(Bind::Text(a.to_string()));
    }
    if let Some(d) = qy.day_from {
        conds.push("`eval_day` >= ?".into());
        binds.push(Bind::Text(d.to_string()));
    }
    if let Some(d) = qy.day_to {
        conds.push("`eval_day` <= ?".into());
        binds.push(Bind::Text(d.to_string()));
    }
    if let Some(c) = &qy.cursor {
        let key = [
            ("eval_day", Bind::Text(c.eval_day.to_string())),
            ("task_id", id_bind(c.task_id)),
            ("full_account", Bind::Text(c.full_account.to_string())),
        ];
        conds.push(key_before(&key, &mut binds));
    }
    (conds, binds)
}

/// A `task_eval` row as the manager protocol shows it: `final` is the status after.
fn task_eval_row(mut r: Row, pending: bool) -> Result<TaskEvalRow, String> {
    r.remove("final");
    r.insert("pending_replay".into(), Value::Bool(pending));
    typed("task_eval", r)
}

async fn task_evals(src: &Sources, qy: &TaskEvalsQuery) -> TaskEvalsPage {
    let page = |result, detail: String| TaskEvalsPage {
        request_id: qy.request_id,
        result,
        rows: Vec::new(),
        next_cursor: None,
        has_more: false,
        detail,
    };
    if scope_is_empty(&qy.funds) {
        return page(SystemQueryResult::Ok, String::new());
    }
    let limit = qy.effective_limit() as usize;
    let (conds, mut binds) = task_evals_sql(qy);
    let t = catalog("task_eval");
    let sql = format!(
        "SELECT {} FROM `task_eval`{} ORDER BY `eval_day` DESC, `task_id` DESC, `full_account` DESC LIMIT ?",
        select_list(t, None),
        where_sql(&conds)
    );
    binds.push(Bind::Int((limit + 1) as i64));
    let read = read_both(src, |p| {
        let (sql, binds) = (sql.clone(), binds.clone());
        async move {
            let rows = stmt(sql, binds).fetch_all(p.pool()).await?;
            rows.iter().map(|r| row_json(t, r, 0)).collect::<Result<Vec<Row>, _>>()
        }
    })
    .await;
    let both = match read {
        Ok(b) => b,
        Err(e) => {
            return page(SystemQueryResult::Unavailable, e);
        }
    };
    let note = both.note.clone().unwrap_or_default();
    let mut rows = Vec::new();
    for (r, pending) in merge_desc(both, eval_key).into_iter().take(limit + 1) {
        match task_eval_row(r, pending) {
            Ok(row) => rows.push(row),
            Err(e) => {
                return page(SystemQueryResult::Unavailable, e);
            }
        }
    }
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    TaskEvalsPage {
        request_id: qy.request_id,
        result: SystemQueryResult::Ok,
        next_cursor: rows.last().map(TaskEvalCursor::of),
        rows,
        has_more,
        detail: note,
    }
}

// ---------------------------------------------------------------- digest

/// Identity of a posting sum: holder, bucket, asset kind, currency, market, symbol.
type BalanceKey = (String, String, String, Option<String>, Option<String>, Option<String>);

fn balance_key(r: &Row) -> BalanceKey {
    let opt = |k| r.get(k).and_then(Value::as_str).map(str::to_string);
    (
        text(r, "holder").to_string(),
        text(r, "bucket").to_string(),
        text(r, "asset_kind").to_string(),
        opt("ccy"),
        opt("market"),
        opt("symbol"),
    )
}

/// Sums of the primary: postings by holder, bucket and asset; lot movements by batch, holder and
/// bucket; the newest event of every transaction.
async fn primary_sums(
    pool: DbPool,
) -> Result<
    (
        BTreeMap<BalanceKey, (i64, i64)>,
        BTreeMap<(String, String, String), i64>,
        BTreeMap<String, (u64, String)>,
    ),
    sqlx::Error,
> {
    let mut balances = BTreeMap::new();
    let rows = sqlx
        ::query(
            "SELECT `holder`, `bucket`, `asset_kind`, `ccy`, `market`, `symbol`, CAST(SUM(COALESCE(`delta_minor`, 0)) AS SIGNED), CAST(SUM(COALESCE(`delta_qty`, 0)) AS SIGNED) FROM `ledger_posting` GROUP BY `holder`, `bucket`, `asset_kind`, `ccy`, `market`, `symbol`"
        )
        .fetch_all(pool.pool()).await?;
    for r in rows {
        let key: BalanceKey = (
            r.try_get(0)?,
            r.try_get(1)?,
            r.try_get(2)?,
            r.try_get(3)?,
            r.try_get(4)?,
            r.try_get(5)?,
        );
        balances.insert(key, (r.try_get::<i64, _>(6)?, r.try_get::<i64, _>(7)?));
    }
    let mut lots = BTreeMap::new();
    let rows = sqlx
        ::query(
            "SELECT l.`batch_id`, p.`holder`, p.`bucket`, CAST(SUM(l.`qty`) AS SIGNED) FROM `ledger_lot` l JOIN `ledger_posting` p ON p.`posting_uid` = l.`posting_uid` GROUP BY l.`batch_id`, p.`holder`, p.`bucket`"
        )
        .fetch_all(pool.pool()).await?;
    for r in rows {
        lots.insert((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?), r.try_get::<i64, _>(3)?);
    }
    let mut states = BTreeMap::new();
    let rows = sqlx
        ::query(
            "SELECT e.`txn_uid`, e.`event_seq`, e.`state_to` FROM `ledger_event` e JOIN (SELECT `txn_uid`, MAX(`event_seq`) AS m FROM `ledger_event` GROUP BY `txn_uid`) x ON x.`txn_uid` = e.`txn_uid` AND x.m = e.`event_seq`"
        )
        .fetch_all(pool.pool()).await?;
    for r in rows {
        states.insert(
            r.try_get::<String, _>(0)?,
            (
                u64::try_from(r.try_get::<i64, _>(1)?).unwrap_or(0),
                r.try_get::<String, _>(2)?,
            ),
        );
    }
    Ok((balances, lots, states))
}

/// Which of `uids` the `table` of `pool` holds (by its `column`).
async fn present(
    pool: DbPool,
    table: &'static str,
    column: &'static str,
    uids: Vec<String>,
) -> Result<BTreeSet<String>, sqlx::Error> {
    let mut out = BTreeSet::new();
    for chunk in uids.chunks(500) {
        let sql = format!(
            "SELECT {} FROM {} WHERE {} IN ({})",
            q(column),
            q(table),
            q(column),
            placeholders(chunk.len())
        );
        let binds = chunk.iter().map(|u| Bind::Text(u.clone())).collect();
        for r in stmt(sql, binds).fetch_all(pool.pool()).await? {
            out.insert(r.try_get::<String, _>(0)?);
        }
    }
    Ok(out)
}

async fn digest(src: &Sources, request_id: u64) -> DigestAnswer {
    let answer = |result, detail: String| DigestAnswer {
        request_id,
        result,
        max_seq: src.head_seq,
        partial: false,
        balances: Vec::new(),
        lots: Vec::new(),
        txn_states: Vec::new(),
        detail,
    };
    match digest_inner(src).await {
        Ok((balances, lots, states, partial, note)) => {
            let mut out = answer(SystemQueryResult::Ok, note);
            out.partial = partial;
            for ((holder, bucket, kind, ccy, market, symbol), (minor, qty)) in balances {
                let mut m = Map::new();
                m.insert("holder".into(), Value::String(holder));
                m.insert("bucket".into(), Value::String(bucket));
                m.insert("asset_kind".into(), Value::String(kind.clone()));
                if kind == "cash" {
                    m.insert("ccy".into(), json!(ccy));
                    m.insert("sum_minor".into(), json!(minor));
                } else {
                    m.insert("market".into(), json!(market));
                    m.insert("symbol".into(), json!(symbol));
                    m.insert("sum_qty".into(), json!(qty));
                }
                match typed::<DigestBalance>("ledger_posting", m) {
                    Ok(b) => out.balances.push(b),
                    Err(e) => {
                        return answer(SystemQueryResult::Unavailable, e);
                    }
                }
            }
            for ((batch_id, holder, bucket), qty) in lots {
                match typed::<DigestLot>(
                    "ledger_lot",
                    json!({"batch_id": batch_id, "holder": holder, "bucket": bucket, "qty": qty})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                ) {
                    Ok(l) => out.lots.push(l),
                    Err(e) => {
                        return answer(SystemQueryResult::Unavailable, e);
                    }
                }
            }
            for (txn_uid, (_, state)) in states {
                match typed::<DigestTxnState>(
                    "ledger_event",
                    json!({"txn_uid": txn_uid, "state": state})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                ) {
                    Ok(s) => out.txn_states.push(s),
                    Err(e) => {
                        return answer(SystemQueryResult::Unavailable, e);
                    }
                }
            }
            out
        }
        Err(e) => answer(SystemQueryResult::Unavailable, e),
    }
}

type Sums = (
    BTreeMap<BalanceKey, (i64, i64)>,
    BTreeMap<(String, String, String), i64>,
    BTreeMap<String, (u64, String)>,
    bool,
    String,
);

async fn digest_inner(src: &Sources) -> Result<Sums, String> {
    let mut note = String::new();
    let (mut balances, mut lots, mut states, mut primary_ok) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), false);
    if let Some(p) = &src.primary {
        match primary_sums(p.clone()).await {
            Ok((b, l, s)) => {
                (balances, lots, states, primary_ok) = (b, l, s, true);
            }
            Err(e) => {
                note = format!("the primary database could not be read: {e}");
            }
        }
    }
    let Some(buf) = &src.buffer else {
        return if primary_ok {
            Ok((balances, lots, states, false, note))
        } else {
            Err(if note.is_empty() {
                "the system store cannot be read".into()
            } else {
                note
            })
        };
    };
    let berr = |e: sqlx::Error| format!("the buffer could not be read: {e}");
    // The buffer's postings, lot movements and events the primary does not hold yet.
    let (pt, lt, et) = (
        catalog("ledger_posting"),
        catalog("ledger_lot"),
        catalog("ledger_event"),
    );
    let postings: Vec<Row> = stmt(
        format!("SELECT {} FROM `ledger_posting`", select_list(pt, None)),
        vec![],
    )
    .fetch_all(buf.pool())
    .await
    .map_err(berr)?
    .iter()
    .map(|r| row_json(pt, r, 0))
    .collect::<Result<_, _>>()
    .map_err(berr)?;
    let lot_rows = stmt(
        format!("SELECT {}, p.`holder`, p.`bucket` FROM `ledger_lot` l JOIN `ledger_posting` p ON p.`posting_uid` = l.`posting_uid`", select_list(lt, Some("l"))),
        vec![]
    )
        .fetch_all(buf.pool()).await
        .map_err(berr)?;
    let mut lot_moves = Vec::new();
    for r in &lot_rows {
        let l = row_json(lt, r, 0).map_err(berr)?;
        let n = lt.columns.len();
        lot_moves.push((
            l,
            r.try_get::<String, _>(n).map_err(berr)?,
            r.try_get::<String, _>(n + 1).map_err(berr)?,
        ));
    }
    let events: Vec<Row> = stmt(format!("SELECT {} FROM `ledger_event`", select_list(et, None)), vec![])
        .fetch_all(buf.pool())
        .await
        .map_err(berr)?
        .iter()
        .map(|r| row_json(et, r, 0))
        .collect::<Result<_, _>>()
        .map_err(berr)?;
    let (mut known_postings, mut known_lots) = (BTreeSet::new(), BTreeSet::new());
    if primary_ok {
        let p = src.primary.clone().unwrap_or_else(|| buf.clone());
        let perr = |e: sqlx::Error| format!("the primary database could not be read: {e}");
        known_postings = present(
            p.clone(),
            "ledger_posting",
            "posting_uid",
            postings.iter().map(|r| text(r, "posting_uid").to_string()).collect(),
        )
        .await
        .map_err(perr)?;
        known_lots = present(
            p,
            "ledger_lot",
            "lot_move_uid",
            lot_moves
                .iter()
                .map(|(r, _, _)| text(r, "lot_move_uid").to_string())
                .collect(),
        )
        .await
        .map_err(perr)?;
    }
    for r in postings
        .iter()
        .filter(|r| !known_postings.contains(text(r, "posting_uid")))
    {
        let e = balances.entry(balance_key(r)).or_insert((0, 0));
        e.0 += r.get("delta_minor").and_then(Value::as_i64).unwrap_or(0);
        e.1 += r.get("delta_qty").and_then(Value::as_i64).unwrap_or(0);
    }
    for (l, holder, bucket) in lot_moves
        .iter()
        .filter(|(l, _, _)| !known_lots.contains(text(l, "lot_move_uid")))
    {
        *lots
            .entry((text(l, "batch_id").to_string(), holder.clone(), bucket.clone()))
            .or_insert(0) += int(l, "qty");
    }
    for e in &events {
        let seq = u64::try_from(int(e, "event_seq")).unwrap_or(0);
        let entry = states
            .entry(text(e, "txn_uid").to_string())
            .or_insert((0, String::new()));
        if seq >= entry.0 {
            *entry = (seq, text(e, "state_to").to_string());
        }
    }
    let partial = !primary_ok;
    if partial && note.is_empty() {
        note = "the NAS cannot be read; the totals cover only the buffer".into();
    }
    Ok((balances, lots, states, partial, note))
}

/// Ordering of two state rows of `t` by key (for tests and callers merging pages).
pub fn key_order(t: &Table, a: &Row, b: &Row) -> Ordering {
    match (t.key_of(a), t.key_of(b)) {
        (Ok(x), Ok(y)) => compare_keys(&x, &y),
        _ => Ordering::Equal,
    }
}
