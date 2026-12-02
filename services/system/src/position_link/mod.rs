//! The link to kunlun-position (K27): `[0x17][JSON]` PnL, lot and cash queries
//! ([`kunlun_common::position::admin`]) on one RedundantChannel to `[position_query] addr`
//! (kunlun-position's K14 listener), label `position_admin`, one slot, cumulative
//! acknowledgments, answered with `commit_with_reply`.
//!
//! Every query carries the fund scope of the session it is made for, and kunlun-position
//! computes rows only inside it. The link checks the answer against the same scope (and the
//! query's account) again before anyone uses it: rows of other funds or accounts are dropped,
//! logged and counted (`outside_scope`).
//!
//! | Failure | [`PositionError`] | Manager answer |
//! |---|---|---|
//! | no connection (kunlun-position stopped, recovering, or not listening yet) | `Down` | E6102, reason `not_connected` |
//! | no answer within `[position_query] timeout_ms`, or the connection dropped while waiting | `NoAnswer` | E6102, reason `no_answer` |
//! | the payload was refused, or the answer cannot be read or answers another request | `BadAnswer` | E6102, reason `bad_answer` |
//! | kunlun-position answered `unavailable` (its engine is busy or stopping) | `Unavailable` | E6102, reason `unavailable` |
//! | kunlun-position answered `invalid` | `Invalid` | E4005, reason `position_query` |
//!
//! E6102 (`position_unavailable`) is retriable and carries `retry_after_ms`
//! (`[position_query] retry_after_ms`); nothing was changed, so the same request can be sent again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::position::admin::AdminResult;
use kunlun_common::position::{PositionAdminAnswer, PositionAdminQuery};
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::config::SystemConfig;
use crate::metrics::SystemMetrics;

/// Why kunlun-position gave no usable answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PositionError {
    /// Not sent: no connection.
    #[error("kunlun-position is not reachable: {0}")]
    Down(String),
    /// Sent without an answer in time, or the connection dropped while waiting.
    #[error("no answer from kunlun-position: {0}")]
    NoAnswer(String),
    /// Refused, unreadable, or the answer of another request.
    #[error("unusable answer from kunlun-position: {0}")]
    BadAnswer(String),
    /// kunlun-position could not read its engine.
    #[error("kunlun-position cannot answer now: {0}")]
    Unavailable(String),
    /// kunlun-position refused the query as breaking a rule.
    #[error("kunlun-position refused the query: {0}")]
    Invalid(String),
}

impl PositionError {
    /// Sorts an error of `send_request`: a refusal by kunlun-position, a request that went out
    /// without an answer, or one that never went out.
    pub fn classify(e: &anyhow::Error) -> Self {
        let text = e.to_string();
        if text.contains("server ERR") {
            PositionError::BadAnswer(text)
        } else if text.contains("timeout after") || text.contains("oneshot dropped") {
            PositionError::NoAnswer(text)
        } else {
            PositionError::Down(text)
        }
    }

    /// The `reason` of the manager answer, also the label of `system_position_queries_total`.
    pub fn reason(&self) -> &'static str {
        match self {
            PositionError::Down(_) => "not_connected",
            PositionError::NoAnswer(_) => "no_answer",
            PositionError::BadAnswer(_) => "bad_answer",
            PositionError::Unavailable(_) => "unavailable",
            PositionError::Invalid(_) => "invalid",
        }
    }

    /// The manager answer: E6102 (retriable, after `retry_after_ms`), or E4005 for a query
    /// kunlun-position refused.
    pub fn to_manager_error(&self, retry_after_ms: u64) -> ManagerError {
        match self {
            PositionError::Invalid(_) => ManagerError::from_code(4005, self.to_string()).with_reason("position_query"),
            _ => ManagerError::new(ManagerErrorCode::PositionUnavailable, self.to_string())
                .with_reason(self.reason())
                .with_retry_after_ms(retry_after_ms),
        }
    }
}

/// Drops the rows, lots and cash rows of `answer` outside the query's fund scope and account;
/// returns how many were dropped.
pub fn confine(answer: &mut PositionAdminAnswer, q: &PositionAdminQuery) -> usize {
    let mut dropped = answer.retain_scope(q.funds());
    if let Some(a) = q.account() {
        let other = |x: Option<&FullAccount>| x.is_some_and(|x| x != a);
        let before = answer.rows.len() + answer.lots.len() + answer.cash.len();
        // Account rows and below name their account; fund and total rows of the account's
        // fund are not the account's own rows either.
        answer
            .rows
            .retain(|r| r.full_account.is_some() && !other(r.full_account.as_ref()));
        answer.lots.retain(|l| l.full_account == *a);
        answer.cash.retain(|c| c.full_account == *a);
        dropped += before - (answer.rows.len() + answer.lots.len() + answer.cash.len());
    }
    dropped
}

/// K27 to kunlun-position.
pub struct PositionLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    timeout: Duration,
    retry_after_ms: u64,
    next_query: AtomicU64,
    addr: String,
    metrics: Arc<SystemMetrics>,
}

impl std::fmt::Debug for PositionLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PositionLink")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl PositionLink {
    /// Opens the channel to `[position_query] addr`; its reconnect loop runs until
    /// [`PositionLink::stop`]. Must run inside a Tokio runtime.
    pub fn start(cfg: &SystemConfig, metrics: Arc<SystemMetrics>) -> Arc<Self> {
        let runtime = cfg.position_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let addr = cfg.position_query.addr.clone();
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(addr.clone())),
            runtime,
            None,
            None,
        );
        let task = tokio::spawn(run_reconnect_loop(channel.clone(), 0));
        info!(
            "system.position: link.start addr=\"{addr}\" timeout.ms={}",
            cfg.position_query.timeout_ms
        );
        Arc::new(Self {
            channel,
            tasks: std::sync::Mutex::new(vec![task]),
            timeout: cfg.position_query.timeout(),
            retry_after_ms: cfg.position_query.retry_after_ms,
            next_query: AtomicU64::new(1),
            addr,
            metrics,
        })
    }

    /// kunlun-position's address.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Whether the connection is up.
    pub async fn is_up(&self) -> bool {
        self.channel.any_slot_up().await
    }

    /// A number for the `request_id` of a query.
    pub fn query_id(&self) -> u64 {
        self.next_query.fetch_add(1, Ordering::Relaxed)
    }

    /// The manager answer of `e`.
    pub fn error(&self, e: &PositionError) -> ManagerError {
        e.to_manager_error(self.retry_after_ms)
    }

    /// Sends `q` and returns kunlun-position's answer, confined to the query's scope.
    pub async fn ask(&self, q: &PositionAdminQuery) -> Result<PositionAdminAnswer, PositionError> {
        let outcome = self.exchange(q).await;
        match &outcome {
            Ok(_) => self.metrics.position_queries.inc("ok"),
            Err(e) => {
                self.metrics.position_queries.inc(e.reason());
                warn!(
                    "system.position: query.failed kind={} request_id={} reason={} err=\"{e}\"",
                    q.kind_name(),
                    q.request_id(),
                    e.reason()
                );
            }
        }
        outcome
    }

    async fn exchange(&self, q: &PositionAdminQuery) -> Result<PositionAdminAnswer, PositionError> {
        if !self.is_up().await {
            return Err(PositionError::Down("no connection".into()));
        }
        let payload = q
            .encode()
            .map_err(|e| PositionError::BadAnswer(format!("cannot encode the query: {e}")))?;
        let bytes = self
            .channel
            .send_request(Bytes::from(payload), self.timeout)
            .await
            .map_err(|e| PositionError::classify(&e))?;
        let mut answer = PositionAdminAnswer::decode(&bytes).map_err(|e| PositionError::BadAnswer(e.to_string()))?;
        if answer.request_id != q.request_id() {
            return Err(PositionError::BadAnswer(format!(
                "the answer of request {} came for request {}",
                answer.request_id,
                q.request_id()
            )));
        }
        match answer.result {
            AdminResult::Ok => {}
            AdminResult::Invalid => {
                return Err(PositionError::Invalid(answer.detail));
            }
            AdminResult::Unavailable => {
                return Err(PositionError::Unavailable(answer.detail));
            }
        }
        let dropped = confine(&mut answer, q);
        if dropped > 0 {
            self.metrics.position_queries.inc("outside_scope");
            warn!(
                "system.position: answer.outside_scope kind={} request_id={} dropped={dropped} scope={:?}",
                q.kind_name(),
                q.request_id(),
                q.funds()
            );
        }
        Ok(answer)
    }

    /// Stops the reconnect loop.
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_common::market::Market;
    use kunlun_common::position::admin::{CashQuery, CashRow, LotRow, PnlFigures, PnlQuery, PnlRow, PositionFilter};
    use kunlun_common::position::{Amount, Ccy, FundScope, PnlLevel};
    use serde_json::Map;

    use super::*;

    fn acct(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    fn row(level: PnlLevel, fund: Option<&str>, account: Option<&str>) -> PnlRow {
        PnlRow {
            level,
            node_key: String::new(),
            fund: fund.map(str::to_string),
            full_account: account.map(acct),
            market: Market::CnA,
            ccy: Ccy::CNY,
            trading_day: None,
            accounts: None,
            funds: None,
            lc: None,
            lc_qty: None,
            round_since_day: None,
            ended_lc: None,
            ended_qty: None,
            dd_since_day: None,
            dd_base: None,
            dd_peak: None,
            mdd: None,
            mdd_capital: None,
            ended_mdd: None,
            ended_round_pnl: None,
            cash: None,
            intraday_sum: None,
            session: None,
            transfer_pnl: None,
            figures: PnlFigures::default(),
            extra: Map::new(),
        }
    }

    fn lot(account: &str) -> LotRow {
        LotRow {
            trading_day: None,
            market: Market::CnA,
            fund: account[..4].to_string(),
            full_account: acct(account),
            symbol: "600519".into(),
            trade_class: 0,
            ccy: Ccy::CNY,
            open_exec_id: "A1".into(),
            open_order_id: 1,
            open_day: 20261102,
            qty: 100,
            open_px: "10".into(),
            open_fee: Amount::ZERO,
            open_tax: Amount::ZERO,
            cost: Amount::ZERO,
            mark: None,
            mark_ts_us: None,
            extra: Map::new(),
        }
    }

    fn cash(account: &str) -> CashRow {
        CashRow {
            fund: account[..4].to_string(),
            full_account: acct(account),
            ccy: Ccy::CNY,
            transfers: Amount::ZERO,
            flows: Amount::ZERO,
            cash: Amount::ZERO,
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: Amount::ZERO,
        }
    }

    #[test]
    fn answers_are_confined_to_the_scope_and_the_account() {
        let only = |b: &str| FundScope::Only(vec![b.to_string()]);
        let fund_q = PositionAdminQuery::Pnl(PnlQuery {
            request_id: 1,
            level: PnlLevel::Fund,
            funds: only("B001"),
            filter: PositionFilter::default(),
        });
        let mut a = PositionAdminAnswer::empty(1, AdminResult::Ok, "");
        a.rows = vec![
            row(PnlLevel::Fund, Some("B001"), None),
            row(PnlLevel::Fund, Some("B002"), None),
        ];
        assert_eq!(confine(&mut a, &fund_q), 1);
        assert_eq!(a.rows[0].fund.as_deref(), Some("B001"));

        let account_q = PositionAdminQuery::Pnl(PnlQuery {
            request_id: 2,
            level: PnlLevel::Symbol,
            funds: only("B001"),
            filter: PositionFilter {
                account: Some(acct("B0010000001")),
                ..PositionFilter::default()
            },
        });
        let mut a = PositionAdminAnswer::empty(2, AdminResult::Ok, "");
        a.rows = vec![
            row(PnlLevel::Symbol, Some("B001"), Some("B0010000001")),
            row(PnlLevel::Symbol, Some("B001"), Some("B0010000002")),
            row(PnlLevel::Fund, Some("B001"), None),
            row(PnlLevel::Symbol, Some("B002"), Some("B0020000001")),
        ];
        a.lots = vec![lot("B0010000001"), lot("B0010000002"), lot("B0020000001")];
        a.cash = vec![cash("B0010000001"), cash("B0020000001")];
        assert_eq!(confine(&mut a, &account_q), 6);
        assert_eq!((a.rows.len(), a.lots.len(), a.cash.len()), (1, 1, 1));
        assert!(a.rows[0].full_account == Some(acct("B0010000001")) && a.lots[0].full_account == acct("B0010000001"));

        let cash_q = PositionAdminQuery::Cash(CashQuery {
            request_id: 3,
            funds: FundScope::All,
            account: None,
            ccy: None,
        });
        let mut a = PositionAdminAnswer::empty(3, AdminResult::Ok, "");
        a.cash = vec![cash("B0010000001"), cash("B0020000001")];
        assert_eq!(confine(&mut a, &cash_q), 0, "an admin's scope keeps everything");
    }

    #[test]
    fn failures_become_e6102_or_e4005() {
        let c = |s: &str| PositionError::classify(&anyhow::anyhow!("{s}"));
        assert_eq!(c("send_request seq=4 timeout after 5s").reason(), "no_answer");
        assert_eq!(
            c("send_request seq=4 oneshot dropped (peer disconnect?)").reason(),
            "no_answer"
        );
        assert_eq!(
            c("send_request seq=4 server ERR: peer not allowed").reason(),
            "bad_answer"
        );
        assert_eq!(
            c("[position_admin] send_request: no slot available").reason(),
            "not_connected"
        );
        let e = PositionError::Down("no connection".into()).to_manager_error(1500);
        assert_eq!(
            (
                e.code,
                e.slug.as_str(),
                e.retriable,
                e.reason.as_deref(),
                e.retry_after_ms
            ),
            (6102, "position_unavailable", true, Some("not_connected"), Some(1500))
        );
        let e = PositionError::Unavailable("the engine did not answer in time".into()).to_manager_error(1000);
        assert_eq!((e.code, e.reason.as_deref()), (6102, Some("unavailable")));
        assert!(e.message.contains("did not answer in time"), "{}", e.message);
        let e = PositionError::Invalid("account B0020000001 is outside the fund scope".into()).to_manager_error(1000);
        assert_eq!(
            (e.code, e.retriable, e.reason.as_deref()),
            (4005, false, Some("position_query"))
        );
    }

    #[tokio::test]
    async fn an_unreachable_position_is_unavailable_at_once() {
        let mut cfg = SystemConfig::default();
        cfg.position_query.enabled = true;
        cfg.position_query.addr = "127.0.0.1:1".into();
        let metrics = Arc::new(SystemMetrics::default());
        let link = PositionLink::start(&cfg, metrics.clone());
        let q = PositionAdminQuery::Pnl(PnlQuery {
            request_id: link.query_id(),
            level: PnlLevel::Fund,
            funds: FundScope::All,
            filter: PositionFilter::default(),
        });
        let began = std::time::Instant::now();
        let e = link.ask(&q).await.unwrap_err();
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
        assert_eq!(e.reason(), "not_connected");
        assert_eq!(link.error(&e).code, 6102);
        assert_eq!(metrics.position_queries.get("not_connected"), 1);
        assert_eq!(link.addr(), "127.0.0.1:1");
        link.stop();
    }
}
