//! What every transaction kind and every transition writes (Appendix D §D.2.3 of the design).
//!
//! | Transition | Event | Postings | Lot movements |
//! |---|---|---|---|
//! | `fund` cash | `executed` | `EXT.ext −X`, `W.free +X` | — |
//! | `fund` shares | `executed` | `EXT.ext −Q`, `W.free +Q` | new batch `B-{txn_seq}` `+Q @px` |
//! | `defund` (zeroing: everything free) | `executed` | `W.free −X`, `EXT.ext +X` | shares: first-in first-out `−q` per batch |
//! | a request the bank cannot cover | `request_rejected` (`cut` = requested) | — | — |
//! | `allocate` → pending | `reserved` | `W.free −X`, `W.reserved +X` | shares: batches `free → reserved` |
//! | `recall` → pending | `accepted` | — | — |
//! | publication | `published` (state unchanged) | — | — |
//! | `allocate` cancelled | `cancelled` | `W.reserved −X`, `W.free +X` | batches back |
//! | `allocate` applied | `applied`; shares at a cost basis with `transfer_pnl` = basis × X − the cost of the batches that left | `W.reserved −X`, `A.net_funded +X` | batches `W.reserved → A.net_funded` at their cost |
//! | `allocate` refused by position | `apply_rejected` | `W.reserved −X`, `W.free +X` | batches back |
//! | `recall` cancelled | `cancelled` | — | — |
//! | `recall` applied (Y) | `applied`; shares at a cost basis with `transfer_pnl` = 0 | `A.net_funded −Y`, `W.free +Y` | position's lots `A −q` at their cost; at a cost basis `W.free +Y` into the new batch `ACQ-{txn_seq}-1` at the basis, without one `W.free +q` per lot |
//! | `recall` applied in part (Z) | `applied_partial` (`cut` = Y − Z), `transfer_pnl` as for Y | `A.net_funded −Z`, `W.free +Z` | the same for Z |
//! | `recall` refused by position | `apply_rejected` (`cut` = Y) | — | — |
//! | `reverse` | new transaction `executed`; the corrected one `reversed_by` | the opposite postings | the opposite movements |
//!
//! Shares leaving a batch take their part of the batch's fee and tax (`floor(fee × q / shares)`
//! to the cent, all of it with the last shares).
//!
//! Shares move between the bank and an account at the transfer's cost basis (`basis_px`: a price
//! per share without fee or tax). An allocation takes them out of the bank's batches at the
//! batches' cost, and the account books them at the basis; the difference, basis × shares minus
//! the cost of the batches that left (price × shares plus their part of the batch fee and tax),
//! is the bank's transfer PnL, written on the `applied` event (`transfer_pnl`) and kept on the
//! transaction's state. A recall brings the shares position took back into one new batch
//! `ACQ-{txn_seq}-1` at the basis, without fee or tax, acquired on the trading day it takes
//! effect ([`super::LedgerSettings::trading_day`]) and never back into the batches they came
//! from; its `transfer_pnl` is 0, the account realizing the difference to the cost of its lots.
//! The account side of a recall's movements lists position's lots at their own cost, under the
//! batch of the bank they came from (or the new batch).
//!
//! A transfer of shares stored without a cost basis moves at the original cost: the allocation's
//! `transfer_pnl` is `null`; a lot a recall returns from a batch of the bank goes back into that
//! batch with the fee and tax position reports for it, and any other lot becomes the batch
//! `ACQ-{txn_seq}-{n}` (`n` = its place in the answer), so the cost of its shares makes the round
//! trip exactly.

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::{FundingLot, FundingTransfer, TxnOutcome, TxnResult};
use kunlun_common::manager::model::{
    Asset, AssetKind, Bucket, CostLot, EventSource, Holder, LedgerEventKind, LedgerTxnDetail, PartialPolicy,
    TransferKind, TransferState,
};
use kunlun_common::manager::ops::check_transfer_cost_basis;
use kunlun_common::manager::{CostBasisReason, ManagerError, ManagerErrorCode};
use kunlun_common::position::Amount;

use super::model::{Batch, Txn};
use super::post::{Ev, NewTxn, Post};
use crate::store::Caller;

/// Decimal places of the cost currency of A-shares (CNY): fees and taxes are whole cents.
pub const COST_DP: u8 = 2;

/// The outcome of a request that may be refused for want of balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requested {
    /// Written and in effect (or pending).
    Done(String),
    /// Recorded as `request_rejected`; the request is answered E5100.
    Refused(String, String),
}

impl Requested {
    /// The transaction.
    pub fn uid(&self) -> &str {
        match self {
            Requested::Done(u) | Requested::Refused(u, _) => u,
        }
    }
}

fn invalid(reason: &str, msg: impl Into<String>) -> ManagerError {
    ManagerError::from_code(4005, msg).with_reason(reason)
}

fn internal(msg: impl Into<String>) -> ManagerError {
    ManagerError::from_code(9000, msg)
}

fn bank(fund: &str) -> Result<Holder, ManagerError> {
    Holder::bank(fund).map_err(|e| invalid("fund_code", e))
}

/// The cost of injected shares: positive price, fee and tax in whole cents.
pub fn parse_cost(c: &CostLot) -> Result<(Amount, Amount, Amount), ManagerError> {
    let parse = |field: &str, s: &str| {
        s.parse::<Amount>()
            .map_err(|e| invalid("cost", format!("cost.{field} {s:?}: {e}")))
    };
    let px = parse("px", &c.px)?;
    let fee = parse("fee", &c.fee)?;
    let tax = parse("tax", &c.tax)?;
    if !px.is_positive() {
        return Err(invalid("cost", "cost.px must be greater than 0"));
    }
    for (name, v) in [("fee", fee), ("tax", tax)] {
        if v.is_negative() || !v.is_multiple_of_unit(COST_DP) {
            return Err(invalid("cost", format!("cost.{name} {v} must be whole cents")));
        }
    }
    Ok((px, fee, tax))
}

/// The cost basis of an allocation or a recall of `asset`: required for shares, absent for cash,
/// a decimal above 0 with at most four decimal places (E4005 with a [`CostBasisReason`]
/// otherwise).
pub fn parse_basis(asset: &Asset, cost_basis: Option<&str>) -> Result<Option<Amount>, ManagerError> {
    check_transfer_cost_basis(asset, cost_basis).map_err(|e| e.to_error())?;
    cost_basis
        .map(|s| {
            s.parse::<Amount>().map_err(|e| {
                invalid(
                    CostBasisReason::CostBasisInvalid.as_str(),
                    format!("cost_basis {s:?}: {e}"),
                )
            })
        })
        .transpose()
}

/// The part of a batch's fee and tax that `qty` of its shares take with them.
fn share_of(b: &Batch, qty: i64) -> (Amount, Amount) {
    let total = b.total();
    if qty >= total || total <= 0 {
        return (b.fee, b.tax);
    }
    let part = |a: Amount| a.mul_div_floor(qty, total).unwrap_or(Amount::ZERO).floor_to(COST_DP);
    (part(b.fee), part(b.tax))
}

/// Shares of one batch taken first-in first-out.
#[derive(Debug, Clone)]
struct Take {
    batch_id: String,
    qty: i64,
    px: Amount,
    fee: Amount,
    tax: Amount,
    origin_day: u32,
}

/// `qty` free shares of `symbol` in the bank of `fund`, oldest batches first; `None` when
/// the bank has fewer.
fn take_free(post: &Post, fund: &str, symbol: &str, qty: i64) -> Option<Vec<Take>> {
    let mut left = qty;
    let mut out = Vec::new();
    for b in post.batches_fifo(fund, symbol) {
        if left == 0 {
            break;
        }
        if b.free <= 0 {
            continue;
        }
        let q = left.min(b.free);
        let (fee, tax) = share_of(&b, q);
        out.push(Take {
            batch_id: b.batch_id.clone(),
            qty: q,
            px: b.px,
            fee,
            tax,
            origin_day: b.origin_day,
        });
        left -= q;
    }
    (left == 0).then_some(out)
}

/// Free shares of `symbol` in the bank of `fund`.
fn free_shares(post: &Post, fund: &str, symbol: &str) -> i64 {
    post.batches_fifo(fund, symbol).iter().map(|b| b.free.max(0)).sum()
}

/// The free balance of `asset` in the bank of `fund`.
pub fn free_balance(post: &Post, fund: &str, asset: &Asset) -> i64 {
    match asset {
        Asset::Cash { ccy } => post.cash(fund, *ccy).free,
        Asset::Stock { symbol, .. } => free_shares(post, fund, symbol),
    }
}

/// Records a request the bank cannot cover: the transaction with `request_rejected`.
fn refuse(post: &mut Post, uid: String, caller: &Caller, requested: Option<i64>, why: String) -> Requested {
    let ev = Ev::new(
        LedgerEventKind::RequestRejected,
        TransferState::Rejected,
        EventSource::ManagerApp,
    )
    .by(caller)
    .cut(requested)
    .reason(Some("insufficient_bank_balance".into()), Some(why.clone()));
    post.event(&uid, ev);
    Requested::Refused(uid, why)
}

/// `fund`: `qty` of `asset` (minor units or shares) from outside into the free bank of
/// `fund`, at once; shares form the new batch `B-{txn_seq}` at `cost` (acquired on
/// `cost.origin_day`, else `origin_default`).
#[allow(clippy::too_many_arguments)]
pub fn fund(
    post: &mut Post,
    caller: &Caller,
    request_id: String,
    fund: &str,
    asset: &Asset,
    qty: i64,
    cost: Option<&CostLot>,
    origin_default: u32,
    reason: &str,
) -> Result<String, ManagerError> {
    let w = bank(fund)?;
    let parsed = match (asset.kind(), cost) {
        (AssetKind::Stock, Some(c)) => Some(parse_cost(c)?),
        (AssetKind::Stock, None) => return Err(invalid("cost", "cost is required when shares are injected")),
        (AssetKind::Cash, _) => None,
    };
    let t = NewTxn {
        kind: TransferKind::Fund,
        zeroing: false,
        fund: fund.to_string(),
        from: Holder::Ext,
        to: w,
        asset: asset.clone(),
        requested: Some(qty),
        cost: parsed,
        basis: None,
        partial_policy: None,
        request_id,
        reason: reason.to_string(),
        reverses: None,
    };
    let uid = post.create(t, caller);
    let txn_seq = post.txn(&uid).map_or(0, |t| t.row.txn_seq);
    let ev = post.event(
        &uid,
        Ev::new(
            LedgerEventKind::Executed,
            TransferState::Effective,
            EventSource::ManagerApp,
        )
        .by(caller)
        .applied(Some(qty)),
    );
    post.post(&ev, &uid, Holder::Ext, Bucket::Ext, asset, -qty);
    let p = post.post(&ev, &uid, w, Bucket::Free, asset, qty);
    if let (Asset::Stock { market, symbol }, Some((px, fee, tax))) = (asset, parsed) {
        let origin = cost.and_then(|c| c.origin_day).unwrap_or(origin_default);
        let batch_id = format!("B-{txn_seq}");
        post.put_batch(Batch {
            fund_code: fund.to_string(),
            batch_id: batch_id.clone(),
            market: *market,
            symbol: symbol.clone(),
            free: 0,
            reserved: 0,
            px,
            fee,
            tax,
            origin_day: origin,
            updated_us: 0,
        });
        post.lot(&p, fund, &batch_id, qty, px, fee, tax, origin);
    }
    Ok(uid)
}

/// `defund`: `qty` (or, zeroing, everything free) of `asset` from the free bank of `fund` to
/// outside, at once; shares leave first-in first-out. Refused (E5100) beyond the free balance.
#[allow(clippy::too_many_arguments)]
pub fn defund(
    post: &mut Post,
    caller: &Caller,
    request_id: String,
    fund: &str,
    asset: &Asset,
    qty: Option<i64>,
    zeroing: bool,
    reason: &str,
) -> Result<Requested, ManagerError> {
    let w = bank(fund)?;
    let free = free_balance(post, fund, asset);
    let t = NewTxn {
        kind: TransferKind::Defund,
        zeroing,
        fund: fund.to_string(),
        from: w,
        to: Holder::Ext,
        asset: asset.clone(),
        requested: if zeroing { None } else { qty },
        cost: None,
        basis: None,
        partial_policy: None,
        request_id,
        reason: reason.to_string(),
        reverses: None,
    };
    let uid = post.create(t, caller);
    let x = if zeroing { free } else { qty.unwrap_or(0) };
    if x <= 0 || x > free {
        let why = format!(
            "bank {fund} has {free} free, the request needs {}",
            if zeroing {
                "everything free".to_string()
            } else {
                x.to_string()
            }
        );
        return Ok(refuse(post, uid, caller, qty, why));
    }
    let takes = match asset {
        Asset::Stock { symbol, .. } => {
            Some(take_free(post, fund, symbol, x).ok_or_else(|| internal("the free shares changed while defunding"))?)
        }
        Asset::Cash { .. } => None,
    };
    let ev = post.event(
        &uid,
        Ev::new(
            LedgerEventKind::Executed,
            TransferState::Effective,
            EventSource::ManagerApp,
        )
        .by(caller)
        .applied(Some(x)),
    );
    let p = post.post(&ev, &uid, w, Bucket::Free, asset, -x);
    post.post(&ev, &uid, Holder::Ext, Bucket::Ext, asset, x);
    for take in takes.unwrap_or_default() {
        post.lot(
            &p,
            fund,
            &take.batch_id,
            -take.qty,
            take.px,
            take.fee,
            take.tax,
            take.origin_day,
        );
        if let Some(b) = post.batch_mut(fund, &take.batch_id) {
            b.fee -= take.fee;
            b.tax -= take.tax;
        }
    }
    Ok(Requested::Done(uid))
}

/// `allocate`: `qty` of `asset` from the free bank of the account's fund to `account`,
/// pending until a publication is applied; the quantity is reserved now. Shares name their
/// `cost_basis` ([`parse_basis`]; E4005 otherwise, nothing written), kept as the transaction's
/// `basis_px`. Refused (E5100) beyond the free balance.
#[allow(clippy::too_many_arguments)]
pub fn allocate(
    post: &mut Post,
    caller: &Caller,
    request_id: String,
    account: FullAccount,
    asset: &Asset,
    qty: i64,
    cost_basis: Option<&str>,
    reason: &str,
) -> Result<Requested, ManagerError> {
    let fund = account.fund_str().to_string();
    let w = bank(&fund)?;
    let basis = parse_basis(asset, cost_basis)?;
    let free = free_balance(post, &fund, asset);
    let t = NewTxn {
        kind: TransferKind::Allocate,
        zeroing: false,
        fund: fund.clone(),
        from: w,
        to: Holder::Account(account),
        asset: asset.clone(),
        requested: Some(qty),
        cost: None,
        basis,
        partial_policy: None,
        request_id,
        reason: reason.to_string(),
        reverses: None,
    };
    let uid = post.create(t, caller);
    if qty <= 0 || qty > free {
        let why = format!("bank {fund} has {free} free, the allocation needs {qty}");
        return Ok(refuse(post, uid, caller, Some(qty), why));
    }
    let takes = match asset {
        Asset::Stock { symbol, .. } => Some(
            take_free(post, &fund, symbol, qty).ok_or_else(|| internal("the free shares changed while allocating"))?,
        ),
        Asset::Cash { .. } => None,
    };
    let ev = post.event(
        &uid,
        Ev::new(
            LedgerEventKind::Reserved,
            TransferState::Pending,
            EventSource::ManagerApp,
        )
        .by(caller),
    );
    let pf = post.post(&ev, &uid, w, Bucket::Free, asset, -qty);
    let pr = post.post(&ev, &uid, w, Bucket::Reserved, asset, qty);
    if let Some(takes) = takes {
        for t in &takes {
            post.lot(&pf, &fund, &t.batch_id, -t.qty, t.px, t.fee, t.tax, t.origin_day);
        }
        for t in &takes {
            post.lot(&pr, &fund, &t.batch_id, t.qty, t.px, t.fee, t.tax, t.origin_day);
        }
        let lots: Vec<FundingLot> = takes
            .iter()
            .enumerate()
            .map(|(i, t)| FundingLot {
                batch_id: t.batch_id.clone(),
                n: u32::try_from(i + 1).unwrap_or(u32::MAX),
                qty: t.qty,
                px: super::model::dec(t.px),
                fee: super::model::dec(t.fee),
                tax: super::model::dec(t.tax),
                origin_day: t.origin_day,
            })
            .collect();
        post.update_txn(&uid, |t| t.lots = lots);
    }
    Ok(Requested::Done(uid))
}

/// `recall`: `qty` (or, zeroing, everything recallable) of `asset` from `account` back to the
/// bank of its fund, pending until a publication is applied; position decides at that time
/// how much can be taken back. Shares name their `cost_basis` ([`parse_basis`]; E4005
/// otherwise, nothing written), kept as the transaction's `basis_px`.
#[allow(clippy::too_many_arguments)]
pub fn recall(
    post: &mut Post,
    caller: &Caller,
    request_id: String,
    account: FullAccount,
    asset: &Asset,
    qty: Option<i64>,
    zeroing: bool,
    policy: PartialPolicy,
    cost_basis: Option<&str>,
    reason: &str,
) -> Result<String, ManagerError> {
    let fund = account.fund_str().to_string();
    let w = bank(&fund)?;
    let basis = parse_basis(asset, cost_basis)?;
    let requested = if zeroing { None } else { qty };
    let t = NewTxn {
        kind: TransferKind::Recall,
        zeroing,
        fund: fund.clone(),
        from: Holder::Account(account),
        to: w,
        asset: asset.clone(),
        requested,
        cost: None,
        basis,
        partial_policy: Some(policy),
        request_id,
        reason: reason.to_string(),
        reverses: None,
    };
    let uid = post.create(t, caller);
    post.event(
        &uid,
        Ev::new(
            LedgerEventKind::Accepted,
            TransferState::Pending,
            EventSource::ManagerApp,
        )
        .by(caller),
    );
    if let (Asset::Cash { ccy }, Some(x)) = (asset, requested) {
        post.cash_mut(&fund, *ccy).recalling += x;
    }
    Ok(uid)
}

/// Moves the reserved batches of allocation `t` back to free under the postings `reserved`
/// (negative) and `free` (positive).
fn unreserve_lots(post: &mut Post, t: &Txn, reserved: &str, free: &str) {
    let fund = t.row.fund_code.clone();
    for l in &t.lots {
        let (px, fee, tax) = lot_amounts(l);
        post.lot(reserved, &fund, &l.batch_id, -l.qty, px, fee, tax, l.origin_day);
    }
    for l in &t.lots {
        let (px, fee, tax) = lot_amounts(l);
        post.lot(free, &fund, &l.batch_id, l.qty, px, fee, tax, l.origin_day);
    }
}

fn lot_amounts(l: &FundingLot) -> (Amount, Amount, Amount) {
    let p = |s: &str| s.parse::<Amount>().unwrap_or(Amount::ZERO);
    (p(&l.px), p(&l.fee), p(&l.tax))
}

/// `transfer.cancel`: a pending allocation or recall that no publication has carried yet.
/// E5101 otherwise.
pub fn cancel(post: &mut Post, caller: &Caller, uid: &str, reason: &str) -> Result<(), ManagerError> {
    let t = post
        .txn(uid)
        .cloned()
        .ok_or_else(|| ManagerError::from_code(9002, format!("transaction {uid} does not exist")))?;
    if !matches!(t.kind(), TransferKind::Allocate | TransferKind::Recall) {
        return Err(ManagerError::new(
            ManagerErrorCode::TransferNotCancellable,
            format!("transaction {uid} is a {:?}, which takes effect at once", t.kind()),
        ));
    }
    if !t.is_pending() {
        return Err(ManagerError::new(
            ManagerErrorCode::TransferNotCancellable,
            format!("transaction {uid} is {:?}, no longer pending", t.state.state),
        ));
    }
    if t.is_published() {
        return Err(ManagerError::new(
            ManagerErrorCode::TransferNotCancellable,
            format!(
                "transaction {uid} went out with publication {}; position decides it",
                t.state.generation.unwrap_or(0)
            ),
        ));
    }
    let ev = Ev::new(
        LedgerEventKind::Cancelled,
        TransferState::Cancelled,
        EventSource::ManagerApp,
    )
    .by(caller)
    .reason(None, (!reason.is_empty()).then(|| reason.to_string()));
    let e = post.event(uid, ev);
    let fund = t.row.fund_code.clone();
    let w = bank(&fund)?;
    match t.kind() {
        TransferKind::Allocate => {
            let x = t.requested().unwrap_or(0);
            let pr = post.post(&e, uid, w, Bucket::Reserved, &t.row.asset, -x);
            let pf = post.post(&e, uid, w, Bucket::Free, &t.row.asset, x);
            unreserve_lots(post, &t, &pr, &pf);
        }
        _ => {
            if let (Asset::Cash { ccy }, Some(x)) = (&t.row.asset, t.row.req_amount_minor) {
                post.cash_mut(&fund, *ccy).recalling -= x;
            }
        }
    }
    Ok(())
}

/// `bank.reverse`: corrects the `fund` or `defund` `original` with the opposite postings (and
/// lot movements, from its stored rows `detail`). Refused (E5100) when the bank no longer has
/// the shares or cash to give back.
pub fn reverse(
    post: &mut Post,
    caller: &Caller,
    request_id: String,
    original: &str,
    detail: Option<&LedgerTxnDetail>,
    reason: &str,
) -> Result<Requested, ManagerError> {
    let o = post
        .txn(original)
        .cloned()
        .ok_or_else(|| ManagerError::from_code(9002, format!("transaction {original} does not exist")))?;
    if !matches!(o.kind(), TransferKind::Fund | TransferKind::Defund) || o.state.state != TransferState::Effective {
        return Err(invalid(
            "not_reversible",
            format!(
                "only an effective fund or defund can be reversed; {original} is a {:?} in state {:?}",
                o.kind(),
                o.state.state
            ),
        ));
    }
    if let Some(by) = &o.reversed_by {
        return Err(invalid(
            "already_reversed",
            format!("transaction {original} was reversed by {by}"),
        ));
    }
    let fund = o.row.fund_code.clone();
    let w = bank(&fund)?;
    let asset = o.row.asset.clone();
    let x = o.state.applied_amount_minor.or(o.state.applied_qty).unwrap_or(0);
    let t = NewTxn {
        kind: TransferKind::Reverse,
        zeroing: false,
        fund: fund.clone(),
        from: o.row.to_holder,
        to: o.row.from_holder,
        asset: asset.clone(),
        requested: Some(x),
        cost: None,
        basis: None,
        partial_policy: None,
        request_id,
        reason: reason.to_string(),
        reverses: Some(original.to_string()),
    };
    let uid = post.create(t, caller);
    match (o.kind(), &asset) {
        (TransferKind::Fund, Asset::Cash { ccy }) => {
            let free = post.cash(&fund, *ccy).free;
            if free < x {
                return Ok(refuse(
                    post,
                    uid,
                    caller,
                    Some(x),
                    format!("bank {fund} has {free} free, the reversal takes back {x}"),
                ));
            }
            let e = post.event(
                &uid,
                Ev::new(
                    LedgerEventKind::Executed,
                    TransferState::Effective,
                    EventSource::ManagerApp,
                )
                .by(caller)
                .applied(Some(x)),
            );
            post.post(&e, &uid, w, Bucket::Free, &asset, -x);
            post.post(&e, &uid, Holder::Ext, Bucket::Ext, &asset, x);
        }
        (TransferKind::Fund, Asset::Stock { .. }) => {
            let batch_id = format!("B-{}", o.row.txn_seq);
            let b = post
                .batch(&fund, &batch_id)
                .ok_or_else(|| internal(format!("batch {batch_id} of {fund} is missing")))?;
            if b.free < x {
                return Ok(refuse(
                    post,
                    uid,
                    caller,
                    Some(x),
                    format!(
                        "batch {batch_id} has {} free shares, the reversal takes back {x}",
                        b.free
                    ),
                ));
            }
            let (fee, tax) = share_of(&b, x);
            let e = post.event(
                &uid,
                Ev::new(
                    LedgerEventKind::Executed,
                    TransferState::Effective,
                    EventSource::ManagerApp,
                )
                .by(caller)
                .applied(Some(x)),
            );
            let p = post.post(&e, &uid, w, Bucket::Free, &asset, -x);
            post.post(&e, &uid, Holder::Ext, Bucket::Ext, &asset, x);
            post.lot(&p, &fund, &batch_id, -x, b.px, fee, tax, b.origin_day);
            if let Some(b) = post.batch_mut(&fund, &batch_id) {
                b.fee -= fee;
                b.tax -= tax;
            }
        }
        (_, Asset::Cash { .. }) => {
            let e = post.event(
                &uid,
                Ev::new(
                    LedgerEventKind::Executed,
                    TransferState::Effective,
                    EventSource::ManagerApp,
                )
                .by(caller)
                .applied(Some(x)),
            );
            post.post(&e, &uid, Holder::Ext, Bucket::Ext, &asset, -x);
            post.post(&e, &uid, w, Bucket::Free, &asset, x);
        }
        (_, Asset::Stock { .. }) => {
            // The defund's movements out of the bank, given back batch by batch.
            let detail =
                detail.ok_or_else(|| internal(format!("the lot movements of {original} are needed to reverse it")))?;
            let out_postings: Vec<&str> = detail
                .postings
                .iter()
                .filter(|p| matches!(p.holder, Holder::Bank(_)) && p.bucket == Bucket::Free)
                .map(|p| p.posting_uid.as_str())
                .collect();
            let moves: Vec<_> = detail
                .lots
                .iter()
                .filter(|l| out_postings.contains(&l.posting_uid.as_str()) && l.qty < 0)
                .collect();
            if moves.iter().map(|l| -l.qty).sum::<i64>() != x {
                return Err(internal(format!(
                    "the stored lot movements of {original} do not add up to its {x} shares"
                )));
            }
            let e = post.event(
                &uid,
                Ev::new(
                    LedgerEventKind::Executed,
                    TransferState::Effective,
                    EventSource::ManagerApp,
                )
                .by(caller)
                .applied(Some(x)),
            );
            post.post(&e, &uid, Holder::Ext, Bucket::Ext, &asset, -x);
            let p = post.post(&e, &uid, w, Bucket::Free, &asset, x);
            for l in moves {
                let parse = |s: &str| s.parse::<Amount>().unwrap_or(Amount::ZERO);
                let (px, fee, tax) = (parse(&l.px), parse(&l.fee), parse(&l.tax));
                if post.batch(&fund, &l.batch_id).is_none() {
                    return Err(internal(format!("batch {} of {fund} is missing", l.batch_id)));
                }
                post.lot(&p, &fund, &l.batch_id, -l.qty, px, fee, tax, l.origin_day);
                if let Some(b) = post.batch_mut(&fund, &l.batch_id) {
                    b.fee += fee;
                    b.tax += tax;
                }
            }
        }
    }
    let ev = Ev::new(
        LedgerEventKind::ReversedBy,
        TransferState::Effective,
        EventSource::ManagerApp,
    )
    .by(caller)
    .reason(None, Some(format!("reversed by {uid}")))
    .consumer(uid.clone());
    post.event(original, ev);
    let by = uid.clone();
    post.update_txn(original, |t| t.reversed_by = Some(by));
    Ok(Requested::Done(uid))
}

/// The `funding` entry of pending transaction `t` carried by `generation`: a transfer of shares
/// carries its cost basis (`basis_px`) when it has one.
fn funding_entry(t: &Txn, generation: u64) -> Option<FundingTransfer> {
    let account = t.account()?;
    let cash = t.row.asset.kind() == AssetKind::Cash;
    Some(FundingTransfer {
        txn_uid: t.row.txn_uid.clone(),
        txn_seq: t.row.txn_seq,
        kind: t.row.kind,
        full_account: account,
        asset: t.row.asset.clone(),
        amount_minor: if cash { t.requested() } else { None },
        qty: if cash { None } else { t.requested() },
        zeroing: t.row.zeroing,
        partial_policy: t.row.partial_policy.unwrap_or_default(),
        lots: t.lots.clone(),
        requested_us: t.row.created_us,
        first_generation: t.first_generation.unwrap_or(generation),
        cost_basis: if cash { None } else { t.row.basis_px.clone() },
    })
}

/// The `funding` view of publication `generation`: the pending allocations and recalls in
/// `uids`, each with a `published` event.
fn carry(
    post: &mut Post,
    generation: u64,
    uids: Vec<String>,
    source: EventSource,
    actor: Option<&Caller>,
) -> Vec<FundingTransfer> {
    let mut out = Vec::new();
    for uid in uids {
        let mut ev = Ev::new(LedgerEventKind::Published, TransferState::Pending, source).generation(generation);
        if let Some(c) = actor {
            ev = ev.by(c);
        }
        post.event(&uid, ev);
        if let Some(entry) = post.txn(&uid).and_then(|t| funding_entry(t, generation)) {
            out.push(entry);
        }
    }
    out
}

/// The `funding` view of a full publication `generation`: every pending allocation and recall
/// (share transfers only when `with_shares`, i.e. before the cutoff), with `published` events.
pub fn publish(
    post: &mut Post,
    generation: u64,
    with_shares: bool,
    source: EventSource,
    actor: Option<&Caller>,
) -> Vec<FundingTransfer> {
    let uids: Vec<String> = post
        .ledger()
        .pending()
        .filter(|t| t.account().is_some())
        .filter(|t| with_shares || t.row.asset.kind() == AssetKind::Cash)
        .map(|t| t.row.txn_uid.clone())
        .collect();
    carry(post, generation, uids, source, actor)
}

/// The `funding` view of a security publication `generation`: the transfers of `base` still
/// pending (nothing new: new transfers wait for a full publication).
pub fn republish(post: &mut Post, generation: u64, base: &[FundingTransfer]) -> Vec<FundingTransfer> {
    let uids: Vec<String> = base
        .iter()
        .filter(|f| post.ledger().txn(&f.txn_uid).is_some_and(Txn::is_pending))
        .map(|f| f.txn_uid.clone())
        .collect();
    carry(post, generation, uids, EventSource::System, None)
}

/// Applies position's answers about the transfers of publication `generation` (`consumer`) on
/// trading day `day` (`YYYYMMDD`, [`super::LedgerSettings::trading_day`] of the write): every
/// pending transaction a publication carried gets its outcome; answers about transactions
/// already decided are repeats and change nothing. Returns notes about answers that could not be
/// used.
pub fn apply_results(post: &mut Post, generation: u64, consumer: &str, results: &[TxnResult], day: u32) -> Vec<String> {
    let mut notes = Vec::new();
    for r in results {
        let Some(t) = post.txn(&r.txn_uid).cloned() else {
            notes.push(format!("{}: no such transaction", r.txn_uid));
            continue;
        };
        if !t.is_pending() {
            continue;
        }
        if !t.is_published() {
            notes.push(format!("{}: answered before any publication carried it", r.txn_uid));
            continue;
        }
        let reference = format!("{consumer}:{generation}");
        let outcome = match t.kind() {
            TransferKind::Allocate => apply_allocation(post, &t, r, generation, reference),
            TransferKind::Recall => apply_recall(post, &t, r, generation, reference, day),
            other => Err(format!("a {other:?} is never published")),
        };
        if let Err(why) = outcome {
            notes.push(format!("{}: {why}", r.txn_uid));
        }
    }
    notes
}

fn answered(r: &TxnResult, cash: bool) -> Option<i64> {
    if cash {
        r.applied_amount_minor
    } else {
        r.applied_qty
    }
}

/// The cost of the shares of `lots`: price × shares plus fee and tax.
fn lots_cost(lots: &[FundingLot]) -> Amount {
    lots.iter()
        .map(|l| {
            let (px, fee, tax) = lot_amounts(l);
            px.saturating_mul_qty(l.qty) + fee + tax
        })
        .sum()
}

/// The bank transfer PnL of allocation `t` once applied: for shares at a cost basis, the basis ×
/// the shares minus the cost of the batches reserved for it (price × shares plus their part of
/// the batch fee and tax); `None` for cash and for shares without a cost basis.
pub fn allocation_transfer_pnl(t: &Txn) -> Result<Option<Amount>, String> {
    let Some(basis) = t.basis()? else {
        return Ok(None);
    };
    let shares = t.requested().unwrap_or(0);
    Ok(Some(basis.saturating_mul_qty(shares) - lots_cost(&t.lots)))
}

fn apply_allocation(post: &mut Post, t: &Txn, r: &TxnResult, generation: u64, reference: String) -> Result<(), String> {
    let uid = t.uid().to_string();
    let fund = t.row.fund_code.clone();
    let w = Holder::bank(&fund)?;
    let asset = t.row.asset.clone();
    let x = t.requested().unwrap_or(0);
    let cash = asset.kind() == AssetKind::Cash;
    if r.outcome == TxnOutcome::Applied {
        if answered(r, cash).is_some_and(|a| a != x) {
            return Err(format!(
                "an allocation of {x} answered applied with {:?}",
                answered(r, cash)
            ));
        }
        let account = t.account().ok_or("an allocation without an account")?;
        let pnl = allocation_transfer_pnl(t)?;
        let ev = Ev::new(
            LedgerEventKind::Applied,
            TransferState::Effective,
            EventSource::Position,
        )
        .generation(generation)
        .applied(Some(x))
        .consumer(reference)
        .transfer_pnl(pnl);
        let e = post.event(&uid, ev);
        let pr = post.post(&e, &uid, w, Bucket::Reserved, &asset, -x);
        let pa = post.post(&e, &uid, Holder::Account(account), Bucket::NetFunded, &asset, x);
        for l in &t.lots {
            let (px, fee, tax) = lot_amounts(l);
            post.lot(&pr, &fund, &l.batch_id, -l.qty, px, fee, tax, l.origin_day);
            if let Some(b) = post.batch_mut(&fund, &l.batch_id) {
                b.fee -= fee;
                b.tax -= tax;
            }
        }
        for l in &t.lots {
            let (px, fee, tax) = lot_amounts(l);
            post.lot(&pa, &fund, &l.batch_id, l.qty, px, fee, tax, l.origin_day);
        }
        return Ok(());
    }
    // Refused by position (an allocation is never applied in part): back to the free bank.
    let ev = Ev::new(
        LedgerEventKind::ApplyRejected,
        TransferState::Rejected,
        EventSource::Position,
    )
    .generation(generation)
    .cut(Some(x))
    .reason(r.reason_code.clone().or_else(|| Some("apply_rejected".into())), None)
    .consumer(reference);
    let e = post.event(&uid, ev);
    let pr = post.post(&e, &uid, w, Bucket::Reserved, &asset, -x);
    let pf = post.post(&e, &uid, w, Bucket::Free, &asset, x);
    unreserve_lots(post, t, &pr, &pf);
    Ok(())
}

/// One lot of a recall's answer: its batch on the account side, shares, cost and origin day.
type Returned = (String, i64, Amount, Amount, Amount, u32);

/// The lots of a recall's answer `r` of `symbol` in the bank of `fund` at their own cost, each
/// under the batch of the bank it came from (with that batch's acquisition day), else under
/// `other` (with the day position opened it).
fn returned_lots(post: &Post, fund: &str, symbol: &str, r: &TxnResult, other: &str) -> Result<Vec<Returned>, String> {
    let mut out = Vec::with_capacity(r.lots.len());
    for l in &r.lots {
        let parse = |s: &str| {
            s.parse::<Amount>()
                .map_err(|e| format!("lot {} {s:?}: {e}", l.open_exec_id))
        };
        let (px, fee, tax) = (parse(&l.px)?, parse(&l.fee)?, parse(&l.tax)?);
        let known = l
            .batch_id
            .as_deref()
            .and_then(|b| post.batch(fund, b))
            .filter(|b| b.symbol == symbol);
        let (batch_id, origin) = match known {
            Some(b) => (b.batch_id, b.origin_day),
            None => (other.to_string(), l.open_day),
        };
        out.push((batch_id, l.qty, px, fee, tax, origin));
    }
    Ok(out)
}

fn apply_recall(
    post: &mut Post,
    t: &Txn,
    r: &TxnResult,
    generation: u64,
    reference: String,
    day: u32,
) -> Result<(), String> {
    let uid = t.uid().to_string();
    let fund = t.row.fund_code.clone();
    let w = Holder::bank(&fund)?;
    let asset = t.row.asset.clone();
    let cash = asset.kind() == AssetKind::Cash;
    let requested = t.requested();
    let account = t.account().ok_or("a recall without an account")?;
    let basis = t.basis()?;
    let applied = if r.outcome == TxnOutcome::ApplyRejected {
        0
    } else {
        answered(r, cash).unwrap_or(0)
    };
    if applied < 0 || requested.is_some_and(|q| applied > q) {
        return Err(format!("a recall of {requested:?} answered with {applied}"));
    }
    if !cash && applied > 0 && r.lots.iter().map(|l| l.qty).sum::<i64>() != applied {
        return Err(format!(
            "the lots of a recall of {applied} shares add up to {}",
            r.lots.iter().map(|l| l.qty).sum::<i64>()
        ));
    }
    if !cash && r.lots.iter().any(|l| l.qty <= 0) {
        return Err("a recall answered a lot without shares".into());
    }
    let release = |post: &mut Post| {
        if let (Asset::Cash { ccy }, Some(x)) = (&asset, t.row.req_amount_minor) {
            post.cash_mut(&fund, *ccy).recalling -= x;
        }
    };
    if applied == 0 {
        let ev = Ev::new(
            LedgerEventKind::ApplyRejected,
            TransferState::Rejected,
            EventSource::Position,
        )
        .generation(generation)
        .cut(requested)
        .reason(r.reason_code.clone().or_else(|| Some("apply_rejected".into())), None)
        .consumer(reference);
        post.event(&uid, ev);
        release(post);
        return Ok(());
    }
    let partial = r.outcome == TxnOutcome::AppliedPartial || requested.is_some_and(|q| applied < q);
    let ev = if partial {
        let cut = requested
            .map(|q| q - applied)
            .or(if cash { r.cut_amount_minor } else { r.cut_qty });
        Ev::new(
            LedgerEventKind::AppliedPartial,
            TransferState::Partial,
            EventSource::Position,
        )
        .generation(generation)
        .applied(Some(applied))
        .cut(cut)
        .reason(r.reason_code.clone(), None)
    } else {
        Ev::new(
            LedgerEventKind::Applied,
            TransferState::Effective,
            EventSource::Position,
        )
        .generation(generation)
        .applied(Some(applied))
    };
    // Shares at a cost basis come back at that basis: the bank neither gains nor gives up.
    let e = post.event(&uid, ev.consumer(reference).transfer_pnl(basis.map(|_| Amount::ZERO)));
    let pa = post.post(&e, &uid, Holder::Account(account), Bucket::NetFunded, &asset, -applied);
    let pw = post.post(&e, &uid, w, Bucket::Free, &asset, applied);
    release(post);
    let Asset::Stock { market, symbol } = &asset else {
        return Ok(());
    };
    let txn_seq = t.row.txn_seq;
    let new_batch = |post: &mut Post, batch_id: &str, px: Amount, origin_day: u32| {
        if post.batch(&fund, batch_id).is_none() {
            post.put_batch(Batch {
                fund_code: fund.clone(),
                batch_id: batch_id.to_string(),
                market: *market,
                symbol: symbol.clone(),
                free: 0,
                reserved: 0,
                px,
                fee: Amount::ZERO,
                tax: Amount::ZERO,
                origin_day,
                updated_us: 0,
            });
        }
    };
    if let Some(basis) = basis {
        // Every share into one new batch at the basis, acquired on the day the recall takes
        // effect; the account side keeps position's lots at their own cost.
        let acq = format!("ACQ-{txn_seq}-1");
        let lots = returned_lots(post, &fund, symbol, r, &acq)?;
        new_batch(post, &acq, basis, day);
        for (b, q, px, fee, tax, origin) in &lots {
            post.lot(&pa, &fund, b, -q, *px, *fee, *tax, *origin);
        }
        post.lot(&pw, &fund, &acq, applied, basis, Amount::ZERO, Amount::ZERO, day);
        return Ok(());
    }
    // Without a cost basis: every lot back into the batch it came from, any other into a batch of
    // its own at its cost.
    let mut moves: Vec<Returned> = Vec::with_capacity(r.lots.len());
    for (i, l) in r.lots.iter().enumerate() {
        let parse = |s: &str| {
            s.parse::<Amount>()
                .map_err(|e| format!("lot {} {s:?}: {e}", l.open_exec_id))
        };
        let (px, fee, tax) = (parse(&l.px)?, parse(&l.fee)?, parse(&l.tax)?);
        let known = l
            .batch_id
            .as_deref()
            .filter(|b| post.batch(&fund, b).is_some_and(|x| x.symbol == *symbol));
        let batch_id = match known {
            Some(b) => b.to_string(),
            None => {
                let id = format!("ACQ-{txn_seq}-{}", i + 1);
                new_batch(post, &id, px, l.open_day);
                id
            }
        };
        let origin = post.batch(&fund, &batch_id).map_or(l.open_day, |b| b.origin_day);
        moves.push((batch_id, l.qty, px, fee, tax, origin));
    }
    for (b, q, px, fee, tax, origin) in &moves {
        post.lot(&pa, &fund, b, -q, *px, *fee, *tax, *origin);
    }
    for (b, q, px, fee, tax, origin) in &moves {
        post.lot(&pw, &fund, b, *q, *px, *fee, *tax, *origin);
        if let Some(batch) = post.batch_mut(&fund, b) {
            batch.fee += *fee;
            batch.tax += *tax;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kunlun_common::directory::{DirectoryPush, PublicationHeader, PublishReason, ViewData};
    use kunlun_common::manager::model::Role;
    use kunlun_common::market::Market;
    use kunlun_common::position::Ccy;
    use kunlun_system_schema::{table, RowOp};
    use serde_json::{json, Value};

    use super::super::book::{Ledger, LedgerDelta};
    use super::super::model::Cash;
    use super::super::testkit::caller;
    use super::*;
    use crate::store::WriteCtx;

    fn account() -> FullAccount {
        "B0010000001".parse().unwrap()
    }

    fn mgr() -> Caller {
        caller(2, "mgr01", Role::Manager)
    }

    /// The bank of `B001`: CNY 10,000,000.00 and 3,000,000 shares of 600519 at 1500 (batch B-1).
    fn ledger() -> Ledger {
        let cash = Cash {
            fund_code: "B001".into(),
            ccy: Ccy::CNY,
            free: 1_000_000_000,
            reserved: 0,
            recalling: 0,
            updated_us: 1,
        };
        let batch = Batch {
            fund_code: "B001".into(),
            batch_id: "B-1".into(),
            market: Market::CnA,
            symbol: "600519".into(),
            free: 3_000_000,
            reserved: 0,
            px: "1500".parse().unwrap(),
            fee: Amount::ZERO,
            tax: Amount::ZERO,
            origin_day: 20261030,
            updated_us: 1,
        };
        Ledger::from_parts(vec![], vec![cash], vec![batch], vec![])
    }

    fn refusal<T>(r: Result<T, ManagerError>) -> (u32, Option<String>) {
        match r {
            Ok(_) => panic!("accepted"),
            Err(e) => (e.code, e.reason),
        }
    }

    #[test]
    fn transfers_of_shares_need_a_cost_basis_and_transfers_of_cash_take_none() {
        let l = ledger();
        let mut ctx = WriteCtx::new(1, 0);
        let mut post = Post::new(&l, &mut ctx);
        let (stock, cash) = (Asset::stock("600519"), Asset::cash(Ccy::CNY));
        let required = (4005, Some("cost_basis_required".to_string()));
        assert_eq!(
            refusal(allocate(
                &mut post,
                &mgr(),
                "r-1".into(),
                account(),
                &stock,
                1_000,
                None,
                ""
            )),
            required
        );
        assert_eq!(
            refusal(recall(
                &mut post,
                &mgr(),
                "r-2".into(),
                account(),
                &stock,
                None,
                true,
                PartialPolicy::Allow,
                None,
                ""
            )),
            required
        );
        let not_allowed = (4005, Some("cost_basis_not_allowed".to_string()));
        assert_eq!(
            refusal(allocate(
                &mut post,
                &mgr(),
                "r-3".into(),
                account(),
                &cash,
                100,
                Some("1"),
                ""
            )),
            not_allowed
        );
        assert_eq!(
            refusal(recall(
                &mut post,
                &mgr(),
                "r-4".into(),
                account(),
                &cash,
                Some(100),
                false,
                PartialPolicy::Allow,
                Some("1"),
                ""
            )),
            not_allowed
        );
        for bad in ["0", "-1", "12.34567", "abc"] {
            let invalid = (4005, Some("cost_basis_invalid".to_string()));
            assert_eq!(
                refusal(allocate(
                    &mut post,
                    &mgr(),
                    "r-5".into(),
                    account(),
                    &stock,
                    1_000,
                    Some(bad),
                    ""
                )),
                invalid,
                "{bad}"
            );
        }
        let posted = post.finish().unwrap();
        assert!(
            posted.inserts.is_empty() && posted.delta.txns.is_empty(),
            "a refused request writes nothing"
        );
    }

    #[test]
    fn the_cost_basis_is_kept_with_the_transaction_and_published_with_it() {
        let mut l = ledger();
        let mut ctx = WriteCtx::new(1, 0);
        let mut post = Post::new(&l, &mut ctx);
        let stock = Asset::stock("600519");
        let alloc = allocate(
            &mut post,
            &mgr(),
            "r-1".into(),
            account(),
            &stock,
            1_000,
            Some("1499.9975"),
            "",
        )
        .unwrap()
        .uid()
        .to_string();
        let back = recall(
            &mut post,
            &mgr(),
            "r-2".into(),
            account(),
            &stock,
            Some(500),
            false,
            PartialPolicy::Allow,
            Some("14.00"),
            "",
        )
        .unwrap();
        let older = recall(
            &mut post,
            &mgr(),
            "r-3".into(),
            account(),
            &stock,
            None,
            true,
            PartialPolicy::Allow,
            Some("15"),
            "",
        )
        .unwrap();
        let cash = allocate(
            &mut post,
            &mgr(),
            "r-4".into(),
            account(),
            &Asset::cash(Ccy::CNY),
            100,
            None,
            "",
        )
        .unwrap()
        .uid()
        .to_string();
        let posted = post.finish().unwrap();
        // The ledger_txn rows: the shortest decimal text, NULL for cash; every row fits the catalog.
        let rows = &posted.inserts["ledger_txn"];
        let basis: Vec<Value> = rows.iter().map(|r| r["basis_px"].clone()).collect();
        assert_eq!(basis, [json!("1499.9975"), json!("14"), json!("15"), Value::Null]);
        for r in rows {
            table("ledger_txn").unwrap().check_row(RowOp::Insert, r).unwrap();
        }
        let view = posted.delta.txns.iter().find(|t| t.uid() == alloc).unwrap().view();
        assert_eq!(
            view.txn.basis_px.as_deref(),
            Some("1499.9975"),
            "the transfer as transfer.list shows it"
        );
        l.apply(&posted.delta);

        // A recall of shares stored without a cost basis is published without one.
        let mut stored = l.txn(&older).cloned().unwrap();
        stored.row.basis_px = None;
        l.apply(&LedgerDelta {
            txns: vec![stored],
            ..LedgerDelta::default()
        });

        let mut ctx = WriteCtx::new(2, 100);
        let mut post = Post::new(&l, &mut ctx);
        let entries = publish(&mut post, 7, true, EventSource::Scheduler, None);
        let of = |uid: &str| entries.iter().find(|e| e.txn_uid == uid).cloned().unwrap();
        assert_eq!(of(&alloc).cost_basis.as_deref(), Some("1499.9975"));
        assert_eq!(of(&back).cost_basis.as_deref(), Some("14"));
        assert_eq!(of(&older).cost_basis, None);
        assert_eq!(of(&cash).cost_basis, None);
        assert!(
            serde_json::to_value(of(&older)).unwrap().get("cost_basis").is_none(),
            "left out of the entry"
        );
        let header = PublicationHeader {
            generation: 7,
            published_us: 2,
            reason: PublishReason::Scheduled,
            base_generation: None,
            ledger_hwm: 9,
            effective_days: Default::default(),
        };
        let push = DirectoryPush::build(header, ViewData::Funding(entries)).unwrap();
        assert!(push.validate().is_ok(), "{:?}", push.validate());
    }

    #[test]
    fn an_event_carries_its_transfer_pnl_which_may_be_negative() {
        let l = ledger();
        let mut ctx = WriteCtx::new(1, 0);
        let mut post = Post::new(&l, &mut ctx);
        let uid = allocate(
            &mut post,
            &mgr(),
            "r-1".into(),
            account(),
            &Asset::stock("600519"),
            1_000,
            Some("1498.75"),
            "",
        )
        .unwrap()
        .uid()
        .to_string();
        let applied = Ev::new(
            LedgerEventKind::Applied,
            TransferState::Effective,
            EventSource::Position,
        )
        .generation(7)
        .applied(Some(1_000));
        post.event(&uid, applied.transfer_pnl(Some("-1250".parse().unwrap())));
        let posted = post.finish().unwrap();
        let events = &posted.inserts["ledger_event"];
        let pnl: Vec<Value> = events.iter().map(|e| e["transfer_pnl"].clone()).collect();
        assert_eq!(pnl, [Value::Null, json!("-1250")]);
        for e in events {
            table("ledger_event").unwrap().check_row(RowOp::Insert, e).unwrap();
        }
        // The state of the transaction keeps it, and a later event without one does not clear it.
        let t = posted.delta.txns.iter().find(|t| t.uid() == uid).unwrap();
        assert_eq!(
            (t.state.transfer_pnl.as_deref(), t.transfer_pnl()),
            (Some("-1250"), Some("-1250".parse().unwrap()))
        );
        let mut upserts = Default::default();
        posted.delta.add_rows(&mut upserts);
        for s in &upserts["ledger_txn_state"] {
            table("ledger_txn_state").unwrap().check_row(RowOp::Upsert, s).unwrap();
        }
        let mut l = ledger();
        l.apply(&posted.delta);
        let mut ctx = WriteCtx::new(2, 100);
        let mut post = Post::new(&l, &mut ctx);
        post.event(
            &uid,
            Ev::new(
                LedgerEventKind::Published,
                TransferState::Effective,
                EventSource::System,
            ),
        );
        let posted = post.finish().unwrap();
        assert_eq!(posted.delta.txns[0].state.transfer_pnl.as_deref(), Some("-1250"));
    }
}
