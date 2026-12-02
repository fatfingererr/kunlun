//! The rows of one ledger write and the projections they change.
//!
//! A [`Post`] works on copies of the projections it touches: every event, posting and lot
//! movement is numbered with the write set's sequence ([`WriteCtx::seq`]) and changes the copies
//! at once, so the operations see their own effect. [`Post::finish`] checks the invariants on the
//! result before anything is sent:
//!
//! | # | Invariant | Check |
//! |---|---|---|
//! | L1 | the postings of one event and one asset add up to 0 | sums per event and asset |
//! | L2 | no bank balance is negative | free, reserved, recalling cash; free and reserved shares, fee and tax of every batch touched |
//! | L3 | an allocation never exceeds the free balance | the operation refuses it first (E5100); L2 catches the rest |
//! | — | the lot movements of a posting add up to its shares | every bank share posting, and every other posting that carries movements |
//!
//! A broken invariant is a defect, answered E9000 without writing anything.

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::event::TransferStateEvent;
use kunlun_common::manager::model::{
    Asset, AssetKind, Bucket, EventSource, Holder, LedgerEventKind, LedgerTxnRow, PartialPolicy, Role, TransferKind,
    TransferState, TxnStateRow,
};
use kunlun_common::manager::ManagerError;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::system_store::{Row, TableRows};
use serde_json::{json, Value};

use super::book::{Ledger, LedgerDelta};
use super::model::{
    asset_columns, asset_key, dec, txn_row, Batch, Cash, Funding, Txn, T_EVENT, T_LOT, T_POSTING, T_TXN,
};
use crate::store::ulid::new_ulid;
use crate::store::{Caller, WriteCtx};

/// A new transaction.
#[derive(Debug, Clone)]
pub struct NewTxn {
    /// Kind.
    pub kind: TransferKind,
    /// Take everything available.
    pub zeroing: bool,
    /// Fund.
    pub fund: String,
    /// Source holder.
    pub from: Holder,
    /// Destination holder.
    pub to: Holder,
    /// Asset.
    pub asset: Asset,
    /// Requested quantity in the asset's unit (`None` when zeroing).
    pub requested: Option<i64>,
    /// Cost of injected shares: price, fee, tax.
    pub cost: Option<(Amount, Amount, Amount)>,
    /// Cost basis of an allocation or a recall of shares (`basis_px`).
    pub basis: Option<Amount>,
    /// Policy of a recall.
    pub partial_policy: Option<PartialPolicy>,
    /// Idempotency key of the transaction (unique per actor).
    pub request_id: String,
    /// Reason.
    pub reason: String,
    /// The transaction a `reverse` corrects.
    pub reverses: Option<String>,
}

/// A new event of a transaction.
#[derive(Debug, Clone)]
pub struct Ev {
    /// Kind.
    pub kind: LedgerEventKind,
    /// State after the event.
    pub to: TransferState,
    /// Publication.
    pub generation: Option<u64>,
    /// Quantity that took effect, in the asset's unit.
    pub applied: Option<i64>,
    /// Quantity cut from the request.
    pub cut: Option<i64>,
    /// Machine reason.
    pub reason_code: Option<String>,
    /// Text reason.
    pub reason_text: Option<String>,
    /// Who caused it.
    pub source: EventSource,
    /// Acting user.
    pub actor_user_id: Option<u64>,
    /// Acting role.
    pub actor_role: Option<Role>,
    /// Consumer reference.
    pub consumer_ref: Option<String>,
    /// Bank transfer PnL of the event (`transfer_pnl`).
    pub transfer_pnl: Option<Amount>,
}

impl Ev {
    /// An event of `kind` leading to `to`, by `source`, without quantities.
    pub fn new(kind: LedgerEventKind, to: TransferState, source: EventSource) -> Self {
        Self {
            kind,
            to,
            generation: None,
            applied: None,
            cut: None,
            reason_code: None,
            reason_text: None,
            source,
            actor_user_id: None,
            actor_role: None,
            consumer_ref: None,
            transfer_pnl: None,
        }
    }

    /// By the manager-app user `caller`.
    pub fn by(mut self, caller: &Caller) -> Self {
        self.actor_user_id = caller.user_id;
        self.actor_role = caller.role;
        self
    }

    /// With the quantity that took effect.
    pub fn applied(mut self, q: Option<i64>) -> Self {
        self.applied = q;
        self
    }

    /// With the quantity cut.
    pub fn cut(mut self, q: Option<i64>) -> Self {
        self.cut = q;
        self
    }

    /// With publication `g`.
    pub fn generation(mut self, g: u64) -> Self {
        self.generation = Some(g);
        self
    }

    /// With a reason.
    pub fn reason(mut self, code: Option<String>, text: Option<String>) -> Self {
        self.reason_code = code.map(|c| c.chars().take(64).collect());
        self.reason_text = text.map(|t| t.chars().take(256).collect());
        self
    }

    /// With a consumer reference.
    pub fn consumer(mut self, r: String) -> Self {
        self.consumer_ref = Some(r.chars().take(64).collect());
        self
    }

    /// With the bank transfer PnL of the event.
    pub fn transfer_pnl(mut self, pnl: Option<Amount>) -> Self {
        self.transfer_pnl = pnl;
        self
    }
}

/// The outcome of a ledger write: rows, projection changes, state-change events.
#[derive(Debug, Clone, Default)]
pub struct Posted {
    /// Rows of the append-only tables.
    pub inserts: TableRows,
    /// Projection changes.
    pub delta: LedgerDelta,
    /// `transfer.state` events, one per transaction whose state changed (its newest).
    pub events: Vec<TransferStateEvent>,
}

/// One ledger write in preparation.
pub struct Post<'a> {
    ledger: &'a Ledger,
    ctx: &'a mut WriteCtx,
    inserts: TableRows,
    txns: BTreeMap<String, Txn>,
    cash: BTreeMap<(String, Ccy), Cash>,
    batches: BTreeMap<(String, String), Batch>,
    funding: BTreeMap<(FullAccount, String), Funding>,
    next_txn_seq: u64,
    hwm: u64,
    sums: BTreeMap<(String, String), i128>,
    postings: BTreeMap<String, (Holder, Bucket, AssetKind, i64)>,
    lot_sums: BTreeMap<String, i64>,
    events: BTreeMap<String, TransferStateEvent>,
}

fn int(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

impl<'a> Post<'a> {
    /// A write against `ledger` in the write set of `ctx`.
    pub fn new(ledger: &'a Ledger, ctx: &'a mut WriteCtx) -> Self {
        let next_txn_seq = ledger.next_txn_seq();
        let hwm = ledger.hwm();
        Self {
            ledger,
            ctx,
            inserts: TableRows::new(),
            txns: BTreeMap::new(),
            cash: BTreeMap::new(),
            batches: BTreeMap::new(),
            funding: BTreeMap::new(),
            next_txn_seq,
            hwm,
            sums: BTreeMap::new(),
            postings: BTreeMap::new(),
            lot_sums: BTreeMap::new(),
            events: BTreeMap::new(),
        }
    }

    /// Time of the write.
    pub fn now(&self) -> i64 {
        self.ctx.now_us
    }

    /// The ledger before this write.
    pub fn ledger(&self) -> &Ledger {
        self.ledger
    }

    /// Transaction by id, with this write's changes.
    pub fn txn(&self, uid: &str) -> Option<&Txn> {
        self.txns.get(uid).or_else(|| self.ledger.txn(uid))
    }

    fn txn_mut(&mut self, uid: &str) -> Option<&mut Txn> {
        if !self.txns.contains_key(uid) {
            let t = self.ledger.txn(uid)?.clone();
            self.txns.insert(uid.to_string(), t);
        }
        self.txns.get_mut(uid)
    }

    /// Changes `uid` outside an event (the batches reserved for an allocation).
    pub fn update_txn(&mut self, uid: &str, f: impl FnOnce(&mut Txn)) {
        if let Some(t) = self.txn_mut(uid) {
            f(t);
        }
    }

    /// Cash of `ccy` in the bank of `fund`, with this write's changes.
    pub fn cash(&self, fund: &str, ccy: Ccy) -> Cash {
        self.cash
            .get(&(fund.to_string(), ccy))
            .cloned()
            .or_else(|| self.ledger.cash(fund, ccy).cloned())
            .unwrap_or_else(|| Cash::new(fund, ccy))
    }

    /// Cash of `ccy` in the bank of `fund`, to change.
    pub fn cash_mut(&mut self, fund: &str, ccy: Ccy) -> &mut Cash {
        let key = (fund.to_string(), ccy);
        if !self.cash.contains_key(&key) {
            let c = self
                .ledger
                .cash(fund, ccy)
                .cloned()
                .unwrap_or_else(|| Cash::new(fund, ccy));
            self.cash.insert(key.clone(), c);
        }
        let now = self.ctx.now_us;
        let c = self.cash.get_mut(&key).expect("inserted above");
        c.updated_us = now;
        c
    }

    /// Batch `batch_id` of the bank of `fund`, with this write's changes.
    pub fn batch(&self, fund: &str, batch_id: &str) -> Option<Batch> {
        self.batches
            .get(&(fund.to_string(), batch_id.to_string()))
            .cloned()
            .or_else(|| self.ledger.batch(fund, batch_id).cloned())
    }

    /// Batch `batch_id` of the bank of `fund`, to change.
    pub fn batch_mut(&mut self, fund: &str, batch_id: &str) -> Option<&mut Batch> {
        let key = (fund.to_string(), batch_id.to_string());
        if !self.batches.contains_key(&key) {
            let b = self.ledger.batch(fund, batch_id)?.clone();
            self.batches.insert(key.clone(), b);
        }
        let now = self.ctx.now_us;
        let b = self.batches.get_mut(&key)?;
        b.updated_us = now;
        Some(b)
    }

    /// Adds a new batch (without shares; lot movements bring them).
    pub fn put_batch(&mut self, mut b: Batch) {
        b.updated_us = self.ctx.now_us;
        self.batches.insert((b.fund_code.clone(), b.batch_id.clone()), b);
    }

    /// Batches of `symbol` in the bank of `fund`, first-in first-out, with this write's
    /// changes.
    pub fn batches_fifo(&self, fund: &str, symbol: &str) -> Vec<Batch> {
        let mut out: BTreeMap<String, Batch> = self
            .ledger
            .batches_fifo(fund, symbol)
            .into_iter()
            .map(|b| (b.batch_id.clone(), b.clone()))
            .collect();
        for ((br, id), b) in &self.batches {
            if br == fund && b.symbol == symbol {
                out.insert(id.clone(), b.clone());
            }
        }
        let mut v: Vec<Batch> = out.into_values().collect();
        v.sort_by_key(Batch::fifo_key);
        v
    }

    /// Net allocation of `asset` to `full`, with this write's changes.
    pub fn funding(&self, full: &FullAccount, asset: &Asset) -> Funding {
        self.funding
            .get(&(*full, asset_key(asset)))
            .cloned()
            .or_else(|| self.ledger.funding(full, asset).cloned())
            .unwrap_or_else(|| Funding::new(*full, asset.clone()))
    }

    fn funding_mut(&mut self, full: FullAccount, asset: &Asset) -> &mut Funding {
        let key = (full, asset_key(asset));
        if !self.funding.contains_key(&key) {
            let f = self
                .ledger
                .funding(&full, asset)
                .cloned()
                .unwrap_or_else(|| Funding::new(full, asset.clone()));
            self.funding.insert(key.clone(), f);
        }
        let now = self.ctx.now_us;
        let f = self.funding.get_mut(&key).expect("inserted above");
        f.updated_us = now;
        f
    }

    /// Creates a transaction (state `requested` until its first event) by `caller`; returns its
    /// id. The `ledger_txn` row takes the next consecutive transaction number.
    pub fn create(&mut self, t: NewTxn, caller: &Caller) -> String {
        let uid = new_ulid();
        let txn_seq = self.next_txn_seq;
        self.next_txn_seq += 1;
        // Every inserted row takes a number of the write set's sequence range.
        self.ctx.seq();
        let cash = t.asset.kind() == AssetKind::Cash;
        let (px, fee, tax) = match t.cost {
            Some((p, f, x)) => (Some(dec(p)), Some(dec(f)), Some(dec(x))),
            None => (None, None, None),
        };
        let row = LedgerTxnRow {
            txn_uid: uid.clone(),
            txn_seq,
            kind: t.kind,
            zeroing: t.zeroing,
            fund_code: t.fund,
            from_holder: t.from,
            to_holder: t.to,
            asset: t.asset,
            req_amount_minor: if cash { t.requested } else { None },
            req_qty: if cash { None } else { t.requested },
            cost_px: px,
            cost_fee: fee,
            cost_tax: tax,
            partial_policy: t.partial_policy,
            actor_user_id: caller.user_id.unwrap_or(0),
            actor_username: caller.username.chars().take(32).collect(),
            actor_role: caller.role.unwrap_or(Role::Admin),
            request_id: t.request_id,
            reason: t.reason.chars().take(256).collect(),
            peer_ip: caller.peer_ip.clone(),
            session_id: caller.session_id,
            client_version: caller.client_version.as_ref().map(|v| v.chars().take(32).collect()),
            reverses_txn_uid: t.reverses,
            write_set_uid: self.ctx.write_set_uid().to_string(),
            created_us: self.ctx.now_us,
            basis_px: t.basis.map(dec),
        };
        self.inserts.entry(T_TXN.to_string()).or_default().push(txn_row(&row));
        let state = TxnStateRow {
            txn_uid: uid.clone(),
            state: TransferState::Requested,
            applied_amount_minor: None,
            applied_qty: None,
            cut_amount_minor: None,
            cut_qty: None,
            generation: None,
            last_event_seq: 0,
            updated_us: self.ctx.now_us,
            transfer_pnl: None,
        };
        self.txns.insert(
            uid.clone(),
            Txn {
                row,
                state,
                reversed_by: None,
                first_generation: None,
                lots: Vec::new(),
            },
        );
        uid
    }

    /// Writes event `ev` of transaction `uid` and moves its state (with the event's quantities and
    /// bank transfer PnL, when it has them); returns the event id.
    pub fn event(&mut self, uid: &str, ev: Ev) -> String {
        let event_uid = new_ulid();
        let event_seq = self.ctx.seq();
        let now = self.ctx.now_us;
        let ws = self.ctx.write_set_uid().to_string();
        let Some(t) = self.txn_mut(uid) else {
            return event_uid;
        };
        let cash = t.row.asset.kind() == AssetKind::Cash;
        let from = t.state.state;
        let split = |q: Option<i64>| if cash { (q, None) } else { (None, q) };
        let (applied_amount, applied_qty) = split(ev.applied);
        let (cut_amount, cut_qty) = split(ev.cut);
        let row = json!({
            "event_uid": event_uid,
            "event_seq": int(event_seq),
            "txn_uid": uid,
            "state_from": from,
            "state_to": ev.to,
            "event_kind": ev.kind,
            "generation": ev.generation,
            "applied_amount_minor": applied_amount,
            "applied_qty": applied_qty,
            "cut_amount_minor": cut_amount,
            "cut_qty": cut_qty,
            "reason_code": ev.reason_code,
            "reason_text": ev.reason_text,
            "source": ev.source,
            "actor_user_id": ev.actor_user_id,
            "actor_role": ev.actor_role,
            "consumer_ref": ev.consumer_ref,
            "write_set_uid": ws,
            "ts_us": now,
            "transfer_pnl": ev.transfer_pnl.map(dec),
        });
        let s = &mut t.state;
        s.state = ev.to;
        if ev.applied.is_some() {
            s.applied_amount_minor = applied_amount;
            s.applied_qty = applied_qty;
        }
        if ev.cut.is_some() {
            s.cut_amount_minor = cut_amount;
            s.cut_qty = cut_qty;
        }
        if let Some(pnl) = ev.transfer_pnl {
            s.transfer_pnl = Some(dec(pnl));
        }
        if let Some(g) = ev.generation {
            s.generation = Some(g);
            t.first_generation.get_or_insert(g);
        }
        s.last_event_seq = event_seq;
        s.updated_us = now;
        let changed = from != ev.to;
        let notice = TransferStateEvent {
            txn_uid: uid.to_string(),
            kind: t.row.kind,
            fund_code: t.row.fund_code.clone(),
            full_account: t.account(),
            state: ev.to,
            event_kind: ev.kind,
            generation: ev.generation.or(t.state.generation),
            applied_amount_minor: t.state.applied_amount_minor,
            applied_qty: t.state.applied_qty,
            cut_amount_minor: t.state.cut_amount_minor,
            cut_qty: t.state.cut_qty,
            reason_code: ev.reason_code.clone(),
            request_id: Some(t.row.request_id.clone()),
        };
        if let Value::Object(m) = row {
            self.inserts.entry(T_EVENT.to_string()).or_default().push(m);
        }
        self.hwm = self.hwm.max(event_seq);
        if changed {
            self.events.insert(uid.to_string(), notice);
        }
        event_uid
    }

    /// Writes a posting of `delta` (minor units or shares) to `holder`'s `bucket` for event
    /// `event_uid` of transaction `uid`, and applies it to the bank cash or the account's net
    /// allocation; returns the posting id. Shares in a bank change through lot movements.
    pub fn post(
        &mut self,
        event_uid: &str,
        uid: &str,
        holder: Holder,
        bucket: Bucket,
        asset: &Asset,
        delta: i64,
    ) -> String {
        let posting_uid = new_ulid();
        let seq = self.ctx.seq();
        let fund = self.txn(uid).map(|t| t.row.fund_code.clone()).unwrap_or_default();
        let cash = asset.kind() == AssetKind::Cash;
        let mut row: Row = asset_columns(asset);
        for (k, v) in [
            ("posting_uid", json!(posting_uid)),
            ("posting_seq", json!(int(seq))),
            ("event_uid", json!(event_uid)),
            ("txn_uid", json!(uid)),
            ("holder", json!(holder.to_string())),
            ("bucket", json!(bucket)),
            ("fund_code", json!(fund)),
            ("delta_minor", if cash { json!(delta) } else { json!(null) }),
            ("delta_qty", if cash { json!(null) } else { json!(delta) }),
            ("ts_us", json!(self.ctx.now_us)),
        ] {
            row.insert(k.to_string(), v);
        }
        self.inserts.entry(T_POSTING.to_string()).or_default().push(row);
        *self.sums.entry((event_uid.to_string(), asset_key(asset))).or_default() += i128::from(delta);
        self.postings
            .insert(posting_uid.clone(), (holder, bucket, asset.kind(), delta));
        match (holder, bucket, asset) {
            (Holder::Bank(_), Bucket::Free, Asset::Cash { ccy }) => self.cash_mut(&fund, *ccy).free += delta,
            (Holder::Bank(_), Bucket::Reserved, Asset::Cash { ccy }) => self.cash_mut(&fund, *ccy).reserved += delta,
            (Holder::Account(a), Bucket::NetFunded, _) => self.funding_mut(a, asset).add(delta),
            _ => {}
        }
        posting_uid
    }

    /// Writes a movement of `qty` shares (signed) of batch `batch_id` under posting
    /// `posting_uid`; a bank posting moves the batch's free or reserved shares.
    #[allow(clippy::too_many_arguments)]
    pub fn lot(
        &mut self,
        posting_uid: &str,
        fund: &str,
        batch_id: &str,
        qty: i64,
        px: Amount,
        fee: Amount,
        tax: Amount,
        origin_day: u32,
    ) {
        let seq = self.ctx.seq();
        let row = json!({
            "lot_move_uid": new_ulid(),
            "lot_seq": int(seq),
            "posting_uid": posting_uid,
            "batch_id": batch_id,
            "qty": qty,
            "px": dec(px),
            "fee": dec(fee),
            "tax": dec(tax),
            "origin_day": origin_day,
            "ts_us": self.ctx.now_us,
        });
        if let Value::Object(m) = row {
            self.inserts.entry(T_LOT.to_string()).or_default().push(m);
        }
        *self.lot_sums.entry(posting_uid.to_string()).or_default() += qty;
        let bucket = self
            .postings
            .get(posting_uid)
            .and_then(|(h, b, _, _)| matches!(h, Holder::Bank(_)).then_some(*b));
        if let Some(bucket) = bucket {
            if let Some(b) = self.batch_mut(fund, batch_id) {
                match bucket {
                    Bucket::Free => b.free += qty,
                    Bucket::Reserved => b.reserved += qty,
                    _ => {}
                }
            }
        }
    }

    /// Checks the invariants and hands over the rows and the projection changes.
    pub fn finish(self) -> Result<Posted, ManagerError> {
        let broken = |what: String| ManagerError::from_code(9000, format!("ledger invariant broken: {what}"));
        if let Some(((event, asset), sum)) = self.sums.iter().find(|(_, s)| **s != 0) {
            return Err(broken(format!("postings of event {event} for {asset} add up to {sum}")));
        }
        for (uid, (holder, _, kind, delta)) in &self.postings {
            let moved = self.lot_sums.get(uid).copied();
            let needs = *kind == AssetKind::Stock && matches!(holder, Holder::Bank(_));
            if (needs || moved.is_some()) && moved.unwrap_or(0) != *delta {
                return Err(broken(format!(
                    "lot movements of posting {uid} add up to {}, its shares are {delta}",
                    moved.unwrap_or(0)
                )));
            }
        }
        if let Some(c) = self
            .cash
            .values()
            .find(|c| c.free < 0 || c.reserved < 0 || c.recalling < 0)
        {
            return Err(broken(format!(
                "bank {} {} would be free {} reserved {} recalling {}",
                c.fund_code,
                c.ccy.as_str(),
                c.free,
                c.reserved,
                c.recalling
            )));
        }
        if let Some(b) = self
            .batches
            .values()
            .find(|b| b.free < 0 || b.reserved < 0 || b.fee.is_negative() || b.tax.is_negative())
        {
            return Err(broken(format!(
                "batch {} of {} would be free {} reserved {} fee {} tax {}",
                b.batch_id, b.fund_code, b.free, b.reserved, b.fee, b.tax
            )));
        }
        let delta = LedgerDelta {
            txns: self.txns.into_values().collect(),
            cash: self.cash.into_values().collect(),
            batches: self.batches.into_values().collect(),
            funding: self.funding.into_values().collect(),
            hwm: self.hwm,
        };
        Ok(Posted {
            inserts: self.inserts,
            delta,
            events: self.events.into_values().collect(),
        })
    }
}
