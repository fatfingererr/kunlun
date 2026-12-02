//! Applying a record to the state: the one place the state changes, shared by the live engine and
//! by replay. It never calls a market rule (records carry what the rules computed) and is
//! idempotent per record key, so applying a record twice changes nothing.
//!
//! Quantities settle by the change each report carries (a fill's quantity, a release's
//! `before − after`), never by overwriting totals, so reports of one order arriving in any order
//! end in the same state. An order whose terminal release came while fills are still in flight
//! stays in the table, marked closed, until those fills consume its working quantity.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};

use crate::record::*;
use crate::types::{AccountState, DayFill, OpenOrder, PendingReplace, PoolState, Store, SymbolState};

/// Applies `record` with sequence number `lsn`.
pub fn apply(store: &mut Store, record: &WalRecord, lsn: u64) {
    match record {
        WalRecord::DayStarted(r) => day_started(store, r),
        WalRecord::MarketBaselineAdded(r) => market_added(store, r),
        WalRecord::SettingsApplied(r) => settings_applied(store, r),
        WalRecord::OrderHeld(r) => order_held(store, r),
        WalRecord::Filled(r) => filled(store, r),
        WalRecord::Released(r) => released(store, r),
        WalRecord::Replaced(r) => replaced(store, r),
        WalRecord::ReplaceSettled(r) => replace_settled(store, r),
        WalRecord::OrderRejected(_) | WalRecord::QueueChecked(_) | WalRecord::Checkpoint(_) => {}
    }
    if lsn > store.last_lsn {
        store.last_lsn = lsn;
    }
}

fn account_mut(store: &mut Store, account: FullAccount) -> &mut AccountState {
    store.accounts.entry(account).or_default()
}

fn pool_mut(state: &mut AccountState, ccy: Ccy) -> &mut PoolState {
    state.pools.entry(ccy).or_default()
}

fn symbol_mut<'a>(state: &'a mut AccountState, market: Market, symbol: &str) -> &'a mut SymbolState {
    state
        .books
        .entry(market)
        .or_default()
        .entry(symbol.to_string())
        .or_default()
}

fn working_mut(sym: &mut SymbolState, side: Side) -> &mut i64 {
    match side {
        Side::Buy => &mut sym.wb,
        Side::Sell => &mut sym.ws,
    }
}

fn symbol_from(s: &SymbolInit) -> SymbolState {
    SymbolState {
        base_qty: s.base_qty,
        sellable_base: s.sellable_base,
        bought: s.bought,
        sold: s.sold,
        wb: s.wb,
        ws: s.ws,
        lower: s.lower,
        upper: s.upper,
        lower_input: s.lower_input,
        upper_input: s.upper_input,
        source: s.source,
        set_us: s.set_us,
    }
}

/// Moves a done order out of the table.
fn finish_if_done(state: &mut AccountState, order_id: u64) {
    if state.orders.get(&order_id).is_some_and(OpenOrder::is_done) {
        state.orders.remove(&order_id);
        state.finished.insert(order_id);
    }
}

fn day_started(store: &mut Store, r: &DayStarted) {
    if store.day.is_some_and(|d| d >= r.day) {
        return;
    }
    let mut old = std::mem::take(&mut store.accounts);
    let mut accounts = BTreeMap::new();
    for a in &r.accounts {
        let prev = old.remove(&a.account).unwrap_or_default();
        let carried: BTreeSet<u64> = a.carried.iter().copied().collect();
        let orders: BTreeMap<u64, OpenOrder> = prev.orders.into_iter().filter(|(id, _)| carried.contains(id)).collect();
        let released = prev.released.into_iter().filter(|id| carried.contains(id)).collect();
        let applied_seqs = prev
            .applied_seqs
            .into_iter()
            .filter(|(id, _)| carried.contains(id))
            .collect();
        let pools = a
            .pools
            .iter()
            .map(|p| {
                (
                    p.ccy,
                    PoolState {
                        base_cash: p.base_cash,
                        adj_margin: p.adj_margin,
                        adj_funding: p.adj_funding,
                        input: p.input,
                        source: p.source,
                        set_us: p.set_us,
                        limit: p.limit,
                        clamped: p.clamped,
                        used: p.used,
                    },
                )
            })
            .collect();
        let mut books: BTreeMap<Market, BTreeMap<String, SymbolState>> = BTreeMap::new();
        for s in &a.symbols {
            books
                .entry(s.market)
                .or_default()
                .insert(s.symbol.clone(), symbol_from(s));
        }
        accounts.insert(
            a.account,
            AccountState {
                intent: prev.intent,
                applied: prev.applied,
                reply_seq_hwm: a.reply_seq_hwm,
                past_hwm: false,
                pools,
                books,
                orders,
                finished: BTreeSet::new(),
                released,
                applied_seqs,
                day_fills: Vec::new(),
            },
        );
    }
    store.accounts = accounts;
    store.day = Some(r.day);
    store.generation = r.generation;
    store.funding_generation = r.funding_generation;
    store.synced_us = r.synced_us;
    store.markets = r.markets.iter().copied().collect();
}

fn market_added(store: &mut Store, r: &MarketBaselineAdded) {
    if store.day != Some(r.day) || store.markets.contains(&r.market) {
        return;
    }
    for a in &r.accounts {
        let state = account_mut(store, a.account);
        let book = state.books.entry(r.market).or_default();
        book.clear();
        for s in &a.symbols {
            book.insert(s.symbol.clone(), symbol_from(s));
        }
    }
    store.markets.insert(r.market);
}

fn settings_applied(store: &mut Store, r: &SettingsApplied) {
    let state = account_mut(store, r.account);
    match r.key {
        Some(key) => {
            if state.applied.is_some_and(|k| k >= key) {
                return;
            }
            state.applied = Some(key);
        }
        None => {
            if state.intent.is_none() && r.pools.is_empty() && r.symbols.is_empty() {
                return;
            }
        }
    }
    state.intent = r.intent.clone();
    for p in &r.pools {
        let pool = pool_mut(state, p.ccy);
        pool.adj_funding = p.adj_funding;
        pool.input = p.input;
        pool.source = p.source;
        pool.set_us = p.set_us;
        pool.limit = p.limit;
        pool.clamped = p.clamped;
    }
    for s in &r.symbols {
        let sym = symbol_mut(state, s.market, &s.symbol);
        sym.lower = s.lower;
        sym.upper = s.upper;
        sym.lower_input = s.lower_input;
        sym.upper_input = s.upper_input;
        sym.source = s.source;
        sym.set_us = s.set_us;
    }
}

fn order_held(store: &mut Store, r: &OrderHeld) {
    let day = store.day;
    let state = account_mut(store, r.account);
    if state.knows_order(r.order_id) {
        return;
    }
    pool_mut(state, r.pool).used += r.usage;
    *working_mut(symbol_mut(state, r.market, &r.symbol), r.side) += r.qty;
    state.orders.insert(
        r.order_id,
        OpenOrder {
            market: r.market,
            symbol: r.symbol.clone(),
            side: r.side,
            market_order: r.market_order,
            pool: r.pool,
            reserved_px: r.reserved_px,
            qty: r.qty,
            leaves: r.qty,
            filled: 0,
            open_left: r.open,
            close_left: r.close,
            held: r.usage,
            rules_version: r.rules_version,
            day,
            closed: false,
            shadow: r.shadow_would_reject.is_some(),
            pending_replaces: Vec::new(),
            replace_ids: BTreeSet::new(),
        },
    );
}

fn filled(store: &mut Store, r: &Filled) {
    let state = account_mut(store, r.account);
    if let Some(seq) = r.reply_seq {
        if !state.applied_seqs.entry(r.order_id).or_default().insert(seq) {
            return;
        }
    }
    let consumed = r.close_used + r.open_used;
    if let Some(order) = state.orders.get_mut(&r.order_id) {
        order.close_left -= r.close_used;
        order.open_left -= r.open_used;
        order.leaves -= consumed;
        order.filled += r.qty;
        order.held += r.held_delta;
    }
    if let Some(ccy) = r.pool {
        pool_mut(state, ccy).used += r.used_delta;
    }
    let sym = symbol_mut(state, r.market, &r.symbol);
    *working_mut(sym, r.side) -= consumed;
    if r.counts_position {
        match r.side {
            Side::Buy => sym.bought += r.qty,
            Side::Sell => sym.sold += r.qty,
        }
    }
    if r.past_hwm {
        state.past_hwm = true;
    }
    if r.day_fill {
        if let Some(seq) = r.reply_seq {
            let signed = match r.side {
                Side::Buy => r.qty,
                Side::Sell => -r.qty,
            };
            state.day_fills.push(DayFill {
                reply_seq: seq,
                ts_us: r.ts_us,
                market: r.market,
                symbol: r.symbol.clone(),
                qty: signed,
            });
        }
    }
    finish_if_done(state, r.order_id);
}

fn released(store: &mut Store, r: &Released) {
    let state = account_mut(store, r.account);
    if !state.released.insert(r.order_id) {
        return;
    }
    let Some(order) = state.orders.get_mut(&r.order_id) else {
        return;
    };
    order.leaves -= r.qty;
    order.open_left -= r.open_back;
    order.close_left -= r.close_back;
    order.held -= r.usage_back;
    order.closed = true;
    let (market, symbol, side, pool) = (order.market, order.symbol.clone(), order.side, order.pool);
    pool_mut(state, pool).used -= r.usage_back;
    *working_mut(symbol_mut(state, market, &symbol), side) -= r.qty;
    finish_if_done(state, r.order_id);
}

fn replaced(store: &mut Store, r: &Replaced) {
    let state = account_mut(store, r.account);
    let Some(order) = state.orders.get_mut(&r.order_id) else {
        return;
    };
    if !order.replace_ids.insert(r.request_id) {
        return;
    }
    order.reserved_px = r.reserved_after;
    order.qty += r.leaves_delta;
    order.leaves += r.leaves_delta;
    order.open_left += r.open_delta;
    order.close_left += r.close_delta;
    order.held += r.usage_delta;
    order.pending_replaces.push(PendingReplace {
        request_id: r.request_id,
        change: r.change,
        reserved_before: r.reserved_before,
        reserved_after: r.reserved_after,
        leaves_delta: r.leaves_delta,
        open_delta: r.open_delta,
        close_delta: r.close_delta,
        usage_delta: r.usage_delta,
    });
    let (market, symbol, side, pool) = (order.market, order.symbol.clone(), order.side, order.pool);
    pool_mut(state, pool).used += r.usage_delta;
    *working_mut(symbol_mut(state, market, &symbol), side) += r.leaves_delta;
}

fn replace_settled(store: &mut Store, r: &ReplaceSettled) {
    let state = account_mut(store, r.account);
    if let Some(seq) = r.reply_seq {
        if !state.applied_seqs.entry(r.order_id).or_default().insert(seq) {
            return;
        }
    }
    let Some(order) = state.orders.get_mut(&r.order_id) else {
        return;
    };
    if let Some(req) = r.request_id {
        let Some(pos) = order.pending_replaces.iter().position(|p| p.request_id == req) else {
            return;
        };
        order.pending_replaces.remove(pos);
    }
    order.reserved_px = r.reserved_after;
    order.qty -= r.leaves_back;
    order.leaves -= r.leaves_back;
    order.open_left -= r.open_back;
    order.close_left -= r.close_back;
    order.held -= r.usage_back;
    let (market, symbol, side, pool) = (order.market, order.symbol.clone(), order.side, order.pool);
    pool_mut(state, pool).used -= r.usage_back;
    *working_mut(symbol_mut(state, market, &symbol), side) -= r.leaves_back;
    finish_if_done(state, r.order_id);
}

/// The use the account's orders hold in `ccy`.
pub fn held_in(state: &AccountState, ccy: Ccy) -> Amount {
    state.orders.values().filter(|o| o.pool == ccy).map(|o| o.held).sum()
}
