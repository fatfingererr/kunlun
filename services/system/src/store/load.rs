//! Loading the state from kunlun-data after `open`.
//!
//! Every master table and the ledger's transactions and projections (`ledger_txn`,
//! `ledger_txn_state`, `bank_cash`, `bank_lot`, `account_funding`) are read page by page with
//! K12 `system_state` (`limit` = `[store] load_page_rows`, `as_of_seq` = the `head_seq` of the
//! `open`). A transaction still pending is read once more with K12 `system_ledger_txn`: its events
//! say which publication carried it first, and the lot movements of an allocation of shares say
//! which batches are reserved for it. The load succeeds only when
//! every page answers `ok`, `complete = true` and the same `as_of_seq` as the `open`: a page
//! with `complete = false` means kunlun-data cannot read its NAS (it answers from its buffer
//! only), a different `as_of_seq` means the store moved during the load. Either leaves
//! kunlun-system degraded until a later attempt succeeds.
//!
//! The newest directory publication (the `publication_head` the `open` reported) is read with
//! K12 `system_publication` and its three stored pushes, so kunlun-system answers subscribers
//! with it and numbers the next generation after it; the times of the newest full publication
//! and of the newest scheduled or catch-up one (the current risk day) come from the
//! `system_publications` pages, newest first, read until both are found.
//!
//! The baseline of the newest risk day is read with K12 `system_risk_baseline` page by page; a
//! page with `complete = false` fails the load like any table.
//!
//! The tasks are the `task` and `task_account` tables. With `[tasks] enabled`, the newest revision
//! of every task still open or closed within `[tasks] keep_closed_days` (and, after a substantive
//! change, the one before it) is read back with K12 `system_task_revisions`, newest first, until
//! every one is found or the rows are older than the oldest of those tasks.
//!
//! The load also reads back the answers of the writes of the idempotency window from the audit
//! trail (K12 `system_audit`, newest first) so that a request repeated after a restart is still
//! answered with its original result.

use std::collections::BTreeMap;
use std::sync::Arc;

use kunlun_common::data_query::system::{
    AuditPage, AuditQuery, LedgerTxnAnswer, LedgerTxnQuery, PublicationAnswer, PublicationQuery, PublicationsPage,
    PublicationsQuery, RiskBaselinePage, RiskBaselineQuery, SystemQueryResult, SystemStatePage, SystemStateQuery,
    TaskRevisionsPage, TaskRevisionsQuery,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::{DirectoryView, FundingLot, PublishReason};
use kunlun_common::manager::model::{Bucket, Holder, LedgerEventKind, LedgerTxnDetail};
use kunlun_common::position::FundScope;
use kunlun_common::system_store::Row;

use super::idempotency::Idempotency;
use super::link::{DataLink, LinkError};
use super::model::{Account, Assignment, Fund, Funding, User, T_ACCOUNT, T_FUND, T_FUNDING, T_USER, T_USER_FUND};
use super::state::{DirectoryState, State};
use crate::directory::publication::Publication;
use crate::ledger::model::{parse_state, parse_txn, Batch, Cash, Txn, T_BATCH, T_CASH, T_STATE, T_TXN};
use crate::ledger::Ledger;
use crate::risk::baseline::{BaselineRow, Baselines, T_RISK_BASELINE};
use crate::tasks::book::{RevisionMeta, TaskAssignment, TaskBook, TaskHead, T_TASK, T_TASK_ACCOUNT};

/// Tables read by the load, in order.
pub const LOADED_TABLES: [&str; 11] = [
    T_USER,
    T_USER_FUND,
    T_FUND,
    T_ACCOUNT,
    T_FUNDING,
    T_TXN,
    T_STATE,
    T_CASH,
    T_BATCH,
    T_TASK,
    T_TASK_ACCOUNT,
];

/// Rows of one revision page while reading back the newest revisions of the tasks.
const REVISION_PAGE: u32 = 200;

/// Rows of one audit page while reloading answers.
const AUDIT_PAGE: u32 = 200;

/// Why a load did not succeed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    /// kunlun-data did not answer.
    #[error("{0}")]
    Link(#[from] LinkError),
    /// kunlun-data cannot read its complete state (`complete = false`) or cannot answer the query.
    #[error("{0}")]
    Incomplete(String),
    /// The store head moved during the load.
    #[error("the store moved during the load: {table} answered as_of_seq {got}, the open reported {want}")]
    Moved {
        /// Table.
        table: String,
        /// `as_of_seq` of the page.
        got: u64,
        /// `head_seq` of the open.
        want: u64,
    },
    /// A row cannot be read.
    #[error("{0}")]
    Invalid(String),
}

/// What a load read.
#[derive(Debug)]
pub struct Loaded {
    /// The state.
    pub state: State,
    /// Rows read per table.
    pub rows: Vec<(&'static str, usize)>,
}

/// Every row of `table` at `head_seq`.
pub async fn read_table(link: &DataLink, table: &str, head_seq: u64, page_rows: u32) -> Result<Vec<Row>, LoadError> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let q = DataQuery::SystemState(SystemStateQuery {
            request_id: link.query_id(),
            table: table.to_string(),
            cursor: cursor.clone(),
            limit: page_rows,
            as_of_seq: Some(head_seq),
        });
        let page: SystemStatePage = link.query(&q).await?;
        if page.result != SystemQueryResult::Ok {
            return Err(LoadError::Incomplete(format!(
                "{table}: {:?} {}",
                page.result, page.detail
            )));
        }
        if !page.complete {
            return Err(LoadError::Incomplete(format!(
                "{table}: kunlun-data cannot read its complete state (complete = false)"
            )));
        }
        if page.as_of_seq != head_seq {
            return Err(LoadError::Moved {
                table: table.to_string(),
                got: page.as_of_seq,
                want: head_seq,
            });
        }
        out.extend(page.rows);
        match (page.has_more, page.next_cursor) {
            (true, Some(c)) => cursor = Some(c),
            (true, None) => {
                return Err(LoadError::Invalid(format!(
                    "{table}: a page with more rows has no cursor"
                )))
            }
            (false, _) => break,
        }
    }
    Ok(out)
}

fn parse<T>(table: &str, rows: &[Row], f: fn(&Row) -> Result<T, String>) -> Result<Vec<T>, LoadError> {
    rows.iter()
        .map(f)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| LoadError::Invalid(format!("{table}: {e}")))
}

/// Rows of the publication page searched for the newest full publication.
const PUBLICATION_PAGE: u32 = 200;
/// Most publication pages read for the newest full and scheduled ones.
const PUBLICATION_PAGES: usize = 50;

/// The newest publication (`publication_head`) and the time of the newest full one.
pub async fn load_directory(link: &DataLink, publication_head: u64) -> Result<DirectoryState, LoadError> {
    if publication_head == 0 {
        return Ok(DirectoryState::default());
    }
    let q = DataQuery::SystemPublication(PublicationQuery {
        request_id: link.query_id(),
        generation: publication_head,
        views: DirectoryView::ALL.to_vec(),
    });
    let answer: PublicationAnswer = link.query(&q).await?;
    if answer.result != SystemQueryResult::Ok {
        return Err(LoadError::Incomplete(format!(
            "publication {publication_head}: {:?} {}",
            answer.result, answer.detail
        )));
    }
    let row = answer
        .publication
        .ok_or_else(|| LoadError::Invalid(format!("publication {publication_head} answered without its row")))?;
    let last = Publication::from_stored(&row, answer.pushes).map_err(LoadError::Invalid)?;
    let full = |r: PublishReason| {
        matches!(
            r,
            PublishReason::Scheduled | PublishReason::CatchUp | PublishReason::Manual
        )
    };
    let daily = |r: PublishReason| matches!(r, PublishReason::Scheduled | PublishReason::CatchUp);
    let mut last_full_us = last.is_full().then(|| last.published_us());
    let mut last_daily_us = daily(last.reason()).then(|| last.published_us());
    let mut cursor = None;
    for _ in 0..PUBLICATION_PAGES {
        if last_full_us.is_some() && last_daily_us.is_some() {
            break;
        }
        let q = DataQuery::SystemPublications(PublicationsQuery {
            request_id: link.query_id(),
            cursor,
            limit: PUBLICATION_PAGE,
        });
        let page: PublicationsPage = link.query(&q).await?;
        if page.result != SystemQueryResult::Ok {
            return Err(LoadError::Incomplete(format!(
                "{}: {:?} {}",
                crate::directory::publication::T_PUBLICATION,
                page.result,
                page.detail
            )));
        }
        let newest = |want: &dyn Fn(PublishReason) -> bool| {
            page.rows
                .iter()
                .filter(|r| want(r.reason))
                .map(|r| r.published_us)
                .max()
        };
        last_full_us = last_full_us.max(newest(&full));
        last_daily_us = last_daily_us.max(newest(&daily));
        match (page.has_more, page.next_cursor) {
            (true, Some(c)) => cursor = Some(c),
            _ => break,
        }
    }
    Ok(DirectoryState::new(publication_head, Some(Arc::new(last)), last_full_us).with_last_daily(last_daily_us))
}

/// The baseline of the newest risk day kunlun-data holds.
pub async fn load_baselines(link: &DataLink, page_rows: u32) -> Result<Baselines, LoadError> {
    let mut rows = Vec::new();
    let mut cursor = None;
    let mut day = None;
    loop {
        let q = DataQuery::SystemRiskBaseline(RiskBaselineQuery {
            request_id: link.query_id(),
            day,
            cursor,
            limit: page_rows,
        });
        let page: RiskBaselinePage = link.query(&q).await?;
        if page.result != SystemQueryResult::Ok {
            return Err(LoadError::Incomplete(format!(
                "{T_RISK_BASELINE}: {:?} {}",
                page.result, page.detail
            )));
        }
        if !page.complete {
            return Err(LoadError::Incomplete(format!(
                "{T_RISK_BASELINE}: kunlun-data cannot read its complete state (complete = false)"
            )));
        }
        day = day.or(page.day);
        for r in &page.rows {
            rows.push(BaselineRow::from_row(r).map_err(LoadError::Invalid)?);
        }
        match (page.has_more, page.next_cursor) {
            (true, Some(c)) => cursor = Some(c),
            (true, None) => {
                return Err(LoadError::Invalid(format!(
                    "{T_RISK_BASELINE}: a page with more rows has no cursor"
                )))
            }
            (false, _) => break,
        }
    }
    Ok(Baselines::from_rows(rows))
}

/// Reads back the newest revision of every task of `book` still open or closed at or after
/// `since_us` (with the revision before it after a substantive change); returns how many were
/// found. A task whose revision is not found keeps what its `task` row tells.
pub async fn load_task_revisions(link: &DataLink, book: &mut TaskBook, since_us: i64) -> Result<usize, LoadError> {
    use kunlun_common::manager::model::TaskRevisionRow;
    use kunlun_common::task::TaskState;
    let wanted: BTreeMap<u64, (u32, i64)> = book
        .iter()
        .filter(|t| t.head.state == TaskState::Open || t.head.closed_us.is_none_or(|c| c >= since_us))
        .map(|t| (t.head.task_id, (t.head.rev, t.head.created_us)))
        .collect();
    let Some(floor) = wanted.values().map(|(_, c)| *c).min() else {
        return Ok(0);
    };
    let mut found: BTreeMap<(u64, u32), TaskRevisionRow> = BTreeMap::new();
    let complete = |found: &BTreeMap<(u64, u32), TaskRevisionRow>| {
        wanted.iter().all(|(id, (rev, _))| match found.get(&(*id, *rev)) {
            Some(r) if r.substantive && *rev > 1 => found.contains_key(&(*id, rev - 1)),
            Some(_) => true,
            None => false,
        })
    };
    let mut cursor = None;
    loop {
        let mut q = TaskRevisionsQuery::new(link.query_id(), FundScope::All);
        q.cursor = cursor;
        q.limit = REVISION_PAGE;
        let page: TaskRevisionsPage = link.query(&DataQuery::SystemTaskRevisions(q)).await?;
        if page.result != SystemQueryResult::Ok {
            return Err(LoadError::Incomplete(format!(
                "task_revision: {:?} {}",
                page.result, page.detail
            )));
        }
        let oldest = page.rows.last().map(|r| r.created_us);
        for r in page.rows {
            if let Some((rev, _)) = wanted.get(&r.task_id) {
                if r.rev == *rev || r.rev + 1 == *rev {
                    found.insert((r.task_id, r.rev), r);
                }
            }
        }
        if complete(&found) || oldest.is_none_or(|o| o < floor) || !page.has_more {
            break;
        }
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let mut n = 0;
    for (id, (rev, _)) in &wanted {
        if let Some(row) = found.get(&(*id, *rev)) {
            book.set_meta(
                *id,
                RevisionMeta::of_row(row, rev.checked_sub(1).and_then(|p| found.get(&(*id, p)))),
            );
            n += 1;
        }
    }
    Ok(n)
}

/// Loads the state at `head_seq` with the newest publication (`publication_head`); with
/// `task_keep_us`, the newest revisions of the tasks closed within that window are read back.
pub async fn load_state(
    link: &DataLink,
    head_seq: u64,
    publication_head: u64,
    page_rows: u32,
    task_keep_us: Option<i64>,
) -> Result<Loaded, LoadError> {
    let mut rows = Vec::new();
    let users = read_table(link, T_USER, head_seq, page_rows).await?;
    let assignments = read_table(link, T_USER_FUND, head_seq, page_rows).await?;
    let funds = read_table(link, T_FUND, head_seq, page_rows).await?;
    let accounts = read_table(link, T_ACCOUNT, head_seq, page_rows).await?;
    let funding = read_table(link, T_FUNDING, head_seq, page_rows).await?;
    let txns = read_table(link, T_TXN, head_seq, page_rows).await?;
    let states = read_table(link, T_STATE, head_seq, page_rows).await?;
    let cash = read_table(link, T_CASH, head_seq, page_rows).await?;
    let batches = read_table(link, T_BATCH, head_seq, page_rows).await?;
    let task_rows = read_table(link, T_TASK, head_seq, page_rows).await?;
    let assignment_rows = read_table(link, T_TASK_ACCOUNT, head_seq, page_rows).await?;
    for (t, r) in [
        (T_USER, &users),
        (T_USER_FUND, &assignments),
        (T_FUND, &funds),
        (T_ACCOUNT, &accounts),
        (T_FUNDING, &funding),
        (T_TXN, &txns),
        (T_STATE, &states),
        (T_CASH, &cash),
        (T_BATCH, &batches),
        (T_TASK, &task_rows),
        (T_TASK_ACCOUNT, &assignment_rows),
    ] {
        rows.push((t, r.len()));
    }
    let state = State::from_parts(
        parse(T_USER, &users, User::from_row)?,
        parse(T_USER_FUND, &assignments, Assignment::from_row)?,
        parse(T_FUND, &funds, Fund::from_row)?,
        parse(T_ACCOUNT, &accounts, Account::from_row)?,
        Vec::new(),
        head_seq,
    );
    let mut txns = Ledger::txns_of(parse(T_TXN, &txns, parse_txn)?, parse(T_STATE, &states, parse_state)?)
        .map_err(LoadError::Invalid)?;
    for t in txns.iter_mut().filter(|t| t.is_pending()) {
        complete_pending(link, t).await?;
    }
    let ledger = Ledger::from_parts(
        txns,
        parse(T_CASH, &cash, Cash::from_row)?,
        parse(T_BATCH, &batches, Batch::from_row)?,
        parse(T_FUNDING, &funding, Funding::from_row)?,
    );
    let directory = load_directory(link, publication_head).await?;
    let baselines = load_baselines(link, page_rows).await?;
    rows.push((T_RISK_BASELINE, baselines.rows().count()));
    let mut tasks = TaskBook::from_records(
        parse(T_TASK, &task_rows, TaskHead::from_row)?,
        parse(T_TASK_ACCOUNT, &assignment_rows, TaskAssignment::from_row)?,
    )
    .map_err(LoadError::Invalid)?;
    if let Some(keep) = task_keep_us {
        let n = load_task_revisions(link, &mut tasks, crate::store::actor::now_us().saturating_sub(keep)).await?;
        rows.push(("task_revision", n));
    }
    Ok(Loaded {
        state: state
            .with_ledger(ledger)
            .with_directory(directory)
            .with_risk(baselines)
            .with_tasks(tasks),
        rows,
    })
}

/// What a pending transaction's publication needs from its stored rows: the first publication
/// that carried it and, for an allocation of shares, the batches reserved for it.
async fn complete_pending(link: &DataLink, t: &mut Txn) -> Result<(), LoadError> {
    let q = DataQuery::SystemLedgerTxn(LedgerTxnQuery {
        request_id: link.query_id(),
        txn_uid: t.row.txn_uid.clone(),
        funds: FundScope::All,
    });
    let answer: LedgerTxnAnswer = link.query(&q).await?;
    if answer.result != SystemQueryResult::Ok {
        return Err(LoadError::Incomplete(format!(
            "ledger transaction {}: {:?} {}",
            t.row.txn_uid, answer.result, answer.detail
        )));
    }
    let detail = answer.txn.ok_or_else(|| {
        LoadError::Invalid(format!(
            "ledger transaction {} answered without its rows",
            t.row.txn_uid
        ))
    })?;
    let (first, lots) = pending_parts(&detail);
    t.first_generation = first;
    t.lots = lots;
    Ok(())
}

/// The first publication that carried a transaction, and the batches its reservation moved to
/// the reserved bucket (in lot order).
pub fn pending_parts(detail: &LedgerTxnDetail) -> (Option<u64>, Vec<FundingLot>) {
    let first = detail
        .events
        .iter()
        .filter(|e| e.event_kind == LedgerEventKind::Published)
        .filter_map(|e| e.generation)
        .min();
    let reserve: Vec<&str> = detail
        .events
        .iter()
        .filter(|e| e.event_kind == LedgerEventKind::Reserved)
        .map(|e| e.event_uid.as_str())
        .collect();
    let postings: Vec<&str> = detail
        .postings
        .iter()
        .filter(|p| {
            reserve.contains(&p.event_uid.as_str())
                && p.bucket == Bucket::Reserved
                && matches!(p.holder, Holder::Bank(_))
        })
        .map(|p| p.posting_uid.as_str())
        .collect();
    let mut moves: Vec<_> = detail
        .lots
        .iter()
        .filter(|l| postings.contains(&l.posting_uid.as_str()))
        .collect();
    moves.sort_by_key(|l| l.lot_seq);
    let lots = moves
        .into_iter()
        .enumerate()
        .map(|(i, l)| FundingLot {
            batch_id: l.batch_id.clone(),
            n: u32::try_from(i + 1).unwrap_or(u32::MAX),
            qty: l.qty,
            px: l.px.clone(),
            fee: l.fee.clone(),
            tax: l.tax.clone(),
            origin_day: l.origin_day,
        })
        .collect();
    (first, lots)
}

/// Reads back the answers of the writes since `from_us` into `idem`; returns how many.
pub async fn restore_answers(link: &DataLink, from_us: i64, idem: &mut Idempotency) -> Result<usize, LoadError> {
    let mut found = Vec::new();
    let mut cursor = None;
    loop {
        let q = DataQuery::SystemAudit(AuditQuery {
            request_id: link.query_id(),
            funds: FundScope::All,
            actor: None,
            op: None,
            from_us: Some(from_us),
            to_us: None,
            cursor,
            limit: AUDIT_PAGE,
        });
        let page: AuditPage = link.query(&q).await?;
        if page.result != SystemQueryResult::Ok {
            return Err(LoadError::Incomplete(format!(
                "audit_log: {:?} {}",
                page.result, page.detail
            )));
        }
        for row in page.rows {
            let (Some(user), Some(rid)) = (row.actor_user_id, row.request_id.clone()) else {
                continue;
            };
            if let Some(reply) = row.detail.as_ref().and_then(|d| d.get("reply")) {
                found.push((user, rid, row.op.clone(), reply.clone(), row.ts_us));
            }
        }
        match (page.has_more, page.next_cursor) {
            (true, Some(c)) => cursor = Some(c),
            _ => break,
        }
    }
    // Pages come newest first; the cache keeps its entries oldest first.
    let n = found.len();
    for (user, rid, op, reply, at) in found.into_iter().rev() {
        idem.restore(user, &rid, &op, reply, at);
    }
    Ok(n)
}
