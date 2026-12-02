//! The dispatch → position K15 link: client position queries (query kinds 5–9) and target
//! changes (`TargetSet`).
//!
//! - Transport: `RedundantChannel<TcpTransport>` labelled `position_query` to `[position_link]
//!   addr` (cumulative acknowledgments, one slot unless configured in
//!   `[redundant_channel.overrides.position_query]`), reconnecting on its own; dispatch is the
//!   client.
//! - Query: `send_request` of `[0x12 PositionQuery][u64 session_id][client Query payload]`
//!   ([`PositionQuery`]); kunlun-position answers with `commit_with_reply`, the reply bytes being
//!   the client `QueryResponse` frames of the answer ([`decode_answer`]), which are delivered to
//!   the session as they are.
//! - Target change: `send_request` of `[0x19 PositionTarget][u64 session_id][client TargetSet
//!   payload]` ([`PositionTarget`]); the reply bytes are exactly one client `QueryResponse` frame
//!   with the `TargetSet`'s `request_id`, marked last, carrying one target row or nothing
//!   ([`check_target_parts`]), which is delivered to the session as it is, whatever its status.
//!
//! Queries and target changes share the channel, `request_timeout_ms` and `max_in_flight`.
//! Every position query and every target change sent to this link gets an answer with its
//! `request_id`; when kunlun-position cannot give one, dispatch answers itself with one empty
//! `QueryResponse` part and an error status:
//!
//! | Situation | Status |
//! |---|---|
//! | `[position_link] enabled = false` | 4004 `unsupported_message` |
//! | no connection to kunlun-position, no answer within `request_timeout_ms`, refused (`STATUS_ERR`, such as a request kunlun-position cannot decode), or an answer that is not a valid one for the request | 6003 `downstream_unavailable` |
//! | more than `max_in_flight` queries and target changes waiting | 6001 `rate_limited` |
//!
//! Queries of kinds 1–4 keep going to account over K4 and do not depend on this link; target
//! changes never go to account.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::error::RejectCode;
use kunlun_common::position::wire::{decode_answer, error_answer};
use kunlun_common::position::{PositionQuery, PositionTarget};
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::ChannelId;
use kunlun_common::wire::client::{Downstream, Query, QueryBody, QueryResponse, TargetSet};
use tokio::sync::Semaphore;
use tracing::{debug, info, warn};

use crate::config::PositionLinkConfig;

/// Channel label.
pub const CHANNEL_LABEL: &str = "position_query";

/// Why a query or a target change got no answer from kunlun-position.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PositionLinkError {
    /// No slot of the channel is connected.
    #[error("position link is not connected")]
    Down,
    /// Too many requests are waiting for kunlun-position.
    #[error("too many position requests in flight")]
    Busy,
    /// The request failed: timeout, refusal, or the connection dropped.
    #[error("position request failed: {0}")]
    Failed(String),
    /// The reply is not a valid answer to the request.
    #[error("invalid answer from position: {0}")]
    BadAnswer(String),
    /// The request cannot be encoded; nothing was sent.
    #[error("invalid request: {0}")]
    Invalid(String),
}

impl PositionLinkError {
    /// Status the client receives.
    pub fn status(&self) -> RejectCode {
        match self {
            PositionLinkError::Busy => RejectCode::RateLimited,
            PositionLinkError::Invalid(_) => RejectCode::InvalidField,
            _ => RejectCode::DownstreamUnavailable,
        }
    }
}

/// How often the connection state is sampled for readiness and metrics.
const UP_SAMPLE: Duration = Duration::from_millis(100);

/// The K15 link.
pub struct PositionLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    timeout: Duration,
    slots: Arc<Semaphore>,
    sent: AtomicU64,
    up: Arc<AtomicBool>,
}

impl std::fmt::Debug for PositionLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PositionLink")
            .field("timeout", &self.timeout)
            .field("sent", &self.sent.load(Ordering::Relaxed))
            .finish()
    }
}

impl PositionLink {
    /// Open the channel to `cfg.addr` with `channel` settings and start its reconnect loops.
    pub fn start(cfg: &PositionLinkConfig, channel: RedundantConfig) -> Arc<Self> {
        let slots = channel.slot_count.max(1);
        let ch = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(cfg.addr.clone())),
            channel,
            None,
            None,
        );
        for slot in 0..slots {
            tokio::spawn(run_reconnect_loop(ch.clone(), slot));
        }
        info!(
            "dispatch.position: start addr=\"{}\" slots={slots} timeout.ms={} max.in.flight={}",
            cfg.addr, cfg.request_timeout_ms, cfg.max_in_flight
        );
        let up = Arc::new(AtomicBool::new(false));
        tokio::spawn(watch_up(ch.clone(), up.clone(), cfg.addr.clone()));
        Arc::new(Self {
            channel: ch,
            timeout: Duration::from_millis(cfg.request_timeout_ms.max(1)),
            slots: Arc::new(Semaphore::new(cfg.max_in_flight.max(1))),
            sent: AtomicU64::new(0),
            up,
        })
    }

    /// Whether a slot of the channel is connected (sampled every 100 ms).
    pub fn is_up(&self) -> bool {
        self.up.load(Ordering::Acquire)
    }

    /// Queries and target changes sent to kunlun-position.
    pub fn sent_total(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    /// Queries and target changes waiting for kunlun-position.
    pub fn in_flight(&self, max: usize) -> usize {
        max.saturating_sub(self.slots.available_permits())
    }

    /// Ask kunlun-position; returns the answer parts for the client.
    pub async fn query(&self, session_id: u64, query: Query) -> Result<Vec<QueryResponse>, PositionLinkError> {
        let request_id = query.request_id;
        let parts = self.request(PositionQuery { session_id, query }.encode()).await?;
        check_parts(request_id, &parts).map_err(PositionLinkError::BadAnswer)?;
        Ok(parts)
    }

    /// Send a target change to kunlun-position; returns its answer, always one part.
    pub async fn target(&self, session_id: u64, set: TargetSet) -> Result<Vec<QueryResponse>, PositionLinkError> {
        let request_id = set.request_id;
        let payload = PositionTarget { session_id, set }
            .encode()
            .map_err(|e| PositionLinkError::Invalid(e.to_string()))?;
        let parts = self.request(payload).await?;
        check_target_parts(request_id, &parts).map_err(PositionLinkError::BadAnswer)?;
        Ok(parts)
    }

    /// One K15 request: a place under `max_in_flight`, a connected channel, then the decoded
    /// answer parts within the timeout.
    async fn request(&self, payload: Vec<u8>) -> Result<Vec<QueryResponse>, PositionLinkError> {
        let _slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| PositionLinkError::Busy)?;
        if !self.channel.any_slot_up().await {
            return Err(PositionLinkError::Down);
        }
        self.sent.fetch_add(1, Ordering::Relaxed);
        let reply = self
            .channel
            .send_request(Bytes::from(payload), self.timeout)
            .await
            .map_err(|e| PositionLinkError::Failed(e.to_string()))?;
        decode_answer(&reply).map_err(|e| PositionLinkError::BadAnswer(e.to_string()))
    }
}

/// Sample the connection state and log its changes.
async fn watch_up(channel: Arc<RedundantChannel<TcpTransport>>, up: Arc<AtomicBool>, addr: String) {
    loop {
        let now = channel.any_slot_up().await;
        let was = up.swap(now, Ordering::AcqRel);
        match (was, now) {
            (false, true) => info!("dispatch.position: up addr=\"{addr}\""),
            (true, false) => warn!("dispatch.position: down addr=\"{addr}\" hint=\"client position queries and target changes are answered with status 6003 until it is back\""),
            _ => {}
        }
        tokio::time::sleep(UP_SAMPLE).await;
    }
}

/// Every part answers `request_id` and only the last one is marked last.
pub fn check_parts(request_id: u32, parts: &[QueryResponse]) -> Result<(), String> {
    if let Some(p) = parts.iter().find(|p| p.request_id != request_id) {
        return Err(format!(
            "part for request {} in the answer to request {request_id}",
            p.request_id
        ));
    }
    let n = parts.len();
    if parts.iter().enumerate().any(|(i, p)| p.is_last != (i + 1 == n)) {
        return Err("only the last part may be, and must be, marked last".into());
    }
    Ok(())
}

/// The answer to a target change: [`check_parts`], exactly one part, and a body of target rows
/// or none.
pub fn check_target_parts(request_id: u32, parts: &[QueryResponse]) -> Result<(), String> {
    check_parts(request_id, parts)?;
    let [part] = parts else {
        return Err(format!(
            "{} parts in the answer to target change {request_id}",
            parts.len()
        ));
    };
    match part.body {
        QueryBody::Targets(_) | QueryBody::Empty => Ok(()),
        _ => Err(format!(
            "a body other than target rows in the answer to target change {request_id}"
        )),
    }
}

/// Client frames of `parts`.
pub fn frames(parts: Vec<QueryResponse>) -> Vec<Bytes> {
    parts
        .into_iter()
        .filter_map(|p| match Downstream::QueryResponse(p).to_frame() {
            Ok(f) => Some(Bytes::from(f)),
            Err(e) => {
                warn!("dispatch.position: answer.encode.failed err=\"{e}\"");
                None
            }
        })
        .collect()
}

/// The client frames answering `query`: the answer of kunlun-position through `link`, or one
/// error part when there is no link or no answer. Returns the frames and whether they came from
/// kunlun-position.
pub async fn answer(link: Option<&PositionLink>, session_id: u64, query: Query) -> (Vec<Bytes>, bool) {
    let request_id = query.request_id;
    let Some(link) = link else {
        return (
            frames(vec![error_answer(request_id, RejectCode::UnsupportedMessage.as_u16())]),
            false,
        );
    };
    let (account, kind) = (query.full_account, query.kind);
    match link.query(session_id, query).await {
        Ok(parts) => {
            debug!(
                "dispatch.position: answered session_id={session_id} account={account} kind={kind:?} parts={}",
                parts.len()
            );
            (frames(parts), true)
        }
        Err(e) => {
            debug!(
                "dispatch.position: query.failed session_id={session_id} account={account} kind={kind:?} err=\"{e}\""
            );
            (frames(vec![error_answer(request_id, e.status().as_u16())]), false)
        }
    }
}

/// The client frame answering the target change `set`: the answer of kunlun-position through
/// `link`, or one error part when there is no link or no answer. Returns the frames and whether
/// they came from kunlun-position.
pub async fn answer_target(link: Option<&PositionLink>, session_id: u64, set: TargetSet) -> (Vec<Bytes>, bool) {
    let request_id = set.request_id;
    let Some(link) = link else {
        return (
            frames(vec![error_answer(request_id, RejectCode::UnsupportedMessage.as_u16())]),
            false,
        );
    };
    let (account, action, symbol) = (set.full_account, set.action.as_str(), set.symbol.clone());
    match link.target(session_id, set).await {
        Ok(parts) => {
            let status = parts.first().map_or(0, |p| p.status);
            debug!("dispatch.position: target.answered session_id={session_id} account={account} request_id={request_id} symbol={symbol} action={action} status={status}");
            (frames(parts), true)
        }
        Err(e) => {
            debug!("dispatch.position: target.failed session_id={session_id} account={account} request_id={request_id} symbol={symbol} action={action} err=\"{e}\"");
            (frames(vec![error_answer(request_id, e.status().as_u16())]), false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::Market;
    use kunlun_common::order_types::Side;
    use kunlun_common::wire::client::TargetAction;

    fn part(request_id: u32, is_last: bool) -> QueryResponse {
        QueryResponse {
            request_id,
            is_last,
            status: 0,
            body: QueryBody::Pnl(vec![]),
        }
    }

    fn target_part(request_id: u32, is_last: bool, status: u16) -> QueryResponse {
        QueryResponse {
            request_id,
            is_last,
            status,
            body: QueryBody::Targets(vec![]),
        }
    }

    fn target_set(request_id: u32) -> TargetSet {
        TargetSet {
            full_account: "A0010000001".parse().unwrap(),
            request_id,
            market: Market::CnA,
            symbol: "600519".into(),
            action: TargetAction::Set,
            side: Some(Side::Buy),
            amount_minor: 300_000_000,
            base_rev: 0,
            note: String::new(),
        }
    }

    #[test]
    fn parts_must_belong_to_the_request_and_end_once() {
        assert!(check_parts(3, &[part(3, false), part(3, true)]).is_ok());
        assert!(check_parts(3, &[part(4, true)]).is_err());
        assert!(check_parts(3, &[part(3, true), part(3, true)]).is_err());
        assert!(check_parts(3, &[part(3, false)]).is_err());
        assert_eq!(PositionLinkError::Busy.status(), RejectCode::RateLimited);
        assert_eq!(PositionLinkError::Down.status(), RejectCode::DownstreamUnavailable);
        assert_eq!(
            PositionLinkError::Failed("server ERR".into()).status(),
            RejectCode::DownstreamUnavailable
        );
        assert_eq!(
            PositionLinkError::BadAnswer("two parts".into()).status(),
            RejectCode::DownstreamUnavailable
        );
        assert_eq!(
            PositionLinkError::Invalid("request_id".into()).status(),
            RejectCode::InvalidField
        );
    }

    #[test]
    fn a_target_change_is_answered_by_one_part() {
        assert!(check_target_parts(3, &[target_part(3, true, 0)]).is_ok());
        assert!(check_target_parts(3, &[target_part(3, true, 5013)]).is_ok());
        assert!(check_target_parts(3, &[error_answer(3, 6000)]).is_ok());
        // Two parts, even well formed ones, are not an answer to a target change.
        assert!(check_target_parts(3, &[target_part(3, false, 0), target_part(3, true, 0)]).is_err());
        assert!(check_target_parts(3, &[target_part(4, true, 0)]).is_err());
        assert!(check_target_parts(3, &[target_part(3, false, 0)]).is_err());
        assert!(check_target_parts(3, &[]).is_err());
        assert!(check_target_parts(3, &[part(3, true)]).is_err());
    }

    #[test]
    fn the_request_to_position_keeps_the_query_argument() {
        use kunlun_common::wire::client::{decode_frame, QueryKind, Upstream};
        // The client's frame decoded as dispatch reads it, then sent on as the K15 request: kind 5
        // argument 3 and kind 6 argument 1 reach kunlun-position as they were sent, byte for byte.
        for kind in [
            QueryKind::PositionsDrawdown,
            QueryKind::AccountPnlDrawdown,
            QueryKind::PositionsCosts,
            QueryKind::AccountPnl,
        ] {
            let q = Query {
                full_account: "A0010000001".parse().unwrap(),
                request_id: 21,
                kind,
            };
            let bytes = Upstream::Query(q.clone()).to_frame().unwrap();
            let (raw, _) = decode_frame(&bytes).unwrap().expect("a whole frame");
            let Upstream::Query(read) = Upstream::from_raw(&raw).unwrap() else {
                panic!("not a query");
            };
            assert_eq!(read, q);
            let request = PositionQuery {
                session_id: 7,
                query: read,
            }
            .encode();
            assert_eq!(
                &request[9..],
                &raw.payload[..],
                "{kind:?}: the query payload as the client sent it"
            );
            let sent = PositionQuery::decode(&request).unwrap();
            assert_eq!((sent.session_id, &sent.query), (7, &q), "{kind:?}");
        }
    }

    #[tokio::test]
    async fn without_a_link_the_answer_is_unsupported() {
        let q = Query {
            full_account: "A0010000001".parse().unwrap(),
            request_id: 9,
            kind: kunlun_common::wire::client::QueryKind::Positions,
        };
        let (frames, from_position) = answer(None, 1, q).await;
        assert!(!from_position);
        assert_eq!(frames.len(), 1);
        let parts = decode_answer(&frames[0]).unwrap();
        assert_eq!(
            (parts[0].request_id, parts[0].status, parts[0].is_last),
            (9, 4004, true)
        );

        let (frames, from_position) = answer_target(None, 1, target_set(10)).await;
        assert!(!from_position);
        assert_eq!(frames.len(), 1);
        let parts = decode_answer(&frames[0]).unwrap();
        assert_eq!(
            (parts[0].request_id, parts[0].status, parts[0].is_last, &parts[0].body),
            (10, 4004, true, &QueryBody::Empty)
        );
    }

    #[tokio::test]
    async fn an_unreachable_position_is_unavailable_at_once() {
        let cfg = PositionLinkConfig {
            enabled: true,
            addr: "127.0.0.1:1".into(),
            ..PositionLinkConfig::default()
        };
        let rc = RedundantConfig {
            channel_label: CHANNEL_LABEL.into(),
            slot_count: 1,
            client_role: "dispatch".into(),
            ..RedundantConfig::default()
        };
        let link = PositionLink::start(&cfg, rc);
        let q = Query {
            full_account: "A0010000001".parse().unwrap(),
            request_id: 9,
            kind: kunlun_common::wire::client::QueryKind::AccountPnl,
        };
        let began = std::time::Instant::now();
        let (frames, from_position) = answer(Some(&link), 1, q).await;
        assert!(!from_position);
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
        let parts = decode_answer(&frames[0]).unwrap();
        assert_eq!((parts[0].status, &parts[0].body), (6003, &QueryBody::Empty));

        let began = std::time::Instant::now();
        let (frames, from_position) = answer_target(Some(&link), 1, target_set(11)).await;
        assert!(!from_position);
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
        let parts = decode_answer(&frames[0]).unwrap();
        assert_eq!(
            (parts[0].request_id, parts[0].status, &parts[0].body),
            (11, 6003, &QueryBody::Empty)
        );

        // A change that fails its field checks is answered 4005 without being sent.
        let mut bad = target_set(12);
        bad.amount_minor = 0;
        let err = link.target(1, bad.clone()).await.unwrap_err();
        assert!(matches!(err, PositionLinkError::Invalid(_)), "{err:?}");
        let (frames, _) = answer_target(Some(&link), 1, bad).await;
        let parts = decode_answer(&frames[0]).unwrap();
        assert_eq!(
            (parts[0].request_id, parts[0].status),
            (12, RejectCode::InvalidField.as_u16())
        );

        assert_eq!(link.sent_total(), 0);
        assert!(!link.is_up());
        assert_eq!(link.in_flight(256), 0);
    }
}
