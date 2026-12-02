//! K15: client position queries forwarded by dispatch (client query kinds 5–9).
//!
//! dispatch sends every client `Query` of kind 5 (positions), 6 (account PnL), 7 (order PnL), 8
//! (targets), or 9 (cash) to position on the K14 listener as `[0x12 PositionQuery][u64
//! session_id][client Query payload]` ([`PositionQuery`]); dispatch has already checked that the
//! query's account is the session's. The intake worker hands each query to
//! [`QueryServer::spawn`], which answers it on its own task, so a query never holds up the
//! reports. The answer is computed inside the engine task when the query arrives ([`answer`]),
//! from the same ledger, marks, and formulas as `/admin/positions`, `/admin/pnl`,
//! `/admin/orders`, `/admin/targets`, and `/admin/funding`; nothing is cached, because late fills,
//! rebuilt days, re-marks, and new quotes change the figures at any time. The answer goes back as
//! the reply bytes of `commit_with_reply`: the client `QueryResponse` frames, split so that each
//! fits in one client frame, which dispatch delivers to the session unchanged.
//!
//! | Query | Answer |
//! |---|---|
//! | `Positions` | one [`PositionSnapshot`] per position track of the account (symbol × trade class), flat ones included |
//! | `PositionsIntraday` | the same tracks, each with the day's fills matched against each other ([`PositionIntraday`]) |
//! | `PositionsCosts` | the same tracks, each with the day's fills matched against each other and the round of the track with its liquidation cost ([`PositionCosts`]) |
//! | `PositionsDrawdown` | the tracks of `PositionsCosts`, each with its drawdown ([`PositionDrawdown`]): the window of its running round and the round that ended on its trading day, as of the last close and the round's start or end since |
//! | `AccountPnl` | one [`PnlSnapshot`] per (market, currency) the account has positions in |
//! | `AccountPnlDrawdown` | the rows of `AccountPnl`, each with the account's drawdown window in its market and currency as of the last close; none before the first close ([`PnlDrawdown`]) |
//!
//! The drawdown answers carry the state without the point of the moment: a client extends it with
//! the P&L to date at its own price ([`kunlun_common::position::drawdown`]). Their `mdd` includes
//! the adverse point of every trading day up to the last close and the adverse point of the
//! current day so far ([`Engine::today_ranges`]: the position's P&L to date at the low of a long
//! position or the high of a short one, the sum of its tracks' for the account), the peak never
//! raised by it. A held position without a window has not been measured yet (it starts at its
//! next close); a flat one without a window has no running round.
//! | `OrderPnls(0)` | per track, the carry row (`order_id` 0) and every order of the current trading day ([`OrderPnlSnapshot`]) |
//! | `OrderPnls(id)` | that order's row; status 5006 (`order_not_found`) when the account has no such order on a current trading day |
//! | `Targets` | one [`TargetSnapshot`] per symbol the account has a position track in (any trade class, flat ones included) or an active target for, with the day's buy and sell totals ([`Engine::target_rows`]) |
//! | `AccountCash` | one [`CashSnapshot`] per currency of the account with cash: the figures of kunlun-system's K27 cash rows ([`cash_figures`]) |
//!
//! | Failure | Reply |
//! |---|---|
//! | query kind 1–4 (account's) | status 4004 (`unsupported_message`), empty body |
//! | query kind 8 with `[targets] enabled = false` | status 4004, empty body |
//! | the engine does not answer within [`READ_TIMEOUT`] or is stopping | status 6000 (`service_not_ready`), empty body |
//! | payload that is not a K15 request | envelope status `STATUS_ERR` with the reason |
//! | source outside `[intake] allowed_peers` | envelope status `STATUS_ERR` |

use std::net::IpAddr;
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::position::wire::{encode_answer, error_answer, split_answer};
use kunlun_common::position::{
    Amount, CashSnapshot, Ccy, MarkKind, OrderPnlSnapshot, OrderRow, PnlAmounts, PnlDrawdown, PnlSnapshot,
    PositionCosts, PositionDrawdown, PositionIntraday, PositionKey, PositionQuery, PositionSnapshot, TargetSnapshot,
};
use kunlun_common::redundant_tcp_server::InboundPayload;
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_common::wire::client::{Query, QueryBody, QueryKind, QueryResponse};
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use super::admin::READ_TIMEOUT;
use super::system::cash_figures;
use crate::engine::actor::{Engine, EngineHandle};
use crate::engine::calc::{self, MarkSource, PnlFigures};
use crate::engine::drawdown::{self, DrawdownNode};
use crate::engine::intraday;
use crate::intake::server::peer_allowed;
use crate::metrics::PositionMetrics;

/// Queries answered at the same time; further ones wait for a free slot.
pub const MAX_CONCURRENT_QUERIES: usize = 64;

/// The figures of a row on the wire.
pub fn amounts(f: &PnlFigures) -> PnlAmounts {
    PnlAmounts {
        carry: f.carry,
        trading: f.trading,
        day_pnl: f.day_pnl,
        fee: f.fee,
        tax: f.tax,
        day_net: f.day_net,
        realized: f.realized,
        unrealized: f.unrealized,
        market_value: f.market_value,
        cum_realized: f.cum_realized,
        cum_fee: f.cum_fee,
        cum_tax: f.cum_tax,
    }
}

/// Position tracks of `account` with their currency.
fn tracks(e: &Engine, account: &FullAccount) -> Vec<(PositionKey, Ccy)> {
    e.ledger()
        .positions_of(account)
        .flat_map(|p| {
            p.classes
                .keys()
                .map(move |class| (PositionKey::new(p.account, p.sym.clone(), *class), p.ccy))
        })
        .collect()
}

/// Positions of `account` at the engine's current time.
pub fn positions(e: &Engine, account: &FullAccount) -> Vec<PositionSnapshot> {
    positions_costs(e, account).into_iter().map(|p| p.position).collect()
}

/// [`positions`] with the day's fills of each position matched against each other
/// ([`intraday::intraday`]; query kind 5 with argument 1).
pub fn positions_intraday(e: &Engine, account: &FullAccount) -> Vec<PositionIntraday> {
    positions_costs(e, account)
        .into_iter()
        .map(|p| PositionIntraday {
            position: p.position,
            intraday: p.intraday,
        })
        .collect()
}

/// [`positions_intraday`] with the round of each position and its liquidation cost at the
/// symbol's price scale + 4 places ([`crate::engine::round::Round::costs`]; query kind 5 with
/// argument 2).
pub fn positions_costs(e: &Engine, account: &FullAccount) -> Vec<PositionCosts> {
    positions_drawdown(e, account)
        .into_iter()
        .map(|p| p.into_parts().0)
        .collect()
}

/// [`positions_costs`] with the drawdown of each position: the window of its running round, with
/// the adverse point of the current day so far, and the round that ended on its trading day,
/// without the point of the moment (query kind 5 with argument 3).
pub fn positions_drawdown(e: &Engine, account: &FullAccount) -> Vec<PositionDrawdown> {
    let now = e.now_us();
    let view = e.marks().view(now);
    let ranges = e.today_ranges();
    let mut out = Vec::new();
    for (key, ccy) in tracks(e, account) {
        let Some(book) = e.ledger().book(&key) else {
            continue;
        };
        let mk = view.marks(&key.sym);
        let mark = e.marks().mark(&key.sym, now);
        let scale = e.settings().price_scale(&key.sym);
        let position = PositionSnapshot {
            market: key.market(),
            symbol: key.sym.symbol.to_string(),
            trade_class: key.class,
            ccy,
            trading_day: book.day,
            q_open: book.q_open,
            qty: book.qty(),
            lots: book.lots.len() as u32,
            cost: book.cost(),
            avg_cost: book.avg_cost(scale),
            avg_px: book.avg_px(scale),
            mark: mark.map(|m| m.price),
            mark_kind: mark.map_or(MarkKind::None, |m| m.kind),
            mark_ts_us: mark.map_or(0, |m| m.ts_us),
            mark_stale: mark.is_some_and(|m| m.stale),
            prev_close: Some(mk.m_prev).filter(|p| !p.is_zero()),
            fifo_rev: book.fifo_rev,
            figures: amounts(&calc::day_figures(book, &mk)),
        };
        let mut drawdown = book.dd;
        if let Some(adv) = drawdown::adverse_s(book, &key.sym, &ranges) {
            drawdown.extreme_point(adv);
        }
        out.push(PositionDrawdown {
            position,
            intraday: intraday::intraday(book),
            round: book.round.costs(scale),
            drawdown,
        });
    }
    out
}

/// PnL of `account` per (market, currency) at the engine's current time.
pub fn account_pnl(e: &Engine, account: &FullAccount) -> Vec<PnlSnapshot> {
    let view = e.marks().view(e.now_us());
    let keys = tracks(e, account);
    e.ledger()
        .account_figures(account, &view)
        .into_iter()
        .map(|((market, ccy), f)| PnlSnapshot {
            market,
            ccy,
            trading_day: e.ledger().day(market).unwrap_or(0),
            positions: keys.iter().filter(|(k, c)| k.market() == market && *c == ccy).count() as u32,
            figures: amounts(&f),
        })
        .collect()
}

/// [`account_pnl`] with the account's drawdown window in each market and currency as of the last
/// close, with the adverse point of the current day so far (the sum of its tracks'), without the
/// point of the moment; `None` before the first close (query kind 6 with argument 1).
pub fn account_pnl_drawdown(e: &Engine, account: &FullAccount) -> Vec<PnlDrawdown> {
    let view = e.marks().view(e.now_us());
    let ranges = e.today_ranges();
    let node = DrawdownNode::Account(*account);
    account_pnl(e, account)
        .into_iter()
        .map(|pnl| {
            let s = pnl.figures.cum_realized + pnl.figures.unrealized;
            let adverse = drawdown::node_adverse_s(e.ledger(), &view, &ranges, node, pnl.market, pnl.ccy, s);
            let drawdown = e
                .ledger()
                .account_window(account, pnl.market, pnl.ccy)
                .map(|w| adverse.map_or(*w, |adv| w.with_extreme(adv)));
            PnlDrawdown { pnl, drawdown }
        })
        .collect()
}

/// Order rows of `account` at the engine's current time: per track the carry row and the orders
/// of the current trading day, or only order `order_id` when it is not 0. `None` when that order
/// is not among them.
pub fn order_pnls(e: &Engine, account: &FullAccount, order_id: u64) -> Option<Vec<OrderPnlSnapshot>> {
    let now = e.now_us();
    let view = e.marks().view(now);
    let mut out = Vec::new();
    for (key, ccy) in tracks(e, account) {
        let Some(book) = e.ledger().book(&key) else {
            continue;
        };
        let mark = e.marks().mark(&key.sym, now);
        for (row, f) in e.ledger().order_rows(&key, &view) {
            let base = OrderPnlSnapshot {
                order_id: 0,
                trading_day: book.day,
                market: key.market(),
                symbol: key.sym.symbol.to_string(),
                trade_class: key.class,
                ccy,
                side: None,
                ord_status: None,
                order_qty: 0,
                cum_qty: 0,
                fill_qty: 0,
                fill_amt: Amount::ZERO,
                open_qty: book.carry_qty,
                open_cost: book.carry_cost,
                mark: mark.map(|m| m.price),
                mark_kind: mark.map_or(MarkKind::None, |m| m.kind),
                figures: amounts(&f),
            };
            match row {
                OrderRow::Carry if order_id == 0 => out.push(base),
                OrderRow::Carry => {}
                OrderRow::Order(k) if order_id == 0 || k.order_id == order_id => {
                    let Some(o) = e.ledger().order(&k) else {
                        continue;
                    };
                    out.push(OrderPnlSnapshot {
                        order_id: k.order_id,
                        trading_day: k.trading_day,
                        side: Some(o.side),
                        ord_status: Some(o.status),
                        order_qty: o.order_qty,
                        cum_qty: o.cum_qty,
                        fill_qty: o.fill_qty,
                        fill_amt: o.fill_amt,
                        open_qty: o.open_qty,
                        open_cost: o.open_cost,
                        ..base
                    });
                }
                OrderRow::Order(_) => {}
            }
        }
    }
    if order_id != 0 && out.is_empty() {
        return None;
    }
    Some(out)
}

/// Cash of `account` per currency at the engine's current time.
pub fn cash(e: &Engine, account: &FullAccount) -> Vec<CashSnapshot> {
    cash_figures(e, |a| a == account, None)
        .into_iter()
        .map(|f| CashSnapshot {
            ccy: f.ccy,
            transfers: f.entry.transfers,
            flows: f.entry.flows,
            cash: f.recallable.cash,
            orders: f.recallable.orders,
            margin: f.recallable.margin,
            recallable: f.recallable.recallable,
        })
        .collect()
}

/// Target rows of `account`; `None` while `[targets] enabled = false`.
pub fn targets(e: &Engine, account: &FullAccount) -> Option<Vec<TargetSnapshot>> {
    e.settings().targets.enabled.then(|| e.target_rows(account))
}

/// The answer parts of `q`, computed against the engine's current state.
pub fn answer(e: &Engine, q: &Query) -> Vec<QueryResponse> {
    let account = &q.full_account;
    let unsupported = || vec![error_answer(q.request_id, RejectCode::UnsupportedMessage.as_u16())];
    match q.kind {
        QueryKind::Positions => split_answer(q.request_id, positions(e, account), QueryBody::Positions),
        QueryKind::PositionsIntraday => split_answer(
            q.request_id,
            positions_intraday(e, account),
            QueryBody::PositionsIntraday,
        ),
        QueryKind::PositionsCosts => split_answer(q.request_id, positions_costs(e, account), QueryBody::PositionsCosts),
        QueryKind::PositionsDrawdown => split_answer(
            q.request_id,
            positions_drawdown(e, account),
            QueryBody::PositionsDrawdown,
        ),
        QueryKind::AccountPnl => split_answer(q.request_id, account_pnl(e, account), QueryBody::Pnl),
        QueryKind::AccountPnlDrawdown => {
            split_answer(q.request_id, account_pnl_drawdown(e, account), QueryBody::PnlDrawdown)
        }
        QueryKind::OrderPnls(id) => match order_pnls(e, account, id) {
            Some(rows) => split_answer(q.request_id, rows, QueryBody::OrderPnls),
            None => vec![error_answer(q.request_id, RejectCode::OrderNotFound.as_u16())],
        },
        QueryKind::Targets => match targets(e, account) {
            Some(rows) => split_answer(q.request_id, rows, QueryBody::Targets),
            None => unsupported(),
        },
        QueryKind::AccountCash => split_answer(q.request_id, cash(e, account), QueryBody::Cash),
        QueryKind::Orders
        | QueryKind::Order(_)
        | QueryKind::RepliesSinceSeq(_)
        | QueryKind::RepliesSinceUs(_)
        | QueryKind::RiskPlan
        | QueryKind::Tasks => unsupported(),
    }
}

/// Answers K15 queries, each on its own task.
pub struct QueryServer {
    engine: EngineHandle,
    allowed_peers: Vec<IpAddr>,
    metrics: Arc<PositionMetrics>,
    slots: Arc<Semaphore>,
}

impl QueryServer {
    /// A server answering from `engine`.
    pub fn new(engine: EngineHandle, allowed_peers: Vec<IpAddr>, metrics: Arc<PositionMetrics>) -> Self {
        Self {
            engine,
            allowed_peers,
            metrics,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_QUERIES)),
        }
    }

    /// Whether `payload` is a K15 query.
    pub fn is_query(payload: &[u8]) -> bool {
        payload.first() == Some(&kunlun_common::PayloadKind::PositionQuery.as_u8())
    }

    /// Answer `inbound` on a new task; the task commits its sequence with the reply.
    pub fn spawn(&self, inbound: InboundPayload) {
        let (engine, metrics, slots) = (self.engine.clone(), self.metrics.clone(), self.slots.clone());
        let allowed = peer_allowed(&self.allowed_peers, inbound.peer_addr.ip());
        tokio::spawn(async move {
            let _slot = slots.acquire_owned().await;
            serve(engine, metrics, inbound, allowed).await;
        });
    }
}

/// Refuse a payload: envelope status `STATUS_ERR` with `reason`.
async fn refuse(metrics: &PositionMetrics, inbound: &InboundPayload, reason: String) {
    PositionMetrics::inc(&metrics.client_query_errors);
    warn!(
        "position.query: refused seq={} peer=\"{}\" reason=\"{reason}\"",
        inbound.seq, inbound.peer_addr
    );
    if let Err(e) = inbound
        .committer
        .commit_with_reply(inbound.seq, STATUS_ERR, reason.as_bytes())
        .await
    {
        debug!("position.query: reply.failed seq={} err=\"{e}\"", inbound.seq);
    }
}

async fn serve(engine: EngineHandle, metrics: Arc<PositionMetrics>, inbound: InboundPayload, allowed: bool) {
    let seq = inbound.seq;
    if !allowed {
        PositionMetrics::inc(&metrics.rejected_peer);
        refuse(
            &metrics,
            &inbound,
            format!("peer {} is not in [intake] allowed_peers", inbound.peer_addr),
        )
        .await;
        return;
    }
    let req = match PositionQuery::decode(&inbound.payload) {
        Ok(r) => r,
        Err(e) => {
            refuse(&metrics, &inbound, format!("not a position query: {e}")).await;
            return;
        }
    };
    let q = req.query.clone();
    let parts = match tokio::time::timeout(READ_TIMEOUT, engine.query(move |e| answer(e, &q))).await {
        Ok(Ok(parts)) => parts,
        Ok(Err(_)) | Err(_) => vec![error_answer(req.query.request_id, RejectCode::ServiceNotReady.as_u16())],
    };
    let status = parts.iter().map(|p| p.status).find(|s| *s != 0).unwrap_or(0);
    let bytes = match encode_answer(&parts) {
        Ok(b) => b,
        Err(e) => {
            refuse(&metrics, &inbound, format!("answer could not be encoded: {e}")).await;
            return;
        }
    };
    PositionMetrics::inc(&metrics.client_queries);
    if status != 0 {
        PositionMetrics::inc(&metrics.client_query_errors);
    }
    debug!(
        "position.query: answered seq={seq} sid={} acct={} kind={:?} request_id={} parts={} status={status} bytes={}",
        req.session_id,
        req.query.full_account,
        req.query.kind,
        req.query.request_id,
        parts.len(),
        bytes.len()
    );
    if let Err(e) = inbound.committer.commit_with_reply(seq, STATUS_OK, &bytes).await {
        debug!("position.query: reply.failed seq={seq} err=\"{e}\"");
    }
}
