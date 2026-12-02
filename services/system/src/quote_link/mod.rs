//! The link to kunlun-quote (K31): `[0x1A][JSON]` admin queries ([`kunlun_common::quote::admin`])
//! on one RedundantChannel to `[quote_admin] addr` (kunlun-quote's listener, shared with K18, K19,
//! K22 and K30), label `quote_admin`, cumulative acknowledgments, two slots unless configured,
//! answered with `commit_with_reply`.
//!
//! The queries, all with the client name [`CLIENT`]:
//!
//! | Query | `kind` | Field of the answer | For |
//! |---|---|---|---|
//! | [`QuoteLink::calendar_status`] | `calendar_status` | `result` | `calendar.status`: the read-only status of kunlun-quote's A-share trading calendar |
//! | [`QuoteLink::fetch_status`] | `fetch_status` | `fetch` | `quote.fetch_status`: how kunlun-quote fetches the bars of a market |
//!
//! kunlun-quote's `[admin_query] clients` must list [`CLIENT`], and its `[listener] allowed_peers`
//! this host. Nothing is cached: every call asks kunlun-quote, and the answer is checked (message
//! rules, limits, `request_id`, the field of its kind) before anyone uses it.
//!
//! | Failure | [`QuoteError`] | Manager answer |
//! |---|---|---|
//! | no connection (kunlun-quote stopped, or not reachable yet) | `Down` | E6103, reason `not_connected` |
//! | no answer within `[quote_admin] timeout_ms`, or the connection dropped while waiting | `NoAnswer` | E6103, reason `no_answer` |
//! | the envelope status `STATUS_ERR`: a kunlun-quote without admin queries, or this host outside its `[listener] allowed_peers` | `Unsupported` | E6103, reason `unsupported` |
//! | an answer with the error `unknown_kind`: a kunlun-quote that does not serve the query's kind | `NotServed` | E4004, reason `not_available` |
//! | the answer cannot be read, answers another request, lacks the field of its kind, or carries another `error` (`invalid`, `disabled`, `not_allowed`, named in the message) | `BadAnswer` | E6103, reason `bad_answer` |
//!
//! E6103 (`quote_unavailable`) is retriable and carries `retry_after_ms`
//! (`[quote_admin] retry_after_ms`); the query changes nothing, so it can be sent again. E4004 is
//! not retriable: that kunlun-quote does not have the query at all.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::market::Market;
use kunlun_common::quote::admin::{CalendarStatus, FetchStatus, QuoteAdminAnswer, QuoteAdminQuery, ERROR_UNKNOWN_KIND};
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::config::SystemConfig;
use crate::metrics::SystemMetrics;

/// The `client` of every query.
pub const CLIENT: &str = "system";

/// Why kunlun-quote gave no usable answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QuoteError {
    /// Not sent: no connection.
    #[error("kunlun-quote is not reachable: {0}")]
    Down(String),
    /// Sent without an answer in time, or the connection dropped while waiting.
    #[error("no answer from kunlun-quote: {0}")]
    NoAnswer(String),
    /// Refused with the envelope status `STATUS_ERR`.
    #[error("kunlun-quote does not answer admin queries from this host: {0}")]
    Unsupported(String),
    /// Answered with the error `unknown_kind`: kunlun-quote does not serve the query.
    #[error("kunlun-quote does not serve this query: {0}")]
    NotServed(String),
    /// Unreadable, the answer of another request, without the field of its kind, or another
    /// `error` answer.
    #[error("unusable answer from kunlun-quote: {0}")]
    BadAnswer(String),
}

impl QuoteError {
    /// Sorts an error of `send_request`: a refusal by kunlun-quote, an answer that is no answer,
    /// a request that went out without an answer, or one that never went out.
    pub fn classify(e: &anyhow::Error) -> Self {
        let text = e.to_string();
        if text.contains("server ERR") {
            QuoteError::Unsupported(text)
        } else if text.contains("unknown status") {
            QuoteError::BadAnswer(text)
        } else if text.contains("timeout after") || text.contains("oneshot dropped") {
            QuoteError::NoAnswer(text)
        } else {
            QuoteError::Down(text)
        }
    }

    /// The `reason` of the manager answer, also the label of `system_quote_admin_queries_total`.
    pub fn reason(&self) -> &'static str {
        match self {
            QuoteError::Down(_) => "not_connected",
            QuoteError::NoAnswer(_) => "no_answer",
            QuoteError::Unsupported(_) => "unsupported",
            QuoteError::NotServed(_) => "not_available",
            QuoteError::BadAnswer(_) => "bad_answer",
        }
    }

    /// The manager answer: E4004 for a query kunlun-quote does not serve, otherwise E6103,
    /// retriable after `retry_after_ms`.
    pub fn to_manager_error(&self, retry_after_ms: u64) -> ManagerError {
        match self {
            QuoteError::NotServed(_) => ManagerError::from_code(4004, self.to_string()).with_reason(self.reason()),
            _ => ManagerError::new(ManagerErrorCode::QuoteUnavailable, self.to_string())
                .with_reason(self.reason())
                .with_retry_after_ms(retry_after_ms),
        }
    }
}

/// The answer in `bytes` to the query numbered `request_id`, carrying a result: an `error`
/// answer is a [`QuoteError`] (`unknown_kind` is [`QuoteError::NotServed`]). Each query takes the
/// field of its kind from it.
pub fn read_answer(bytes: &[u8], request_id: u64) -> Result<QuoteAdminAnswer, QuoteError> {
    let mut answer = QuoteAdminAnswer::decode(bytes).map_err(|e| QuoteError::BadAnswer(e.to_string()))?;
    if answer.request_id != request_id {
        return Err(QuoteError::BadAnswer(format!(
            "the answer of request {request_id} came for request {}",
            answer.request_id
        )));
    }
    match answer.error.take() {
        Some(e) if e.code == ERROR_UNKNOWN_KIND => Err(QuoteError::NotServed(format!(
            "kunlun-quote answered {}: {}",
            e.code, e.text
        ))),
        Some(e) => Err(QuoteError::BadAnswer(format!(
            "kunlun-quote answered {}: {}",
            e.code, e.text
        ))),
        None => Ok(answer),
    }
}

/// The field of a query's kind, `what`, out of its answer.
fn field_of<T>(field: Option<T>, what: &str) -> Result<T, QuoteError> {
    field.ok_or_else(|| QuoteError::BadAnswer(format!("the answer carries no {what}")))
}

/// K31 to kunlun-quote.
pub struct QuoteLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    timeout: Duration,
    retry_after_ms: u64,
    next_query: AtomicU64,
    addr: String,
    metrics: Arc<SystemMetrics>,
}

impl std::fmt::Debug for QuoteLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuoteLink")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl QuoteLink {
    /// Opens the channel to `[quote_admin] addr`; one reconnect loop per slot runs until
    /// [`QuoteLink::stop`]. Must run inside a Tokio runtime.
    pub fn start(cfg: &SystemConfig, metrics: Arc<SystemMetrics>) -> Arc<Self> {
        let runtime = cfg.quote_admin_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let slots = runtime.slot_count.max(1);
        let addr = cfg.quote_admin.addr.clone();
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(addr.clone())),
            runtime,
            None,
            None,
        );
        let tasks = (0..slots)
            .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
            .collect();
        info!(
            "system.quote: link.start addr=\"{addr}\" slots={slots} timeout.ms={}",
            cfg.quote_admin.timeout_ms
        );
        Arc::new(Self {
            channel,
            tasks: std::sync::Mutex::new(tasks),
            timeout: cfg.quote_admin.timeout(),
            retry_after_ms: cfg.quote_admin.retry_after_ms,
            next_query: AtomicU64::new(1),
            addr,
            metrics,
        })
    }

    /// kunlun-quote's address.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Whether a connection is up.
    pub async fn is_up(&self) -> bool {
        self.channel.any_slot_up().await
    }

    /// The manager answer of `e`.
    pub fn error(&self, e: &QuoteError) -> ManagerError {
        e.to_manager_error(self.retry_after_ms)
    }

    fn next_id(&self) -> u64 {
        self.next_query.fetch_add(1, Ordering::Relaxed)
    }

    /// Asks kunlun-quote for the status of its A-share trading calendar.
    pub async fn calendar_status(&self) -> Result<CalendarStatus, QuoteError> {
        let q = QuoteAdminQuery::calendar_status(self.next_id(), CLIENT);
        let outcome = self
            .exchange(&q)
            .await
            .and_then(|a| field_of(a.result, "calendar status"));
        self.count(&q, outcome)
    }

    /// Asks kunlun-quote how it fetches the bars of `market`.
    pub async fn fetch_status(&self, market: Market) -> Result<FetchStatus, QuoteError> {
        let q = QuoteAdminQuery::fetch_status(self.next_id(), CLIENT, market);
        let outcome = self.exchange(&q).await.and_then(|a| field_of(a.fetch, "fetch status"));
        self.count(&q, outcome)
    }

    /// Counts the outcome of `q` and logs a failure.
    fn count<T>(&self, q: &QuoteAdminQuery, outcome: Result<T, QuoteError>) -> Result<T, QuoteError> {
        match &outcome {
            Ok(_) => self.metrics.quote_admin_queries.inc("ok"),
            Err(e) => {
                self.metrics.quote_admin_queries.inc(e.reason());
                warn!(
                    "system.quote: query.failed kind={} request_id={} reason={} err=\"{}\"",
                    q.kind,
                    q.request_id,
                    e.reason(),
                    e.to_string().replace('"', "'")
                );
            }
        }
        outcome
    }

    async fn exchange(&self, q: &QuoteAdminQuery) -> Result<QuoteAdminAnswer, QuoteError> {
        if !self.is_up().await {
            return Err(QuoteError::Down("no connection".into()));
        }
        let payload = q
            .encode()
            .map_err(|e| QuoteError::BadAnswer(format!("cannot encode the query: {e}")))?;
        let bytes = self
            .channel
            .send_request(Bytes::from(payload), self.timeout)
            .await
            .map_err(|e| QuoteError::classify(&e))?;
        read_answer(&bytes, q.request_id)
    }

    /// Stops the reconnect loops.
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_common::quote::admin::{YearState, YearStatus, ERROR_DISABLED};

    use super::*;

    fn status() -> CalendarStatus {
        CalendarStatus {
            market: "cna".into(),
            as_of_us: 1,
            enabled: true,
            calendar_version: 3,
            years: vec![YearStatus {
                year: 2027,
                state: YearState::Missing,
                ..YearStatus::default()
            }],
            ..CalendarStatus::default()
        }
    }

    #[test]
    fn failures_become_e6103_with_their_reasons() {
        let c = |s: &str| QuoteError::classify(&anyhow::anyhow!("{s}"));
        assert_eq!(c("send_request seq=4 timeout after 3s").reason(), "no_answer");
        assert_eq!(
            c("send_request seq=4 oneshot dropped (peer disconnect?)").reason(),
            "no_answer"
        );
        assert_eq!(
            c("send_request seq=4 server ERR: payload kind Some(26) is not served by the quote service").reason(),
            "unsupported"
        );
        assert_eq!(
            c("send_request seq=4 server ERR: peer not allowed").reason(),
            "unsupported"
        );
        assert_eq!(c("send_request seq=4 unknown status=0x07").reason(), "bad_answer");
        assert_eq!(
            c("[quote_admin] send_request: no slot available").reason(),
            "not_connected"
        );
        let e = QuoteError::Down("no connection".into()).to_manager_error(2_000);
        assert_eq!(
            (
                e.code,
                e.slug.as_str(),
                e.retriable,
                e.reason.as_deref(),
                e.retry_after_ms
            ),
            (6103, "quote_unavailable", true, Some("not_connected"), Some(2_000))
        );
        assert!(e.message.contains("not reachable"), "{}", e.message);
    }

    #[test]
    fn an_unknown_kind_is_not_available_and_other_errors_stay_e6103() {
        let old = QuoteAdminAnswer::failed(
            9,
            ERROR_UNKNOWN_KIND,
            "kind \"fetch_status\" is not served; known: calendar_status",
        )
        .encode()
        .unwrap();
        let e = read_answer(&old, 9).unwrap_err();
        assert_eq!(e.reason(), "not_available");
        let m = e.to_manager_error(2_000);
        assert_eq!(
            (
                m.code,
                m.slug.as_str(),
                m.retriable,
                m.reason.as_deref(),
                m.retry_after_ms
            ),
            (4004, "unsupported_message", false, Some("not_available"), None)
        );
        assert!(
            m.message.contains("does not serve this query") && m.message.contains("unknown_kind"),
            "{}",
            m.message
        );
        // A fetch status in `fetch`; an answer without the field of its kind is unusable.
        let fetched = QuoteAdminAnswer::fetched(
            9,
            FetchStatus {
                market: "cna".into(),
                ..FetchStatus::default()
            },
        )
        .encode()
        .unwrap();
        let a = read_answer(&fetched, 9).unwrap();
        assert_eq!(field_of(a.fetch, "fetch status").unwrap().market, "cna");
        let calendar = read_answer(&QuoteAdminAnswer::ok(9, status()).encode().unwrap(), 9).unwrap();
        let e = field_of(calendar.fetch, "fetch status").unwrap_err();
        assert_eq!((e.reason(), e.to_manager_error(500).code), ("bad_answer", 6103));
        assert!(e.to_string().contains("carries no fetch status"), "{e}");
    }

    #[test]
    fn answers_are_checked_before_use() {
        let ok = QuoteAdminAnswer::ok(7, status()).encode().unwrap();
        assert_eq!(read_answer(&ok, 7).unwrap().result.map(|s| s.calendar_version), Some(3));
        let other = read_answer(&ok, 8).unwrap_err();
        assert_eq!(other.reason(), "bad_answer");
        assert!(other.to_string().contains("request 8 came for request 7"), "{other}");
        let refused = QuoteAdminAnswer::failed(7, ERROR_DISABLED, "admin queries are turned off")
            .encode()
            .unwrap();
        let e = read_answer(&refused, 7).unwrap_err().to_manager_error(500);
        assert_eq!((e.code, e.reason.as_deref()), (6103, Some("bad_answer")));
        assert!(
            e.message
                .contains("kunlun-quote answered disabled: admin queries are turned off"),
            "{}",
            e.message
        );
        assert_eq!(read_answer(b"not json", 7).unwrap_err().reason(), "bad_answer");
        assert_eq!(read_answer(b"", 7).unwrap_err().reason(), "bad_answer");
        let too_many = CalendarStatus {
            years: vec![YearStatus::default(); 17],
            ..status()
        };
        let over = serde_json::to_vec(&serde_json::json!({ "request_id": 7, "result": too_many })).unwrap();
        assert_eq!(
            read_answer(&over, 7).unwrap_err().reason(),
            "bad_answer",
            "the limits are checked"
        );
    }

    #[tokio::test]
    async fn an_unreachable_quote_is_unavailable_at_once() {
        let mut cfg = SystemConfig::default();
        cfg.quote_admin.enabled = true;
        cfg.quote_admin.addr = "127.0.0.1:1".into();
        let metrics = Arc::new(SystemMetrics::default());
        let link = QuoteLink::start(&cfg, metrics.clone());
        let began = std::time::Instant::now();
        let e = link.calendar_status().await.unwrap_err();
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
        assert_eq!(e.reason(), "not_connected");
        assert_eq!(
            (link.error(&e).code, link.error(&e).retry_after_ms),
            (6103, Some(2_000))
        );
        assert_eq!(metrics.quote_admin_queries.get("not_connected"), 1);
        assert_eq!(link.addr(), "127.0.0.1:1");
        assert!(!link.is_up().await);
        link.stop();
    }
}
