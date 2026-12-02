//! Assembly of multi-part query responses.
//!
//! The account service (query kinds 1–4, 10 and 11) and kunlun-position (kinds 5–9: positions,
//! account PnL, order PnL, targets, cash) split large answers into several `QueryResponse` frames
//! that share the request ID; only the last one has `is_last` set, and other downstream messages
//! may arrive in between. [`QueryAssembler`] collects the parts per request ID and hands back a
//! complete [`QueryResult`]. The items of a risk plan (kind 10) and of the tasks (kind 11) are
//! collected from every part and joined into one [`RiskPlan`] or [`Tasks`] when the answer is
//! complete. A target change (`TargetSet`) is
//! registered and assembled the same way, as kind `Targets`: kunlun-position answers it in one
//! part, with the target row or with a status only. Backfill queries are the exception: their
//! reply records are handed out part by part so they can be deduplicated and delivered as they
//! arrive.

use std::collections::HashMap;

use kunlun_common::error::RejectCode;
use kunlun_common::position::{
    CashSnapshot, DrawdownTrack, DrawdownWindow, IntradayFigures, OrderPnlSnapshot, PnlSnapshot, PositionSnapshot,
    RoundCosts, TargetSnapshot,
};
use kunlun_common::risk::{RiskPlan, RiskPlanItem};
use kunlun_common::task::{Tasks, TasksItem};
use kunlun_common::wire::client::{OrderSnapshot, QueryBody, QueryKind, QueryResponse, ReplyRecord};
use tokio::sync::oneshot;
use tracing::warn;

use crate::error::ClientError;

/// A query answer with all parts assembled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResult {
    /// Request ID of the query or target change
    pub request_id: u32,
    /// What was asked; `Targets` also for the answer to a target change
    pub kind: QueryKind,
    /// 0 on success, otherwise a [`RejectCode`] value (the first non-zero status of any part)
    pub status: u16,
    /// Order snapshots (for `Orders` and `Order`)
    pub orders: Vec<OrderSnapshot>,
    /// Report records (for `RepliesSinceSeq` and `RepliesSinceUs`)
    pub replies: Vec<ReplyRecord>,
    /// Positions of the account, one per symbol and trade class (for `Positions`,
    /// `PositionsIntraday`, `PositionsCosts` and `PositionsDrawdown`)
    pub positions: Vec<PositionSnapshot>,
    /// The day's fills of each position matched against each other, one per position in the order
    /// of `positions` (for `PositionsIntraday`, `PositionsCosts` and `PositionsDrawdown`; empty
    /// otherwise, also when a server that predates it answered with plain positions); `None` where
    /// the server no longer keeps every fill of the day
    pub intraday: Vec<Option<IntradayFigures>>,
    /// The round of each position and its liquidation cost, one per position in the order of
    /// `positions` (for `PositionsCosts` and `PositionsDrawdown`; empty otherwise, also when a
    /// server that predates it answered with plain positions); `None` where the position has
    /// neither a running round nor a round that ended on its trading day
    pub rounds: Vec<Option<RoundCosts>>,
    /// The drawdown of each position, one per position in the order of `positions` (for
    /// `PositionsDrawdown`; empty otherwise, also when a server that predates it answered with
    /// plain positions): the window of its running round as the server counted it (the closes,
    /// the round's start, and each day's low or high, today's so far included), and the round that
    /// ended on its trading day ([`DrawdownTrack`]). It does not include the point of the moment:
    /// read it at the position's P&L to date
    /// ([`DrawdownTrack::at`]). A held position without a window is not measured yet (it starts at
    /// its next close); a flat one without a window has no running round
    pub drawdowns: Vec<DrawdownTrack>,
    /// PnL of the account, one row per (market, currency) (for `AccountPnl` and
    /// `AccountPnlDrawdown`)
    pub pnl: Vec<PnlSnapshot>,
    /// The account's drawdown window, one per row in the order of `pnl` (for
    /// `AccountPnlDrawdown`; empty otherwise, also when a server that predates it answered with
    /// plain rows), as the server counted it (the closes of the row's market and each day's low or
    /// high of its positions, today's so far included), without the point of the moment
    /// ([`DrawdownWindow::at`]); `None` before the account's first close in that market and
    /// currency
    pub pnl_drawdowns: Vec<Option<DrawdownWindow>>,
    /// Order rows: the carry row of each position (`order_id` 0) and the orders of the current
    /// trading day, or the one order asked for (for `OrderPnls`)
    pub order_pnls: Vec<OrderPnlSnapshot>,
    /// Target rows, one per symbol with a position or an active target (for `Targets`); the one
    /// row answering a target change: the target after the change, or the current one with
    /// status 5013 (`target_conflict`)
    pub targets: Vec<TargetSnapshot>,
    /// Cash of the account, one row per currency (for `AccountCash`)
    pub cash: Vec<CashSnapshot>,
    /// The risk engine's view of the account: its risk day, limit pools and inventory levels (for
    /// `RiskPlan`); `None` when the answer carried no plan (status 4004: the server does not serve
    /// risk control) or its items did not form one (no header, or more than one)
    pub risk_plan: Option<RiskPlan>,
    /// The account's tasks: the header (the `trading` view they come from) and one entry per task
    /// of the account (for `Tasks`); `None` when the answer carried none (status 4004: the server
    /// does not serve tasks, see [`crate::task`]) or its items did not form one (no header, or more
    /// than one)
    pub tasks: Option<Box<Tasks>>,
    /// Number of frames the answer arrived in
    pub parts: u32,
}

impl QueryResult {
    pub(crate) fn empty(request_id: u32, kind: QueryKind) -> Self {
        Self {
            request_id,
            kind,
            status: 0,
            orders: Vec::new(),
            replies: Vec::new(),
            positions: Vec::new(),
            intraday: Vec::new(),
            rounds: Vec::new(),
            drawdowns: Vec::new(),
            pnl: Vec::new(),
            pnl_drawdowns: Vec::new(),
            order_pnls: Vec::new(),
            targets: Vec::new(),
            cash: Vec::new(),
            risk_plan: None,
            tasks: None,
            parts: 0,
        }
    }

    /// Whether the server answered without an error status.
    pub fn is_ok(&self) -> bool {
        self.status == 0
    }

    /// Typed status; `None` on success and for unknown codes.
    pub fn reject_code(&self) -> Option<RejectCode> {
        RejectCode::from_u16(self.status)
    }

    /// The drawdown of `positions[i]`; `None` when the answer carried no drawdowns (another kind,
    /// or a server that predates them).
    pub fn drawdown(&self, i: usize) -> Option<&DrawdownTrack> {
        self.drawdowns.get(i)
    }

    /// The account's drawdown window of the row `pnl[i]`; `None` when the answer carried no
    /// drawdowns (another kind, or a server that predates them) and before the account's first
    /// close in the row's market and currency.
    pub fn pnl_drawdown(&self, i: usize) -> Option<&DrawdownWindow> {
        self.pnl_drawdowns.get(i)?.as_ref()
    }
}

/// Who receives a finished query.
#[derive(Debug)]
pub(crate) enum Waiter {
    /// A caller awaiting [`crate::Client::query`] or [`crate::Client::set_target`]
    Reply(oneshot::Sender<Result<QueryResult, ClientError>>),
    /// Delivered as [`crate::Event::QueryResult`]
    Event,
    /// Post-reconnect backfill; records are deduplicated part by part
    Backfill {
        /// `reply_seq` the query started after
        since: u64,
        /// Reports delivered so far that had not been seen before
        replayed: usize,
    },
}

#[derive(Debug)]
struct Pending {
    waiter: Waiter,
    result: QueryResult,
    /// Risk plan items of the parts so far
    risk_items: Vec<RiskPlanItem>,
    /// Task items of the parts so far
    task_items: Vec<TasksItem>,
}

impl Pending {
    fn new(waiter: Waiter, result: QueryResult) -> Self {
        Pending {
            waiter,
            result,
            risk_items: Vec::new(),
            task_items: Vec::new(),
        }
    }

    /// The waiter and the result, with the risk plan and the tasks joined from the items of every
    /// part.
    fn finish(self) -> (Waiter, QueryResult) {
        let Pending {
            waiter,
            mut result,
            risk_items,
            task_items,
        } = self;
        if !risk_items.is_empty() {
            match RiskPlan::from_items(risk_items) {
                Ok(plan) => result.risk_plan = Some(plan),
                Err(e) => warn!(
                    "client.query: risk_plan.invalid request_id={} err=\"{e}\"",
                    result.request_id
                ),
            }
        }
        if !task_items.is_empty() {
            match Tasks::from_items(task_items) {
                Ok(tasks) => result.tasks = Some(Box::new(tasks)),
                Err(e) => warn!(
                    "client.query: tasks.invalid request_id={} err=\"{e}\"",
                    result.request_id
                ),
            }
        }
        (waiter, result)
    }
}

/// What one response part produced.
#[derive(Debug)]
pub(crate) enum PartOutcome {
    /// No pending query has this request ID (for example it already timed out)
    Unknown,
    /// Stored; more parts follow
    Incomplete,
    /// Every part arrived
    Complete(Waiter, Box<QueryResult>),
    /// A part of a backfill query
    Backfill {
        /// Request ID of the backfill
        request_id: u32,
        /// Records of this part, in server order
        records: Vec<ReplyRecord>,
        /// Status of this part
        status: u16,
        /// `Some((since, replayed_before))` when this was the last part
        finished: Option<(u64, usize)>,
    },
}

/// Pending queries keyed by request ID.
#[derive(Debug, Default)]
pub(crate) struct QueryAssembler {
    pending: HashMap<u32, Pending>,
}

impl QueryAssembler {
    /// Registers a query before it is sent, so an immediate answer is never missed.
    pub(crate) fn register(&mut self, request_id: u32, kind: QueryKind, waiter: Waiter) {
        self.pending
            .insert(request_id, Pending::new(waiter, QueryResult::empty(request_id, kind)));
    }

    /// Forgets a query (timeout or failed send); returns whether it was pending.
    pub(crate) fn remove(&mut self, request_id: u32) -> bool {
        self.pending.remove(&request_id).is_some()
    }

    /// Adds reports delivered from a backfill part to its running count.
    pub(crate) fn add_replayed(&mut self, request_id: u32, n: usize) {
        if let Some(Pending {
            waiter: Waiter::Backfill { replayed, .. },
            ..
        }) = self.pending.get_mut(&request_id)
        {
            *replayed += n;
        }
    }

    /// Feeds one response part.
    pub(crate) fn on_part(&mut self, part: QueryResponse) -> PartOutcome {
        let request_id = part.request_id;
        let Some(p) = self.pending.get_mut(&request_id) else {
            return PartOutcome::Unknown;
        };
        p.result.parts += 1;
        if p.result.status == 0 {
            p.result.status = part.status;
        }
        if let Waiter::Backfill { since, replayed } = p.waiter {
            let records = match part.body {
                QueryBody::Replies(items) => items,
                _ => Vec::new(),
            };
            let finished = part.is_last.then_some((since, replayed));
            if part.is_last {
                self.pending.remove(&request_id);
            }
            return PartOutcome::Backfill {
                request_id,
                records,
                status: part.status,
                finished,
            };
        }
        match part.body {
            QueryBody::Empty => {}
            QueryBody::Orders(items) => p.result.orders.extend(items),
            QueryBody::Replies(items) => p.result.replies.extend(items),
            QueryBody::Positions(items) => p.result.positions.extend(items),
            QueryBody::Pnl(items) => p.result.pnl.extend(items),
            QueryBody::OrderPnls(items) => p.result.order_pnls.extend(items),
            QueryBody::Targets(items) => p.result.targets.extend(items),
            QueryBody::Cash(items) => p.result.cash.extend(items),
            QueryBody::RiskPlan(items) => p.risk_items.extend(items),
            QueryBody::Tasks(items) => p.task_items.extend(items),
            QueryBody::PositionsIntraday(items) => {
                for it in items {
                    p.result.positions.push(it.position);
                    p.result.intraday.push(it.intraday);
                }
            }
            QueryBody::PositionsCosts(items) => {
                for it in items {
                    p.result.positions.push(it.position);
                    p.result.intraday.push(it.intraday);
                    p.result.rounds.push(it.round);
                }
            }
            QueryBody::PositionsDrawdown(items) => {
                for it in items {
                    let (costs, drawdown) = it.into_parts();
                    p.result.positions.push(costs.position);
                    p.result.intraday.push(costs.intraday);
                    p.result.rounds.push(costs.round);
                    p.result.drawdowns.push(drawdown);
                }
            }
            QueryBody::PnlDrawdown(items) => {
                for it in items {
                    p.result.pnl.push(it.pnl);
                    p.result.pnl_drawdowns.push(it.drawdown);
                }
            }
        }
        if !part.is_last {
            return PartOutcome::Incomplete;
        }
        match self.pending.remove(&request_id) {
            Some(p) => {
                let (waiter, result) = p.finish();
                PartOutcome::Complete(waiter, Box::new(result))
            }
            None => PartOutcome::Unknown,
        }
    }

    /// Ends a pending query the server answered with a Reject: its waiter and the result so far
    /// with the reject `code` as status (unless a part already carried one); `None` when no query
    /// has this request ID.
    pub(crate) fn reject(&mut self, request_id: u32, code: u16) -> Option<(Waiter, QueryResult)> {
        let p = self.pending.remove(&request_id)?;
        let (waiter, mut result) = p.finish();
        if result.status == 0 {
            result.status = code;
        }
        Some((waiter, result))
    }

    /// Removes every pending query (the connection ended).
    pub(crate) fn drain(&mut self) -> Vec<(u32, Waiter)> {
        self.pending.drain().map(|(id, p)| (id, p.waiter)).collect()
    }

    /// Number of pending queries.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};

    fn snapshot(order_id: u64) -> OrderSnapshot {
        OrderSnapshot {
            order_id,
            client_order_id: format!("N{order_id:011}"),
            market: Market::Fx,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(108_345, 5).unwrap(),
            qty: 1_000,
            cum_qty: 0,
            leaves_qty: 1_000,
            ord_status: OrdStatus::New,
            updated_us: 1,
            avg_px: None,
        }
    }

    fn part(request_id: u32, is_last: bool, status: u16, body: QueryBody) -> QueryResponse {
        QueryResponse {
            request_id,
            is_last,
            status,
            body,
        }
    }

    #[test]
    fn parts_are_assembled_by_request_id() {
        let mut a = QueryAssembler::default();
        a.register(1, QueryKind::Orders, Waiter::Event);
        a.register(2, QueryKind::Orders, Waiter::Event);
        assert!(matches!(
            a.on_part(part(1, false, 0, QueryBody::Orders(vec![snapshot(1), snapshot(2)]))),
            PartOutcome::Incomplete
        ));
        // A part of another query in between
        assert!(matches!(
            a.on_part(part(2, true, 0, QueryBody::Orders(vec![snapshot(9)]))),
            PartOutcome::Complete(..)
        ));
        let PartOutcome::Complete(_, r) = a.on_part(part(1, true, 0, QueryBody::Orders(vec![snapshot(3)]))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.parts, 2);
        assert!(r.is_ok());
        assert_eq!(r.orders.iter().map(|o| o.order_id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(a.len(), 0);
    }

    #[test]
    fn position_answers_are_assembled_into_their_lists() {
        use kunlun_common::position::{Amount, Ccy, PnlAmounts, TargetSource};
        let pnl = |trading_day| PnlSnapshot {
            market: Market::Fx,
            ccy: Ccy::USD,
            trading_day,
            positions: 1,
            figures: PnlAmounts::default(),
        };
        let mut a = QueryAssembler::default();
        a.register(4, QueryKind::AccountPnl, Waiter::Event);
        assert!(matches!(
            a.on_part(part(4, false, 0, QueryBody::Pnl(vec![pnl(1)]))),
            PartOutcome::Incomplete
        ));
        let PartOutcome::Complete(_, r) = a.on_part(part(4, true, 0, QueryBody::Pnl(vec![pnl(2)]))) else {
            panic!("expected a complete result");
        };
        assert_eq!((r.parts, r.pnl.len(), r.kind), (2, 2, QueryKind::AccountPnl));
        assert!(r.orders.is_empty() && r.positions.is_empty() && r.order_pnls.is_empty());
        a.register(5, QueryKind::OrderPnls(7), Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(5, true, 5006, QueryBody::Empty)) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.reject_code(), Some(RejectCode::OrderNotFound));

        // Targets (body kind 6) and cash (body kind 7) go to their own lists.
        let target = |symbol: &str| TargetSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            trading_day: 20261106,
            side: None,
            amount: Amount::ZERO,
            rev: 0,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::None,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: 20261106,
            day_buy_qty: 100,
            day_buy_amt: Amount::from_units(1700),
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
        };
        a.register(6, QueryKind::Targets, Waiter::Event);
        assert!(matches!(
            a.on_part(part(6, false, 0, QueryBody::Targets(vec![target("600519")]))),
            PartOutcome::Incomplete
        ));
        let PartOutcome::Complete(_, r) = a.on_part(part(6, true, 0, QueryBody::Targets(vec![target("000001")])))
        else {
            panic!("expected a complete result");
        };
        assert_eq!((r.parts, r.kind), (2, QueryKind::Targets));
        assert_eq!(
            r.targets.iter().map(|t| t.symbol.as_str()).collect::<Vec<_>>(),
            ["600519", "000001"]
        );
        assert!(r.positions.is_empty() && r.pnl.is_empty() && r.cash.is_empty());
        // A conflict keeps the current row with its status.
        a.register(7, QueryKind::Targets, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(7, true, 5013, QueryBody::Targets(vec![target("600519")])))
        else {
            panic!("expected a complete result");
        };
        assert_eq!(
            (r.reject_code(), r.targets.len()),
            (Some(RejectCode::TargetConflict), 1)
        );
        let cash = CashSnapshot {
            ccy: Ccy::CNY,
            transfers: Amount::from_units(10_000_000),
            flows: Amount::from_units(-170_000),
            cash: Amount::from_units(9_830_000),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: Amount::from_units(9_830_000),
        };
        a.register(8, QueryKind::AccountCash, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(8, true, 0, QueryBody::Cash(vec![cash.clone()]))) else {
            panic!("expected a complete result");
        };
        assert_eq!(
            (r.kind, r.cash, r.targets.len()),
            (QueryKind::AccountCash, vec![cash], 0)
        );
    }

    #[test]
    fn positions_with_their_rounds_are_assembled_in_order() {
        use kunlun_common::position::{Amount, Ccy, MarkKind, PnlAmounts, PositionCosts, TradeClass};
        let position = |symbol: &str, qty| PositionSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            trading_day: 20261030,
            q_open: 0,
            qty,
            lots: u32::from(qty != 0),
            cost: Amount::ZERO,
            avg_cost: None,
            avg_px: None,
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            mark_stale: false,
            prev_close: None,
            fifo_rev: 0,
            figures: PnlAmounts::default(),
        };
        let running = RoundCosts {
            since_day: 20261030,
            lc: Some("109.890000".parse().unwrap()),
            lc_qty: 1000,
            lc_amt: Amount::from_units(110_000),
            lc_fee: Amount::from_units(110),
            lc_tax: Amount::ZERO,
            ended_lc: None,
            ended_qty: 0,
        };
        let ended = RoundCosts {
            ended_lc: Some("110.889000".parse().unwrap()),
            ended_qty: 1000,
            ..RoundCosts::default()
        };
        let mut a = QueryAssembler::default();
        a.register(4, QueryKind::PositionsCosts, Waiter::Event);
        let first = vec![PositionCosts {
            position: position("600519", 1000),
            intraday: Some(IntradayFigures::default()),
            round: Some(running),
        }];
        assert!(matches!(
            a.on_part(part(4, false, 0, QueryBody::PositionsCosts(first))),
            PartOutcome::Incomplete
        ));
        let last = vec![
            PositionCosts {
                position: position("000001", 0),
                intraday: None,
                round: Some(ended),
            },
            PositionCosts {
                position: position("300750", 0),
                intraday: None,
                round: None,
            },
        ];
        let PartOutcome::Complete(_, r) = a.on_part(part(4, true, 0, QueryBody::PositionsCosts(last))) else {
            panic!("expected a complete result");
        };
        assert_eq!((r.kind, r.parts), (QueryKind::PositionsCosts, 2));
        assert_eq!(
            r.positions.iter().map(|p| p.symbol.as_str()).collect::<Vec<_>>(),
            ["600519", "000001", "300750"]
        );
        assert_eq!(r.intraday, vec![Some(IntradayFigures::default()), None, None]);
        assert_eq!(r.rounds, vec![Some(running), Some(ended), None]);
        // A server that predates the rounds answers with plain positions: no rounds.
        a.register(5, QueryKind::PositionsCosts, Waiter::Event);
        let PartOutcome::Complete(_, r) =
            a.on_part(part(5, true, 0, QueryBody::Positions(vec![position("600519", 1000)])))
        else {
            panic!("expected a complete result");
        };
        assert_eq!((r.positions.len(), r.intraday.len(), r.rounds.len()), (1, 0, 0));
        assert!(
            r.drawdowns.is_empty() && r.drawdown(0).is_none(),
            "no drawdowns asked for"
        );
    }

    #[test]
    fn positions_and_account_rows_with_their_drawdowns_are_assembled_in_order() {
        use kunlun_common::position::{
            Amount, Ccy, DrawdownEnded, MarkKind, PnlAmounts, PnlDrawdown, PositionDrawdown, TradeClass,
        };
        let a = |s: &str| s.parse::<Amount>().unwrap();
        let position = |symbol: &str, qty| PositionSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            trading_day: 20261119,
            q_open: 0,
            qty,
            lots: u32::from(qty != 0),
            cost: Amount::ZERO,
            avg_cost: None,
            avg_px: None,
            mark: None,
            mark_kind: MarkKind::None,
            mark_ts_us: 0,
            mark_stale: false,
            prev_close: None,
            fifo_rev: 0,
            figures: PnlAmounts::default(),
        };
        // A round started again on the day after one ended; a held position not measured yet; a
        // flat one without a round.
        let again = DrawdownTrack {
            window: Some(DrawdownWindow::start(20261119, a("1429.1"))),
            ended: Some(DrawdownEnded {
                mdd: a("6000"),
                pnl: a("1429.1"),
            }),
        };
        let row = |symbol: &str, qty, drawdown| PositionDrawdown {
            position: position(symbol, qty),
            intraday: None,
            round: Some(RoundCosts::default()),
            drawdown,
        };
        let mut asm = QueryAssembler::default();
        asm.register(4, QueryKind::PositionsDrawdown, Waiter::Event);
        let first = vec![row("600000", 3000, again)];
        assert!(matches!(
            asm.on_part(part(4, false, 0, QueryBody::PositionsDrawdown(first))),
            PartOutcome::Incomplete
        ));
        let last = vec![
            row("600519", 100, DrawdownTrack::default()),
            row("000001", 0, DrawdownTrack::default()),
        ];
        let PartOutcome::Complete(_, r) = asm.on_part(part(4, true, 0, QueryBody::PositionsDrawdown(last))) else {
            panic!("expected a complete result");
        };
        assert_eq!((r.kind, r.parts), (QueryKind::PositionsDrawdown, 2));
        assert_eq!(
            r.positions.iter().map(|p| p.symbol.as_str()).collect::<Vec<_>>(),
            ["600000", "600519", "000001"]
        );
        assert_eq!((r.intraday.len(), r.rounds.len()), (3, 3));
        assert_eq!(
            r.drawdowns,
            vec![again, DrawdownTrack::default(), DrawdownTrack::default()]
        );
        assert_eq!(r.drawdown(0), Some(&again));
        // Read at the P&L to date of the moment: 3.03 below the start, 0.00% of 1,000,000.
        let now = r.drawdown(0).and_then(|t| t.at(a("1426.07"))).unwrap();
        let shown = now.shown(Some(a("1000000")));
        assert_eq!(
            (now.mdd, shown.mdd_bp, shown.recovery_centi, shown.below_one_bp),
            (a("3.03"), Some(0), 0, true)
        );
        assert_eq!(r.drawdown(1).and_then(|t| t.at(a("5"))), None, "held, not measured yet");
        assert_eq!(r.drawdown(3), None);
        // A server that predates the drawdowns answers with plain positions.
        asm.register(5, QueryKind::PositionsDrawdown, Waiter::Event);
        let PartOutcome::Complete(_, r) =
            asm.on_part(part(5, true, 0, QueryBody::Positions(vec![position("600519", 100)])))
        else {
            panic!("expected a complete result");
        };
        assert_eq!(
            (r.positions.len(), r.rounds.len(), r.drawdowns.len(), r.drawdown(0)),
            (1, 0, 0, None)
        );

        // The account rows with their windows; a row before the first close has none.
        let pnl = |market, ccy| PnlSnapshot {
            market,
            ccy,
            trading_day: 20261119,
            positions: 1,
            figures: PnlAmounts::default(),
        };
        let window = DrawdownWindow {
            since_day: 20261113,
            base: Amount::ZERO,
            peak: a("5459.1"),
            mdd: a("6000"),
        };
        asm.register(6, QueryKind::AccountPnlDrawdown, Waiter::Event);
        let first = vec![PnlDrawdown {
            pnl: pnl(Market::CnA, Ccy::CNY),
            drawdown: Some(window),
        }];
        assert!(matches!(
            asm.on_part(part(6, false, 0, QueryBody::PnlDrawdown(first))),
            PartOutcome::Incomplete
        ));
        let last = vec![PnlDrawdown {
            pnl: pnl(Market::Fx, Ccy::USD),
            drawdown: None,
        }];
        let PartOutcome::Complete(_, r) = asm.on_part(part(6, true, 0, QueryBody::PnlDrawdown(last))) else {
            panic!("expected a complete result");
        };
        assert_eq!(
            (r.kind, r.pnl.len(), r.pnl_drawdowns.clone()),
            (QueryKind::AccountPnlDrawdown, 2, vec![Some(window), None])
        );
        assert_eq!(
            (r.pnl_drawdown(0), r.pnl_drawdown(1), r.pnl_drawdown(2)),
            (Some(&window), None, None)
        );
        assert!(r.positions.is_empty() && r.drawdowns.is_empty());
        // A server that predates them answers with plain rows.
        asm.register(7, QueryKind::AccountPnlDrawdown, Waiter::Event);
        let PartOutcome::Complete(_, r) =
            asm.on_part(part(7, true, 0, QueryBody::Pnl(vec![pnl(Market::CnA, Ccy::CNY)])))
        else {
            panic!("expected a complete result");
        };
        assert_eq!((r.pnl.len(), r.pnl_drawdowns.len(), r.pnl_drawdown(0)), (1, 0, None));
    }

    /// A plan with a CNY pool and `symbols` A-share symbols.
    fn sample_plan(symbols: usize) -> RiskPlan {
        use kunlun_common::position::{Amount, Ccy};
        use kunlun_common::risk::{
            LevelBound, LimitInput, QtyUnit, RiskMode, RiskPlanHeader, RiskPlanMarket, RiskPlanPool, RiskPlanSymbol,
            SettingSource,
        };
        let units = Amount::from_units;
        RiskPlan {
            header: RiskPlanHeader {
                day: Some("2026-11-10".parse().unwrap()),
                ready: true,
                synced_us: 1_794_268_800_000_000,
                version: 8,
            },
            markets: vec![
                RiskPlanMarket {
                    market: Market::Fx,
                    mode: RiskMode::Off,
                    ready: true,
                },
                RiskPlanMarket {
                    market: Market::CnA,
                    mode: RiskMode::Enforce,
                    ready: true,
                },
            ],
            pools: vec![RiskPlanPool {
                ccy: Ccy::CNY,
                base_cash: units(1_000_000),
                adj_margin: Amount::ZERO,
                adj_funding: units(-200_000),
                limit_input: LimitInput::Pct { bp: 7_500 },
                limit: units(600_000),
                used: "507850.00".parse().unwrap(),
                remaining: "92150.00".parse().unwrap(),
                source: SettingSource::Manager,
                set_us: 1_794_270_000_000_000,
                clamped: false,
                markets: vec![Market::CnA],
            }],
            symbols: (0..symbols)
                .map(|i| RiskPlanSymbol {
                    market: Market::CnA,
                    mode: RiskMode::Enforce,
                    symbol: format!("{:06}", 600_000 + i),
                    qty_unit: QtyUnit::Shares,
                    base_qty: 2_000,
                    lower: 1_000,
                    upper: 3_000,
                    lower_input: LevelBound::DEFAULT_LOWER,
                    upper_input: LevelBound::DEFAULT_UPPER,
                    qty_now: 2_300,
                    working_buy: 300,
                    working_sell: 0,
                    sellable: Some(2_000),
                    source: SettingSource::Default,
                    set_us: 0,
                })
                .collect(),
        }
    }

    #[test]
    fn risk_plan_items_of_every_part_are_joined_into_one_plan() {
        let plan = sample_plan(1_500);
        let parts = plan.clone().answer(9);
        assert!(parts.len() > 1, "a long plan takes several parts");
        let mut a = QueryAssembler::default();
        a.register(9, QueryKind::RiskPlan, Waiter::Event);
        let n = parts.len();
        let mut outcome = None;
        for p in parts {
            outcome = Some(a.on_part(p));
        }
        let Some(PartOutcome::Complete(_, r)) = outcome else {
            panic!("expected a complete result");
        };
        assert_eq!((r.kind, r.status, r.parts as usize), (QueryKind::RiskPlan, 0, n));
        assert_eq!(r.risk_plan.as_ref(), Some(&plan));
        assert!(r.orders.is_empty() && r.positions.is_empty() && r.targets.is_empty() && r.cash.is_empty());
        let got = r.risk_plan.unwrap();
        assert_eq!(
            got.symbol(Market::CnA, "600001").map(|s| (s.buyable(), s.can_sell())),
            Some((400, 1_300))
        );

        // The items may arrive in any split, the header in a later part.
        let mut items = sample_plan(2).into_items();
        let header = items.remove(0);
        a.register(10, QueryKind::RiskPlan, Waiter::Event);
        assert!(matches!(
            a.on_part(part(10, false, 0, QueryBody::RiskPlan(items))),
            PartOutcome::Incomplete
        ));
        let PartOutcome::Complete(_, r) = a.on_part(part(10, true, 0, QueryBody::RiskPlan(vec![header]))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.risk_plan, Some(sample_plan(2)));
    }

    #[test]
    fn a_risk_plan_answer_without_a_plan_has_none() {
        let mut a = QueryAssembler::default();
        // Not served: 4004 with an empty body.
        a.register(1, QueryKind::RiskPlan, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(1, true, 4004, QueryBody::Empty)) else {
            panic!("expected a complete result");
        };
        assert_eq!(
            (r.reject_code(), r.risk_plan),
            (Some(RejectCode::UnsupportedMessage), None)
        );
        // Items without a header, or with two, form no plan; the status stays.
        let mut items = sample_plan(1).into_items();
        items.remove(0);
        a.register(2, QueryKind::RiskPlan, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(2, true, 0, QueryBody::RiskPlan(items))) else {
            panic!("expected a complete result");
        };
        assert_eq!((r.status, r.risk_plan), (0, None));
        let mut items = sample_plan(1).into_items();
        items.push(items[0].clone());
        a.register(3, QueryKind::RiskPlan, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(3, true, 0, QueryBody::RiskPlan(items))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.risk_plan, None);
        // A reject after a part ends the query with what arrived.
        a.register(4, QueryKind::RiskPlan, Waiter::Event);
        assert!(matches!(
            a.on_part(part(4, false, 0, QueryBody::RiskPlan(sample_plan(1).into_items()))),
            PartOutcome::Incomplete
        ));
        let (_, r) = a.reject(4, 6000).unwrap();
        assert_eq!((r.status, r.parts, r.risk_plan), (6000, 1, Some(sample_plan(1))));
        // Other kinds never carry a plan.
        a.register(5, QueryKind::Orders, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(5, true, 0, QueryBody::Orders(vec![snapshot(1)]))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.risk_plan, None);
    }

    /// The tasks of an account: `n` A-share tasks, the first with the goals before a substantive
    /// change and a judgement.
    fn sample_tasks(n: u64) -> Tasks {
        use kunlun_common::position::{Ccy, MarkKind};
        use kunlun_common::task::{
            EvalBasis, Goal, GoalCheck, GoalChecks, GoalCmp, PrevGoals, TaskEntry, TaskEval, TaskField, TaskGoals,
            TaskStatus, TasksHeader,
        };
        let day = |s: &str| s.parse().unwrap();
        let entry = |i: u64| TaskEntry {
            task_id: 12 + i,
            rev: 3,
            rev_us: 1_762_913_100_000_000,
            changed: if i == 0 {
                vec![TaskField::Goals, TaskField::Deadline]
            } else {
                vec![]
            },
            substantive: i == 0,
            market: Market::CnA,
            symbol: format!("{:06}", 600_000 + i),
            symbol_name: Some("贵州茅台".into()),
            ccy: Ccy::CNY,
            goals: TaskGoals {
                qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
                avg_cost: Some(Goal::new(GoalCmp::Lte, Price::new(165_000, 2).unwrap())),
                ..TaskGoals::default()
            },
            prev: (i == 0).then(|| PrevGoals {
                rev: 2,
                goals: TaskGoals {
                    qty: Some(Goal::new(GoalCmp::Gte, 15_000)),
                    ..TaskGoals::default()
                },
                deadline: day("2026-11-13"),
            }),
            deadline: day("2026-11-15"),
            last_trading_day: Some(day("2026-11-13")),
            note: Some("分三天建仓，避开午盘".repeat(5)),
            status: TaskStatus::InProgress,
            status_rev: 3,
            judged_from: day("2026-11-12"),
            assigned_us: 1_762_826_520_000_000,
            ended_us: None,
            created_by: "mgr_a001".into(),
            last_eval: (i == 0).then(|| TaskEval {
                day: day("2026-11-12"),
                rev: 2,
                at_us: 1_762_905_604_000_000,
                basis: EvalBasis::DayOpen,
                status: TaskStatus::InProgress,
                late: false,
                cost_exact: true,
                qty: 12_000,
                value: Some("20400000".parse().unwrap()),
                avg_cost: Some("1630.407500".parse().unwrap()),
                mark: Some("1700.00".parse().unwrap()),
                mark_kind: MarkKind::Close,
                mark_ts_us: 1_762_844_400_000_000,
                goals: GoalChecks {
                    qty: Some(GoalCheck {
                        diff: Some(8_000),
                        met: false,
                    }),
                    ..GoalChecks::default()
                },
            }),
        };
        Tasks {
            header: TasksHeader {
                generation: 1234,
                published_us: 1_762_905_700_000_000,
                last_eval_day: Some(day("2026-11-12")),
            },
            entries: (0..n).map(entry).collect(),
        }
    }

    #[test]
    fn task_items_of_every_part_are_joined_into_one_answer() {
        let tasks = sample_tasks(200);
        let parts = tasks.clone().answer(11);
        assert!(parts.len() > 1, "many tasks take several parts");
        let mut a = QueryAssembler::default();
        a.register(11, QueryKind::Tasks, Waiter::Event);
        let n = parts.len();
        let mut outcome = None;
        for p in parts {
            outcome = Some(a.on_part(p));
        }
        let Some(PartOutcome::Complete(_, r)) = outcome else {
            panic!("expected a complete result");
        };
        assert_eq!((r.kind, r.status, r.parts as usize), (QueryKind::Tasks, 0, n));
        assert_eq!(r.tasks.as_deref(), Some(&tasks));
        assert!(r.risk_plan.is_none() && r.orders.is_empty() && r.positions.is_empty());
        let got = r.tasks.unwrap();
        assert_eq!(
            got.entry(12).and_then(|e| e.prev.as_ref()).map(|p| p.rev),
            Some(2),
            "the previous goals join their task"
        );

        // The items may arrive in any split, the header last; an account without tasks has only
        // the header.
        let mut items = sample_tasks(2).into_items();
        let header = items.remove(0);
        a.register(12, QueryKind::Tasks, Waiter::Event);
        assert!(matches!(
            a.on_part(part(12, false, 0, QueryBody::Tasks(items))),
            PartOutcome::Incomplete
        ));
        let PartOutcome::Complete(_, r) = a.on_part(part(12, true, 0, QueryBody::Tasks(vec![header]))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.tasks.as_deref(), Some(&sample_tasks(2)));
        a.register(13, QueryKind::Tasks, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(sample_tasks(0).answer(13).remove(0)) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.tasks.map(|t| (t.header.generation, t.entries.len())), Some((1234, 0)));
    }

    #[test]
    fn a_tasks_answer_without_tasks_has_none() {
        let mut a = QueryAssembler::default();
        // Not served: 4004 with an empty body.
        a.register(1, QueryKind::Tasks, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(1, true, 4004, QueryBody::Empty)) else {
            panic!("expected a complete result");
        };
        assert_eq!(
            (r.reject_code(), r.tasks.as_ref()),
            (Some(RejectCode::UnsupportedMessage), None)
        );
        assert!(crate::task::tasks_not_available(&r));
        // Items without a header, with two, or previous goals of a task not in the answer form no
        // answer; the status stays.
        let mut items = sample_tasks(1).into_items();
        items.remove(0);
        a.register(2, QueryKind::Tasks, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(2, true, 0, QueryBody::Tasks(items))) else {
            panic!("expected a complete result");
        };
        assert_eq!((r.status, r.tasks), (0, None));
        let mut items = sample_tasks(1).into_items();
        items.push(items[0].clone());
        a.register(3, QueryKind::Tasks, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(3, true, 0, QueryBody::Tasks(items))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.tasks, None);
        let mut items = sample_tasks(1).into_items();
        items.remove(1);
        a.register(4, QueryKind::Tasks, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(4, true, 0, QueryBody::Tasks(items))) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.tasks, None, "previous goals without their task");
        // A reject after a part ends the query with what arrived.
        a.register(5, QueryKind::Tasks, Waiter::Event);
        assert!(matches!(
            a.on_part(part(5, false, 0, QueryBody::Tasks(sample_tasks(1).into_items()))),
            PartOutcome::Incomplete
        ));
        let (_, r) = a.reject(5, 6000).unwrap();
        assert_eq!((r.status, r.parts, r.tasks), (6000, 1, Some(Box::new(sample_tasks(1)))));
        // Other kinds never carry tasks.
        a.register(6, QueryKind::RiskPlan, Waiter::Event);
        let PartOutcome::Complete(_, r) = a.on_part(part(6, true, 0, QueryBody::RiskPlan(sample_plan(1).into_items())))
        else {
            panic!("expected a complete result");
        };
        assert_eq!((r.tasks, r.risk_plan.is_some()), (None, true));
    }

    #[test]
    fn first_error_status_wins_and_unknown_ids_are_ignored() {
        let mut a = QueryAssembler::default();
        a.register(5, QueryKind::Order(7), Waiter::Event);
        assert!(matches!(
            a.on_part(part(6, true, 0, QueryBody::Empty)),
            PartOutcome::Unknown
        ));
        let PartOutcome::Complete(_, r) = a.on_part(part(5, true, 5006, QueryBody::Empty)) else {
            panic!("expected a complete result");
        };
        assert_eq!(r.reject_code(), Some(RejectCode::OrderNotFound));
        assert!(!r.is_ok());
    }

    #[test]
    fn backfill_parts_are_streamed_with_the_running_count() {
        let mut a = QueryAssembler::default();
        a.register(
            3,
            QueryKind::RepliesSinceSeq(10),
            Waiter::Backfill { since: 10, replayed: 0 },
        );
        let rec = |seq| ReplyRecord {
            reply_seq: seq,
            ts_us: 0,
            fix: Bytes::from_static(b"x"),
        };
        let PartOutcome::Backfill { records, finished, .. } =
            a.on_part(part(3, false, 0, QueryBody::Replies(vec![rec(11), rec(12)])))
        else {
            panic!("expected a backfill part");
        };
        assert_eq!(records.len(), 2);
        assert_eq!(finished, None);
        a.add_replayed(3, 2);
        let PartOutcome::Backfill { finished, .. } = a.on_part(part(3, true, 0, QueryBody::Replies(vec![rec(13)])))
        else {
            panic!("expected a backfill part");
        };
        assert_eq!(finished, Some((10, 2)));
        assert_eq!(a.len(), 0);
    }

    #[test]
    fn a_reject_ends_the_query_with_its_code() {
        let mut a = QueryAssembler::default();
        a.register(8, QueryKind::Positions, Waiter::Event);
        assert!(a.reject(9, 6003).is_none());
        let (_, r) = a.reject(8, 6003).unwrap();
        assert_eq!((r.request_id, r.status, r.parts), (8, 6003, 0));
        assert_eq!(a.len(), 0);
    }

    #[test]
    fn drain_returns_every_waiter() {
        let mut a = QueryAssembler::default();
        a.register(1, QueryKind::Orders, Waiter::Event);
        a.register(
            2,
            QueryKind::RepliesSinceSeq(0),
            Waiter::Backfill { since: 0, replayed: 0 },
        );
        assert!(a.remove(1));
        assert!(!a.remove(1));
        assert_eq!(a.drain().len(), 1);
        assert_eq!(a.len(), 0);
    }
}
