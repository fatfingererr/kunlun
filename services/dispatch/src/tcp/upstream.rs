//! Post-login uplink processing: validate message type and account ownership, then forward to account in a K4 envelope
//! or to kunlun-position over K15.
//!
//! | msg_type | Handling |
//! |---|---|
//! | NewOrder / Cancel / Replace | Account ownership -> field checks -> rate limit -> account readiness -> `LinkUp` |
//! | Query, kinds 1–4, 10 and 11 | Account ownership -> account readiness -> `LinkUp` (no rate limit) |
//! | Query, kinds 5–9 (kind 5 with any argument) | Account ownership -> K15 to kunlun-position on its own task; the answer frames go to the session (no rate limit, no dependency on account) |
//! | TargetSet | Account ownership -> rate limit (as orders) -> K15 `[0x19]` to kunlun-position on its own task (no dependency on account) |
//! | Heartbeat | Reply directly |
//! | Login | Already logged in; Reject |
//! | MarketSubscribe / MarketUnsubscribe / BarsRequest | Market data is answered by the gateway, never by dispatch; Reject 4004 echoing the `request_id` (DMA connections have no market data) |
//! | Other / malformed | Reject and count a protocol error |
//!
//! If account is disconnected or has not completed Hello, orders and queries of kinds 1–4, 10
//! (the risk plan, answered by the account's risk engine) and 11 (the tasks, answered from the
//! account's applied `trading` view) are rejected immediately without buffering.
//!
//! Position queries and `TargetSet` answers: a position query past its account check, and a
//! `TargetSet` past its account check and the rate limit, never get a `Reject`: every outcome,
//! including kunlun-position being down, is a `QueryResponse` with its `request_id` and a status
//! ([`crate::position_link`]). A `TargetSet` of another account gets `Reject` 2206 and one over
//! the rate limit `Reject` 6001, both echoing its `request_id`; a `TargetSet` takes a token from
//! the same per-account bucket as new orders, cancels and replaces.
//!
//! Every `Reject` echoes the message's `client_ref` ([`Upstream::client_ref`]; the `request_id`
//! of a query or a `TargetSet`) so the client can match it to its request; a frame that cannot
//! be parsed, a `TargetSet` failing its field checks included, is rejected with `client_ref` 0. Dispatch does not look at ClOrdIDs: account assigns them.

use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::wire::client::{Query, RawFrame, TargetSet, Upstream};
use kunlun_common::wire::link::{LinkUp, UpBody};

use crate::account_link::LinkError;
use crate::bootstrap::Context;
use crate::position_link;
use crate::session::SessionHandle;
use crate::tcp::reject::{heartbeat_frame, reject_frame};

/// Client-facing description when account is unavailable.
pub const ACCOUNT_UNAVAILABLE_TEXT: &str = "account temporarily unavailable";

/// Client-facing description of a market-data request reaching dispatch.
pub const MARKET_DATA_UNSUPPORTED_TEXT: &str = "market data is served by the gateway only";

/// Outcome of processing one uplink frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameOutcome {
    /// Handled, including a Reject response.
    Handled,
    /// Protocol error counted toward consecutive errors.
    ProtocolError,
}

/// Uplink content forwarded to account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// Account carried by the message.
    pub full_account: FullAccount,
    /// K4 uplink content.
    pub body: UpBody,
    /// Whether to count against the order rate limit.
    pub rate_limited: bool,
}

/// Classify an uplink message for local handling or forwarding to account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classified {
    /// Heartbeat.
    Heartbeat,
    /// Repeated login.
    Login,
    /// A market-data request, which only the gateway answers.
    MarketData,
    /// A target change, for kunlun-position.
    Target(TargetSet),
    /// Forward to account.
    Forward(Forward),
}

/// Classify an uplink message.
pub fn classify(msg: Upstream) -> Classified {
    match msg {
        Upstream::Heartbeat(_) => Classified::Heartbeat,
        Upstream::Login(_) => Classified::Login,
        Upstream::NewOrder(o) => Classified::Forward(Forward {
            full_account: o.full_account,
            body: UpBody::NewOrder(o),
            rate_limited: true,
        }),
        Upstream::Cancel(c) => Classified::Forward(Forward {
            full_account: c.full_account,
            body: UpBody::Cancel(c),
            rate_limited: true,
        }),
        Upstream::Replace(r) => Classified::Forward(Forward {
            full_account: r.full_account,
            body: UpBody::Replace(r),
            rate_limited: true,
        }),
        Upstream::Query(q) => Classified::Forward(Forward {
            full_account: q.full_account,
            body: UpBody::Query(q),
            rate_limited: false,
        }),
        Upstream::TargetSet(t) => Classified::Target(t),
        Upstream::MarketSubscribe(_)
        | Upstream::MarketUnsubscribe(_)
        | Upstream::BarsRequest(_)
        | Upstream::InstrumentsRequest(_)
        | Upstream::FillsRequest(_) => Classified::MarketData,
    }
}

/// Account ownership: the message account must match the session's bound account.
pub fn check_account(session_account: &FullAccount, fwd: &Forward) -> Result<(), RejectCode> {
    if fwd.full_account == *session_account {
        Ok(())
    } else {
        Err(RejectCode::SessionAccountMismatch)
    }
}

/// Validate fields, currently required only for new orders.
pub fn check_fields(fwd: &Forward) -> Result<(), (RejectCode, String)> {
    if let UpBody::NewOrder(o) = &fwd.body {
        o.validate().map_err(|e| (e.reject_code(), e.to_string()))?;
    }
    Ok(())
}

/// Process one uplink frame.
pub async fn handle_frame(ctx: &Context, handle: &Arc<SessionHandle>, frame: RawFrame) -> FrameOutcome {
    let m = &ctx.metrics;
    m.inc(&m.upstream_frames);
    let msg_type = frame.msg_type;
    let msg = match Upstream::from_raw(&frame) {
        Ok(msg) => msg,
        Err(e) => {
            m.inc(&m.protocol_errors);
            m.inc(&m.upstream_rejected);
            handle.deliver(reject_frame(
                e.reject_code(),
                msg_type,
                0,
                &format!("malformed message: {e}"),
            ));
            return FrameOutcome::ProtocolError;
        }
    };
    let client_ref = msg.client_ref();
    let fwd = match classify(msg) {
        Classified::Heartbeat => {
            handle.deliver(heartbeat_frame());
            return FrameOutcome::Handled;
        }
        Classified::Login => {
            m.inc(&m.upstream_rejected);
            handle.deliver(reject_frame(
                RejectCode::UnsupportedMessage,
                msg_type,
                0,
                "already logged in on this connection",
            ));
            return FrameOutcome::Handled;
        }
        Classified::MarketData => {
            m.inc(&m.upstream_rejected);
            handle.deliver(reject_frame(
                RejectCode::UnsupportedMessage,
                msg_type,
                client_ref,
                MARKET_DATA_UNSUPPORTED_TEXT,
            ));
            return FrameOutcome::Handled;
        }
        Classified::Target(set) => {
            handle_target(ctx, handle, msg_type, set);
            return FrameOutcome::Handled;
        }
        Classified::Forward(f) => f,
    };
    let reject = |code: RejectCode, text: &str| {
        m.inc(&m.upstream_rejected);
        handle.deliver(reject_frame(code, msg_type, client_ref, text));
    };

    if let Err(code) = check_account(handle.full_account(), &fwd) {
        m.inc(&m.account_mismatch);
        reject(
            code,
            &format!(
                "account mismatch: order={} session={}",
                fwd.full_account,
                handle.full_account()
            ),
        );
        return FrameOutcome::Handled;
    }
    if let Err((code, text)) = check_fields(&fwd) {
        reject(code, &text);
        return FrameOutcome::Handled;
    }
    if let UpBody::Query(q) = &fwd.body {
        if q.kind.is_position() {
            ask_position(ctx, handle, q.clone());
            return FrameOutcome::Handled;
        }
    }
    if fwd.rate_limited
        && !ctx
            .rate
            .try_acquire(&fwd.full_account, handle.meta().rate_limit_per_sec)
    {
        m.inc(&m.rate_limited);
        reject(RejectCode::RateLimited, "rate limited");
        return FrameOutcome::Handled;
    }
    let Some(link) = ctx.router.route(&fwd.full_account) else {
        m.inc(&m.link_unavailable_rejects);
        reject(RejectCode::DownstreamUnavailable, ACCOUNT_UNAVAILABLE_TEXT);
        return FrameOutcome::Handled;
    };
    if !link.is_ready() {
        m.inc(&m.link_unavailable_rejects);
        reject(RejectCode::DownstreamUnavailable, ACCOUNT_UNAVAILABLE_TEXT);
        return FrameOutcome::Handled;
    }
    // If account was unready when the session opened, send the deferred SessionOpened before the first order.
    if !handle.is_announced() {
        link.announce(handle).await;
    }
    let up = LinkUp {
        session_id: handle.id(),
        full_account: Some(fwd.full_account),
        body: fwd.body,
    };
    match link.send_ready(&up).await {
        Ok(_) => {
            m.inc(&m.upstream_forwarded);
        }
        Err(LinkError::Encode(e)) => {
            reject(e.reject_code(), &format!("malformed message: {e}"));
        }
        Err(e) => {
            m.inc(&m.link_unavailable_rejects);
            tracing::debug!(
                "dispatch.upstream: forward.failed session_id={} err=\"{e}\"",
                handle.id()
            );
            reject(RejectCode::DownstreamUnavailable, ACCOUNT_UNAVAILABLE_TEXT);
        }
    }
    FrameOutcome::Handled
}

/// Answer a position query (kinds 5–9) on its own task: kunlun-position's answer, or an error
/// status when it cannot give one.
fn ask_position(ctx: &Context, handle: &Arc<SessionHandle>, query: Query) {
    let m = ctx.metrics.clone();
    m.inc(&m.position_queries);
    let (link, handle) = (ctx.position.clone(), handle.clone());
    tokio::spawn(async move {
        let (frames, answered) = position_link::answer(link.as_deref(), handle.id(), query).await;
        m.inc(if answered {
            &m.position_query_answered
        } else {
            &m.position_query_failed
        });
        for f in frames {
            if !handle.deliver(f) {
                break;
            }
        }
    });
}

/// A target change: account ownership (`Reject` 2206), then a token of the account's order rate
/// limit (`Reject` 6001), then kunlun-position ([`ask_target`]). Whether account is ready does
/// not matter: the change never goes to account.
fn handle_target(ctx: &Context, handle: &Arc<SessionHandle>, msg_type: u8, set: TargetSet) {
    let m = &ctx.metrics;
    let request_id = set.request_id;
    let reject = |code: RejectCode, text: &str| {
        m.inc(&m.upstream_rejected);
        handle.deliver(reject_frame(code, msg_type, request_id, text));
    };
    if set.full_account != *handle.full_account() {
        m.inc(&m.account_mismatch);
        reject(
            RejectCode::SessionAccountMismatch,
            &format!(
                "account mismatch: target={} session={}",
                set.full_account,
                handle.full_account()
            ),
        );
        return;
    }
    if !ctx
        .rate
        .try_acquire(&set.full_account, handle.meta().rate_limit_per_sec)
    {
        m.inc(&m.rate_limited);
        reject(RejectCode::RateLimited, "rate limited");
        return;
    }
    ask_target(ctx, handle, set);
}

/// Send a target change to kunlun-position on its own task and deliver its answer as it is, or
/// an error status when it cannot give one.
fn ask_target(ctx: &Context, handle: &Arc<SessionHandle>, set: TargetSet) {
    let m = ctx.metrics.clone();
    m.inc(&m.target_requests);
    let (link, handle) = (ctx.position.clone(), handle.clone());
    tokio::spawn(async move {
        let (frames, answered) = position_link::answer_target(link.as_deref(), handle.id(), set).await;
        m.inc(if answered { &m.target_answered } else { &m.target_failed });
        for f in frames {
            if !handle.deliver(f) {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::{OrdType, Side, TimeInForce};
    use kunlun_common::wire::client::{
        Cancel, Heartbeat, MarketItem, MarketSubscribe, MarketUnsubscribe, NewOrder, Query, QueryKind, TargetAction,
    };

    fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    fn order(account: &str, qty: u64) -> NewOrder {
        NewOrder {
            full_account: fa(account),
            client_ref: 1,
            market: Some(Market::Fx),
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(108345, 5).unwrap(),
            qty,
        }
    }

    #[test]
    fn classify_and_account_ownership() {
        let me = fa("A0010000001");
        let Classified::Forward(f) = classify(Upstream::NewOrder(order("A0010000001", 1000))) else {
            panic!("expected forward");
        };
        assert!(f.rate_limited);
        assert!(check_account(&me, &f).is_ok());

        let Classified::Forward(f) = classify(Upstream::NewOrder(order("B0010000002", 1000))) else {
            panic!("expected forward");
        };
        assert_eq!(check_account(&me, &f), Err(RejectCode::SessionAccountMismatch));

        let cancel = Cancel {
            full_account: fa("B0010000002"),
            client_ref: 2,
            order_id: 7,
        };
        let Classified::Forward(f) = classify(Upstream::Cancel(cancel)) else {
            panic!("expected forward");
        };
        assert_eq!(check_account(&me, &f), Err(RejectCode::SessionAccountMismatch));

        let q = Query {
            full_account: me,
            request_id: 1,
            kind: QueryKind::Orders,
        };
        let Classified::Forward(f) = classify(Upstream::Query(q)) else {
            panic!("expected forward");
        };
        assert!(!f.rate_limited);
        assert!(check_account(&me, &f).is_ok());

        // Kinds 5 and 6 go to kunlun-position with every argument: plain, with the day's fills
        // matched (1), with the rounds (2), and with the drawdowns (5 with 3, 6 with 1), decoded
        // from the wire as the client sent it.
        for kind in [
            QueryKind::Positions,
            QueryKind::PositionsIntraday,
            QueryKind::PositionsCosts,
            QueryKind::PositionsDrawdown,
            QueryKind::AccountPnl,
            QueryKind::AccountPnlDrawdown,
        ] {
            let q = Query {
                full_account: me,
                request_id: 4,
                kind,
            };
            let bytes = Upstream::Query(q.clone()).to_frame().unwrap();
            let (raw, _) = kunlun_common::wire::client::decode_frame(&bytes)
                .unwrap()
                .expect("a whole frame");
            let Classified::Forward(f) = classify(Upstream::from_raw(&raw).unwrap()) else {
                panic!("expected forward");
            };
            assert_eq!((f.rate_limited, &f.body), (false, &UpBody::Query(q)));
            assert!(kind.is_position(), "{kind:?}");
            assert!(check_account(&me, &f).is_ok());
        }

        // The risk plan goes to account like kinds 1-4, not to kunlun-position.
        let q = Query {
            full_account: me,
            request_id: 2,
            kind: QueryKind::RiskPlan,
        };
        let Classified::Forward(f) = classify(Upstream::Query(q.clone())) else {
            panic!("expected forward");
        };
        assert_eq!((f.rate_limited, &f.body), (false, &UpBody::Query(q)));
        assert!(!QueryKind::RiskPlan.is_position());
        assert!(check_account(&me, &f).is_ok());
        let other = Query {
            full_account: fa("B0010000002"),
            request_id: 3,
            kind: QueryKind::RiskPlan,
        };
        let Classified::Forward(f) = classify(Upstream::Query(other)) else {
            panic!("expected forward");
        };
        assert_eq!(check_account(&me, &f), Err(RejectCode::SessionAccountMismatch));

        assert_eq!(
            classify(Upstream::Heartbeat(Heartbeat { ts_ms: 1 })),
            Classified::Heartbeat
        );
        let sub = MarketSubscribe {
            full_account: me,
            request_id: 3,
            replace: false,
            items: vec![MarketItem::new(Market::CnA, "600519")],
        };
        assert_eq!(classify(Upstream::MarketSubscribe(sub)), Classified::MarketData);
        let unsub = MarketUnsubscribe {
            full_account: me,
            request_id: 4,
            all: true,
            items: vec![],
        };
        assert_eq!(classify(Upstream::MarketUnsubscribe(unsub)), Classified::MarketData);
        let bars = kunlun_common::wire::client::BarsRequest {
            full_account: me,
            request_id: 5,
            market: Market::CnA,
            symbol: "600519".into(),
            period_s: 300,
            from_us: 0,
            to_us: 300_000_000,
            cursor_us: 0,
            limit: 0,
            include_forming: false,
        };
        assert_eq!(classify(Upstream::BarsRequest(bars)), Classified::MarketData);
        let target = TargetSet {
            full_account: me,
            request_id: 6,
            market: Market::CnA,
            symbol: "600519".into(),
            action: TargetAction::Set,
            side: Some(Side::Buy),
            amount_minor: 300_000_000,
            base_rev: 0,
            note: String::new(),
        };
        assert_eq!(
            classify(Upstream::TargetSet(target.clone())),
            Classified::Target(target)
        );
    }

    #[test]
    fn the_tasks_query_goes_to_account() {
        use kunlun_common::wire::client::decode_frame;
        // Kind 11 decodes from the wire and is forwarded to account like the risk plan, without
        // a rate limit; kunlun-position never sees it.
        let me = fa("A0010000001");
        let q = Query {
            full_account: me,
            request_id: 16,
            kind: QueryKind::Tasks,
        };
        let bytes = Upstream::Query(q.clone()).to_frame().unwrap();
        let (raw, used) = decode_frame(&bytes).unwrap().expect("a whole frame");
        assert_eq!(used, bytes.len());
        let msg = Upstream::from_raw(&raw).unwrap();
        assert_eq!(msg.client_ref(), 16);
        let Classified::Forward(f) = classify(msg) else {
            panic!("expected forward");
        };
        assert_eq!((f.rate_limited, &f.body), (false, &UpBody::Query(q)));
        assert!(!QueryKind::Tasks.is_position());
        assert!(check_account(&me, &f).is_ok());
        let other = Query {
            full_account: fa("B0010000002"),
            request_id: 17,
            kind: QueryKind::Tasks,
        };
        let Classified::Forward(f) = classify(Upstream::Query(other)) else {
            panic!("expected forward");
        };
        assert_eq!(check_account(&me, &f), Err(RejectCode::SessionAccountMismatch));
    }

    #[test]
    fn new_order_fields_are_checked() {
        let Classified::Forward(f) = classify(Upstream::NewOrder(order("A0010000001", 0))) else {
            panic!("expected forward");
        };
        assert!(check_fields(&f).is_err());
        let Classified::Forward(f) = classify(Upstream::NewOrder(order("A0010000001", 10))) else {
            panic!("expected forward");
        };
        assert!(check_fields(&f).is_ok());
    }
}
