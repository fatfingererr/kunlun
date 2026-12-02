//! Orders: new orders, replace and cancel requests, the off-hours queue pre-check, reports and
//! releases.

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{classify_symbol, Market, Price};
use kunlun_common::order_types::{OrdType, Side};
use kunlun_common::position::Amount;
use kunlun_common::risk::{RiskMode, SettingSource};
use kunlun_common::risk_management::{AccountKey, LeavesChange, QueuedExposure, ReleaseReason, ReplyKind};
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace};

use super::{full_account, now_us, Decision, Engine};
use crate::check::{first_refusal, CheckInput};
use crate::config::UnlistedSymbol;
use crate::record::*;
use crate::reject::{self, Refusal};
use crate::rules::{Assessment, OrderInput, ReplaceOutcome, SymbolView};
use crate::types::{OpenOrder, PendingReplace, ReplaceSpec};

/// How long after the baseline a fill at or below the report sequence watermark is taken as
/// already contained in the baseline position.
pub const RACE_WINDOW_US: i64 = 600_000_000;

/// Whether report sequence `seq` comes after the watermark `hwm`; `None` when they belong to
/// different report lines (the upper 32 bits differ) and cannot be compared.
pub fn seq_after(seq: u64, hwm: u64) -> Option<bool> {
    ((seq >> 32) == (hwm >> 32)).then_some(seq > hwm)
}

/// The market of a new order: as given, else by the symbol's shape.
pub fn resolve_market(order: &OrderNew) -> Option<Market> {
    order.market.or_else(|| classify_symbol(&order.symbol).market())
}

/// Which pending replace request a revert takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Oldest,
    Newest,
}

impl Engine {
    /// What the checks see of one symbol.
    pub(crate) fn symbol_view(&self, account: &FullAccount, market: Market, symbol: &str) -> SymbolView {
        match self.store.account(account).and_then(|s| s.symbol(market, symbol)) {
            Some(s) => SymbolView {
                base_qty: s.base_qty,
                qty_now: s.qty_now(),
                wb: s.wb,
                ws: s.ws,
                sold: s.sold,
                sellable_base: s.sellable_base,
            },
            None => SymbolView::default(),
        }
    }

    /// Runs the common checks of `qty` more working quantity of `side` that uses `usage` of the
    /// pool `a.pool` (plus `extra_used` already promised elsewhere).
    #[allow(clippy::too_many_arguments)]
    fn checks(
        &self,
        account: &FullAccount,
        market: Market,
        symbol: &str,
        side: Side,
        qty: i64,
        a: &Assessment,
        sym: &SymbolView,
        extra_used: Amount,
    ) -> Option<Refusal> {
        let state = self.store.account(account);
        let (used, limit) = state
            .and_then(|s| s.pool(a.pool))
            .map_or((Amount::ZERO, Amount::ZERO), |p| (p.used, p.limit));
        let entry = state.and_then(|s| s.symbol(market, symbol));
        let (lower, upper, source) = entry.map_or((0, 0, SettingSource::Default), |s| (s.lower, s.upper, s.source));
        let unlisted = source == SettingSource::Default && sym.base_qty == 0;
        let levels_checked =
            qty > 0 && !(unlisted && self.config.market(market).unlisted_symbol == UnlistedSymbol::Allow);
        let input = CheckInput {
            market,
            symbol,
            side,
            qty,
            pool: a.pool,
            used: used + extra_used,
            limit,
            usage: a.usage,
            lower,
            upper,
            levels_checked,
            sellable: a.sellable,
        };
        first_refusal(&input, sym, a.refusal.as_ref())
    }

    fn engine_error(&self, detail: &str) -> Decision {
        tracing::warn!("account.risk: engine.error err=\"{detail}\"");
        Decision::refuse(reject::engine_error(detail), false)
    }

    fn write_or_refuse(&mut self, record: WalRecord) -> Result<(), Decision> {
        self.write(record)
            .map_err(|e| Decision::refuse(reject::engine_error(&e), false))
    }

    /// Checks a new order (its order ID allocated). Writes `OrderHeld` when it passes (also when
    /// shadow mode lets a refused one pass) and `OrderRejected` when it is refused; an order
    /// already held passes again without a record.
    pub fn check_new_order(&mut self, account: &AccountKey, order: &OrderNew) -> Decision {
        let Some(market) = resolve_market(order) else {
            return Decision::untracked();
        };
        let mode = self.mode(market);
        if !mode.is_tracked() {
            return Decision::untracked();
        }
        if let Some(r) = self.not_ready(market) {
            return Decision::refuse(r, false);
        }
        let fa = match full_account(account) {
            Ok(fa) => fa,
            Err(r) => {
                return Decision::refuse(r, false);
            }
        };
        if self.store.account(&fa).is_some_and(|s| s.knows_order(order.order_id)) {
            return Decision::untracked();
        }
        let Ok(qty) = i64::try_from(order.qty) else {
            return self.engine_error(&format!("order quantity {} is out of range", order.qty));
        };
        let Some(rules) = self.rules_of(market) else {
            return self.engine_error(&format!("no rules for market {market}"));
        };
        let sym = self.symbol_view(&fa, market, &order.symbol);
        let input = OrderInput {
            market,
            symbol: &order.symbol,
            side: order.side,
            market_order: order.ord_type == OrdType::Market,
            price: order.price,
            qty,
        };
        let a = match rules.assess(&input, &sym) {
            Ok(a) => a,
            Err(e) => {
                return self.engine_error(&e);
            }
        };
        let rules_version = rules.version();
        let refusal = self.checks(&fa, market, &order.symbol, order.side, qty, &a, &sym, Amount::ZERO);
        if let (Some(r), RiskMode::Enforce) = (&refusal, mode) {
            let rec = OrderRejected {
                account: fa,
                order_id: order.order_id,
                replace_of: None,
                market,
                symbol: order.symbol.clone(),
                side: order.side,
                qty,
                refusal: RefusalRecord::of(r),
            };
            return match self.write_or_refuse(WalRecord::OrderRejected(rec)) {
                Ok(()) => Decision::refuse(r.clone(), true),
                Err(d) => d,
            };
        }
        if let Some(r) = &refusal {
            tracing::info!(
                "account.risk: shadow.would_reject acct={fa} order={} market={market} code={}",
                order.order_id,
                r.code.as_u16()
            );
        }
        let rec = OrderHeld {
            account: fa,
            order_id: order.order_id,
            market,
            symbol: order.symbol.clone(),
            side: order.side,
            market_order: input.market_order,
            pool: a.pool,
            reserved_px: a.reserved_px,
            qty,
            open: a.open,
            close: a.close,
            usage: a.usage,
            rules_version,
            shadow_would_reject: refusal.as_ref().map(RefusalRecord::of),
        };
        match self.write_or_refuse(WalRecord::OrderHeld(rec)) {
            Ok(()) => Decision::pass(true, refusal),
            Err(d) => d,
        }
    }

    /// Checks a replace request. A market without replace support, an order the engine does not
    /// hold, a closed order or a repeated request pass without a record; otherwise the request
    /// is measured and checked like a new order and writes `Replaced` (or `OrderRejected`).
    pub fn check_replace(&mut self, account: &AccountKey, replace: &OrderReplace) -> Decision {
        let Ok(fa) = FullAccount::try_from(account) else {
            return Decision::untracked();
        };
        let Some(order) = self
            .store
            .account(&fa)
            .and_then(|s| s.orders.get(&replace.orig_order_id))
            .cloned()
        else {
            return Decision::untracked();
        };
        let mode = self.mode(order.market);
        if !mode.is_tracked() || order.closed || order.replace_ids.contains(&replace.order_id) {
            return Decision::untracked();
        }
        if let Some(r) = self.not_ready(order.market) {
            return Decision::refuse(r, false);
        }
        let Some(rules) = self.rules_of(order.market) else {
            return self.engine_error(&format!("no rules for market {}", order.market));
        };
        let change = match replace.change {
            ReplaceChange::Price(price) => ReplaceSpec::Price { price },
            ReplaceChange::Qty(qty) => ReplaceSpec::Qty { qty },
        };
        let sym = self.symbol_view(&fa, order.market, &order.symbol);
        let effect = match rules.on_replace(&order, change, &sym) {
            Ok(ReplaceOutcome::Unsupported) => {
                return Decision::untracked();
            }
            Ok(ReplaceOutcome::Assessed(e)) => e,
            Err(e) => {
                return self.engine_error(&e);
            }
        };
        let a = Assessment {
            pool: order.pool,
            reserved_px: effect.reserved_after,
            open: effect.open_delta,
            close: effect.close_delta,
            usage: effect.usage_delta,
            refusal: None,
            sellable: None,
        };
        let refusal = self.checks(
            &fa,
            order.market,
            &order.symbol,
            order.side,
            effect.leaves_delta,
            &a,
            &sym,
            Amount::ZERO,
        );
        if let (Some(r), RiskMode::Enforce) = (&refusal, mode) {
            let rec = OrderRejected {
                account: fa,
                order_id: replace.order_id,
                replace_of: Some(replace.orig_order_id),
                market: order.market,
                symbol: order.symbol.clone(),
                side: order.side,
                qty: effect.leaves_delta,
                refusal: RefusalRecord::of(r),
            };
            return match self.write_or_refuse(WalRecord::OrderRejected(rec)) {
                Ok(()) => Decision::refuse(r.clone(), true),
                Err(d) => d,
            };
        }
        let rec = Replaced {
            account: fa,
            order_id: replace.orig_order_id,
            request_id: replace.order_id,
            change,
            reserved_before: order.reserved_px,
            reserved_after: effect.reserved_after,
            leaves_delta: effect.leaves_delta,
            open_delta: effect.open_delta,
            close_delta: effect.close_delta,
            usage_delta: effect.usage_delta,
            shadow_would_reject: refusal.as_ref().map(RefusalRecord::of),
        };
        match self.write_or_refuse(WalRecord::Replaced(rec)) {
            Ok(()) => Decision::pass(true, refusal),
            Err(d) => d,
        }
    }

    /// Cancel requests always pass and are not recorded.
    pub fn check_cancel(&mut self, _account: &AccountKey, _cancel: &OrderCancel) -> Decision {
        Decision::untracked()
    }

    /// Pre-checks an order the off-hours queue is about to take, against the latest state (also
    /// before the day's baseline) with the account's other queued orders added to the pool's use
    /// where the market can estimate it. Reserves nothing; a refusal writes `QueueChecked`.
    pub fn check_queued(&mut self, account: &AccountKey, order: &OrderNew, queued: &QueuedExposure) -> Decision {
        let Some(market) = resolve_market(order) else {
            return Decision::untracked();
        };
        let mode = self.mode(market);
        if !mode.is_tracked() || self.store.day.is_none() {
            return Decision::untracked();
        }
        if let Some(e) = &self.failed {
            return Decision::refuse(reject::engine_error(e), false);
        }
        let fa = match full_account(account) {
            Ok(fa) => fa,
            Err(r) => {
                return Decision::refuse(r, false);
            }
        };
        let Ok(qty) = i64::try_from(order.qty) else {
            return self.engine_error(&format!("order quantity {} is out of range", order.qty));
        };
        let Some(rules) = self.rules_of(market) else {
            return self.engine_error(&format!("no rules for market {market}"));
        };
        let sym = self.symbol_view(&fa, market, &order.symbol);
        let input = OrderInput {
            market,
            symbol: &order.symbol,
            side: order.side,
            market_order: order.ord_type == OrdType::Market,
            price: order.price,
            qty,
        };
        let a = match rules.assess(&input, &sym) {
            Ok(a) => a,
            Err(e) => {
                return self.engine_error(&e);
            }
        };
        let extra = rules.queued_usage(order.side, queued);
        let Some(r) = self.checks(&fa, market, &order.symbol, order.side, qty, &a, &sym, extra) else {
            return Decision::untracked();
        };
        let rec = QueueChecked {
            account: fa,
            order_id: order.order_id,
            market,
            symbol: order.symbol.clone(),
            side: order.side,
            qty,
            refusal: RefusalRecord::of(&r),
            shadow: mode == RiskMode::Shadow,
        };
        if let Err(d) = self.write_or_refuse(WalRecord::QueueChecked(rec)) {
            return d;
        }
        match mode {
            RiskMode::Enforce => Decision::refuse(r, true),
            _ => Decision::pass(true, Some(r)),
        }
    }

    /// Applies a report; returns whether a record was written. Fills write `Filled`; terminal
    /// reports (`NewReject`, `OrderClosed`, `CancelSuccess`) write `Released`; `ReplaceSuccess`
    /// and `ReplaceReject` write `ReplaceSettled`. Duplicates and reports of orders the engine
    /// does not hold write nothing, except fills of a tracked market, which still move the
    /// position.
    pub fn apply_report(&mut self, account: &AccountKey, report: &ReplyKind) -> anyhow::Result<bool> {
        let fa = FullAccount::try_from(account).map_err(|e| anyhow::anyhow!("account {account}: {e}"))?;
        match report {
            ReplyKind::NewAck { .. } | ReplyKind::CancelReject { .. } => Ok(false),
            ReplyKind::NewReject {
                order_id,
                quantity,
                filled_quantity,
                ..
            } => {
                let Some(order) = self.order(&fa, *order_id) else {
                    return Ok(false);
                };
                let before = quantity.map_or(order.leaves.max(0) as u64, |q| {
                    q.saturating_sub(filled_quantity.unwrap_or(0))
                });
                self.release_order(fa, *order_id, before, 0, "new_reject")
            }
            ReplyKind::TradeReport {
                order_id,
                symbol,
                side,
                filled_qty,
                filled_price,
                reply_seq,
                ..
            } => self.fill(fa, *order_id, symbol, *side, *filled_qty, filled_price, *reply_seq),
            ReplyKind::OrderClosed {
                order_id,
                original_quantity,
                filled_quantity,
                leaves_change,
                ..
            } => {
                let lc =
                    leaves_change.unwrap_or_else(|| LeavesChange::closing(*original_quantity, *filled_quantity, 0));
                self.release_order(fa, *order_id, lc.before, lc.after, "expired")
            }
            ReplyKind::CancelSuccess {
                order_id,
                original_quantity,
                filled_quantity,
                leaves_change,
                ..
            } => {
                let lc =
                    leaves_change.unwrap_or_else(|| LeavesChange::closing(*original_quantity, *filled_quantity, 0));
                self.release_order(fa, *order_id, lc.before, lc.after, "cancel")
            }
            ReplyKind::ReplaceSuccess {
                order_id,
                new_price,
                new_quantity,
                leaves_change,
                reply_seq,
                ..
            } => self.replace_success(fa, *order_id, *new_price, *new_quantity, *leaves_change, *reply_seq),
            ReplyKind::ReplaceReject { order_id, reason, .. } => {
                self.replace_revert(fa, *order_id, Pick::Oldest, &format!("replace_reject: {reason}"))
            }
        }
    }

    /// Gives back what a new order holds when forwarding failed or downstream refused it
    /// (writes `Released`).
    pub fn release(&mut self, account: &AccountKey, order_id: u64, reason: ReleaseReason) -> anyhow::Result<bool> {
        let fa = FullAccount::try_from(account).map_err(|e| anyhow::anyhow!("account {account}: {e}"))?;
        let Some(order) = self.order(&fa, order_id) else {
            return Ok(false);
        };
        self.release_order(fa, order_id, order.leaves.max(0) as u64, 0, reason.as_str())
    }

    /// Reverses the newest replace request of `orig_order_id` when it definitely did not leave the
    /// account service (writes `ReplaceSettled`).
    pub fn restore_replace(&mut self, account: &AccountKey, orig_order_id: u64, reason: &str) -> anyhow::Result<bool> {
        let fa = FullAccount::try_from(account).map_err(|e| anyhow::anyhow!("account {account}: {e}"))?;
        self.replace_revert(fa, orig_order_id, Pick::Newest, &format!("restore: {reason}"))
    }

    fn order(&self, fa: &FullAccount, order_id: u64) -> Option<OpenOrder> {
        self.store.account(fa).and_then(|s| s.orders.get(&order_id)).cloned()
    }

    fn write_report(&mut self, record: WalRecord) -> anyhow::Result<bool> {
        self.write(record)
            .map_err(|e| anyhow::anyhow!("risk engine error: {e}"))?;
        Ok(true)
    }

    fn release_order(
        &mut self,
        fa: FullAccount,
        order_id: u64,
        before: u64,
        after: u64,
        reason: &str,
    ) -> anyhow::Result<bool> {
        let Some(state) = self.store.account(&fa) else {
            return Ok(false);
        };
        if state.released.contains(&order_id) {
            return Ok(false);
        }
        let Some(order) = state.orders.get(&order_id).cloned() else {
            return Ok(false);
        };
        let rules = self
            .rules_of(order.market)
            .ok_or_else(|| anyhow::anyhow!("no rules for market {}", order.market))?;
        let qty = i64::try_from(before.saturating_sub(after)).unwrap_or(i64::MAX);
        let eff = rules.on_release(&order, qty).map_err(|e| anyhow::anyhow!(e))?;
        let rec = Released {
            account: fa,
            order_id,
            before,
            after,
            qty: eff.qty,
            open_back: eff.open_back,
            close_back: eff.close_back,
            usage_back: eff.usage_back,
            reason: reason.to_string(),
        };
        self.write_report(WalRecord::Released(rec))
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        fa: FullAccount,
        order_id: u64,
        symbol: &str,
        side: Side,
        qty: u64,
        px: &Price,
        reply_seq: Option<u64>,
    ) -> anyhow::Result<bool> {
        let state = self.store.account(&fa);
        if let Some(seq) = reply_seq {
            if state.is_some_and(|s| s.seq_applied(order_id, seq)) {
                return Ok(false);
            }
        }
        let qty = i64::try_from(qty).map_err(|_| anyhow::anyhow!("fill quantity {qty} is out of range"))?;
        let order = state.and_then(|s| s.orders.get(&order_id)).cloned();
        let market = match &order {
            Some(o) => o.market,
            None => match classify_symbol(symbol).market() {
                Some(m) if self.mode(m).is_tracked() => m,
                _ => {
                    return Ok(false);
                }
            },
        };
        let rules = self
            .rules_of(market)
            .ok_or_else(|| anyhow::anyhow!("no rules for market {market}"))?;
        let eff = match &order {
            Some(o) => rules.on_fill(o, qty, px).map_err(|e| anyhow::anyhow!(e))?,
            None => Default::default(),
        };
        let live = rules.live_baseline();
        let now = now_us();
        let hwm = state.and_then(|s| s.reply_seq_hwm);
        let past_hwm_seen = state.is_some_and(|s| s.past_hwm);
        let earlier_order = order
            .as_ref()
            .is_none_or(|o| o.day.is_none_or(|d| self.store.day.is_some_and(|cur| d < cur)));
        let (mut counts_position, mut past_hwm) = (true, false);
        if let (true, Some(seq), Some(h)) = (live, reply_seq, hwm) {
            match seq_after(seq, h) {
                Some(true) => past_hwm = true,
                Some(false) => {
                    let racing = !past_hwm_seen && now < self.store.synced_us.saturating_add(RACE_WINDOW_US);
                    counts_position = !(racing && earlier_order);
                }
                None => {}
            }
        }
        let rec = Filled {
            account: fa,
            order_id,
            market,
            symbol: order.as_ref().map_or_else(|| symbol.to_string(), |o| o.symbol.clone()),
            side: order.as_ref().map_or(side, |o| o.side),
            reply_seq,
            ts_us: now,
            qty,
            px: *px,
            pool: order.as_ref().map(|o| o.pool),
            close_used: eff.close_used,
            open_used: eff.open_used,
            held_delta: eff.held_delta,
            used_delta: eff.used_delta,
            counts_position,
            day_fill: live && reply_seq.is_some(),
            past_hwm,
        };
        self.write_report(WalRecord::Filled(rec))
    }

    fn replace_success(
        &mut self,
        fa: FullAccount,
        order_id: u64,
        new_price: Option<Price>,
        new_quantity: u64,
        leaves_change: Option<LeavesChange>,
        reply_seq: Option<u64>,
    ) -> anyhow::Result<bool> {
        let Some(state) = self.store.account(&fa) else {
            return Ok(false);
        };
        if reply_seq.is_some_and(|seq| state.seq_applied(order_id, seq)) {
            return Ok(false);
        }
        let Some(order) = state.orders.get(&order_id).cloned() else {
            return Ok(false);
        };
        let matches = |p: &&PendingReplace| match p.change {
            ReplaceSpec::Price { price } => new_price.is_some_and(|np| np.eq_value(&price)),
            ReplaceSpec::Qty { qty } => qty == new_quantity,
        };
        let pending = order
            .pending_replaces
            .iter()
            .find(matches)
            .or(order.pending_replaces.first())
            .cloned();
        let reduction = match leaves_change {
            Some(lc) => lc.before.saturating_sub(lc.after),
            None => match pending.as_ref().map(|p| p.change) {
                Some(ReplaceSpec::Qty { qty }) => (order.qty.max(0) as u64).saturating_sub(qty),
                _ => 0,
            },
        };
        let reduction = i64::try_from(reduction).unwrap_or(i64::MAX);
        let rules = self
            .rules_of(order.market)
            .ok_or_else(|| anyhow::anyhow!("no rules for market {}", order.market))?;
        let eff = if reduction > 0 {
            rules.on_release(&order, reduction).map_err(|e| anyhow::anyhow!(e))?
        } else {
            Default::default()
        };
        let rec = ReplaceSettled {
            account: fa,
            order_id,
            request_id: pending.as_ref().map(|p| p.request_id),
            outcome: SettleOutcome::Confirmed,
            reason: "replace_success".into(),
            reply_seq,
            leaves_back: eff.qty,
            open_back: eff.open_back,
            close_back: eff.close_back,
            usage_back: eff.usage_back,
            reserved_after: order.reserved_px,
        };
        self.write_report(WalRecord::ReplaceSettled(rec))
    }

    fn replace_revert(&mut self, fa: FullAccount, order_id: u64, pick: Pick, reason: &str) -> anyhow::Result<bool> {
        let Some(order) = self.order(&fa, order_id) else {
            return Ok(false);
        };
        let pending = match pick {
            Pick::Oldest => order.pending_replaces.first(),
            Pick::Newest => order.pending_replaces.last(),
        };
        let Some(pending) = pending.cloned() else {
            return Ok(false);
        };
        let rules = self
            .rules_of(order.market)
            .ok_or_else(|| anyhow::anyhow!("no rules for market {}", order.market))?;
        let eff = rules.revert_replace(&order, &pending).map_err(|e| anyhow::anyhow!(e))?;
        let rec = ReplaceSettled {
            account: fa,
            order_id,
            request_id: Some(pending.request_id),
            outcome: SettleOutcome::Reverted,
            reason: reason.to_string(),
            reply_seq: None,
            leaves_back: eff.leaves_back,
            open_back: eff.open_back,
            close_back: eff.close_back,
            usage_back: eff.usage_back,
            reserved_after: eff.reserved_after,
        };
        self.write_report(WalRecord::ReplaceSettled(rec))
    }
}
