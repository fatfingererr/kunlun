//! `bank.get`, `bank.adjust`, `bank.reverse` (admin), `transfer.allocate`,
//! `transfer.recall`, `transfer.cancel`, `transfer.list`, `ledger.list`, `ledger.get`.
//!
//! | Operation | Who | Effect |
//! |---|---|---|
//! | `bank.get` | the fund's users | the bank from memory: cash per currency, batches with shares |
//! | `bank.adjust` | admin | `fund` (shares need a cost) or `defund` (`zeroing`: everything free), at once |
//! | `bank.reverse` | admin | a `reverse` transaction with the opposite postings of a `fund` or `defund` |
//! | `transfer.allocate` / `transfer.recall` | the fund's users | pending until a publication is applied ([`crate::ledger`]); shares at their `cost_basis`, kept as `basis_px` and carried by the `funding` view |
//! | `transfer.cancel` | the fund's users | a pending transfer no publication carried yet (E5101 otherwise) |
//! | `transfer.list` | the fund's users | transfers from memory, newest first, a transfer of shares with its cost basis (`txn.basis_px`) and, once applied, its bank transfer PnL (`state.transfer_pnl`); cursor = `txn_seq` |
//! | `ledger.list` / `ledger.get` | the fund's users | K12 `system_ledger_events` / `system_ledger_txn`, always limited to the user's funds |
//!
//! A request the bank's free balance cannot cover is still written, as a transaction with a
//! `request_rejected` event, and answered E5100; a repeated `request_id` is answered E5100 again.
//! E5102 (`recall_exceeds_available`) is the code clients show for a `transfer.state` event of a
//! recall in state `partial` or `rejected`, with the event's `reason_code`
//! (`insufficient_recallable_cash`, `insufficient_sellable_qty`, `open_orders`).

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::data_query::system::{
    LedgerEventsPage, LedgerEventsQuery, LedgerTxnAnswer, LedgerTxnQuery, SystemQueryResult,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::model::{AssetKind, FundStatus, LedgerTxnDetail, TransferKind, TransferState};
use kunlun_common::manager::ops::{
    AdjustKind, BankAdjust, BankKey, BankReverse, LedgerList, Page, TransferAllocate, TransferCancel, TransferList,
    TransferRecall, TransferResult, TxnKey,
};
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::position::FundScope;
use tracing::warn;

use super::{invalid, not_found, read, write, Principal};
use crate::ledger::ops::{self, Requested};
use crate::ledger::{LedgerSettings, Post, Posted};
use crate::manager::ManagerContext;
use crate::store::{Audit, Caller, Change, Done, LinkError, Notice, PrepareFn, Prepared, State};

/// The write of a ledger operation: the projections, the ledger rows, one audit row, the
/// transfer's view as the result, a `transfer.state` notice per changed transaction.
pub fn ledger_prepared(
    posted: Posted,
    op: &str,
    fund: &str,
    uid: &str,
    state_after: impl FnOnce(&crate::ledger::LedgerDelta) -> Option<TransferResult>,
) -> Result<Prepared, ManagerError> {
    let result = state_after(&posted.delta)
        .ok_or_else(|| ManagerError::from_code(9000, format!("transaction {uid} is missing from its own write")))?;
    let audit = Audit::new(op, format!("txn:{uid}")).fund(fund).after(&result.transfer);
    let mut p = Prepared::new(vec![Change::Ledger(Box::new(posted.delta))], audit, &result);
    p.inserts = posted.inserts;
    p.txn_uid = Some(uid.to_string());
    p.notices = posted.events.into_iter().map(Notice::Transfer).collect();
    Ok(p)
}

/// The result of transaction `uid` from the changes of its write.
fn result_of(uid: &str) -> impl FnOnce(&crate::ledger::LedgerDelta) -> Option<TransferResult> + '_ {
    move |d| {
        d.txns
            .iter()
            .find(|t| t.row.txn_uid == uid)
            .map(|t| TransferResult { transfer: t.view() })
    }
}

/// E5100 for a written request the bank could not cover (also when it is answered again).
pub fn refused_to_error(done: Done) -> Result<Done, ManagerError> {
    // The answer of a request is its state when it was written: `rejected` only by
    // `request_rejected`.
    if done.result["transfer"]["state"]["state"] == serde_json::json!("rejected") {
        let uid = done.result["transfer"]["txn"]["txn_uid"].as_str().unwrap_or("");
        return Err(ManagerError::new(
            ManagerErrorCode::InsufficientBankBalance,
            format!("the bank's free balance does not cover the request; it is recorded as transaction {uid} (request_rejected)")
        ));
    }
    Ok(done)
}

fn active_fund(state: &State, code: &str) -> Result<(), ManagerError> {
    let b = state.fund(code).ok_or_else(|| not_found(format!("fund {code}")))?;
    if b.status != FundStatus::Active {
        return Err(invalid("fund_closed", format!("fund {code} is closed")));
    }
    Ok(())
}

fn open_account(state: &State, full: &FullAccount) -> Result<(), ManagerError> {
    let a = state
        .account(full)
        .ok_or_else(|| not_found(format!("account {full}")))?;
    if a.status == AccountStatus::Closed {
        return Err(invalid("account_closed", format!("account {full} is closed")));
    }
    active_fund(state, &a.fund_code)
}

/// `bank.get`.
pub fn get(ctx: &ManagerContext, p: &Principal, x: &BankKey) -> Result<Done, ManagerError> {
    p.require_fund(&x.fund_code)?;
    let state = ctx.store.read();
    if state.fund(&x.fund_code).is_none() {
        return Err(not_found(format!("fund {}", x.fund_code)));
    }
    read(state.ledger().bank_view(&x.fund_code, state.head_seq()))
}

/// The write of `bank.adjust` by `caller` (`key` = the call's `request_id`).
pub fn adjust_prepare(caller: Caller, key: String, settings: LedgerSettings, x: BankAdjust) -> PrepareFn {
    Box::new(move |state, w| {
        active_fund(state, &x.fund_code)?;
        let origin = settings.origin_day(w.now_us);
        let mut post = Post::new(state.ledger(), w);
        let uid = match x.kind {
            AdjustKind::Fund => {
                let qty = x.amount_minor.or(x.qty).unwrap_or(0);
                ops::fund(
                    &mut post,
                    &caller,
                    key,
                    &x.fund_code,
                    &x.asset,
                    qty,
                    x.cost.as_ref(),
                    origin,
                    &x.reason,
                )?
            }
            AdjustKind::Defund => ops::defund(
                &mut post,
                &caller,
                key,
                &x.fund_code,
                &x.asset,
                x.amount_minor.or(x.qty),
                x.zeroing,
                &x.reason,
            )?
            .uid()
            .to_string(),
        };
        let posted = post.finish()?;
        ledger_prepared(posted, "bank.adjust", &x.fund_code, &uid, result_of(&uid))
    })
}

/// `bank.adjust` (admin): `fund` or `defund` at once.
pub async fn adjust(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: BankAdjust,
) -> Result<Done, ManagerError> {
    p.require_admin("bank.adjust")?;
    let prepare = adjust_prepare(p.caller(), rid.clone().unwrap_or_default(), ctx.ledger.clone(), x);
    refused_to_error(write(ctx, p, rid, "bank.adjust", prepare).await?)
}

/// The write of `bank.reverse` by `caller`; `detail` holds the stored rows of a defund of
/// shares.
pub fn reverse_prepare(caller: Caller, key: String, x: BankReverse, detail: Option<LedgerTxnDetail>) -> PrepareFn {
    Box::new(move |state, w| {
        let fund = state
            .ledger()
            .txn(&x.txn_uid)
            .map(|t| t.row.fund_code.clone())
            .ok_or_else(|| not_found(format!("transaction {}", x.txn_uid)))?;
        let mut post = Post::new(state.ledger(), w);
        let uid = ops::reverse(&mut post, &caller, key, &x.txn_uid, detail.as_ref(), &x.reason)?
            .uid()
            .to_string();
        let posted = post.finish()?;
        ledger_prepared(posted, "bank.reverse", &fund, &uid, result_of(&uid))
    })
}

/// `bank.reverse` (admin): the opposite postings of a `fund` or `defund`.
pub async fn reverse(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: BankReverse,
) -> Result<Done, ManagerError> {
    p.require_admin("bank.reverse")?;
    let needs_lots = {
        let state = ctx.store.read();
        let t = state
            .ledger()
            .txn(&x.txn_uid)
            .ok_or_else(|| not_found(format!("transaction {}", x.txn_uid)))?;
        t.kind() == TransferKind::Defund && t.row.asset.kind() == AssetKind::Stock
    };
    // The movements of a defund of shares are read back to give every batch its shares back.
    let detail = if needs_lots {
        Some(txn_detail(ctx, &x.txn_uid, FundScope::All).await?)
    } else {
        None
    };
    let prepare = reverse_prepare(p.caller(), rid.clone().unwrap_or_default(), x, detail);
    refused_to_error(write(ctx, p, rid, "bank.reverse", prepare).await?)
}

/// The write of `transfer.allocate` by `caller`.
pub fn allocate_prepare(caller: Caller, key: String, x: TransferAllocate) -> PrepareFn {
    Box::new(move |state, w| {
        open_account(state, &x.full_account)?;
        let qty = x.amount_minor.or(x.qty).unwrap_or(0);
        let mut post = Post::new(state.ledger(), w);
        let r: Requested = ops::allocate(
            &mut post,
            &caller,
            key,
            x.full_account,
            &x.asset,
            qty,
            x.cost_basis.as_deref(),
            &x.reason,
        )?;
        let uid = r.uid().to_string();
        let posted = post.finish()?;
        ledger_prepared(
            posted,
            "transfer.allocate",
            x.full_account.fund_str(),
            &uid,
            result_of(&uid),
        )
    })
}

/// `transfer.allocate`: bank → account, pending until a publication is applied.
pub async fn allocate(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: TransferAllocate,
) -> Result<Done, ManagerError> {
    p.require_fund(x.full_account.fund_str())?;
    let prepare = allocate_prepare(p.caller(), rid.clone().unwrap_or_default(), x);
    refused_to_error(write(ctx, p, rid, "transfer.allocate", prepare).await?)
}

/// The write of `transfer.recall` by `caller`.
pub fn recall_prepare(caller: Caller, key: String, x: TransferRecall) -> PrepareFn {
    Box::new(move |state, w| {
        open_account(state, &x.full_account)?;
        let mut post = Post::new(state.ledger(), w);
        let uid = ops::recall(
            &mut post,
            &caller,
            key,
            x.full_account,
            &x.asset,
            x.amount_minor.or(x.qty),
            x.zeroing,
            x.partial_policy,
            x.cost_basis.as_deref(),
            &x.reason,
        )?;
        let posted = post.finish()?;
        ledger_prepared(
            posted,
            "transfer.recall",
            x.full_account.fund_str(),
            &uid,
            result_of(&uid),
        )
    })
}

/// `transfer.recall`: account → bank, decided by position at the next publication.
pub async fn recall(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: TransferRecall,
) -> Result<Done, ManagerError> {
    p.require_fund(x.full_account.fund_str())?;
    let prepare = recall_prepare(p.caller(), rid.clone().unwrap_or_default(), x);
    write(ctx, p, rid, "transfer.recall", prepare).await
}

/// The write of `transfer.cancel` by `caller`.
pub fn cancel_prepare(caller: Caller, x: TransferCancel) -> PrepareFn {
    Box::new(move |state, w| {
        let fund = state
            .ledger()
            .txn(&x.txn_uid)
            .map(|t| t.row.fund_code.clone())
            .ok_or_else(|| not_found(format!("transaction {}", x.txn_uid)))?;
        let mut post = Post::new(state.ledger(), w);
        ops::cancel(&mut post, &caller, &x.txn_uid, &x.reason)?;
        let posted = post.finish()?;
        ledger_prepared(posted, "transfer.cancel", &fund, &x.txn_uid, result_of(&x.txn_uid))
    })
}

/// `transfer.cancel`: a pending transfer no publication carried yet.
pub async fn cancel(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: TransferCancel,
) -> Result<Done, ManagerError> {
    let fund = ctx
        .store
        .read()
        .ledger()
        .txn(&x.txn_uid)
        .map(|t| t.row.fund_code.clone())
        .ok_or_else(|| not_found(format!("transaction {}", x.txn_uid)))?;
    p.require_fund(&fund)?;
    let prepare = cancel_prepare(p.caller(), x);
    write(ctx, p, rid, "transfer.cancel", prepare).await
}

/// `transfer.list`: transfers of the user's funds from memory, newest first.
pub fn list(ctx: &ManagerContext, p: &Principal, x: &TransferList) -> Result<Done, ManagerError> {
    if let Some(b) = &x.fund {
        p.require_fund(b)?;
    }
    if let Some(a) = &x.account {
        p.require_fund(a.fund_str())?;
    }
    let cursor = match x.paging.cursor.as_deref() {
        Some(c) => Some(
            c.parse::<u64>()
                .map_err(|_| invalid("cursor", format!("cursor {c:?} is not a txn_seq")))?,
        ),
        None => None,
    };
    let limit = x.paging.effective_limit() as usize;
    let state = ctx.store.read();
    let mut items = Vec::with_capacity(limit);
    let mut has_more = false;
    let rows = state
        .ledger()
        .txns()
        .rev()
        .filter(|t| cursor.is_none_or(|c| t.row.txn_seq < c))
        .filter(|t| p.allows(&t.row.fund_code))
        .filter(|t| x.fund.as_deref().is_none_or(|b| t.row.fund_code == b))
        .filter(|t| x.account.is_none_or(|a| t.account() == Some(a)))
        .filter(|t| x.kind.is_none_or(|k| t.kind() == k))
        .filter(|t| x.state.is_none_or(|s| t.state.state == s));
    let mut last = None;
    for t in rows {
        if items.len() == limit {
            has_more = true;
            break;
        }
        last = Some(t.row.txn_seq);
        items.push(t.view());
    }
    read(Page {
        items,
        next_cursor: if has_more { last.map(|s| s.to_string()) } else { None },
        has_more,
    })
}

fn unavailable(ctx: &ManagerContext, what: &str, e: LinkError) -> ManagerError {
    warn!("system.manager: {what}.unavailable err=\"{e}\"");
    ctx.store.unavailable_error()
}

/// One transaction with every row from kunlun-data, inside `funds`.
async fn txn_detail(ctx: &ManagerContext, uid: &str, funds: FundScope) -> Result<LedgerTxnDetail, ManagerError> {
    let link = ctx.store.link();
    let q = LedgerTxnQuery {
        request_id: link.query_id(),
        txn_uid: uid.to_string(),
        funds,
    };
    let answer: LedgerTxnAnswer = link
        .query(&DataQuery::SystemLedgerTxn(q))
        .await
        .map_err(|e| unavailable(ctx, "ledger", e))?;
    match answer.result {
        SystemQueryResult::Ok => answer.txn.ok_or_else(|| not_found(format!("transaction {uid}"))),
        SystemQueryResult::NotFound => Err(not_found(format!("transaction {uid}"))),
        SystemQueryResult::Invalid => Err(invalid("query", answer.detail)),
        SystemQueryResult::Unavailable => Err(ctx.store.unavailable_error()),
    }
}

/// `ledger.list`: K12 `system_ledger_events` within the user's funds, newest first.
pub async fn ledger_list(ctx: &ManagerContext, p: &Principal, x: &LedgerList) -> Result<Done, ManagerError> {
    let funds = match &x.fund {
        Some(b) => {
            p.require_fund(b)?;
            FundScope::Only(vec![b.clone()])
        }
        None => p.scope(),
    };
    if let Some(a) = &x.account {
        p.require_fund(a.fund_str())?;
    }
    let cursor = match x.paging.cursor.as_deref() {
        Some(c) => Some(
            c.parse::<u64>()
                .map_err(|_| invalid("cursor", format!("cursor {c:?} is not an event_seq")))?,
        ),
        None => None,
    };
    let link = ctx.store.link();
    let mut q = LedgerEventsQuery::new(link.query_id(), funds);
    q.account = x.account;
    q.txn_kind = x.kind;
    q.state = x.state;
    q.asset_kind = x.asset_kind;
    q.ccy = x.ccy;
    q.symbol = x.symbol.clone();
    q.from_us = x.from_us;
    q.to_us = x.to_us;
    q.actor = x.actor;
    q.generation = x.generation;
    q.cursor = cursor;
    q.limit = x.paging.effective_limit();
    let page: LedgerEventsPage = link
        .query(&DataQuery::SystemLedgerEvents(q))
        .await
        .map_err(|e| unavailable(ctx, "ledger", e))?;
    match page.result {
        SystemQueryResult::Ok | SystemQueryResult::NotFound => {}
        SystemQueryResult::Invalid => return Err(invalid("query", page.detail)),
        SystemQueryResult::Unavailable => return Err(ctx.store.unavailable_error()),
    }
    read(Page {
        items: page.rows,
        next_cursor: page.next_cursor.map(|c| c.to_string()),
        has_more: page.has_more,
    })
}

/// `ledger.get`: K12 `system_ledger_txn` within the user's funds (outside them it does not
/// exist, E9002).
pub async fn ledger_get(ctx: &ManagerContext, p: &Principal, x: &TxnKey) -> Result<Done, ManagerError> {
    read(txn_detail(ctx, &x.txn_uid, p.scope()).await?)
}

/// Whether `state` lets `full` close: no transfer of it pending, and every asset with a net
/// allocation taken back by a zeroing recall that took effect after the asset's last
/// allocation (position then held nothing more of it that could be taken back).
pub fn close_refusal(state: &State, full: &FullAccount) -> Option<String> {
    let ledger = state.ledger();
    let mine: Vec<_> = ledger.txns().filter(|t| t.account() == Some(*full)).collect();
    if let Some(t) = mine.iter().find(|t| t.is_pending()) {
        return Some(format!("transfer {} of account {full} is still pending", t.uid()));
    }
    let mut open = Vec::new();
    for f in ledger.funding_of(full).into_iter().filter(|f| f.is_open()) {
        let key = f.asset_key();
        let same = |t: &&&crate::ledger::model::Txn| crate::ledger::model::asset_key(&t.row.asset) == key;
        let last_allocation = mine
            .iter()
            .filter(same)
            .filter(|t| t.kind() == TransferKind::Allocate && t.state.state == TransferState::Effective)
            .map(|t| t.row.txn_seq)
            .max();
        let cleared = mine.iter().filter(same).any(|t| {
            t.kind() == TransferKind::Recall
                && t.row.zeroing
                && t.state.state == TransferState::Effective
                && last_allocation.is_none_or(|a| t.row.txn_seq > a)
        });
        if !cleared {
            open.push(key);
        }
    }
    (!open.is_empty()).then(|| format!("account {full} still holds allocated {}; recall it first (a zeroing recall takes back everything recallable)", open.join(", ")))
}
