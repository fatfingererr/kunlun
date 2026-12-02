//! Audit events of client sessions.
//!
//! | Event | `kind` | Account | Session | `detail` |
//! |---|---|---|---|---|
//! | Login accepted | `login` | yes | yes | `origin`, `peer`, `user_id` (DMA only) |
//! | Login rejected | `login_failed` | when the Login frame names one | — | `origin`, `peer`, `code`, `code_name`, `reason` |
//! | Session closed | `session_closed` | yes | yes | `origin`, `peer`, `reason`, `duration_ms` |
//!
//! `origin` is `relay` (Internet clients through gateway) or `dma`; `peer` is the client
//! address (for relay, the original address forwarded by gateway). The events go to the sink
//! chosen from `[data_log]`: kunlun-data when enabled, otherwise nowhere. Credentials never
//! appear in an event.

use std::net::SocketAddr;

use kunlun_common::audit::{kind, AuditEvent};
use kunlun_common::wire::link::{CloseReason, SessionOrigin};
use serde_json::{json, Map, Value};

use crate::session::SessionHandle;
use crate::tcp::login::LoginFailure;

/// `service` of dispatch audit events and of the batches sent to kunlun-data.
pub const SERVICE: &str = "dispatch";

/// Name of a session origin in audit details.
pub fn origin_name(origin: SessionOrigin) -> &'static str {
    match origin {
        SessionOrigin::Relay => "relay",
        SessionOrigin::Dma => "dma",
    }
}

/// Name of a close reason in audit details.
pub fn close_reason_name(reason: CloseReason) -> &'static str {
    match reason {
        CloseReason::ClientClosed => "client_closed",
        CloseReason::Timeout => "timeout",
        CloseReason::SlowConsumer => "slow_consumer",
        CloseReason::ProtocolError => "protocol_error",
        CloseReason::Shutdown => "shutdown",
        CloseReason::Other => "other",
    }
}

/// Login accepted and session opened.
pub fn login(session: &SessionHandle) -> AuditEvent {
    let meta = session.meta();
    let mut detail = Map::new();
    detail.insert("origin".into(), Value::from(origin_name(meta.origin)));
    detail.insert("peer".into(), Value::from(meta.peer.to_string()));
    if !meta.user_id.is_empty() {
        detail.insert("user_id".into(), Value::from(meta.user_id.clone()));
    }
    AuditEvent::now(SERVICE, kind::LOGIN)
        .account(meta.full_account)
        .session(session.id())
        .detail(Value::Object(detail))
}

/// Login rejected; no session exists.
pub fn login_failed(origin: SessionOrigin, peer: SocketAddr, failure: &LoginFailure) -> AuditEvent {
    let event = AuditEvent::now(SERVICE, kind::LOGIN_FAILED).detail(json!({
        "origin": origin_name(origin),
        "peer": peer.to_string(),
        "code": failure.code.as_u16(),
        "code_name": failure.code.slug(),
        "reason": failure.text,
    }));
    match failure.full_account {
        Some(fa) => event.account(fa),
        None => event,
    }
}

/// Session closed; `now_ms` is the close time (unix milliseconds).
pub fn session_closed(session: &SessionHandle, reason: CloseReason, now_ms: u64) -> AuditEvent {
    let meta = session.meta();
    AuditEvent::now(SERVICE, kind::SESSION_CLOSED)
        .account(meta.full_account)
        .session(session.id())
        .detail(json!({
            "origin": origin_name(meta.origin),
            "peer": meta.peer.to_string(),
            "reason": close_reason_name(reason),
            "duration_ms": now_ms.saturating_sub(meta.opened_ms),
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionMeta, SessionTable, SessionTableConfig};
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::error::RejectCode;
    use kunlun_common::ip_defense::FailureKind;
    use std::time::Duration;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn table() -> std::sync::Arc<SessionTable> {
        SessionTable::new(SessionTableConfig {
            id_base: 1 << 24,
            queue_capacity: 4,
            slow_consumer_grace: Duration::from_millis(50),
        })
    }

    fn meta(origin: SessionOrigin, user_id: &str) -> SessionMeta {
        SessionMeta {
            origin,
            full_account: fa(),
            peer: "198.51.100.7:40000".parse().unwrap(),
            user_id: user_id.into(),
            opened_ms: 1_000,
            rate_limit_per_sec: None,
        }
    }

    #[tokio::test]
    async fn login_carries_account_session_and_origin() {
        let t = table();
        let (_g, relay, _o) = t.open(meta(SessionOrigin::Relay, ""));
        let ev = login(&relay);
        assert_eq!((ev.service.as_str(), ev.kind.as_str()), ("dispatch", "login"));
        assert_eq!(ev.full_account, Some(fa()));
        assert_eq!(ev.session_id, Some(relay.id()));
        assert_eq!(ev.order_id, None);
        assert_eq!(ev.detail, json!({ "origin": "relay", "peer": "198.51.100.7:40000" }));

        let (_g2, dma, _o2) = t.open(meta(SessionOrigin::Dma, "dma01"));
        let ev = login(&dma);
        assert_eq!(
            ev.detail,
            json!({ "origin": "dma", "peer": "198.51.100.7:40000", "user_id": "dma01" })
        );
        assert_eq!(ev.session_id, Some((1 << 24) + 2));
    }

    #[test]
    fn login_failed_names_the_account_when_known() {
        let peer: SocketAddr = "203.0.113.9:5555".parse().unwrap();
        let failure = LoginFailure {
            code: RejectCode::LoginFailed,
            full_account: Some(fa()),
            text: "invalid credentials".into(),
            failure: FailureKind::LoginFail,
        };
        let ev = login_failed(SessionOrigin::Relay, peer, &failure);
        assert_eq!(ev.kind, "login_failed");
        assert_eq!(ev.full_account, Some(fa()));
        assert_eq!(ev.session_id, None);
        assert_eq!(ev.detail["origin"], "relay");
        assert_eq!(ev.detail["peer"], "203.0.113.9:5555");
        assert_eq!(ev.detail["code"], RejectCode::LoginFailed.as_u16());
        assert_eq!(ev.detail["code_name"], RejectCode::LoginFailed.slug());
        assert_eq!(ev.detail["reason"], "invalid credentials");

        let undecodable = LoginFailure {
            code: RejectCode::NotLoggedIn,
            full_account: None,
            text: "first frame must be Login".into(),
            failure: FailureKind::BadFrame,
        };
        let ev = login_failed(SessionOrigin::Dma, peer, &undecodable);
        assert_eq!(ev.full_account, None);
        assert_eq!(ev.detail["origin"], "dma");
    }

    #[tokio::test]
    async fn session_closed_reports_reason_and_duration() {
        let t = table();
        let (_g, h, _o) = t.open(meta(SessionOrigin::Dma, "dma01"));
        let ev = session_closed(&h, CloseReason::SlowConsumer, 4_500);
        assert_eq!(ev.kind, "session_closed");
        assert_eq!((ev.full_account, ev.session_id), (Some(fa()), Some(h.id())));
        assert_eq!(
            ev.detail,
            json!({ "origin": "dma", "peer": "198.51.100.7:40000", "reason": "slow_consumer", "duration_ms": 3_500 })
        );
        assert_eq!(session_closed(&h, CloseReason::Shutdown, 0).detail["duration_ms"], 0);
    }

    #[test]
    fn names_cover_every_variant() {
        let reasons = [
            CloseReason::ClientClosed,
            CloseReason::Timeout,
            CloseReason::SlowConsumer,
            CloseReason::ProtocolError,
            CloseReason::Shutdown,
            CloseReason::Other,
        ];
        let names: Vec<&str> = reasons.iter().map(|r| close_reason_name(*r)).collect();
        assert_eq!(
            names,
            [
                "client_closed",
                "timeout",
                "slow_consumer",
                "protocol_error",
                "shutdown",
                "other"
            ]
        );
        assert_eq!(
            (origin_name(SessionOrigin::Relay), origin_name(SessionOrigin::Dma)),
            ("relay", "dma")
        );
        // The JSON shape stays a plain audit line.
        let ev = login_failed(
            SessionOrigin::Relay,
            "127.0.0.1:1".parse().unwrap(),
            &LoginFailure {
                code: RejectCode::LoginFailed,
                full_account: None,
                text: String::new(),
                failure: FailureKind::LoginFail,
            },
        );
        let line = serde_json::to_value(&ev).unwrap();
        assert!(line.get("full_account").is_none() && line.get("session_id").is_none());
    }
}
