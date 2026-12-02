//! JSON rows of the five PnL levels, lots, orders, marks, the quote poll list, and the clients'
//! trading targets, shared by the administration interface and the end-of-day export.
//!
//! Every PnL row is one node of one level for one (market, currency) and carries all of
//! [`PnlFigures`] as decimal strings, the node key, and the price information it was computed
//! with:
//!
//! | Level | `node_key` | Price information |
//! |---|---|---|
//! | `total` | `T` | `mark_kinds`: number of symbols per mark source; `oldest_mark_ts_us` |
//! | `fund` | `F\|{fund}` | same |
//! | `account` | `A\|{account}` | same |
//! | `symbol` | `S\|{account}\|{symbol}\|{class}` | `mark`, `mark_kind`, `mark_ts_us`, `mark_stale`, `prev_close` |
//! | `order` (carry row) | `C\|{account}\|{symbol}\|{class}` | same as symbol |
//! | `order` | `O\|{order_id}` | same as symbol |
//!
//! `realized` and `unrealized` already include fee and tax; `fee` and `tax` are the day's totals
//! and only enter `day_net` (= `day_pnl − fee − tax`). Rows of different currencies are never
//! added up. Symbol rows also carry `fifo_rev`, the FIFO revision of the track's day: the number
//! of times the day was rebuilt in ExecID order, and the `rev` of its current FIFO matches.
//!
//! Symbol rows carry the round of their track (the position since it last left zero,
//! [`crate::engine::round::Round`]) next to its established cost `avg_cost`:
//!
//! | Field | Content |
//! |---|---|
//! | `lc` | liquidation cost of the running round: its closes net of their fee and tax (plus them for a short round) ÷ the quantity closed, price scale + 4 places; `null` without closes |
//! | `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax` | the running round's closes: quantity, notional without charges, fee, tax |
//! | `round_since_day` | trading day the running round started; 0 for a position held before tracking started; `null` while no round runs |
//! | `ended_lc`, `ended_qty` | liquidation cost and quantity of the last round that ended on the row's trading day; `null` and 0 when none did |
//!
//! Total, fund, account, and symbol rows carry the drawdown of their node's P&L to date
//! `S = cum_realized + unrealized` ([`crate::engine::drawdown`]), every field `null` while the
//! node has no window (a held position before its first close, an account, a fund, or the total
//! before the first close of its market) and, on a `total` row of a limited fund scope, always:
//!
//! | Field | Content |
//! |---|---|
//! | `dd_since_day` | trading day the window started: a symbol row's running round, the first close of the other nodes |
//! | `dd_base` | `S` when the window started |
//! | `dd_peak`, `mdd` | highest `S` of the window and the largest fall from it, the day's adverse point and then the row's own point included: on a live row the adverse point of the current day's price ranges so far and the mark; on an end-of-day row the adverse point of the ranges frozen for the day and the close, applied as the rollover applies them (a held position or a node without a window takes no adverse point and starts one at the close) |
//! | `mdd_capital` | denominator of the max drawdown percentage: the account's net cash allocations in the row's currency (a symbol row takes its account's), their sum over the fund's accounts or over every account; `null` without a cash record, and while the row has neither a window nor a round that ended |
//! | `ended_mdd`, `ended_round_pnl` | symbol rows: the max drawdown and the P&L of the round that ended on the row's trading day; `null` when none did |
//!
//! The adverse point of a symbol row is its track's P&L to date at the adverse price of its
//! symbol's range for its position (the low for a long one, the high for a short one); that of a
//! total, fund, or account row, when one of its held tracks has a range, the sum over its tracks,
//! a track without a range or flat counting at its own `S`
//! ([`crate::engine::drawdown::node_adverse_s`]). Without ranges the rows are those of the closes
//! and marks alone. Order-level rows carry none of them.
//!
//! Total, fund, and account rows carry the summary of their day ([`DaySummary`]), over the accounts
//! of the node (a `total` row of a limited fund scope: the accounts of the funds inside it):
//!
//! | Field | Content |
//! |---|---|
//! | `cash` | `transfers`, `flows`, `cash`: the sums of the accounts' cash records in the row's currency, `cash` with the realized FX PnL of their FX tracks in it (the `cash` rows of K27 added up); `null` when none of them has a cash record or an FX track in that currency |
//! | `intraday_sum` | `realized`, `unrealized`, `partial`: the `intraday` figures of the node's tracks of the row's market and currency added up, the round trips' `round_sell_amt − round_buy_amt` and the unmatched rest `open_qty × M − open_cost` at each track's mark `M` (the close on an end-of-day row); `partial` when a track that traded no longer keeps every fill of its day, whose share is then left out |
//! | `session` | whether the row's trading day is a trading day of its market by the position calendar ([`crate::targets::PositionCalendar::is_trading_day`]) |
//!
//! An end-of-day revision of a kept day takes the cash its accounts' fills moved after that day
//! out of their fill flows ([`ViewCtx::later_flows`]), so its `cash` is that of the end of the
//! day with the transfers as they are when the revision is written.
//!
//! With `active_only` ([`PnlFilter::active_only`]) the symbol level keeps the active tracks
//! ([`is_active`]); the other levels are not affected.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::position::{
    fund_id_str, Amount, CashSums, Ccy, DrawdownEnded, DrawdownRecord, DrawdownWindow, FundId, IntradaySum, MarkPrice,
    OrderRow, PnlLevel, PositionKey, SymbolKey,
};
use kunlun_common::quote::QuoteSymbol;
use serde_json::{json, Map, Value};

use crate::engine::actor::{price_json, Engine};
use crate::engine::book::{ClassBook, Ledger, OrderPnL};
use crate::engine::calc::{self, MarkSource, PnlFigures};
use crate::engine::drawdown::{self, DrawdownNode, Extremes};
use crate::engine::intraday;
use crate::funding::{cash_settled, FundingBook};

/// The cash moved by fills booked after the ledger's trading day, per (account, currency)
/// ([`ViewCtx::later_flows`]).
pub type LaterFlows = BTreeMap<(FullAccount, Ccy), Amount>;

/// No fills after the ledger's trading day: the [`ViewCtx::later_flows`] of every read but an
/// end-of-day revision.
pub static NO_LATER_FLOWS: LaterFlows = BTreeMap::new();

/// What a view needs: the ledger, the marks of the read, the mark of each symbol with its
/// source, the price scale of each symbol, the accounts' cash, the price ranges of the day the
/// read measures, and whether the marks are the closes of the ledger's trading day.
pub struct ViewCtx<'a> {
    /// Ledger.
    pub ledger: &'a Ledger,
    /// `M` and `M_prev` of each symbol.
    pub marks: &'a dyn MarkSource,
    /// Mark with its source, when there is one.
    pub mark_of: &'a dyn Fn(&SymbolKey) -> Option<MarkPrice>,
    /// Price decimal places.
    pub scale_of: &'a dyn Fn(&SymbolKey) -> u8,
    /// Cash of the accounts: their deposits are the denominators of the max drawdown
    /// percentages.
    pub funding: &'a FundingBook,
    /// Price ranges of the symbols over the day of the read, the adverse points of the drawdown
    /// rows: at a close the ranges frozen for the day, otherwise those of the current day so far
    /// ([`Engine::today_ranges`]).
    pub ranges: &'a Extremes,
    /// Whether `marks` are the closes of the ledger's trading day (an end-of-day export): a row's
    /// drawdown window takes the adverse point and then the row's point as the day's close,
    /// exactly as the rollover applies them. Otherwise the window includes both without being
    /// started by them.
    pub at_close: bool,
    /// Whether a trading day (`YYYYMMDD`) of a market is a trading day by the position calendar
    /// ([`Engine::session_of`]): the `session` of the total, fund, and account rows.
    pub session_of: &'a dyn Fn(Market, u32) -> Option<bool>,
    /// The cash the fills booked after the ledger's trading day moved, per (account, currency),
    /// taken out of the accounts' fill flows in the `cash` of the rows: those of the later kept
    /// days and of the current day for an end-of-day revision of a kept day, none
    /// ([`NO_LATER_FLOWS`]) for every other read.
    pub later_flows: &'a LaterFlows,
}

/// The drawdown of one PnL row (see the module documentation): the node's window with the row's
/// own point, the denominator of its percentage, and on a symbol row the round that ended on the
/// row's trading day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowDrawdown {
    /// The window, the row's point included.
    pub window: Option<DrawdownWindow>,
    /// Denominator of the max drawdown percentage; `None` without a cash record, and when the
    /// row has neither a window nor a round that ended.
    pub capital: Option<Amount>,
    /// The round that ended on the row's trading day (symbol rows).
    pub ended: Option<DrawdownEnded>,
}

impl RowDrawdown {
    fn new(
        window: Option<DrawdownWindow>,
        ended: Option<DrawdownEnded>,
        capital: impl FnOnce() -> Option<Amount>,
    ) -> Self {
        let capital = if window.is_some() || ended.is_some() {
            capital()
        } else {
            None
        };
        RowDrawdown { window, capital, ended }
    }

    /// The K17 `drawdown` object of the row; `None` when it has neither a window nor a round that
    /// ended.
    pub fn record(&self) -> Option<DrawdownRecord> {
        DrawdownRecord::of(self.window.as_ref(), self.capital, self.ended.as_ref())
    }

    /// The row's drawdown fields.
    fn fields(&self) -> Map<String, Value> {
        let w = self.window;
        obj(json!({
            "dd_since_day": w.map(|w| w.since_day),
            "dd_base": w.map(|w| w.base),
            "dd_peak": w.map(|w| w.peak),
            "mdd": w.map(|w| w.mdd),
            "mdd_capital": self.capital,
            "ended_mdd": self.ended.map(|e| e.mdd),
            "ended_round_pnl": self.ended.map(|e| e.pnl),
        }))
    }
}

/// The drawdown of the row of track `book` (key `key`, currency `ccy`) whose P&L to date is `s`:
/// the adverse point of its position at its symbol's range in [`ViewCtx::ranges`], then the
/// row's point.
pub fn track_drawdown(ctx: &ViewCtx<'_>, key: &PositionKey, ccy: Ccy, book: &ClassBook, s: Amount) -> RowDrawdown {
    let mut t = book.dd;
    if let Some(adv) = drawdown::adverse_s(book, &key.sym, ctx.ranges) {
        t.extreme_point(adv);
    }
    if ctx.at_close {
        t.close_point(book.day, s, book.qty() != 0);
    } else if let Some(w) = t.window.as_mut() {
        w.point(s);
    }
    RowDrawdown::new(t.window, t.ended, || ctx.funding.transfers(&key.account, ccy))
}

/// The drawdown of the row of `node` in `market` and `ccy` whose P&L to date is `s`: the sum of
/// its tracks' adverse points when one of them has a range ([`drawdown::node_adverse_s`]), then
/// the row's point.
pub fn node_drawdown(ctx: &ViewCtx<'_>, node: DrawdownNode, market: Market, ccy: Ccy, s: Amount) -> RowDrawdown {
    let mut slot = ctx.ledger.node_window(node, market, ccy).copied();
    if let (Some(w), Some(adv)) = (
        slot.as_mut(),
        drawdown::node_adverse_s(ctx.ledger, ctx.marks, ctx.ranges, node, market, ccy, s),
    ) {
        w.extreme(adv);
    }
    if ctx.at_close {
        if let Some(day) = ctx.ledger.day(market) {
            DrawdownWindow::apply_close(&mut slot, day, s);
        }
    } else if let Some(w) = slot.as_mut() {
        w.point(s);
    }
    let funding = ctx.funding;
    RowDrawdown::new(slot, None, || match node {
        DrawdownNode::Total => funding.transfers_of(|_| true, ccy),
        DrawdownNode::Fund(b) => funding.transfers_of(|a| a.fund == b, ccy),
        DrawdownNode::Account(a) => funding.transfers(&a, ccy),
    })
}

/// The summary of the day of a total, fund, or account row (see the module documentation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DaySummary {
    /// The cash of the node's accounts in the row's currency; `None` when none of them has a cash
    /// record or an FX track in it.
    pub cash: Option<CashSums>,
    /// The day's fills of the node's tracks of the row's market and currency, matched and added up.
    pub intraday: IntradaySum,
    /// Whether the ledger's trading day of the row's market is a trading day; `None` before the
    /// market's first day.
    pub session: Option<bool>,
}

impl DaySummary {
    /// The summary of the row of `market` and `ccy` of the node whose accounts `accept` selects.
    pub fn of(ctx: &ViewCtx<'_>, market: Market, ccy: Ccy, accept: &dyn Fn(&FullAccount) -> bool) -> Self {
        let mut intraday = IntradaySum::default();
        for (k, _, book) in ctx
            .ledger
            .books()
            .filter(|(k, c, _)| k.market() == market && *c == ccy && accept(&k.account))
        {
            intraday.add(
                intraday::intraday(book).as_ref(),
                Amount::per_unit(&ctx.marks.marks(&k.sym).m),
            );
        }
        DaySummary {
            cash: node_cash(ctx, accept, ccy),
            intraday,
            session: ctx.ledger.day(market).and_then(|d| (ctx.session_of)(market, d)),
        }
    }

    /// The row's day summary fields.
    fn fields(&self) -> Map<String, Value> {
        obj(json!({ "cash": self.cash, "intraday_sum": self.intraday, "session": self.session }))
    }
}

/// The cash of the accounts `accept` selects in `ccy`: the sums of their cash records' `transfers`
/// and `flows` (the flows of [`ViewCtx::later_flows`] taken out), and `cash`, those two plus the
/// realized FX PnL of their FX tracks in `ccy`, as the K27 `cash` rows of the same accounts add up;
/// `None` when none of them has a cash record or an FX track in `ccy`.
pub fn node_cash(ctx: &ViewCtx<'_>, accept: &dyn Fn(&FullAccount) -> bool, ccy: Ccy) -> Option<CashSums> {
    let booked = ctx.funding.sum_of(accept, ccy);
    let fx: Vec<Amount> = ctx
        .ledger
        .books()
        .filter(|(k, c, _)| *c == ccy && !cash_settled(k.market()) && accept(&k.account))
        .map(|(k, _, book)| calc::day_figures(book, &ctx.marks.marks(&k.sym)).cum_realized)
        .collect();
    if booked.is_none() && fx.is_empty() {
        return None;
    }
    let e = booked.unwrap_or_default();
    let later: Amount = ctx
        .later_flows
        .iter()
        .filter(|((a, c), _)| *c == ccy && accept(a))
        .map(|(_, f)| *f)
        .sum();
    let flows = e.flows - later;
    Some(CashSums {
        transfers: e.transfers,
        flows,
        cash: e.transfers + flows + fx.into_iter().sum::<Amount>(),
    })
}

/// Whether the track `book` is active on its trading day: it holds a quantity, booked a fill, a fee,
/// or a tax on the day, or a round of it ended on the day. The symbol rows of `active_only`.
pub fn is_active(book: &ClassBook) -> bool {
    book.qty() != 0 || book.fills > 0 || !book.fee.is_zero() || !book.tax.is_zero() || book.round.ended_today.is_some()
}

/// Row filter; `None` matches everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PnlFilter {
    /// Fund.
    pub fund: Option<FundId>,
    /// Funds a read may see (K27's fund scope); `None` sees every fund.
    pub scope: Option<BTreeSet<FundId>>,
    /// Account.
    pub account: Option<FullAccount>,
    /// Symbol.
    pub symbol: Option<String>,
    /// Market.
    pub market: Option<Market>,
    /// Currency.
    pub ccy: Option<Ccy>,
    /// Symbol level only: just the active tracks ([`is_active`]).
    pub active_only: bool,
}

impl PnlFilter {
    /// Whether market `m` and currency `c` pass the market and currency filters.
    pub fn market_ccy(&self, m: Market, c: Ccy) -> bool {
        self.market.is_none_or(|x| x == m) && self.ccy.is_none_or(|x| x == c)
    }

    /// Whether fund `b` passes the fund filter and the scope.
    pub fn fund(&self, b: &FundId) -> bool {
        self.fund.is_none_or(|x| x == *b) && self.scope.as_ref().is_none_or(|s| s.contains(b))
    }

    /// Whether account `a` passes the fund, scope and account filters.
    pub fn account(&self, a: &FullAccount) -> bool {
        self.fund(&a.fund) && self.account.is_none_or(|x| x == *a)
    }

    fn track(&self, k: &PositionKey, c: Ccy) -> bool {
        self.account(&k.account)
            && self.market_ccy(k.market(), c)
            && self.symbol.as_deref().is_none_or(|s| s == &*k.sym.symbol)
    }
}

fn figures(f: &PnlFigures) -> Map<String, Value> {
    match serde_json::to_value(f) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn with_figures(mut base: Map<String, Value>, f: &PnlFigures) -> Value {
    base.extend(figures(f));
    Value::Object(base)
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Mark fields of one symbol.
fn mark_fields(ctx: &ViewCtx<'_>, sym: &SymbolKey) -> Map<String, Value> {
    let mk = ctx.marks.marks(sym);
    let m = (ctx.mark_of)(sym);
    obj(json!({
        "mark": price_json(m.map(|m| m.price)),
        "mark_kind": m.map_or("none", |m| m.kind.as_str()),
        "mark_ts_us": m.map(|m| m.ts_us),
        "mark_stale": m.is_some_and(|m| m.stale),
        "prev_close": price_json(Some(mk.m_prev).filter(|p| !p.is_zero())),
    }))
}

/// Mark sources of the symbols behind an aggregate row.
fn mark_summary<'a>(ctx: &ViewCtx<'_>, syms: impl Iterator<Item = &'a SymbolKey>) -> Map<String, Value> {
    let syms: BTreeSet<&SymbolKey> = syms.collect();
    let mut kinds: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut oldest: Option<i64> = None;
    for s in syms {
        match (ctx.mark_of)(s) {
            Some(m) => {
                *kinds.entry(m.kind.as_str()).or_default() += 1;
                oldest = Some(oldest.map_or(m.ts_us, |o| o.min(m.ts_us)));
            }
            None => *kinds.entry("none").or_default() += 1,
        }
    }
    obj(json!({ "mark_kinds": kinds, "oldest_mark_ts_us": oldest }))
}

fn sym_key(account: &FullAccount, sym: &SymbolKey, class: u8, prefix: &str) -> String {
    format!("{prefix}|{account}|{}|{class}", sym.symbol)
}

fn track_base(ctx: &ViewCtx<'_>, key: &PositionKey, ccy: Ccy, book: &ClassBook) -> Map<String, Value> {
    let mut m = obj(json!({
        "fund": fund_id_str(&key.account.fund),
        "full_account": key.account.to_string(),
        "market": key.market().as_str(),
        "symbol": key.sym.symbol.as_ref(),
        "trade_class": key.class.as_u8(),
        "ccy": ccy.as_str(),
        "trading_day": book.day,
    }));
    m.extend(mark_fields(ctx, &key.sym));
    m
}

fn symbol_row(ctx: &ViewCtx<'_>, key: &PositionKey, ccy: Ccy, book: &ClassBook) -> Value {
    let scale = (ctx.scale_of)(&key.sym);
    let mut m = track_base(ctx, key, ccy, book);
    m.extend(obj(json!({
        "level": "symbol",
        "node_key": sym_key(&key.account, &key.sym, key.class.as_u8(), "S"),
        "q_open": book.q_open,
        "qty": book.qty(),
        "cost": book.cost(),
        "avg_cost": price_json(book.avg_cost(scale)),
        "avg_px": price_json(book.avg_px(scale)),
        "lots": book.lots.len(),
        "carry_qty": book.carry_qty,
        "carry_cost": book.carry_cost,
        "fifo_rev": book.fifo_rev,
        "intraday": intraday::intraday(book),
    })));
    m.extend(round_fields(book, scale));
    let f = calc::day_figures(book, &ctx.marks.marks(&key.sym));
    m.extend(track_drawdown(ctx, key, ccy, book, calc::to_date(&f)).fields());
    with_figures(m, &f)
}

/// Round fields of a symbol row (see the module documentation).
fn round_fields(book: &ClassBook, scale: u8) -> Map<String, Value> {
    let c = book.round.costs(scale).unwrap_or_default();
    obj(json!({
        "lc": price_json(c.lc),
        "lc_qty": c.lc_qty,
        "lc_amt": c.lc_amt,
        "lc_fee": c.lc_fee,
        "lc_tax": c.lc_tax,
        "round_since_day": book.round.is_running().then_some(c.since_day),
        "ended_lc": price_json(c.ended_lc),
        "ended_qty": c.ended_qty,
    }))
}

fn order_fields(o: &OrderPnL) -> Map<String, Value> {
    obj(json!({
        "order_id": o.key.order_id,
        "order_day": o.key.trading_day,
        "side": o.side,
        "status": o.status,
        "order_qty": o.order_qty,
        "cum_qty": o.cum_qty,
        "fill_qty": o.fill_qty,
        "fill_amt": o.fill_amt,
        "open_qty": o.open_qty,
        "open_cost": o.open_cost,
        "fills": o.fills,
    }))
}

fn order_level_rows(ctx: &ViewCtx<'_>, key: &PositionKey, ccy: Ccy, book: &ClassBook) -> Vec<Value> {
    ctx.ledger
        .order_rows(key, ctx.marks)
        .into_iter()
        .map(|(row, f)| {
            let mut m = track_base(ctx, key, ccy, book);
            m.insert("level".into(), Value::from("order"));
            match row {
                OrderRow::Carry => {
                    m.insert("row".into(), Value::from("carry"));
                    m.insert(
                        "node_key".into(),
                        Value::from(sym_key(&key.account, &key.sym, key.class.as_u8(), "C")),
                    );
                    m.insert("qty".into(), Value::from(book.carry_qty));
                    m.insert("cost".into(), json!(book.carry_cost));
                }
                OrderRow::Order(k) => {
                    m.insert("row".into(), Value::from("order"));
                    m.insert("node_key".into(), Value::from(format!("O|{}", k.order_id)));
                    if let Some(o) = ctx.ledger.order(&k) {
                        m.extend(order_fields(o));
                    }
                }
            }
            with_figures(m, &f)
        })
        .collect()
}

/// PnL rows of `level`. The total level honors the market and currency filters and the scope
/// (a limited scope adds up the fund figures inside it), the fund level also the fund, the
/// account level also the account; the symbol and order levels honor every filter, the symbol
/// level also `active_only`.
pub fn pnl_rows(ctx: &ViewCtx<'_>, level: PnlLevel, filter: &PnlFilter) -> Vec<Value> {
    let ledger = ctx.ledger;
    match level {
        PnlLevel::Total => {
            let totals = match &filter.scope {
                None => ledger.total_figures(ctx.marks),
                Some(scope) => {
                    let mut sums: BTreeMap<(Market, Ccy), PnlFigures> = BTreeMap::new();
                    for b in ledger.funds().intersection(scope) {
                        for (k, f) in ledger.fund_figures(b, ctx.marks) {
                            *sums.entry(k).or_default() += f;
                        }
                    }
                    sums
                }
            };
            totals
                .into_iter()
                .filter(|((m, c), _)| filter.market_ccy(*m, *c))
                .map(|((m, c), f)| {
                    let scope = || {
                        ledger.books().filter(move |(k, ccy, _)| {
                            k.market() == m
                                && *ccy == c
                                && filter.scope.as_ref().is_none_or(|s| s.contains(&k.account.fund))
                        })
                    };
                    let accounts: BTreeSet<FullAccount> = scope().map(|(k, _, _)| k.account).collect();
                    let funds: BTreeSet<FundId> = accounts.iter().map(|a| a.fund).collect();
                    let syms: Vec<SymbolKey> = scope().map(|(k, _, _)| k.sym).collect();
                    let mut base = obj(json!({
                        "level": "total", "node_key": "T", "market": m.as_str(), "ccy": c.as_str(),
                        "trading_day": ledger.day(m), "funds": funds.len(), "accounts": accounts.len(),
                    }));
                    base.extend(mark_summary(ctx, syms.iter()));
                    // The total's window measures the whole book, not the funds of a limited scope.
                    let dd = match filter.scope {
                        None => node_drawdown(ctx, DrawdownNode::Total, m, c, calc::to_date(&f)),
                        Some(_) => RowDrawdown::default(),
                    };
                    base.extend(dd.fields());
                    let in_scope = |a: &FullAccount| filter.scope.as_ref().is_none_or(|s| s.contains(&a.fund));
                    base.extend(DaySummary::of(ctx, m, c, &in_scope).fields());
                    with_figures(base, &f)
                })
                .collect()
        }
        PnlLevel::Fund => {
            let mut out = Vec::new();
            for b in ledger.funds().into_iter().filter(|b| filter.fund(b)) {
                for ((m, c), f) in ledger.fund_figures(&b, ctx.marks) {
                    if !filter.market_ccy(m, c) {
                        continue;
                    }
                    let scope: Vec<PositionKey> = ledger
                        .books()
                        .filter(|(k, ccy, _)| k.account.fund == b && k.market() == m && *ccy == c)
                        .map(|(k, _, _)| k)
                        .collect();
                    let accounts: BTreeSet<FullAccount> = scope.iter().map(|k| k.account).collect();
                    let mut base = obj(json!({
                        "level": "fund", "node_key": format!("F|{}", fund_id_str(&b)), "fund": fund_id_str(&b),
                        "market": m.as_str(), "ccy": c.as_str(), "trading_day": ledger.day(m), "accounts": accounts.len(),
                    }));
                    base.extend(mark_summary(ctx, scope.iter().map(|k| &k.sym)));
                    base.extend(node_drawdown(ctx, DrawdownNode::Fund(b), m, c, calc::to_date(&f)).fields());
                    base.extend(DaySummary::of(ctx, m, c, &|a: &FullAccount| a.fund == b).fields());
                    out.push(with_figures(base, &f));
                }
            }
            out
        }
        PnlLevel::Account => {
            let mut out = Vec::new();
            for a in ledger.accounts().filter(|a| filter.account(a)) {
                for ((m, c), f) in ledger.account_figures(a, ctx.marks) {
                    if !filter.market_ccy(m, c) {
                        continue;
                    }
                    let syms: Vec<SymbolKey> = ledger
                        .books()
                        .filter(|(k, ccy, _)| k.account == *a && k.market() == m && *ccy == c)
                        .map(|(k, _, _)| k.sym)
                        .collect();
                    let mut base = obj(json!({
                        "level": "account", "node_key": format!("A|{a}"), "fund": fund_id_str(&a.fund),
                        "full_account": a.to_string(), "market": m.as_str(), "ccy": c.as_str(), "trading_day": ledger.day(m),
                    }));
                    base.extend(mark_summary(ctx, syms.iter()));
                    base.extend(node_drawdown(ctx, DrawdownNode::Account(*a), m, c, calc::to_date(&f)).fields());
                    base.extend(DaySummary::of(ctx, m, c, &|x: &FullAccount| x == a).fields());
                    out.push(with_figures(base, &f));
                }
            }
            out
        }
        PnlLevel::Symbol => ledger
            .books()
            .filter(|(k, c, b)| filter.track(k, *c) && (!filter.active_only || is_active(b)))
            .map(|(k, c, b)| symbol_row(ctx, &k, c, b))
            .collect(),
        PnlLevel::Order => ledger
            .books()
            .filter(|(k, c, _)| filter.track(k, *c))
            .flat_map(|(k, c, b)| order_level_rows(ctx, &k, c, b))
            .collect(),
    }
}

/// Lot rows of the matching tracks, oldest lot first; `day` overrides the trading day reported.
pub fn lot_rows(ctx: &ViewCtx<'_>, filter: &PnlFilter, day: Option<u32>) -> Vec<Value> {
    let mut out = Vec::new();
    for (k, c, book) in ctx.ledger.books().filter(|(k, c, _)| filter.track(k, *c)) {
        let mark = (ctx.mark_of)(&k.sym);
        for lot in book.lots.iter() {
            out.push(json!({
                "kind": "lot",
                "trading_day": day.unwrap_or(book.day),
                "market": k.market().as_str(),
                "fund": fund_id_str(&k.account.fund),
                "full_account": k.account.to_string(),
                "symbol": k.sym.symbol.as_ref(),
                "trade_class": k.class.as_u8(),
                "ccy": c.as_str(),
                "open_exec_id": lot.open_exec_id.as_ref(),
                "open_order_id": lot.open_order.order_id,
                "open_day": lot.open_day,
                "qty": lot.qty,
                "open_px": lot.px.to_string(),
                "open_fee": lot.ch.fee,
                "open_tax": lot.ch.tax,
                "cost": lot.cost(),
                "mark": price_json(mark.map(|m| m.price)),
                "mark_ts_us": mark.map(|m| m.ts_us),
            }));
        }
    }
    out
}

fn engine_ctx<'a>(
    e: &'a Engine,
    view: &'a dyn MarkSource,
    mark_of: &'a dyn Fn(&SymbolKey) -> Option<MarkPrice>,
    scale_of: &'a dyn Fn(&SymbolKey) -> u8,
    session_of: &'a dyn Fn(Market, u32) -> Option<bool>,
    ranges: &'a Extremes,
) -> ViewCtx<'a> {
    ViewCtx {
        ledger: e.ledger(),
        marks: view,
        mark_of,
        scale_of,
        funding: e.funding(),
        ranges,
        at_close: false,
        session_of,
        later_flows: &NO_LATER_FLOWS,
    }
}

fn envelope(e: &Engine, mut body: Map<String, Value>) -> Value {
    let days: Map<String, Value> = Market::ALL
        .iter()
        .map(|m| {
            (
                m.as_str().to_string(),
                e.ledger().day(*m).map_or(Value::Null, Value::from),
            )
        })
        .collect();
    body.insert("as_of_us".into(), Value::from(e.now_us()));
    body.insert("trading_days".into(), Value::Object(days));
    Value::Object(body)
}

/// `/admin/pnl` body.
pub fn pnl(e: &Engine, level: PnlLevel, filter: &PnlFilter) -> Value {
    let now = e.now_us();
    let view = e.marks().view(now);
    let mark_of = |s: &SymbolKey| e.marks().mark(s, now);
    let scale_of = |s: &SymbolKey| e.settings().price_scale(s);
    let session_of = |m: Market, d: u32| e.session_of(m, d);
    let ranges = e.today_ranges();
    let ctx = engine_ctx(e, &view, &mark_of, &scale_of, &session_of, &ranges);
    let rows = pnl_rows(&ctx, level, filter);
    envelope(
        e,
        obj(json!({ "level": level.as_str(), "drawdown_basis": e.drawdown_basis(), "rows": rows })),
    )
}

/// `/admin/positions` body: the symbol rows.
pub fn positions(e: &Engine, filter: &PnlFilter) -> Value {
    let now = e.now_us();
    let view = e.marks().view(now);
    let mark_of = |s: &SymbolKey| e.marks().mark(s, now);
    let scale_of = |s: &SymbolKey| e.settings().price_scale(s);
    let session_of = |m: Market, d: u32| e.session_of(m, d);
    let ranges = e.today_ranges();
    let ctx = engine_ctx(e, &view, &mark_of, &scale_of, &session_of, &ranges);
    let rows = pnl_rows(&ctx, PnlLevel::Symbol, filter);
    envelope(
        e,
        obj(json!({ "drawdown_basis": e.drawdown_basis(), "positions": rows })),
    )
}

/// `/admin/lots` body.
pub fn lots(e: &Engine, filter: &PnlFilter) -> Value {
    let now = e.now_us();
    let view = e.marks().view(now);
    let mark_of = |s: &SymbolKey| e.marks().mark(s, now);
    let scale_of = |s: &SymbolKey| e.settings().price_scale(s);
    let session_of = |m: Market, d: u32| e.session_of(m, d);
    let ranges = Extremes::new();
    let ctx = engine_ctx(e, &view, &mark_of, &scale_of, &session_of, &ranges);
    envelope(e, obj(json!({ "lots": lot_rows(&ctx, filter, None) })))
}

/// `/admin/orders` body: orders of the current trading days with their figures, and the kept
/// orders of earlier days (`"archived": true`, without mark-dependent figures).
pub fn orders(e: &Engine, filter: &PnlFilter, day: Option<u32>) -> Value {
    let now = e.now_us();
    let view = e.marks().view(now);
    let keep = |o: &OrderPnL| {
        let ccy = e.ledger().ccy_of(&o.pos.sym).unwrap_or(Ccy::CNY);
        filter.track(&o.pos, ccy) && day.is_none_or(|d| d == o.key.trading_day)
    };
    let row = |o: &OrderPnL, archived: bool| {
        let mut m = obj(json!({
            "fund": fund_id_str(&o.pos.account.fund),
            "full_account": o.pos.account.to_string(),
            "market": o.pos.market().as_str(),
            "symbol": o.pos.sym.symbol.as_ref(),
            "trade_class": o.pos.class.as_u8(),
            "ccy": e.ledger().ccy_of(&o.pos.sym).map(|c| c.as_str().to_string()),
            "archived": archived,
            "fee": o.fee,
            "tax": o.tax,
            "realized": o.realized,
        }));
        m.extend(order_fields(o));
        if !archived {
            let f = calc::order_figures(o, &view.marks(&o.pos.sym).m);
            m.extend(figures(&f));
            let mk = e.marks().mark(&o.pos.sym, now);
            m.insert("mark".into(), price_json(mk.map(|x| x.price)));
            m.insert("mark_kind".into(), Value::from(mk.map_or("none", |x| x.kind.as_str())));
        }
        Value::Object(m)
    };
    let mut rows: Vec<Value> = e.ledger().orders().filter(|o| keep(o)).map(|o| row(o, false)).collect();
    for days in e.archive().values() {
        for os in days.values() {
            rows.extend(os.iter().filter(|o| keep(o)).map(|o| row(o, true)));
        }
    }
    envelope(e, obj(json!({ "orders": rows })))
}

/// Quote of `sym` at `now`: price, source time, time received, reported status, freshness
/// deadline (`null`: none, fresh for `stale_ms` after it was received), and whether it is stale;
/// `null` without one.
fn quote_json(e: &Engine, sym: &SymbolKey, now: i64) -> Value {
    let board = e.marks();
    match (board.quote_entry(sym), board.quote(sym, now)) {
        (Some(q), Some(m)) => json!({
            "price": q.price.to_string(),
            "ts_us": q.ts_us,
            "received_us": q.received_us,
            "status": q.status.as_str(),
            "fresh_until_us": q.fresh_until_us,
            "stale": m.stale,
        }),
        _ => Value::Null,
    }
}

/// `/admin/marks` body: the quote state and every symbol with a price, a position, or a bar of its
/// market's current trading day, with its mark, its source, each source's price, and its price
/// range of the day so far.
pub fn marks(e: &Engine) -> Value {
    let now = e.now_us();
    let board = e.marks();
    let mut syms = board.symbols();
    syms.extend(e.ledger().books().map(|(k, _, _)| k.sym));
    let st = board.state();
    syms.extend(
        st.bars
            .keys()
            .filter(|(s, d)| e.ledger().day(s.market) == Some(*d))
            .map(|(s, _)| s.clone()),
    );
    let day_range = |s: &SymbolKey| {
        let day = e.ledger().day(s.market)?;
        let r = board.day_range(s, day)?;
        let bars = st.bars.get(&(s.clone(), day)).map_or(0, BTreeMap::len);
        Some(json!({ "low": r.low.to_string(), "high": r.high.to_string(), "bars": bars }))
    };
    let entry = |m: &BTreeMap<SymbolKey, crate::engine::mark::MarkEntry>, s: &SymbolKey| {
        m.get(s).map_or(
            Value::Null,
            |x| json!({ "price": x.price.to_string(), "ts_us": x.ts_us }),
        )
    };
    let rows: Vec<Value> = syms
        .iter()
        .map(|s| {
            let m = board.mark(s, now);
            json!({
                "market": s.market.as_str(),
                "symbol": s.symbol.as_ref(),
                "mark": price_json(m.map(|x| x.price)),
                "mark_kind": m.map_or("none", |x| x.kind.as_str()),
                "mark_ts_us": m.map(|x| x.ts_us),
                "mark_stale": m.is_some_and(|x| x.stale),
                "prev_close": price_json(board.prev_close(s)),
                "manual": entry(&st.manual, s),
                "last_trade": entry(&st.last_trade, s),
                "quote": quote_json(e, s, now),
                "quote_prev_close": entry(&st.quote_prev_close, s),
                "quote_close": st.quote_close.get(s).map_or(Value::Null, |c| json!({ "trading_day": c.day, "price": c.price.to_string(), "ts_us": c.ts_us })),
                "frozen_prev_close": entry(&st.prev_close, s),
                "seed": entry(&st.seed, s),
                "day_range": day_range(s),
            })
        })
        .collect();
    envelope(e, obj(json!({ "quote": e.quote_status(), "marks": rows })))
}

/// `/admin/quote/watchlist` body: the quote state (with the subscription at the quote service:
/// link, counters, market states) and the poll list, each symbol with the sources that put it
/// there, its latest quote (`last_quote_us`: when it was last received), whether the source last
/// reported it unknown, and, with a subscription, its state there (`active`, `pending`,
/// `unknown`, or `refused` with the error code).
pub fn watchlist(e: &Engine) -> Value {
    let now = e.now_us();
    let list = e.poll_list();
    let subscription = e.quotes.as_ref().and_then(|l| l.subscription.as_ref());
    let rows: Vec<Value> = list
        .entries
        .iter()
        .map(|p| {
            json!({
                "market": p.sym.market.as_str(),
                "symbol": p.sym.symbol.as_ref(),
                "sources": p.sources(),
                "quote": quote_json(e, &p.sym, now),
                "last_quote_us": e.marks().quote_entry(&p.sym).map(|q| q.received_us),
                "unknown": e.quote_unknown(&p.sym),
                "subscription": subscription.map(|s| s.symbol(&QuoteSymbol::of(&p.sym))),
            })
        })
        .collect();
    envelope(
        e,
        obj(json!({ "quote": e.quote_status(), "count": rows.len(), "symbols": rows })),
    )
}

/// `/admin/targets` body: the `[targets]` settings, the target calendar, the target day a change
/// of an A-share symbol made now gets, the number of active targets, and every key of the
/// accounts `account` selects with its version, active target (`in_force`: its day is not over),
/// last event, and last expiry.
pub fn targets(e: &Engine, account: Option<FullAccount>) -> Value {
    let s = &e.settings().targets;
    let keys: Vec<Value> = e
        .targets()
        .iter()
        .filter(|(k, _)| account.is_none_or(|a| a == k.account))
        .map(|(k, st)| {
            let market_day = e.ledger().day(k.market).unwrap_or(0);
            json!({
                "account": k.account.to_string(),
                "market": k.market.as_str(),
                "symbol": k.symbol,
                "rev": st.rev,
                "active": st.active,
                "in_force": st.active_on(market_day).is_some(),
                "last": st.last,
                "last_expire": st.last_expire,
            })
        })
        .collect();
    envelope(
        e,
        obj(json!({
            "enabled": s.enabled,
            "max_amount": s.max_amount.to_string(),
            "max_per_account": s.max_per_account,
            "calendar": e.settings().target_calendar.status(),
            "target_day": { "cna": e.target_day(Market::CnA) },
            "active": e.targets().active_total(),
            "keys": keys,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::round::Leg;

    #[test]
    fn a_flat_track_is_active_with_a_fill_a_charge_or_a_round_that_ended() {
        let flat = ClassBook::new(20261110);
        assert!(!is_active(&flat), "flat and untouched on its day");
        let with = |f: fn(&mut ClassBook)| {
            let mut b = flat.clone();
            f(&mut b);
            is_active(&b)
        };
        assert!(with(|b| b.fills = 1));
        assert!(with(|b| b.fee = Amount::from_units(5)));
        assert!(with(|b| b.tax = Amount::from_units(1)));
        // A round that ended on the day without a fill: shares recalled down to zero.
        assert!(with(|b| b.round.ended_today = Some((1, Leg::default()))));
    }
}
