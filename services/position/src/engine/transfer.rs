//! Funding transfers of kunlun-system applied to the accounts (`funding` view, K26).
//!
//! Every transfer of a push is decided once, by `txn_uid`; a transfer decided before (an earlier
//! publication, or the last-applied file read at start) is answered with its first answer.
//!
//! | Transfer | Applied |
//! |---|---|
//! | allocation of cash | the account's transferred cash grows |
//! | allocation of shares | every batch becomes an opening lot `XFER-{txn_uid}-{n}` of the cash class, opened on the trading day before the market's current one: at the transfer's cost basis per share without fee or tax ([`Ledger::open_at_basis`](super::book::Ledger::open_at_basis)), or, for a transfer without one, at the batch's cost (price, fee, tax) |
//! | recall of cash | up to the recallable cash (see [`crate::funding`]); in part when the account has less and the policy allows it, else refused |
//! | recall of shares | up to the long position less the open sell orders, the oldest lots first, each with its part of fee and tax; the answer names every lot at its own cost and the bank batch of every lot that came from one; refused while the track traded on its current day. With a cost basis the lots close the round at the basis and realize `basis × qty − their cost` into the account's realized PnL of earlier days ([`Ledger::close_at_basis`](super::book::Ledger::close_at_basis)), one FIFO match per lot (`RECALL-{txn_uid}`, closing order 0, at the basis without fee or tax, on the market's current trading day); without one they close the round at their own cost and realize nothing |
//!
//! Shares moving in or out never change the account's cash: A-share cash is the transferred cash
//! and the cash of the fills, whatever the shares' cost.
//!
//! Reasons of a shortfall: [`RECALL_OPEN_ORDERS`] when open orders hold what is missing,
//! otherwise [`RECALL_INSUFFICIENT_CASH`] or [`RECALL_INSUFFICIENT_QTY`]; [`TRADING_STARTED`]
//! for shares of a track with fills on its current day; [`TRANSFER_REFUSED`] for an allocation of
//! shares the books cannot take (for example a short position in the symbol).
//!
//! A decided transfer is a WAL record ([`TransferRec`]) synced before the answer leaves, so a
//! transfer is never applied twice and never answered without being booked. The record of a
//! recall at a cost basis carries its FIFO matches and the track's FIFO revision; the export
//! sends them to kunlun-data with the fills' matches.
//!
//! Log events: `position.funding: applied|apply.failed|refused`.

use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::{
    DirectoryPush, FundingTransfer, ResultLot, TxnOutcome, TxnResult, ViewData, RECALL_INSUFFICIENT_CASH,
    RECALL_INSUFFICIENT_QTY, RECALL_OPEN_ORDERS,
};
use kunlun_common::manager::model::{Asset, PartialPolicy, TransferKind};
use kunlun_common::market::{Market, MarketParams, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy, Charges, OrderKey, PositionKey, Qty, SymbolKey, TradeClass};
use serde_json::{json, Value};
use tracing::{error, info};

use super::actor::Engine;
use super::calc::MarkSource;
use super::day::{date_key, key_date};
use super::fifo::{Lot, Lots};
use crate::funding::{cash_settled, from_minor, to_minor};
use crate::store::dto::MatchDto;
use crate::store::wal::{TransferRec, WalRecord};

/// Reason of a recall of shares refused because the track traded on its current day.
pub const TRADING_STARTED: &str = "trading_day_started";
/// Reason of an allocation of shares the books cannot take, or of a transfer of shares whose cost
/// basis the books cannot use.
pub const TRANSFER_REFUSED: &str = "transfer_refused";
/// Prefix of the closing ExecID of a recall's FIFO matches.
pub const RECALL_PREFIX: &str = "RECALL-";

/// Closing ExecID of the FIFO matches of the recall `txn_uid`: `RECALL-{txn_uid}`.
pub fn recall_exec_id(txn_uid: &str) -> String {
    format!("{RECALL_PREFIX}{txn_uid}")
}

/// Cash of an account in one currency and what of it can be recalled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recallable {
    /// Transferred cash, cash-settled fills, realized FX PnL.
    pub cash: Amount,
    /// Held by open A-share buy orders (remaining quantity at the limit price).
    pub orders: Amount,
    /// Held as margin: the unrealized FX loss.
    pub margin: Amount,
    /// What can be recalled.
    pub recallable: Amount,
}

/// The trading day before `day` (`YYYYMMDD`) on the market's trading weekdays.
pub fn prev_trading_day(params: &MarketParams, day: u32) -> u32 {
    let Some(mut d) = key_date(day) else {
        return day.saturating_sub(1);
    };
    for _ in 0..7 {
        d = d.pred_opt().unwrap_or(d);
        if params.is_trading_weekday(d) {
            break;
        }
    }
    date_key(d)
}

fn parse_price(s: &str) -> Result<Price, String> {
    s.parse::<Price>().map_err(|e| format!("price {s:?}: {e}"))
}

fn parse_amount(s: &str) -> Result<Amount, String> {
    s.parse::<Amount>().map_err(|e| format!("amount {s:?}: {e}"))
}

/// The cost basis of `f` per share; `None` for a transfer without one (moved at the lots' own
/// cost).
fn cost_basis(f: &FundingTransfer) -> Result<Option<Price>, String> {
    let Some(s) = f.cost_basis.as_deref() else {
        return Ok(None);
    };
    let px = parse_price(s)?;
    if !px.is_positive() || px.scale > kunlun_common::position::AMOUNT_SCALE {
        return Err(format!("cost basis {s:?} is not a price above 0"));
    }
    Ok(Some(px))
}

/// The answer to `f` when `avail` of its asset can be taken back out of `total`, with `short`
/// as the reason of a shortfall and `orders_hold` when open orders hold part of `total`.
fn decide_quantity(f: &FundingTransfer, avail: i64, total: i64, short: &str, orders_hold: bool) -> TxnResult {
    let cash = matches!(f.asset, Asset::Cash { .. });
    let requested = if f.zeroing { None } else { f.amount_minor.or(f.qty) };
    let want = requested.unwrap_or(avail);
    let got = want.min(avail).max(0);
    let reason = if orders_hold && total >= want {
        RECALL_OPEN_ORDERS
    } else {
        short
    }
    .to_string();
    let mut r = TxnResult {
        txn_uid: f.txn_uid.clone(),
        outcome: TxnOutcome::Applied,
        applied_amount_minor: None,
        applied_qty: None,
        cut_amount_minor: None,
        cut_qty: None,
        reason_code: None,
        lots: Vec::new(),
    };
    let mut set = |applied: Option<i64>, cut: Option<i64>| {
        if cash {
            r.applied_amount_minor = applied;
            r.cut_amount_minor = cut;
        } else {
            r.applied_qty = applied;
            r.cut_qty = cut;
        }
    };
    let (outcome, reason) = if got <= 0 {
        set(None, requested);
        (TxnOutcome::ApplyRejected, Some(reason))
    } else if requested.is_none() {
        // Zeroing: everything recallable; in part when something stays held.
        set(Some(got), None);
        if total > got {
            (TxnOutcome::AppliedPartial, Some(reason))
        } else {
            (TxnOutcome::Applied, None)
        }
    } else if got == want {
        set(Some(got), None);
        (TxnOutcome::Applied, None)
    } else if f.partial_policy == PartialPolicy::Allow {
        set(Some(got), Some(want - got));
        (TxnOutcome::AppliedPartial, Some(reason))
    } else {
        set(None, Some(want));
        (TxnOutcome::ApplyRejected, Some(reason))
    };
    r.outcome = outcome;
    r.reason_code = reason;
    r
}

fn refused(f: &FundingTransfer, reason: &str) -> TxnResult {
    let cash = matches!(f.asset, Asset::Cash { .. });
    let q = f.amount_minor.or(f.qty);
    TxnResult {
        txn_uid: f.txn_uid.clone(),
        outcome: TxnOutcome::ApplyRejected,
        applied_amount_minor: None,
        applied_qty: None,
        cut_amount_minor: if cash { q } else { None },
        cut_qty: if cash { None } else { q },
        reason_code: Some(reason.to_string()),
        lots: Vec::new(),
    }
}

/// The lot of `f`'s `n`-th batch as it opens in the account.
fn xfer_lot(f: &FundingTransfer, l: &kunlun_common::directory::FundingLot, open_day: u32) -> Result<Lot, String> {
    let exec = format!("XFER-{}-{}", f.txn_uid, l.n);
    Ok(Lot {
        open_exec_id: Arc::from(exec.as_str()),
        open_order: OrderKey::new(open_day, 0),
        open_day,
        qty: l.qty,
        px: parse_price(&l.px)?,
        ch: Charges {
            fee: parse_amount(&l.fee)?,
            tax: parse_amount(&l.tax)?,
        },
    })
}

impl Engine {
    /// Trade currency of `symbol` of `market`.
    pub(crate) fn ccy_for(&self, market: Market, symbol: &str) -> Option<Ccy> {
        self.settings
            .ccy_overrides
            .get(symbol)
            .copied()
            .or_else(|| Ccy::for_symbol(market, symbol))
    }

    /// Cash of `account` in `ccy` and what of it can be recalled now.
    pub fn recallable_cash(&self, account: &FullAccount, ccy: Ccy) -> Recallable {
        let e = self.funding.entry(account, ccy);
        let marks = self.mark_view();
        let (mut realized, mut unrealized) = (Amount::ZERO, Amount::ZERO);
        for p in self
            .ledger
            .positions_of(account)
            .filter(|p| !cash_settled(p.sym.market) && p.ccy == ccy)
        {
            for class in p.classes.keys() {
                let key = PositionKey::new(*account, p.sym.clone(), *class);
                if let Some(fig) = self.ledger.symbol_figures(&key, &marks) {
                    realized += fig.cum_realized;
                    unrealized += fig.unrealized;
                }
            }
        }
        let mut orders = Amount::ZERO;
        for o in self.ledger.orders().filter(|o| {
            o.pos.account == *account && o.side == Side::Buy && !o.status.is_terminal() && cash_settled(o.pos.market())
        }) {
            if self
                .ledger
                .ccy_of(&o.pos.sym)
                .or_else(|| self.ccy_for(o.pos.market(), &o.pos.sym.symbol))
                != Some(ccy)
            {
                continue;
            }
            let left = Qty::try_from(o.order_qty.saturating_sub(o.cum_qty)).unwrap_or(Qty::MAX);
            let px = o.px.unwrap_or_else(|| marks.marks(&o.pos.sym).m);
            orders += Amount::per_unit(&px).saturating_mul_qty(left);
        }
        let cash = e.transfers + e.flows + realized;
        let margin = (-unrealized).max(Amount::ZERO);
        Recallable {
            cash,
            orders,
            margin,
            recallable: (cash - orders - margin).max(Amount::ZERO),
        }
    }

    /// Long shares of the cash-class track `key` and what of them can be recalled now (long
    /// less the open sell orders).
    pub fn sellable(&self, key: &PositionKey) -> (Qty, Qty) {
        let long = self.ledger.book(key).map_or(0, |b| b.qty()).max(0);
        let open: Qty = self
            .ledger
            .orders_of(key)
            .filter(|o| o.side == Side::Sell && !o.status.is_terminal())
            .map(|o| Qty::try_from(o.order_qty.saturating_sub(o.cum_qty)).unwrap_or(Qty::MAX))
            .sum();
        (long, (long - open).max(0))
    }

    /// Applies the transfers of a `funding` push and answers every one of them.
    pub fn apply_funding(&mut self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        let ViewData::Funding(transfers) = &push.data else {
            return Err(format!("view {} is not funding", push.manifest.view.as_str()));
        };
        let generation = push.manifest.generation;
        if transfers.iter().any(|f| self.funding.result(&f.txn_uid).is_none()) {
            // The markets are on their current trading day before shares move.
            self.check_days();
        }
        let mut out = Vec::with_capacity(transfers.len());
        let (mut wrote, mut matched) = (false, false);
        for f in transfers {
            if let Some(r) = self.funding.result(&f.txn_uid) {
                out.push(r.clone());
                continue;
            }
            let rec = self.decide(f, generation);
            matched |= !rec.matches.is_empty();
            if let Err(e) = self.apply_transfer(&rec) {
                error!("position.funding: apply.failed txn={} err=\"{e}\"", f.txn_uid);
            }
            info!(
                "position.funding: applied txn={} kind={:?} account={} gen={generation} outcome={:?} applied={:?} cut={:?} reason={}",
                f.txn_uid,
                f.kind,
                f.full_account,
                rec.result.outcome,
                rec.result.applied_amount_minor.or(rec.result.applied_qty),
                rec.result.cut_amount_minor.or(rec.result.cut_qty),
                rec.result.reason_code.as_deref().unwrap_or("-")
            );
            self.append(&WalRecord::Transfer(Box::new(rec.clone())));
            wrote = true;
            out.push(rec.result);
        }
        if wrote {
            // Booked before it is answered.
            self.wal.fsync_if_dirty();
        }
        if matched {
            self.wake_export();
        }
        Ok(out)
    }

    /// The decision about `f`: its answer, with the trading day and the opening day of lots
    /// transferred in, and for a recall of shares at a cost basis the FIFO matches of the lots it
    /// takes with the track's FIFO revision.
    fn decide(&self, f: &FundingTransfer, generation: u64) -> TransferRec {
        let market = match &f.asset {
            Asset::Stock { market, .. } => *market,
            Asset::Cash { .. } => self.settings.wal_day_market,
        };
        let params = self.settings.params(market);
        let day = self
            .ledger
            .day(market)
            .or_else(|| super::day::effective_day(&params, self.now(), self.settings.grace))
            .unwrap_or(0);
        let open_day = prev_trading_day(&params, day);
        let (mut fifo_rev, mut matches) = (0, Vec::new());
        let result = match (&f.asset, f.kind) {
            (Asset::Cash { .. }, TransferKind::Allocate) => decide_quantity(
                f,
                f.amount_minor.unwrap_or(0),
                f.amount_minor.unwrap_or(0),
                RECALL_INSUFFICIENT_CASH,
                false,
            ),
            (Asset::Stock { market, symbol }, TransferKind::Allocate) => {
                match self.check_allocation(f, *market, symbol, day, open_day) {
                    Ok(()) => decide_quantity(
                        f,
                        f.qty.unwrap_or(0),
                        f.qty.unwrap_or(0),
                        RECALL_INSUFFICIENT_QTY,
                        false,
                    ),
                    Err(why) => {
                        info!("position.funding: refused txn={} why=\"{why}\"", f.txn_uid);
                        refused(f, TRANSFER_REFUSED)
                    }
                }
            }
            (Asset::Cash { ccy }, TransferKind::Recall) => {
                let dp = self.ledger.dp(*ccy);
                let r = self.recallable_cash(&f.full_account, *ccy);
                decide_quantity(
                    f,
                    to_minor(r.recallable, dp),
                    to_minor(r.cash, dp),
                    RECALL_INSUFFICIENT_CASH,
                    r.orders.is_positive(),
                )
            }
            (Asset::Stock { market, symbol }, TransferKind::Recall) => {
                let key = PositionKey::new(f.full_account, SymbolKey::new(*market, symbol), TradeClass::Cash);
                let basis = cost_basis(f);
                if self.ledger.book(&key).is_some_and(|b| b.fills > 0) {
                    refused(f, TRADING_STARTED)
                } else if let Err(why) = &basis {
                    info!("position.funding: refused txn={} why=\"{why}\"", f.txn_uid);
                    refused(f, TRANSFER_REFUSED)
                } else {
                    let (long, avail) = self.sellable(&key);
                    let mut r = decide_quantity(f, avail, long, RECALL_INSUFFICIENT_QTY, long > avail);
                    if let (Some(q), Some(book), Some(ccy)) =
                        (r.applied_qty, self.ledger.book(&key), self.ledger.ccy_of(&key.sym))
                    {
                        // The lots the recall takes, each at its own cost.
                        let mut lots: Lots = book.lots.clone();
                        let taken = lots.take_front(q, self.ledger.dp(ccy));
                        r.lots = taken
                            .iter()
                            .map(|l| ResultLot {
                                open_exec_id: l.open_exec_id.to_string(),
                                batch_id: self.funding.batch_of(&l.open_exec_id).cloned(),
                                qty: l.qty,
                                px: l.px.to_string(),
                                fee: l.ch.fee.to_string(),
                                tax: l.ch.tax.to_string(),
                                open_day: l.open_day,
                            })
                            .collect();
                        if let Ok(Some(b)) = &basis {
                            fifo_rev = book.fifo_rev;
                            matches = taken.iter().map(|l| MatchDto::from(&l.closed_at(b))).collect();
                        }
                    }
                    r
                }
            }
            _ => refused(f, "not_a_funding_transfer"),
        };
        TransferRec {
            transfer: f.clone(),
            generation,
            result,
            day,
            open_day,
            ts_us: self.now_us(),
            fifo_rev,
            matches,
        }
    }

    /// Whether the books can take the batches of the allocation `f` of `symbol`.
    fn check_allocation(
        &self,
        f: &FundingTransfer,
        market: Market,
        symbol: &str,
        day: u32,
        open_day: u32,
    ) -> Result<(), String> {
        let sym = SymbolKey::new(market, symbol);
        let ccy = self.ccy_for(market, symbol).ok_or("no trade currency for the symbol")?;
        if self.ledger.ccy_of(&sym).is_some_and(|c| c != ccy) {
            return Err("the symbol is booked in another currency".into());
        }
        if day == 0 || open_day >= day {
            return Err(format!("no trading day before {day}"));
        }
        let key = PositionKey::new(f.full_account, sym, TradeClass::Cash);
        if self.ledger.book(&key).is_some_and(|b| b.qty() < 0) {
            return Err("the account is short in the symbol".into());
        }
        if f.lots.is_empty() || f.lots.iter().map(|l| l.qty).sum::<i64>() != f.qty.unwrap_or(0) {
            return Err("the batches do not add up to the shares".into());
        }
        cost_basis(f)?;
        let dp = self.ledger.dp(ccy);
        for l in &f.lots {
            let lot = xfer_lot(f, l, open_day)?;
            if lot.qty <= 0
                || lot.qty > super::MAX_FILL_QTY
                || !lot.px.is_positive()
                || lot.px.scale > kunlun_common::position::AMOUNT_SCALE
                || !lot.ch.is_valid_for(dp)
            {
                return Err(format!("batch {} is not a valid lot", l.batch_id));
            }
        }
        Ok(())
    }

    /// Books a decided transfer (live and when the WAL is replayed).
    pub(crate) fn apply_transfer(&mut self, rec: &TransferRec) -> Result<(), String> {
        let f = &rec.transfer;
        let r = &rec.result;
        self.funding.record(r.clone());
        if r.outcome == TxnOutcome::ApplyRejected {
            return Ok(());
        }
        match (&f.asset, f.kind) {
            (Asset::Cash { ccy }, TransferKind::Allocate) => {
                let dp = self.ledger.dp(*ccy);
                self.funding.add_transfer(
                    f.full_account,
                    *ccy,
                    from_minor(r.applied_amount_minor.unwrap_or(0), dp),
                );
                self.cash_moved(&f.full_account, *ccy);
                Ok(())
            }
            (Asset::Cash { ccy }, TransferKind::Recall) => {
                let dp = self.ledger.dp(*ccy);
                self.funding.add_transfer(
                    f.full_account,
                    *ccy,
                    -from_minor(r.applied_amount_minor.unwrap_or(0), dp),
                );
                self.cash_moved(&f.full_account, *ccy);
                Ok(())
            }
            (Asset::Stock { market, symbol }, TransferKind::Allocate) => self.transfer_in(rec, *market, symbol),
            (Asset::Stock { market, symbol }, TransferKind::Recall) => self.transfer_out(rec, *market, symbol),
            _ => Ok(()),
        }
    }

    /// The cash allocations of `account` in `ccy` changed: the rows whose max drawdown
    /// denominator moved are due for the export.
    fn cash_moved(&mut self, account: &FullAccount, ccy: Ccy) {
        if let Some(x) = self.export.as_mut() {
            x.dirty.on_cash(&self.ledger, account, ccy);
        }
    }

    /// Shares allocated to the account: one opening lot per batch, at the cost basis when the
    /// transfer has one, else at the batch's cost.
    fn transfer_in(&mut self, rec: &TransferRec, market: Market, symbol: &str) -> Result<(), String> {
        let f = &rec.transfer;
        let sym = SymbolKey::new(market, symbol);
        let key = PositionKey::new(f.full_account, sym.clone(), TradeClass::Cash);
        let ccy = self.ccy_for(market, symbol).ok_or("no trade currency for the symbol")?;
        let basis = cost_basis(f)?;
        if self.ledger.day(market).is_none() {
            self.ledger.set_day(market, rec.day).map_err(|e| e.to_string())?;
        }
        let lots = f
            .lots
            .iter()
            .map(|l| xfer_lot(f, l, rec.open_day))
            .collect::<Result<Vec<Lot>, String>>()?;
        let qty: Qty = lots.iter().map(|l| l.qty).sum();
        let batches: Vec<(String, String)> = lots
            .iter()
            .zip(&f.lots)
            .map(|(lot, l)| (lot.open_exec_id.to_string(), l.batch_id.clone()))
            .collect();
        let gross = match &basis {
            Some(b) => {
                let gross = Amount::per_unit(b).saturating_mul_qty(qty);
                self.ledger
                    .open_at_basis(&key, ccy, lots, b)
                    .map_err(|e| e.to_string())?;
                gross
            }
            None => {
                let gross = lots.iter().map(Lot::gross).sum();
                for lot in lots {
                    self.ledger.seed_lot(&key, ccy, lot).map_err(|e| e.to_string())?;
                }
                gross
            }
        };
        for (exec, batch) in batches {
            self.funding.note_xfer(exec, batch);
        }
        // The cost price is the symbol's mark until its first close, as for opening lots.
        if self.marks.prev_close(&sym).is_none() {
            let scale = self
                .settings
                .price_scale(&sym)
                .saturating_add(super::calc::AVG_EXTRA_PLACES);
            if let Some(px) = gross.per_qty_trunc(qty, scale) {
                let ts = self.now_us();
                self.marks.set_seed(&sym, px, ts);
            }
        }
        self.poll.rebuild_open(&self.ledger);
        if let Some(d) = self.dirty() {
            d.on_track(&key);
            d.on_mark(&sym);
        }
        Ok(())
    }

    /// Shares recalled from the account, the oldest lots first: at the cost basis when the
    /// transfer has one (the round closes at the basis, the difference to the lots' cost is
    /// realized, the matches are those of the record), else at the lots' own cost.
    fn transfer_out(&mut self, rec: &TransferRec, market: Market, symbol: &str) -> Result<(), String> {
        let f = &rec.transfer;
        let q = rec.result.applied_qty.unwrap_or(0);
        if q <= 0 {
            return Ok(());
        }
        let key = PositionKey::new(f.full_account, SymbolKey::new(market, symbol), TradeClass::Cash);
        let basis = cost_basis(f)?;
        let fifo_rev = self.ledger.book(&key).map_or(0, |b| b.fifo_rev);
        let (taken, matches) = match &basis {
            Some(b) => {
                let (taken, _) = self
                    .ledger
                    .close_at_basis(&key, q, b, &recall_exec_id(&f.txn_uid))
                    .map_err(|e| e.to_string())?;
                let matches: Vec<MatchDto> = taken.iter().map(|l| MatchDto::from(&l.closed_at(b))).collect();
                (taken, matches)
            }
            None => (self.ledger.unseed(&key, q).map_err(|e| e.to_string())?, Vec::new()),
        };
        self.poll.rebuild_open(&self.ledger);
        if let Some(d) = self.dirty() {
            d.on_track(&key);
        }
        let same = taken.len() == rec.result.lots.len()
            && taken
                .iter()
                .zip(&rec.result.lots)
                .all(|(t, l)| *t.open_exec_id == *l.open_exec_id && t.qty == l.qty);
        if !same {
            return Err(format!(
                "the recall {} took other lots than its answer names",
                f.txn_uid
            ));
        }
        if matches != rec.matches || (basis.is_some() && fifo_rev != rec.fifo_rev) {
            return Err(format!(
                "the recall {} closed other matches than its record names",
                f.txn_uid
            ));
        }
        Ok(())
    }

    /// Cash, recallable cash and answered transfers of the accounts `account` selects
    /// (`/admin/funding`).
    pub fn funding_status(&self, account: Option<FullAccount>) -> Value {
        let rows: Vec<Value> = self
            .funding
            .entries()
            .filter(|((a, _), _)| account.is_none_or(|x| x == *a))
            .map(|((a, ccy), e)| {
                let r = self.recallable_cash(a, *ccy);
                json!({
                    "full_account": a.to_string(),
                    "ccy": ccy.as_str(),
                    "transfers": e.transfers.to_string(),
                    "flows": e.flows.to_string(),
                    "cash": r.cash.to_string(),
                    "orders": r.orders.to_string(),
                    "margin": r.margin.to_string(),
                    "recallable": r.recallable.to_string(),
                })
            })
            .collect();
        json!({ "as_of_us": self.now_us(), "cash": rows, "answered": self.funding.answered() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_day_before_skips_the_weekend() {
        let p = MarketParams::default_for(Market::CnA);
        assert_eq!(prev_trading_day(&p, 20261103), 20261102);
        assert_eq!(
            prev_trading_day(&p, 20261102),
            20261030,
            "Monday's previous trading day is Friday"
        );
    }
}
