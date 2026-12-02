//! UTF-8 JSON protocol for system inbound messages and pushes.
//!
//! A `RedundantChannel` envelope always wraps the payload. Its first byte identifies the kind
//! (see `kunlun_common::system_redundant_client::KIND_PREFIX_*`), followed by JSON defined here.
//!
//! | First byte | Direction | JSON |
//! |---|---|---|
//! | `0x01` query | Client to system, synchronous response | `allocate_range` -> [`RangeGrant`] or [`ErrorReply`]; `risk_baseline` -> [`kunlun_common::risk::RiskBaselineReply`] or [`ErrorReply`] |
//! | `0x02` heartbeat | Client to system | Body is not parsed |
//! | `0x03` subscribe | Client to system, synchronous response | `subscribe_control` -> `{"ok":true}` or [`ErrorReply`] |
//! | `0x04` push | system → client | [`ControlPush`]：`stop_sending`／`resume_sending` |
//! | `0x05` ready | client → system | `{"action":"ready","market":"…"}` |
//!
//! Range endpoints are inclusive: `start..=end`.

use kunlun_common::market::Market;
use kunlun_common::risk::RiskBaselineRequest;
use serde::{Deserialize, Serialize};

/// Range request.
pub const ACTION_ALLOCATE_RANGE: &str = "allocate_range";
/// Control-channel subscription.
pub const ACTION_SUBSCRIBE_CONTROL: &str = "subscribe_control";
/// Stop-sending push.
pub const ACTION_STOP_SENDING: &str = "stop_sending";
/// Resume-sending push.
pub const ACTION_RESUME_SENDING: &str = "resume_sending";
/// Drain-complete response.
pub const ACTION_READY: &str = "ready";

/// Range kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeKind {
    /// Order ID (u64, used by account).
    OrderId,
    /// Report sequence (u48, used by reply).
    ReplySeq,
}

impl RangeKind {
    /// All kinds.
    pub const ALL: [RangeKind; 2] = [RangeKind::OrderId, RangeKind::ReplySeq];

    /// Value used in JSON and filenames.
    pub const fn as_str(self) -> &'static str {
        match self {
            RangeKind::OrderId => "order_id",
            RangeKind::ReplySeq => "reply_seq",
        }
    }
}

/// Client-to-system request distinguished by `action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ClientMessage {
    /// `{"action":"allocate_range","kind":"order_id"|"reply_seq","service":"…"}`
    AllocateRange {
        /// Range kind.
        kind: RangeKind,
        /// Requesting service name, written to the distribution log.
        service: String,
    },
    /// `{"action":"subscribe_control","service":"…"}`
    SubscribeControl {
        /// Subscriber service name.
        service: String,
    },
    /// `{"action":"ready","market":"fx"|"cna"|"all"}`
    Ready {
        /// Market associated with stop_sending.
        market: String,
    },
    /// `{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],…}`: the
    /// cash and positions a risk day starts from ([`crate::risk::baseline`]).
    RiskBaseline(RiskBaselineRequest),
}

impl ClientMessage {
    /// Parse JSON.
    pub fn parse(body: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(body).map_err(|e| format!("failed to parse request: {e}"))
    }

    /// Serialize to JSON bytes.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// Successful range grant: `{"ok":true,"kind":"...","start":<u64>,"end":<u64>}` (inclusive).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeGrant {
    /// Always `true`.
    pub ok: bool,
    /// Range kind.
    pub kind: RangeKind,
    /// Inclusive start.
    pub start: u64,
    /// Inclusive end.
    pub end: u64,
}

/// Failure response: `{"ok":false,"error":"..."}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorReply {
    /// Always `false`.
    pub ok: bool,
    /// Reason.
    pub error: String,
}

/// Success response with no other fields: `{"ok":true}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OkReply {
    /// Always `true`.
    pub ok: bool,
}

/// System-to-client control push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ControlPush {
    /// `{"action":"stop_sending","market":"fx"|"cna"|"all","reason":"…","causes":["schedule","order_stop"]}`
    ///
    /// Sent when markets halt and again whenever the causes of a halted market change, so
    /// `causes` is always every cause holding the markets of the push.
    StopSending {
        /// Market.
        market: String,
        /// What triggered this push: `schedule`, `order_stop`, or `state_sync`.
        reason: String,
        /// Every cause holding the markets halted: `schedule` and/or `order_stop`. A push
        /// without the field (an earlier system) names none.
        #[serde(default)]
        causes: Vec<String>,
    },
    /// `{"action":"resume_sending","market":"fx"|"cna"|"all"}`
    ResumeSending {
        /// Market.
        market: String,
    },
}

impl ControlPush {
    /// Serialize to JSON bytes without the first discriminator byte.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Parse JSON.
    pub fn parse(body: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(body).map_err(|e| format!("failed to parse push: {e}"))
    }

    /// Market field in the push.
    pub fn market(&self) -> &str {
        match self {
            ControlPush::StopSending { market, .. } | ControlPush::ResumeSending { market } => market,
        }
    }
}

/// Serialize a success response.
pub fn ok_reply() -> Vec<u8> {
    serde_json::to_vec(&OkReply { ok: true }).unwrap_or_default()
}

/// Serialize a failure response.
pub fn error_reply(error: impl Into<String>) -> Vec<u8> {
    serde_json::to_vec(&ErrorReply {
        ok: false,
        error: error.into(),
    })
    .unwrap_or_default()
}

/// Serialize a range grant.
pub fn grant_reply(kind: RangeKind, start: u64, end: u64) -> Vec<u8> {
    serde_json::to_vec(&RangeGrant {
        ok: true,
        kind,
        start,
        end,
    })
    .unwrap_or_default()
}

/// Market scope for a control push.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarketScope {
    /// One market.
    One(Market),
    /// All markets.
    All,
}

impl MarketScope {
    /// String value: `fx`, `cna`, or `all`.
    pub fn as_str(self) -> &'static str {
        match self {
            MarketScope::One(m) => m.as_str(),
            MarketScope::All => "all",
        }
    }

    /// Parse a string value.
    pub fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("all") {
            return Some(MarketScope::All);
        }
        Market::parse(s).map(MarketScope::One)
    }

    /// Derive scope from markets: `all` when complete, or the sole market otherwise.
    pub fn from_markets(markets: &[Market]) -> Option<Self> {
        match markets {
            [] => None,
            [m] => Some(MarketScope::One(*m)),
            _ if Market::ALL.iter().all(|m| markets.contains(m)) => Some(MarketScope::All),
            [m, ..] => Some(MarketScope::One(*m)),
        }
    }

    /// Markets in scope.
    pub fn markets(self) -> Vec<Market> {
        match self {
            MarketScope::One(m) => vec![m],
            MarketScope::All => Market::ALL.to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_range_round_trip() {
        let raw = br#"{"action":"allocate_range","kind":"order_id","service":"kunlun-account"}"#;
        let msg = ClientMessage::parse(raw).unwrap();
        assert_eq!(
            msg,
            ClientMessage::AllocateRange {
                kind: RangeKind::OrderId,
                service: "kunlun-account".into()
            }
        );
        assert_eq!(ClientMessage::parse(&msg.to_json()).unwrap(), msg);

        let grant: serde_json::Value = serde_json::from_slice(&grant_reply(RangeKind::ReplySeq, 1, 1_000_000)).unwrap();
        assert_eq!(
            grant,
            serde_json::json!({"ok":true,"kind":"reply_seq","start":1,"end":1000000})
        );
        let back: RangeGrant = serde_json::from_value(grant).unwrap();
        assert_eq!(back.kind, RangeKind::ReplySeq);

        let err: serde_json::Value = serde_json::from_slice(&error_reply("exhausted")).unwrap();
        assert_eq!(err, serde_json::json!({"ok":false,"error":"exhausted"}));
    }

    #[test]
    fn risk_baseline_requests_parse_as_the_account_service_sends_them() {
        let req = RiskBaselineRequest::new("2026-11-10".parse().unwrap(), 41, vec![Market::CnA], "kunlun-account");
        let msg = ClientMessage::parse(&req.to_json().unwrap()).unwrap();
        assert_eq!(msg, ClientMessage::RiskBaseline(req.clone()));
        let v: serde_json::Value = serde_json::from_slice(&msg.to_json()).unwrap();
        assert_eq!(
            (v["action"].clone(), v["day"].clone(), v["markets"].clone()),
            (
                serde_json::json!("risk_baseline"),
                serde_json::json!("2026-11-10"),
                serde_json::json!(["cna"])
            )
        );
        assert_eq!(RiskBaselineRequest::from_json(&msg.to_json()).unwrap(), req);
    }

    #[test]
    fn unknown_kind_or_action_is_rejected() {
        assert!(ClientMessage::parse(br#"{"action":"allocate_range","kind":"adv","service":"x"}"#).is_err());
        assert!(ClientMessage::parse(br#"{"action":"list_nodes"}"#).is_err());
        assert!(ClientMessage::parse(b"not json").is_err());
    }

    #[test]
    fn control_messages_match_contract() {
        let sub = ClientMessage::parse(br#"{"action":"subscribe_control","service":"kunlun-account"}"#).unwrap();
        assert_eq!(
            sub,
            ClientMessage::SubscribeControl {
                service: "kunlun-account".into()
            }
        );
        let ready = ClientMessage::parse(br#"{"action":"ready","market":"fx"}"#).unwrap();
        assert_eq!(ready, ClientMessage::Ready { market: "fx".into() });

        let stop = ControlPush::StopSending {
            market: "all".into(),
            reason: "order_stop".into(),
            causes: vec!["schedule".into(), "order_stop".into()],
        };
        let v: serde_json::Value = serde_json::from_slice(&stop.to_json()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"action":"stop_sending","market":"all","reason":"order_stop","causes":["schedule","order_stop"]})
        );
        assert_eq!(ControlPush::parse(&stop.to_json()).unwrap(), stop);
        // A push of an earlier system names no cause.
        let old = ControlPush::parse(br#"{"action":"stop_sending","market":"cna","reason":"state_sync"}"#).unwrap();
        assert_eq!(
            old,
            ControlPush::StopSending {
                market: "cna".into(),
                reason: "state_sync".into(),
                causes: Vec::new()
            }
        );
        let resume = ControlPush::ResumeSending { market: "cna".into() };
        let v: serde_json::Value = serde_json::from_slice(&resume.to_json()).unwrap();
        assert_eq!(v, serde_json::json!({"action":"resume_sending","market":"cna"}));
        assert_eq!(ControlPush::parse(&resume.to_json()).unwrap(), resume);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&ok_reply()).unwrap(),
            serde_json::json!({"ok":true})
        );
    }

    #[test]
    fn market_scope() {
        assert_eq!(MarketScope::parse("ALL"), Some(MarketScope::All));
        assert_eq!(MarketScope::parse("fx"), Some(MarketScope::One(Market::Fx)));
        assert_eq!(MarketScope::parse("cna"), Some(MarketScope::One(Market::CnA)));
        assert_eq!(MarketScope::parse("xx"), None);
        assert_eq!(MarketScope::from_markets(&[]), None);
        assert_eq!(
            MarketScope::from_markets(&[Market::CnA]),
            Some(MarketScope::One(Market::CnA))
        );
        assert_eq!(
            MarketScope::from_markets(&[Market::CnA, Market::Fx]),
            Some(MarketScope::All)
        );
        assert_eq!(MarketScope::All.markets(), Market::ALL.to_vec());
    }
}
