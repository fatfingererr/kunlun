//! K27: PnL, lot and cash queries from kunlun-system for the manager-app.
//!
//! kunlun-system sends `[0x17 PositionAdminQuery][JSON]` ([`PositionAdminQuery`]) on the K14
//! listener (RedundantChannel label `position_admin`). The intake worker hands each query to
//! [`SystemQueryServer::spawn`], which answers it on its own task with `commit_with_reply`, the
//! reply bytes being one [`PositionAdminAnswer`] JSON; a query never holds up the reports.
//!
//! The answer is computed inside the engine task when the query arrives ([`answer`]), so one
//! answer is one consistent state, from the same rows as `/admin/pnl`, `/admin/lots` and
//! `/admin/funding` ([`super::views`]). The query's fund scope is part of the row filter:
//! rows of a fund outside it are never computed, and a `total` row of a limited scope adds up
//! the funds inside it. kunlun-system checks the rows against the session's funds again.
//!
//! | `kind` | Rows |
//! |---|---|
//! | `pnl` | the level's rows of the matching tracks (every level of [`super::views::pnl_rows`]), the drawdown fields typed on [`PnlRow`]: the node's window with the row's mark as its point and its denominator (a fund's is the sum of its accounts' deposits), none on the `total` row of a limited scope; the day summary of the total, fund, and account rows typed too (`cash`: the `cash` rows of their accounts added up, `intraday_sum`, `session`); with `active_only` the symbol level answers the active tracks only |
//! | `lots` | the FIFO lots of the matching tracks, oldest first per track |
//! | `cash` | per (account, currency) with cash booked from transfers or A-share fills, or with FX positions: transfers, fill flows, cash, what open orders and FX margin hold, what a recall can take |
//!
//! Every answer carries `reply_seq_hwm` for the accounts of its rows: the highest reply_seq of an
//! FX fill booked for the account (the reply line of FX reports only; A-share fills do not move
//! it), so a risk baseline read from the answer tells which FX fills its positions hold.
//!
//! | Situation | Reply |
//! |---|---|
//! | rows found (possibly none) | `result: ok` |
//! | the query decodes but breaks a rule (a fund code, an account outside the scope) | `result: invalid` with the reason |
//! | the engine does not answer within [`READ_TIMEOUT`] or is stopping | `result: unavailable` |
//! | a payload that is not a K27 query | envelope status `STATUS_ERR` with the reason |
//! | a source outside `[intake] allowed_peers` | envelope status `STATUS_ERR` |

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::position::admin::{AdminDecodeError, AdminResult, CashRow, LotRow, PnlRow, PositionFilter};
use kunlun_common::position::{
    fund_id_str, Ccy, FundId, FundScope, PositionAdminAnswer, PositionAdminQuery, SymbolKey,
};
use kunlun_common::redundant_tcp_server::InboundPayload;
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_common::PayloadKind;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::Semaphore;
use tracing::{debug, error, warn};

use super::admin::READ_TIMEOUT;
use super::views::{self, PnlFilter, ViewCtx};
use crate::engine::actor::{Engine, EngineHandle};
use crate::engine::transfer::Recallable;
use crate::funding::{cash_settled, CashEntry};
use crate::intake::server::peer_allowed;
use crate::metrics::PositionMetrics;

/// Queries answered at the same time; further ones wait for a free slot.
pub const MAX_CONCURRENT_QUERIES: usize = 16;

/// The row filter of a query: its scope, account, symbol, market, currency, and whether the symbol
/// level keeps the active tracks only.
pub fn filter_of(scope: &FundScope, f: &PositionFilter) -> Result<PnlFilter, String> {
    scope.validate()?;
    let scope = match scope {
        FundScope::All => None,
        FundScope::Only(list) => Some(list.iter().map(|b| fund_id(b)).collect::<Result<BTreeSet<_>, _>>()?),
    };
    Ok(PnlFilter {
        fund: None,
        scope,
        account: f.account,
        symbol: f.symbol.clone(),
        market: f.market,
        ccy: f.ccy,
        active_only: f.active_only,
    })
}

fn fund_id(code: &str) -> Result<FundId, String> {
    let b = code.as_bytes();
    if b.len() != 4 {
        return Err(format!("fund code {code:?} is not four letters or digits"));
    }
    Ok([b[0], b[1], b[2], b[3]])
}

fn typed<T: DeserializeOwned>(rows: Vec<Value>) -> Result<Vec<T>, String> {
    rows.into_iter()
        .map(|v| serde_json::from_value(v).map_err(|e| format!("a row cannot be expressed: {e}")))
        .collect()
}

/// Cash of one account in one currency, as the K27 cash rows and the client's query kind 9 show
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CashFigures {
    /// Account.
    pub account: FullAccount,
    /// Currency.
    pub ccy: Ccy,
    /// Cash allocated minus cash recalled, and the cash A-share fills moved.
    pub entry: CashEntry,
    /// Cash, what open orders and FX margin hold, and what can be recalled now.
    pub recallable: Recallable,
}

/// Cash of the accounts `accept` selects, in currency `ccy` (every currency when `None`): one per
/// (account, currency) with cash booked from transfers or A-share fills, or with FX positions;
/// in account and currency order.
pub fn cash_figures(e: &Engine, accept: impl Fn(&FullAccount) -> bool, ccy: Option<Ccy>) -> Vec<CashFigures> {
    let mut keys: BTreeSet<(FullAccount, Ccy)> = e
        .funding()
        .entries()
        .map(|(k, _)| *k)
        .filter(|(a, _)| accept(a))
        .collect();
    // FX cash is the realized PnL of the positions; an account may have it without a transfer.
    keys.extend(
        e.ledger()
            .books()
            .filter(|(k, _, _)| !cash_settled(k.market()) && accept(&k.account))
            .map(|(k, c, _)| (k.account, c)),
    );
    keys.into_iter()
        .filter(|(_, c)| ccy.is_none_or(|x| x == *c))
        .map(|(a, c)| CashFigures {
            account: a,
            ccy: c,
            entry: e.funding().entry(&a, c),
            recallable: e.recallable_cash(&a, c),
        })
        .collect()
}

/// Cash rows of the accounts `filter` selects, in currency `ccy` (every currency when `None`).
pub fn cash_rows(e: &Engine, filter: &PnlFilter, ccy: Option<Ccy>) -> Vec<CashRow> {
    cash_figures(e, |a| filter.account(a), ccy)
        .into_iter()
        .map(|f| CashRow {
            fund: fund_id_str(&f.account.fund).to_string(),
            full_account: f.account,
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

/// The answer to `q` from the engine's current state.
pub fn answer(e: &Engine, q: &PositionAdminQuery) -> PositionAdminAnswer {
    let request_id = q.request_id();
    let mut out = PositionAdminAnswer::empty(request_id, AdminResult::Ok, "");
    out.as_of_us = e.now_us();
    out.trading_days = Market::ALL
        .iter()
        .map(|m| (m.as_str().to_string(), e.ledger().day(*m)))
        .collect::<BTreeMap<_, _>>();
    let now = out.as_of_us;
    let view = e.marks().view(now);
    let mark_of = |s: &SymbolKey| e.marks().mark(s, now);
    let scale_of = |s: &SymbolKey| e.settings().price_scale(s);
    let session_of = |m: Market, d: u32| e.session_of(m, d);
    let ranges = e.today_ranges();
    let ctx = ViewCtx {
        ledger: e.ledger(),
        marks: &view,
        mark_of: &mark_of,
        scale_of: &scale_of,
        funding: e.funding(),
        ranges: &ranges,
        at_close: false,
        session_of: &session_of,
        later_flows: &views::NO_LATER_FLOWS,
    };
    let filled = match q {
        PositionAdminQuery::Pnl(p) => filter_of(&p.funds, &p.filter)
            .and_then(|f| typed::<PnlRow>(views::pnl_rows(&ctx, p.level, &f)).map(|rows| out.rows = rows)),
        PositionAdminQuery::Lots(l) => filter_of(&l.funds, &l.filter)
            .and_then(|f| typed::<LotRow>(views::lot_rows(&ctx, &f, None)).map(|lots| out.lots = lots)),
        PositionAdminQuery::Cash(c) => {
            let base = PositionFilter {
                account: c.account,
                ..PositionFilter::default()
            };
            filter_of(&c.funds, &base).map(|f| out.cash = cash_rows(e, &f, c.ccy))
        }
    };
    match filled {
        Ok(()) => {
            out.reply_seq_hwm = report_marks(e, &out);
            out
        }
        Err(detail) => PositionAdminAnswer::empty(request_id, AdminResult::Invalid, detail),
    }
}

/// The FX report sequence mark of every account of the answer's rows, lots and cash rows that
/// has one.
fn report_marks(e: &Engine, out: &PositionAdminAnswer) -> BTreeMap<FullAccount, u64> {
    out.rows
        .iter()
        .filter_map(|r| r.full_account)
        .chain(out.lots.iter().map(|l| l.full_account))
        .chain(out.cash.iter().map(|c| c.full_account))
        .filter_map(|a| e.fx_fill_seq(&a).map(|s| (a, s)))
        .collect()
}

/// Answers K27 queries, each on its own task.
pub struct SystemQueryServer {
    engine: EngineHandle,
    allowed_peers: Vec<IpAddr>,
    metrics: Arc<PositionMetrics>,
    slots: Arc<Semaphore>,
}

impl SystemQueryServer {
    /// A server answering from `engine`.
    pub fn new(engine: EngineHandle, allowed_peers: Vec<IpAddr>, metrics: Arc<PositionMetrics>) -> Self {
        Self {
            engine,
            allowed_peers,
            metrics,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_QUERIES)),
        }
    }

    /// Whether `payload` is a K27 query.
    pub fn is_query(payload: &[u8]) -> bool {
        payload.first() == Some(&PayloadKind::PositionAdminQuery.as_u8())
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

async fn refuse(metrics: &PositionMetrics, inbound: &InboundPayload, reason: String) {
    PositionMetrics::inc(&metrics.system_query_errors);
    warn!(
        "position.system: refused seq={} peer=\"{}\" reason=\"{reason}\"",
        inbound.seq, inbound.peer_addr
    );
    if let Err(e) = inbound
        .committer
        .commit_with_reply(inbound.seq, STATUS_ERR, reason.as_bytes())
        .await
    {
        debug!("position.system: reply.failed seq={} err=\"{e}\"", inbound.seq);
    }
}

/// The `request_id` of a query that decoded but broke a rule.
fn request_id_of(payload: &[u8]) -> u64 {
    serde_json::from_slice::<Value>(payload.get(1..).unwrap_or_default())
        .ok()
        .and_then(|v| v["request_id"].as_u64())
        .unwrap_or(0)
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
    let answer = match PositionAdminQuery::decode(&inbound.payload) {
        Ok(q) => {
            let (kind, request_id) = (q.kind_name(), q.request_id());
            let a = match tokio::time::timeout(READ_TIMEOUT, engine.query(move |e| answer(e, &q))).await {
                Ok(Ok(a)) => a,
                Ok(Err(_)) => {
                    PositionAdminAnswer::empty(request_id, AdminResult::Unavailable, "the engine is not running")
                }
                Err(_) => PositionAdminAnswer::empty(
                    request_id,
                    AdminResult::Unavailable,
                    "the engine did not answer in time",
                ),
            };
            debug!(
                "position.system: answered seq={seq} kind={kind} request_id={request_id} result={:?} rows={} lots={} cash={}",
                a.result,
                a.rows.len(),
                a.lots.len(),
                a.cash.len()
            );
            a
        }
        Err(AdminDecodeError::Invalid(detail)) => {
            PositionAdminAnswer::empty(request_id_of(&inbound.payload), AdminResult::Invalid, detail)
        }
        Err(e) => {
            refuse(&metrics, &inbound, format!("not a position admin query: {e}")).await;
            return;
        }
    };
    PositionMetrics::inc(&metrics.system_queries);
    if answer.result != AdminResult::Ok {
        PositionMetrics::inc(&metrics.system_query_errors);
        if answer.result == AdminResult::Invalid {
            warn!(
                "position.system: invalid seq={seq} request_id={} detail=\"{}\"",
                answer.request_id, answer.detail
            );
        }
    }
    let bytes = match answer.encode() {
        Ok(b) => b,
        Err(e) => {
            error!("position.system: encode.failed seq={seq} err=\"{e}\"");
            refuse(&metrics, &inbound, format!("answer could not be encoded: {e}")).await;
            return;
        }
    };
    if let Err(e) = inbound.committer.commit_with_reply(seq, STATUS_OK, &bytes).await {
        debug!("position.system: reply.failed seq={seq} err=\"{e}\"");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_becomes_part_of_the_row_filter() {
        let f = filter_of(&FundScope::All, &PositionFilter::default()).unwrap();
        assert_eq!(f, PnlFilter::default());
        let only = FundScope::Only(vec!["A001".into(), "B002".into()]);
        let f = filter_of(
            &only,
            &PositionFilter {
                ccy: Some(Ccy::CNY),
                ..PositionFilter::default()
            },
        )
        .unwrap();
        assert_eq!(f.scope, Some(BTreeSet::from([*b"A001", *b"B002"])));
        assert!(f.fund(b"A001") && f.fund(b"B002") && !f.fund(b"C003"));
        assert!(f.account(&"B0020000001".parse().unwrap()) && !f.account(&"C0030000001".parse().unwrap()));
        assert!(f.market_ccy(Market::CnA, Ccy::CNY) && !f.market_ccy(Market::Fx, Ccy::USD));
        let none = filter_of(&FundScope::Only(vec![]), &PositionFilter::default()).unwrap();
        assert!(!none.fund(b"A001"), "an empty scope sees nothing");
        assert!(!f.active_only);
        let active = filter_of(
            &only,
            &PositionFilter {
                active_only: true,
                ..PositionFilter::default()
            },
        )
        .unwrap();
        assert!(active.active_only, "the active tracks only");
        assert!(filter_of(&FundScope::Only(vec!["A0".into()]), &PositionFilter::default()).is_err());
        assert!(
            SystemQueryServer::is_query(b"\x17{}")
                && !SystemQueryServer::is_query(b"\x12")
                && !SystemQueryServer::is_query(b"")
        );
        assert_eq!(request_id_of(br#"_{"request_id":9}"#), 9);
        assert_eq!(request_id_of(b"\x17nope"), 0);
    }
}
