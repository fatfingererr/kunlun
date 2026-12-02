//! K17 records built from the engine's state, the WAL, and the end-of-day exports.
//!
//! | Source | Records |
//! |---|---|
//! | WAL `FillRec` | one [`FillRecord`] and one [`MatchRecord`] per closed lot, with the fill's FIFO revision ([`fill_records`]) |
//! | WAL `RecalcRec` | one [`MatchRecord`] per match of a rebuilt day, with its new FIFO revision ([`recalc_records`]) |
//! | WAL `TransferRec` | one [`MatchRecord`] per lot a recall of shares at a cost basis took, with the track's FIFO revision ([`transfer_records`]) |
//! | WAL `TargetRec` | one [`TargetEventRecord`] per target change: set, clear, expiry, or revision of an expiry's day totals ([`target_event_record`]) |
//! | ledger and marks | one [`PnlRecord`] per node: the level's figures with the node's identity and, below the account level, its mark ([`node_records`], [`level_records`]) |
//! | mark board | one [`MarkRecord`] per symbol ([`mark_record`]) |
//! | end-of-day files | the final [`PnlRecord`]s (`is_final`), the open lots ([`LotRecord`]), and the closes ([`MarkRecord`]) of one market and day ([`eod_records`]) |
//!
//! Records carry the same figures as `/admin/pnl`: aggregates (`total`, `fund`, `account`) have
//! no quantity, cost, or mark of their own (`mark_kind` = `none`); `fund` and `total` count their
//! accounts; a carry row carries the carried quantity and cost; an order row its open quantity
//! and cost and its `order_id`; a symbol row the FIFO revision of its track's day (`fifo_rev`, live
//! and final), which names the `rev` of the track's current matches, and the round of its track
//! (`round`: the running round's closes and liquidation cost, and the last round that ended on the
//! day; live and final, absent when there is neither). Prices are sent as exact decimal amounts.
//!
//! Symbol, account, fund, and total records carry the drawdown of their node (`drawdown`, the
//! fields of the row's `dd_*`, `mdd`, `mdd_capital`, `ended_mdd`, `ended_round_pnl`, see
//! [`crate::query::views`]): live and sampled records with the row's mark as its point, final
//! records with the day's close applied as the rollover applies it; absent when the node has
//! neither a window nor a round that ended on the day, and on order records.
//!
//! Every record carries `market_value`. Account, fund, and total records carry the summary of
//! their day ([`crate::query::views::DaySummary`]): `cash`, `intraday_sum`, and `session`, live,
//! sampled, and final alike (a final record takes them from its end-of-day line; a line without
//! them, as an earlier release wrote, gives a record without them).

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::Asset;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{
    fund_id_str, Amount, CashSums, Ccy, DrawdownEnded, DrawdownRecord, DrawdownWindow, FillRecord, FundId, IntradaySum,
    LotRecord, MarkKind, MarkRecord, MatchRecord, OrderRow, PnlLevel, PnlRecord, PositionKey, RoundCosts, SymbolKey,
    TargetEventRecord, TradeClass,
};
use serde_json::Value;

use super::dirty::Node;
use crate::engine::calc::{self, PnlFigures};
use crate::engine::drawdown::DrawdownNode;
use crate::engine::intraday;
use crate::engine::transfer::recall_exec_id;
use crate::query::views::{node_drawdown, track_drawdown, DaySummary, ViewCtx};
use crate::store::dto::MatchDto;
use crate::store::eod::EodDay;
use crate::store::wal::{FillRec, RecalcRec, TargetRec, TransferRec};

/// A price as an exact amount.
pub fn px(p: &Price) -> Amount {
    Amount::per_unit(p)
}

/// The fill and the FIFO matches of one WAL fill record applied at `applied_us`.
pub fn fill_records(rec: &FillRec, applied_us: i64) -> Result<(FillRecord, Vec<MatchRecord>), String> {
    let f = &rec.fill;
    let fill = FillRecord {
        exec_id: f.exec_id.clone(),
        trading_day: f.trading_day,
        market: f.market.as_u8(),
        full_account: f.account.to_string(),
        fund: f.account.fund_str().to_string(),
        symbol: f.symbol.clone(),
        trade_class: f.class.as_u8(),
        order_id: f.order_id,
        side: f.side.as_u8(),
        qty: f.qty,
        px: px(&f.px),
        amount: f.amount,
        fee: f.fee,
        tax: f.tax,
        ch_source: f.ch_source.as_str().to_string(),
        ccy: f.ccy.to_string(),
        transact_us: f.transact_time_us,
        applied_us,
        source: f.source.clone(),
    };
    let track = Track {
        trading_day: f.trading_day,
        market: f.market.as_u8(),
        account: f.account.to_string(),
        symbol: &f.symbol,
        class: f.class.as_u8(),
        rev: rec.fifo_rev,
    };
    let matches = rec
        .effect
        .matches
        .iter()
        .map(|m| track.record(&f.exec_id, f.order_id, m))
        .collect();
    Ok((fill, matches))
}

/// The identity a match record takes from its track and day.
struct Track<'a> {
    trading_day: u32,
    market: u8,
    account: String,
    symbol: &'a str,
    class: u8,
    rev: u32,
}

impl Track<'_> {
    fn record(&self, close_exec_id: &str, close_order_id: u64, m: &MatchDto) -> MatchRecord {
        MatchRecord {
            close_exec_id: close_exec_id.to_string(),
            open_exec_id: m.open_exec_id.clone(),
            rev: self.rev,
            trading_day: self.trading_day,
            market: self.market,
            full_account: self.account.clone(),
            symbol: self.symbol.to_string(),
            trade_class: self.class,
            close_order_id,
            open_order_id: m.open_order_id,
            open_day: m.open_day,
            qty: m.qty,
            open_px: px(&m.open_px),
            close_px: px(&m.close_px),
            open_fee: m.open_fee,
            open_tax: m.open_tax,
            close_fee: m.close_fee,
            close_tax: m.close_tax,
            cost: m.cost,
            realized: m.realized,
        }
    }
}

/// The FIFO matches of one recalculation record, with its revision.
pub fn recalc_records(rec: &RecalcRec) -> Vec<MatchRecord> {
    let track = Track {
        trading_day: rec.day,
        market: rec.market.as_u8(),
        account: rec.account.to_string(),
        symbol: &rec.symbol,
        class: rec.class.as_u8(),
        rev: rec.fifo_rev,
    };
    rec.matches
        .iter()
        .map(|m| track.record(&m.close_exec_id, m.close_order_id, &m.matched))
        .collect()
}

/// The FIFO matches of one transfer record: those of a recall of shares at a cost basis, one per
/// lot taken (closing ExecID `RECALL-{txn_uid}`, closing order 0, the basis as the closing price
/// without fee or tax), on the trading day of the recall with the track's revision; none for
/// every other transfer.
pub fn transfer_records(rec: &TransferRec) -> Vec<MatchRecord> {
    let Asset::Stock { market, symbol } = &rec.transfer.asset else {
        return Vec::new();
    };
    let track = Track {
        trading_day: rec.day,
        market: market.as_u8(),
        account: rec.transfer.full_account.to_string(),
        symbol,
        class: TradeClass::Cash.as_u8(),
        rev: rec.fifo_rev,
    };
    let close = recall_exec_id(&rec.transfer.txn_uid);
    rec.matches.iter().map(|m| track.record(&close, 0, m)).collect()
}

/// The target event of one WAL target record: the account's fund, the sides as their codes, the
/// session, request, and note of a client's change (absent on the rollover's, which has none),
/// and the day totals an expiry or a revision carries.
pub fn target_event_record(rec: &TargetRec) -> TargetEventRecord {
    let legs = rec.legs.as_ref();
    TargetEventRecord {
        full_account: rec.account.to_string(),
        fund: rec.account.fund_str().to_string(),
        market: rec.market.as_u8(),
        symbol: rec.symbol.clone(),
        ccy: rec.ccy.to_string(),
        rev: rec.rev,
        revision: rec.revision,
        base_rev: rec.base_rev,
        trading_day: rec.day,
        action: rec.action.as_str().to_string(),
        side: rec.side.map(Side::as_u8),
        amount: rec.amount,
        prev_side: rec.prev_side.map(Side::as_u8),
        prev_amount: rec.prev_amount,
        source: rec.source.as_str().to_string(),
        session_id: (rec.session_id != 0).then_some(rec.session_id),
        request_id: (rec.request_id != 0).then_some(rec.request_id),
        note: (!rec.note.is_empty()).then(|| rec.note.clone()),
        ts_us: rec.ts_us,
        day_buy_qty: legs.map(|l| l.buy_qty),
        day_buy_amt: legs.map(|l| l.buy_amt),
        day_sell_qty: legs.map(|l| l.sell_qty),
        day_sell_amt: legs.map(|l| l.sell_amt),
    }
}

/// Accounts behind each total and fund node, gathered in one pass over the books.
#[derive(Debug, Default)]
struct Scope {
    total: BTreeMap<(Market, Ccy), BTreeSet<FullAccount>>,
    fund: BTreeMap<(FundId, Market, Ccy), BTreeSet<FullAccount>>,
}

impl Scope {
    fn of(ctx: &ViewCtx<'_>) -> Self {
        let mut s = Scope::default();
        for (k, c, _) in ctx.ledger.books() {
            s.total.entry((k.market(), c)).or_default().insert(k.account);
            s.fund
                .entry((k.account.fund, k.market(), c))
                .or_default()
                .insert(k.account);
        }
        s
    }

    fn total(&self, m: Market, c: Ccy) -> u32 {
        self.total.get(&(m, c)).map_or(0, |a| a.len() as u32)
    }

    fn fund(&self, b: &FundId, m: Market, c: Ccy) -> u32 {
        self.fund.get(&(*b, m, c)).map_or(0, |a| a.len() as u32)
    }
}

/// A record with `f`'s figures and nothing else set.
fn base(day: u32, m: Market, c: Ccy, level: PnlLevel, node_key: String, f: &PnlFigures, version: u64) -> PnlRecord {
    PnlRecord {
        trading_day: day,
        market: m.as_u8(),
        ccy: c.to_string(),
        level: level.as_u8(),
        node_key,
        fund: None,
        full_account: None,
        symbol: None,
        trade_class: None,
        order_id: None,
        version,
        is_final: false,
        revision: 0,
        fifo_rev: 0,
        q_open: None,
        qty: None,
        cost: None,
        avg_cost: None,
        avg_px: None,
        mark: None,
        mark_kind: MarkKind::None.as_str().to_string(),
        mark_ts_us: None,
        carry: f.carry,
        trading: f.trading,
        day_pnl: f.day_pnl,
        fee: f.fee,
        tax: f.tax,
        day_net: f.day_net,
        realized: f.realized,
        unrealized: f.unrealized,
        cum_realized: f.cum_realized,
        cum_fee: f.cum_fee,
        cum_tax: f.cum_tax,
        market_value: Some(f.market_value),
        accounts: None,
        intraday: None,
        round: None,
        drawdown: None,
        cash: None,
        intraday_sum: None,
        session: None,
    }
}

/// `r` with the summary of its day `s`.
fn with_day(mut r: PnlRecord, s: DaySummary) -> PnlRecord {
    r.cash = s.cash;
    r.intraday_sum = Some(s.intraday);
    r.session = s.session;
    r
}

/// Builds the records of nodes against one state.
struct Builder<'a, 'c> {
    ctx: &'a ViewCtx<'c>,
    version: u64,
    scope: Option<Scope>,
}

impl Builder<'_, '_> {
    fn day(&self, m: Market, fallback: u32) -> u32 {
        self.ctx.ledger.day(m).unwrap_or(fallback)
    }

    fn scope(&mut self) -> &Scope {
        let ctx = self.ctx;
        self.scope.get_or_insert_with(|| Scope::of(ctx))
    }

    fn total(&mut self, out: &mut Vec<PnlRecord>, only: Option<(Market, Ccy)>) {
        let figures = self.ctx.ledger.total_figures(self.ctx.marks);
        for ((m, c), f) in figures {
            if only.is_some_and(|x| x != (m, c)) {
                continue;
            }
            let accounts = self.scope().total(m, c);
            let mut r = base(self.day(m, 0), m, c, PnlLevel::Total, "T".into(), &f, self.version);
            r.accounts = Some(accounts);
            r.drawdown = node_drawdown(self.ctx, DrawdownNode::Total, m, c, calc::to_date(&f)).record();
            out.push(with_day(r, DaySummary::of(self.ctx, m, c, &|_| true)));
        }
    }

    fn fund(&mut self, out: &mut Vec<PnlRecord>, b: &FundId, only: Option<(Market, Ccy)>) {
        let figures = self.ctx.ledger.fund_figures(b, self.ctx.marks);
        for ((m, c), f) in figures {
            if only.is_some_and(|x| x != (m, c)) {
                continue;
            }
            let accounts = self.scope().fund(b, m, c);
            let mut r = base(
                self.day(m, 0),
                m,
                c,
                PnlLevel::Fund,
                format!("F|{}", fund_id_str(b)),
                &f,
                self.version,
            );
            r.fund = Some(fund_id_str(b).to_string());
            r.accounts = Some(accounts);
            r.drawdown = node_drawdown(self.ctx, DrawdownNode::Fund(*b), m, c, calc::to_date(&f)).record();
            out.push(with_day(
                r,
                DaySummary::of(self.ctx, m, c, &|a: &FullAccount| a.fund == *b),
            ));
        }
    }

    fn account(&self, out: &mut Vec<PnlRecord>, a: &FullAccount, only: Option<(Market, Ccy)>) {
        for ((m, c), f) in self.ctx.ledger.account_figures(a, self.ctx.marks) {
            if only.is_some_and(|x| x != (m, c)) {
                continue;
            }
            let mut r = base(
                self.day(m, 0),
                m,
                c,
                PnlLevel::Account,
                format!("A|{a}"),
                &f,
                self.version,
            );
            r.fund = Some(a.fund_str().to_string());
            r.full_account = Some(a.to_string());
            r.drawdown = node_drawdown(self.ctx, DrawdownNode::Account(*a), m, c, calc::to_date(&f)).record();
            out.push(with_day(r, DaySummary::of(self.ctx, m, c, &|x: &FullAccount| x == a)));
        }
    }

    /// Identity and mark of a track's rows.
    fn track(
        &self,
        key: &PositionKey,
        ccy: Ccy,
        level: PnlLevel,
        node_key: String,
        f: &PnlFigures,
        day: u32,
    ) -> PnlRecord {
        let mut r = base(
            self.day(key.market(), day),
            key.market(),
            ccy,
            level,
            node_key,
            f,
            self.version,
        );
        r.fund = Some(key.account.fund_str().to_string());
        r.full_account = Some(key.account.to_string());
        r.symbol = Some(key.sym.symbol.to_string());
        r.trade_class = Some(key.class.as_u8());
        if let Some(mk) = (self.ctx.mark_of)(&key.sym) {
            r.mark = Some(px(&mk.price));
            r.mark_kind = mk.kind.as_str().to_string();
            r.mark_ts_us = Some(mk.ts_us);
        }
        r
    }

    fn symbol(&self, out: &mut Vec<PnlRecord>, key: &PositionKey) {
        let (Some(book), Some(ccy)) = (self.ctx.ledger.book(key), self.ctx.ledger.ccy_of(&key.sym)) else {
            return;
        };
        let f = calc::day_figures(book, &self.ctx.marks.marks(&key.sym));
        let scale = (self.ctx.scale_of)(&key.sym);
        let mut r = self.track(
            key,
            ccy,
            PnlLevel::Symbol,
            format!("S|{}|{}|{}", key.account, key.sym.symbol, key.class.as_u8()),
            &f,
            book.day,
        );
        r.q_open = Some(book.q_open);
        r.qty = Some(book.qty());
        r.cost = Some(book.cost());
        r.fifo_rev = book.fifo_rev;
        r.avg_cost = book.avg_cost(scale).as_ref().map(px);
        r.avg_px = book.avg_px(scale).as_ref().map(px);
        r.intraday = intraday::intraday(book);
        r.round = book.round.costs(scale);
        r.drawdown = track_drawdown(self.ctx, key, ccy, book, calc::to_date(&f)).record();
        out.push(r);
    }

    fn orders(&self, out: &mut Vec<PnlRecord>, key: &PositionKey) {
        let (Some(book), Some(ccy)) = (self.ctx.ledger.book(key), self.ctx.ledger.ccy_of(&key.sym)) else {
            return;
        };
        for (row, f) in self.ctx.ledger.order_rows(key, self.ctx.marks) {
            match row {
                OrderRow::Carry => {
                    let mut r = self.track(
                        key,
                        ccy,
                        PnlLevel::Order,
                        format!("C|{}|{}|{}", key.account, key.sym.symbol, key.class.as_u8()),
                        &f,
                        book.day,
                    );
                    r.qty = Some(book.carry_qty);
                    r.cost = Some(book.carry_cost);
                    out.push(r);
                }
                OrderRow::Order(k) => {
                    let mut r = self.track(key, ccy, PnlLevel::Order, format!("O|{}", k.order_id), &f, book.day);
                    r.order_id = Some(k.order_id);
                    if let Some(o) = self.ctx.ledger.order(&k) {
                        r.qty = Some(o.open_qty);
                        r.cost = Some(o.open_cost);
                    }
                    out.push(r);
                }
            }
        }
    }
}

/// Records of `nodes`, all with `version`.
pub fn node_records(ctx: &ViewCtx<'_>, nodes: &BTreeSet<Node>, version: u64) -> Vec<PnlRecord> {
    let mut b = Builder {
        ctx,
        version,
        scope: None,
    };
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        match n {
            Node::Total(m, c) => b.total(&mut out, Some((*m, *c))),
            Node::Fund(br, m, c) => b.fund(&mut out, br, Some((*m, *c))),
            Node::Account(a, m, c) => b.account(&mut out, a, Some((*m, *c))),
            Node::Symbol(k) => b.symbol(&mut out, k),
            Node::Orders(k) => b.orders(&mut out, k),
        }
    }
    out
}

/// Records of every node of `level`, all with `version`.
pub fn level_records(ctx: &ViewCtx<'_>, level: PnlLevel, version: u64) -> Vec<PnlRecord> {
    let mut b = Builder {
        ctx,
        version,
        scope: None,
    };
    let mut out = Vec::new();
    match level {
        PnlLevel::Total => b.total(&mut out, None),
        PnlLevel::Fund => {
            for br in ctx.ledger.funds() {
                b.fund(&mut out, &br, None);
            }
        }
        PnlLevel::Account => {
            for a in ctx.ledger.accounts() {
                b.account(&mut out, a, None);
            }
        }
        PnlLevel::Symbol => {
            for (k, _, _) in ctx.ledger.books() {
                b.symbol(&mut out, &k);
            }
        }
        PnlLevel::Order => {
            for (k, _, _) in ctx.ledger.books() {
                b.orders(&mut out, &k);
            }
        }
    }
    out
}

/// The mark record of `sym` on `day`, when it has a mark.
pub fn mark_record(ctx: &ViewCtx<'_>, sym: &SymbolKey, day: u32, prev_close: Option<Price>) -> Option<MarkRecord> {
    let mk = (ctx.mark_of)(sym)?;
    Some(MarkRecord {
        trading_day: day,
        market: sym.market.as_u8(),
        symbol: sym.symbol.to_string(),
        mark: px(&mk.price),
        kind: mk.kind.as_str().to_string(),
        ts_us: mk.ts_us,
        prev_close: prev_close.as_ref().map(px),
        close: None,
    })
}

/// The records of one end-of-day export.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EodRecords {
    /// Final figures of every node.
    pub pnl: Vec<PnlRecord>,
    /// Open lots at the end of the day.
    pub lots: Vec<LotRecord>,
    /// Closes.
    pub marks: Vec<MarkRecord>,
}

impl EodRecords {
    /// Number of records.
    pub fn len(&self) -> usize {
        self.pnl.len() + self.lots.len() + self.marks.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn s<'v>(v: &'v Value, k: &str) -> Option<&'v str> {
    v.get(k).and_then(Value::as_str)
}

fn amount(v: &Value, k: &str) -> Result<Option<Amount>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) => t.parse().map(Some).map_err(|e| format!("{k} {t:?}: {e}")),
        Some(other) => Err(format!("{k} is not a decimal string: {other}")),
    }
}

fn req_amount(v: &Value, k: &str) -> Result<Amount, String> {
    amount(v, k)?.ok_or_else(|| format!("{k} is missing"))
}

fn price(v: &Value, k: &str) -> Result<Option<Price>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) => t.parse().map(Some).map_err(|e| format!("{k} {t:?}: {e}")),
        Some(other) => Err(format!("{k} is not a decimal string: {other}")),
    }
}

/// The round of a symbol row of the end-of-day export: the round fields of the row
/// ([`crate::query::views`]); none when the row has neither a running round (`round_since_day`)
/// nor a round that ended on the day (`ended_qty`), as on the rows of an earlier release, which
/// have neither field.
fn round_of(row: &Value) -> Result<Option<RoundCosts>, String> {
    let since_day = row.get("round_since_day").and_then(Value::as_u64);
    let ended_qty = row.get("ended_qty").and_then(Value::as_i64).unwrap_or(0);
    if since_day.is_none() && ended_qty == 0 {
        return Ok(None);
    }
    Ok(Some(RoundCosts {
        since_day: since_day.unwrap_or(0) as u32,
        lc: price(row, "lc")?,
        lc_qty: row.get("lc_qty").and_then(Value::as_i64).unwrap_or(0),
        lc_amt: amount(row, "lc_amt")?.unwrap_or_default(),
        lc_fee: amount(row, "lc_fee")?.unwrap_or_default(),
        lc_tax: amount(row, "lc_tax")?.unwrap_or_default(),
        ended_lc: price(row, "ended_lc")?,
        ended_qty,
    }))
}

/// The drawdown of a PnL line of the end-of-day export: the drawdown fields of the row
/// ([`crate::query::views`]); none when the row has neither a window (`dd_since_day`, `dd_base`,
/// `dd_peak`, `mdd`, all set) nor a round that ended (`ended_mdd`, `ended_round_pnl`, both set),
/// as on the rows of an earlier release, which have no such field.
fn drawdown_of(row: &Value) -> Result<Option<DrawdownRecord>, String> {
    let since_day = row
        .get("dd_since_day")
        .and_then(Value::as_u64)
        .map(|d| u32::try_from(d).map_err(|_| format!("dd_since_day {d} is not a day")))
        .transpose()?;
    let window = match (
        since_day,
        amount(row, "dd_base")?,
        amount(row, "dd_peak")?,
        amount(row, "mdd")?,
    ) {
        (Some(since_day), Some(base), Some(peak), Some(mdd)) => Some(DrawdownWindow {
            since_day,
            base,
            peak,
            mdd,
        }),
        _ => None,
    };
    let ended = match (amount(row, "ended_mdd")?, amount(row, "ended_round_pnl")?) {
        (Some(mdd), Some(pnl)) => Some(DrawdownEnded { mdd, pnl }),
        _ => None,
    };
    Ok(DrawdownRecord::of(
        window.as_ref(),
        amount(row, "mdd_capital")?,
        ended.as_ref(),
    ))
}

/// The object `k` of a line; `None` when absent or `null`.
fn object<T: serde::de::DeserializeOwned>(row: &Value, k: &str) -> Result<Option<T>, String> {
    match row.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| format!("{k}: {e}")),
    }
}

/// The `cash`, `intraday_sum`, and `session` of a record.
type DayFields = (Option<CashSums>, Option<IntradaySum>, Option<bool>);

/// The day summary of a total, fund, or account line of the end-of-day export: its `cash`,
/// `intraday_sum`, and `session` ([`DaySummary`]); each `None` when the line has `null` or, as the
/// lines of an earlier release, no such field.
fn day_summary_of(row: &Value) -> Result<DayFields, String> {
    Ok((
        object(row, "cash")?,
        object(row, "intraday_sum")?,
        row.get("session").and_then(Value::as_bool),
    ))
}

fn level_code(name: &str) -> Option<u8> {
    PnlLevel::parse(name).map(PnlLevel::as_u8)
}

/// The final records of the end-of-day export of `market` and `day`: every PnL row becomes a
/// final record with the export's `version` and `revision` (from its summary; an export without
/// a version uses its creation time), every lot row an end-of-day lot, every close a mark.
pub fn eod_records(market: Market, day: u32, eod: &EodDay) -> Result<EodRecords, String> {
    let summary = &eod.summary;
    let created_us = summary.get("created_us").and_then(Value::as_i64).unwrap_or(0);
    let version = summary
        .get("version")
        .and_then(Value::as_u64)
        .unwrap_or(created_us.max(1) as u64);
    let revision = summary.get("revision").and_then(Value::as_u64).unwrap_or(0) as u32;
    let mut out = EodRecords::default();
    for row in &eod.rows {
        let get_u8 = |k: &str| row.get(k).and_then(Value::as_u64).map(|v| v as u8);
        match s(row, "kind") {
            Some("lot") => {
                out.lots.push(LotRecord {
                    trading_day: day,
                    market: market.as_u8(),
                    full_account: s(row, "full_account").ok_or("lot without full_account")?.to_string(),
                    symbol: s(row, "symbol").ok_or("lot without symbol")?.to_string(),
                    trade_class: get_u8("trade_class").unwrap_or(0),
                    open_exec_id: s(row, "open_exec_id").ok_or("lot without open_exec_id")?.to_string(),
                    revision,
                    open_day: row
                        .get("open_day")
                        .and_then(Value::as_u64)
                        .ok_or("lot without open_day")? as u32,
                    open_order_id: row
                        .get("open_order_id")
                        .and_then(Value::as_u64)
                        .ok_or("lot without open_order_id")?,
                    qty: row.get("qty").and_then(Value::as_i64).ok_or("lot without qty")?,
                    open_px: req_amount(row, "open_px")?,
                    open_fee: req_amount(row, "open_fee")?,
                    open_tax: req_amount(row, "open_tax")?,
                    close_mark: amount(row, "mark")?,
                });
            }
            Some("pnl") => {
                let level = s(row, "level")
                    .and_then(level_code)
                    .ok_or("pnl row without a known level")?;
                let node_key = s(row, "node_key").ok_or("pnl row without node_key")?.to_string();
                let ccy = s(row, "ccy").ok_or("pnl row without ccy")?.to_string();
                let order_row = node_key.starts_with("O|");
                let (qty, cost) = if order_row {
                    ("open_qty", "open_cost")
                } else {
                    ("qty", "cost")
                };
                let (cash, intraday_sum, session) = if level <= PnlLevel::Account.as_u8() {
                    day_summary_of(row)?
                } else {
                    (None, None, None)
                };
                out.pnl.push(PnlRecord {
                    trading_day: day,
                    market: market.as_u8(),
                    ccy,
                    level,
                    node_key,
                    fund: s(row, "fund").map(str::to_string),
                    full_account: s(row, "full_account").map(str::to_string),
                    symbol: s(row, "symbol").map(str::to_string),
                    trade_class: get_u8("trade_class"),
                    order_id: if order_row {
                        row.get("order_id").and_then(Value::as_u64)
                    } else {
                        None
                    },
                    version,
                    is_final: true,
                    revision,
                    fifo_rev: if level == PnlLevel::Symbol.as_u8() {
                        row.get("fifo_rev").and_then(Value::as_u64).unwrap_or(0) as u32
                    } else {
                        0
                    },
                    q_open: row.get("q_open").and_then(Value::as_i64),
                    qty: row.get(qty).and_then(Value::as_i64),
                    cost: amount(row, cost)?,
                    avg_cost: amount(row, "avg_cost")?,
                    avg_px: amount(row, "avg_px")?,
                    mark: amount(row, "mark")?,
                    mark_kind: s(row, "mark_kind").unwrap_or(MarkKind::None.as_str()).to_string(),
                    mark_ts_us: row.get("mark_ts_us").and_then(Value::as_i64),
                    carry: req_amount(row, "carry")?,
                    trading: req_amount(row, "trading")?,
                    day_pnl: req_amount(row, "day_pnl")?,
                    fee: req_amount(row, "fee")?,
                    tax: req_amount(row, "tax")?,
                    day_net: req_amount(row, "day_net")?,
                    realized: req_amount(row, "realized")?,
                    unrealized: req_amount(row, "unrealized")?,
                    cum_realized: req_amount(row, "cum_realized")?,
                    cum_fee: req_amount(row, "cum_fee")?,
                    cum_tax: req_amount(row, "cum_tax")?,
                    market_value: amount(row, "market_value")?,
                    accounts: if level <= PnlLevel::Fund.as_u8() {
                        row.get("accounts").and_then(Value::as_u64).map(|n| n as u32)
                    } else {
                        None
                    },
                    intraday: if level == PnlLevel::Symbol.as_u8() {
                        row.get("intraday")
                            .cloned()
                            .and_then(|v| serde_json::from_value(v).ok())
                    } else {
                        None
                    },
                    round: if level == PnlLevel::Symbol.as_u8() {
                        round_of(row)?
                    } else {
                        None
                    },
                    drawdown: if order_row || level == PnlLevel::Order.as_u8() {
                        None
                    } else {
                        drawdown_of(row)?
                    },
                    cash,
                    intraday_sum,
                    session,
                });
            }
            _ => {}
        }
    }
    for c in summary.get("closes").and_then(Value::as_array).into_iter().flatten() {
        let close = req_amount(c, "close")?;
        out.marks.push(MarkRecord {
            trading_day: day,
            market: market.as_u8(),
            symbol: s(c, "symbol").ok_or("close without symbol")?.to_string(),
            mark: close,
            kind: MarkKind::Close.as_str().to_string(),
            ts_us: created_us,
            prev_close: amount(c, "prev_close")?,
            close: Some(close),
        });
    }
    Ok(out)
}
