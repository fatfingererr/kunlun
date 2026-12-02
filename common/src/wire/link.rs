//! K4 envelope between dispatch and account.
//!
//! K4 uses a RedundantChannel envelope (`kind=Request`) that already carries a length.
//! Its payload therefore begins directly with `kind`; [`LinkUp::encode`] and
//! [`LinkDown::encode`] produce this payload. For transports without outer framing,
//! such as raw TCP or UDS streams, `encode_framed` prepends a big-endian `u32` length
//! that excludes the four-byte length field itself.
//!
//! # Uplink (dispatch to account)
//!
//! ```text
//! [u8 kind][u64 session_id][11B full_account][payload]
//! ```
//!
//! | kind | Name | Payload |
//! |---|---|---|
//! | `0x01` | SessionOpened | `[u8 origin][u8 ip_family][4/16B ip][u16 port][u64 opened_ms][str8 user_id]` |
//! | `0x02` | SessionClosed | `[u8 reason]` |
//! | `0x10` | NewOrder | Client `NewOrder` payload |
//! | `0x11` | Cancel | Client `Cancel` payload |
//! | `0x12` | Replace | Client `Replace` payload |
//! | `0x13` | Query | Unmodified client `Query` payload |
//! | `0x20` | ReplyForward | Unmodified Ver=11 frame (`[11][reply_seq u48][fund 4][account 7][FIX]`) |
//! | `0x7E` | Hello | `[u64 boot_id][u16 protocol_version]` |
//! | `0x7F` | Heartbeat | `[u64 ts_ms]` |
//!
//! Hello, Heartbeat, and ReplyForward are not tied to a session, so `session_id` is zero.
//! Hello and Heartbeat use eleven `0x00` bytes for the account; ReplyForward uses
//! the account associated with the report.
//!
//! Hello and HelloAck carry [`LINK_PROTOCOL_VERSION`]. Account answers only a Hello of its own
//! version, and dispatch treats the link as ready only after a HelloAck of its own version, so a
//! dispatch and an account built against different client frame layouts never exchange orders.
//!
//! # Downlink (account to dispatch)
//!
//! ```text
//! [u8 kind][u8 target_type][target][payload]
//! ```
//!
//! | target_type | target |
//! |---|---|
//! | `1` Session | `u64 session_id` |
//! | `2` Account | `11B full_account` (all sessions bound to the account) |
//! | `3` All | None |
//!
//! | kind | Name | Payload |
//! |---|---|---|
//! | `0x81` | OrderStatus | Client `OrderStatus` payload |
//! | `0x82` | QueryResponse | Client `QueryResponse` payload |
//! | `0x83` | Reject | Client `Reject` payload |
//! | `0x84` | Notification | Client `Notification` payload |
//! | `0xFE` | HelloAck | `[u64 boot_id][u16 protocol_version]` |
//! | `0xFF` | HeartbeatAck | `[u64 ts_ms]` |
//!
//! Downlink business payloads match client frames exactly. Dispatch can forward
//! them by changing the client message type through [`DownBody::to_client`], without re-encoding.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use super::client::{self, Downstream, MsgType};
use super::codec::{Reader, WireError, WriteExt};
use crate::account_id::FullAccount;

/// K4 protocol version exchanged in Hello and HelloAck.
///
/// Version 3: client order frames carry `client_ref`, cancel and replace target an `order_id`,
/// `OrderStatus` and `Reject` carry `client_ref`, and order snapshots in `QueryResponse` end
/// with the average fill price.
pub const LINK_PROTOCOL_VERSION: u16 = 3;

/// Session source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionOrigin {
    /// Internet client forwarded through gateway.
    Relay,
    /// Directly connected DMA client.
    Dma,
}

impl SessionOrigin {
    fn as_u8(self) -> u8 {
        match self {
            SessionOrigin::Relay => 1,
            SessionOrigin::Dma => 2,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WireError> {
        match v {
            1 => Ok(SessionOrigin::Relay),
            2 => Ok(SessionOrigin::Dma),
            other => Err(WireError::invalid("origin", format!("unknown session origin {other}"))),
        }
    }
}

/// Information captured when a session opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// Source.
    pub origin: SessionOrigin,
    /// Client address; for Internet clients, the original address forwarded by gateway.
    pub peer: SocketAddr,
    /// Open time in Unix milliseconds.
    pub opened_ms: u64,
    /// DMA user ID; empty for Internet clients.
    pub user_id: String,
}

/// Session close reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CloseReason {
    /// Client disconnected normally.
    ClientClosed = 1,
    /// Idle or heartbeat timeout.
    Timeout = 2,
    /// Slow consumer disconnected.
    SlowConsumer = 3,
    /// Protocol error.
    ProtocolError = 4,
    /// Service shutdown.
    Shutdown = 5,
    /// Other reason.
    Other = 0xff,
}

impl CloseReason {
    /// Decode the wire value, mapping unknown values to `Other`.
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => CloseReason::ClientClosed,
            2 => CloseReason::Timeout,
            3 => CloseReason::SlowConsumer,
            4 => CloseReason::ProtocolError,
            5 => CloseReason::Shutdown,
            _ => CloseReason::Other,
        }
    }
}

/// Hello/HelloAck content used to detect peer restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    /// Random ID generated at each peer startup; a change indicates a restart.
    pub boot_id: u64,
    /// Protocol version.
    pub protocol_version: u16,
}

/// Uplink message type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UpKind {
    /// Session opened.
    SessionOpened = 0x01,
    /// Session closed.
    SessionClosed = 0x02,
    /// New order.
    NewOrder = 0x10,
    /// Cancel order.
    Cancel = 0x11,
    /// Replace order.
    Replace = 0x12,
    /// Query.
    Query = 0x13,
    /// Forwarded report.
    ReplyForward = 0x20,
    /// Handshake.
    Hello = 0x7e,
    /// Heartbeat.
    Heartbeat = 0x7f,
}

/// Uplink content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpBody {
    /// Session opened.
    SessionOpened(SessionInfo),
    /// Session closed.
    SessionClosed(CloseReason),
    /// New order.
    NewOrder(client::NewOrder),
    /// Cancel order.
    Cancel(client::Cancel),
    /// Replace order.
    Replace(client::Replace),
    /// Query.
    Query(client::Query),
    /// Unmodified Ver=11 report forwarded.
    ReplyForward(Vec<u8>),
    /// Handshake.
    Hello(Hello),
    /// Heartbeat timestamp in Unix milliseconds.
    Heartbeat(u64),
}

impl UpBody {
    /// Message type.
    pub fn kind(&self) -> UpKind {
        match self {
            UpBody::SessionOpened(_) => UpKind::SessionOpened,
            UpBody::SessionClosed(_) => UpKind::SessionClosed,
            UpBody::NewOrder(_) => UpKind::NewOrder,
            UpBody::Cancel(_) => UpKind::Cancel,
            UpBody::Replace(_) => UpKind::Replace,
            UpBody::Query(_) => UpKind::Query,
            UpBody::ReplyForward(_) => UpKind::ReplyForward,
            UpBody::Hello(_) => UpKind::Hello,
            UpBody::Heartbeat(_) => UpKind::Heartbeat,
        }
    }
}

/// Uplink message (dispatch to account).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkUp {
    /// Session ID (zero for messages not tied to a session).
    pub session_id: u64,
    /// Account (`None` for Hello and Heartbeat).
    pub full_account: Option<FullAccount>,
    /// Content.
    pub body: UpBody,
}

fn encode_peer(out: &mut Vec<u8>, peer: &SocketAddr) {
    match peer.ip() {
        IpAddr::V4(ip) => {
            out.put_u8(4);
            out.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            out.put_u8(6);
            out.extend_from_slice(&ip.octets());
        }
    }
    out.put_u16(peer.port());
}

fn decode_peer(r: &mut Reader<'_>) -> Result<SocketAddr, WireError> {
    let ip = match r.u8()? {
        4 => IpAddr::V4(Ipv4Addr::from(r.array::<4>()?)),
        6 => IpAddr::V6(Ipv6Addr::from(r.array::<16>()?)),
        other => {
            return Err(WireError::invalid(
                "ip_family",
                format!("unknown address family {other}"),
            ));
        }
    };
    Ok(SocketAddr::new(ip, r.u16()?))
}

fn encode_hello(out: &mut Vec<u8>, h: &Hello) {
    out.put_u64(h.boot_id);
    out.put_u16(h.protocol_version);
}

fn decode_hello(r: &mut Reader<'_>) -> Result<Hello, WireError> {
    Ok(Hello {
        boot_id: r.u64()?,
        protocol_version: r.u16()?,
    })
}

impl LinkUp {
    /// Encode as an envelope payload without a length field.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        self.check_account()?;
        let mut out = Vec::with_capacity(64);
        out.put_u8(self.body.kind() as u8);
        out.put_u64(self.session_id);
        out.put_opt_full_account(self.full_account.as_ref());
        match &self.body {
            UpBody::SessionOpened(info) => {
                out.put_u8(info.origin.as_u8());
                encode_peer(&mut out, &info.peer);
                out.put_u64(info.opened_ms);
                out.put_str_u8("user_id", &info.user_id)?;
            }
            UpBody::SessionClosed(reason) => out.put_u8(*reason as u8),
            UpBody::NewOrder(m) => m.encode(&mut out)?,
            UpBody::Cancel(m) => m.encode(&mut out)?,
            UpBody::Replace(m) => m.encode(&mut out)?,
            UpBody::Query(m) => m.encode(&mut out),
            UpBody::ReplyForward(bytes) => out.extend_from_slice(bytes),
            UpBody::Hello(h) => encode_hello(&mut out, h),
            UpBody::Heartbeat(ts) => out.put_u64(*ts),
        }
        Ok(out)
    }

    /// Encode a frame prefixed with big-endian `u32` length for unframed transports.
    pub fn encode_framed(&self) -> Result<Vec<u8>, WireError> {
        Ok(with_len_prefix(self.encode()?))
    }

    /// Decode an envelope payload.
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let kind = r.u8()?;
        if !matches!(kind, 0x01 | 0x02 | 0x10..=0x13 | 0x20 | 0x7e | 0x7f) {
            return Err(WireError::UnknownType(kind));
        }
        let session_id = r.u64()?;
        let full_account = r.opt_full_account()?;
        let body = match kind {
            0x01 => {
                let origin = SessionOrigin::from_u8(r.u8()?)?;
                let peer = decode_peer(&mut r)?;
                let opened_ms = r.u64()?;
                let user_id = r.str_u8("user_id")?;
                UpBody::SessionOpened(SessionInfo {
                    origin,
                    peer,
                    opened_ms,
                    user_id,
                })
            }
            0x02 => UpBody::SessionClosed(CloseReason::from_u8(r.u8()?)),
            0x10 => UpBody::NewOrder(client::NewOrder::decode(&mut r)?),
            0x11 => UpBody::Cancel(client::Cancel::decode(&mut r)?),
            0x12 => UpBody::Replace(client::Replace::decode(&mut r)?),
            0x13 => UpBody::Query(client::Query::decode(&mut r)?),
            0x20 => UpBody::ReplyForward(r.rest().to_vec()),
            0x7e => UpBody::Hello(decode_hello(&mut r)?),
            0x7f => UpBody::Heartbeat(r.u64()?),
            other => {
                return Err(WireError::UnknownType(other));
            }
        };
        r.finish()?;
        let msg = LinkUp {
            session_id,
            full_account,
            body,
        };
        msg.check_account()?;
        Ok(msg)
    }

    /// Decode a frame prefixed with big-endian `u32` length.
    pub fn decode_framed(buf: &[u8]) -> Result<Self, WireError> {
        Self::decode(strip_len_prefix(buf)?)
    }

    /// Header and body accounts must match; order messages require an account.
    fn check_account(&self) -> Result<(), WireError> {
        let inner = match &self.body {
            UpBody::NewOrder(m) => Some(&m.full_account),
            UpBody::Cancel(m) => Some(&m.full_account),
            UpBody::Replace(m) => Some(&m.full_account),
            UpBody::Query(m) => Some(&m.full_account),
            _ => None,
        };
        if let Some(inner) = inner {
            if self.full_account.as_ref() != Some(inner) {
                return Err(WireError::invalid(
                    "full_account",
                    "envelope account does not match message account",
                ));
            }
        }
        Ok(())
    }
}

/// Downlink target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// Specified session.
    Session(u64),
    /// All sessions bound to the account.
    Account(FullAccount),
    /// All sessions.
    All,
}

/// Downlink message type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DownKind {
    /// Order status.
    OrderStatus = 0x81,
    /// Query response.
    QueryResponse = 0x82,
    /// Rejection.
    Reject = 0x83,
    /// Notification.
    Notification = 0x84,
    /// Handshake acknowledgment.
    HelloAck = 0xfe,
    /// Heartbeat acknowledgment.
    HeartbeatAck = 0xff,
}

/// Downlink content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownBody {
    /// Order status.
    OrderStatus(client::OrderStatus),
    /// Query response.
    QueryResponse(client::QueryResponse),
    /// Rejection.
    Reject(client::Reject),
    /// Notification.
    Notification(client::Notification),
    /// Handshake acknowledgment.
    HelloAck(Hello),
    /// Heartbeat acknowledgment timestamp in Unix milliseconds.
    HeartbeatAck(u64),
}

impl DownBody {
    /// Message type.
    pub fn kind(&self) -> DownKind {
        match self {
            DownBody::OrderStatus(_) => DownKind::OrderStatus,
            DownBody::QueryResponse(_) => DownKind::QueryResponse,
            DownBody::Reject(_) => DownKind::Reject,
            DownBody::Notification(_) => DownKind::Notification,
            DownBody::HelloAck(_) => DownKind::HelloAck,
            DownBody::HeartbeatAck(_) => DownKind::HeartbeatAck,
        }
    }

    /// Convert to a client outbound message; return `None` for HelloAck and HeartbeatAck.
    pub fn to_client(&self) -> Option<Downstream> {
        match self {
            DownBody::OrderStatus(m) => Some(Downstream::OrderStatus(m.clone())),
            DownBody::QueryResponse(m) => Some(Downstream::QueryResponse(m.clone())),
            DownBody::Reject(m) => Some(Downstream::Reject(m.clone())),
            DownBody::Notification(m) => Some(Downstream::Notification(m.clone())),
            DownBody::HelloAck(_) | DownBody::HeartbeatAck(_) => None,
        }
    }

    /// Corresponding client message type.
    pub fn client_msg_type(&self) -> Option<MsgType> {
        match self {
            DownBody::OrderStatus(_) => Some(MsgType::OrderStatus),
            DownBody::QueryResponse(_) => Some(MsgType::QueryResponse),
            DownBody::Reject(_) => Some(MsgType::Reject),
            DownBody::Notification(_) => Some(MsgType::Notification),
            DownBody::HelloAck(_) | DownBody::HeartbeatAck(_) => None,
        }
    }
}

/// Downlink message (account to dispatch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkDown {
    /// Target.
    pub target: Target,
    /// Content.
    pub body: DownBody,
}

impl LinkDown {
    /// Encode as an envelope payload without a length field.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(64);
        out.put_u8(self.body.kind() as u8);
        match &self.target {
            Target::Session(id) => {
                out.put_u8(1);
                out.put_u64(*id);
            }
            Target::Account(fa) => {
                out.put_u8(2);
                out.put_full_account(fa);
            }
            Target::All => out.put_u8(3),
        }
        match &self.body {
            DownBody::OrderStatus(m) => m.encode(&mut out)?,
            DownBody::QueryResponse(m) => m.encode(&mut out)?,
            DownBody::Reject(m) => m.encode(&mut out)?,
            DownBody::Notification(m) => m.encode(&mut out)?,
            DownBody::HelloAck(h) => encode_hello(&mut out, h),
            DownBody::HeartbeatAck(ts) => out.put_u64(*ts),
        }
        Ok(out)
    }

    /// Encode a frame prefixed with big-endian `u32` length.
    pub fn encode_framed(&self) -> Result<Vec<u8>, WireError> {
        Ok(with_len_prefix(self.encode()?))
    }

    /// Decode an envelope payload.
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let kind = r.u8()?;
        if !matches!(kind, 0x81..=0x84 | 0xfe | 0xff) {
            return Err(WireError::UnknownType(kind));
        }
        let target = match r.u8()? {
            1 => Target::Session(r.u64()?),
            2 => Target::Account(r.full_account()?),
            3 => Target::All,
            other => {
                return Err(WireError::invalid(
                    "target_type",
                    format!("unknown target type {other}"),
                ));
            }
        };
        let body = match kind {
            0x81 => DownBody::OrderStatus(client::OrderStatus::decode(&mut r)?),
            0x82 => DownBody::QueryResponse(client::QueryResponse::decode(&mut r)?),
            0x83 => DownBody::Reject(client::Reject::decode(&mut r)?),
            0x84 => DownBody::Notification(client::Notification::decode(&mut r)?),
            0xfe => DownBody::HelloAck(decode_hello(&mut r)?),
            0xff => DownBody::HeartbeatAck(r.u64()?),
            other => {
                return Err(WireError::UnknownType(other));
            }
        };
        r.finish()?;
        Ok(LinkDown { target, body })
    }

    /// Decode a frame prefixed with big-endian `u32` length.
    pub fn decode_framed(buf: &[u8]) -> Result<Self, WireError> {
        Self::decode(strip_len_prefix(buf)?)
    }
}

fn with_len_prefix(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    out.put_u32(body.len() as u32);
    out.extend_from_slice(&body);
    out
}

fn strip_len_prefix(buf: &[u8]) -> Result<&[u8], WireError> {
    let mut r = Reader::new(buf);
    let len = r.u32()? as usize;
    if len == 0 || r.remaining() != len {
        return Err(WireError::FrameLength(len));
    }
    r.bytes(len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::RejectCode;
    use crate::market::{Market, Price};
    use crate::order_types::{OrdStatus, OrdType, Side, TimeInForce};
    use crate::wire::codec::ReplaceChange;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn new_order() -> client::NewOrder {
        client::NewOrder {
            full_account: fa(),
            client_ref: 1,
            market: Some(Market::CnA),
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(168800, 2).unwrap(),
            qty: 100,
        }
    }

    fn up_round_trip(msg: LinkUp) {
        let bytes = msg.encode().unwrap();
        assert_eq!(LinkUp::decode(&bytes).unwrap(), msg);
        let framed = msg.encode_framed().unwrap();
        assert_eq!(&framed[..4], &(bytes.len() as u32).to_be_bytes());
        assert_eq!(LinkUp::decode_framed(&framed).unwrap(), msg);
    }

    fn down_round_trip(msg: LinkDown) {
        let bytes = msg.encode().unwrap();
        assert_eq!(LinkDown::decode(&bytes).unwrap(), msg);
        assert_eq!(LinkDown::decode_framed(&msg.encode_framed().unwrap()).unwrap(), msg);
    }

    #[test]
    fn up_round_trips() {
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::SessionOpened(SessionInfo {
                origin: SessionOrigin::Dma,
                peer: "127.0.0.1:50000".parse().unwrap(),
                opened_ms: 1,
                user_id: "dma1".into(),
            }),
        });
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::SessionOpened(SessionInfo {
                origin: SessionOrigin::Relay,
                peer: "[::1]:443".parse().unwrap(),
                opened_ms: 2,
                user_id: String::new(),
            }),
        });
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::SessionClosed(CloseReason::SlowConsumer),
        });
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::NewOrder(new_order()),
        });
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::Cancel(client::Cancel {
                full_account: fa(),
                client_ref: 2,
                order_id: 5,
            }),
        });
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::Replace(client::Replace {
                full_account: fa(),
                client_ref: 3,
                order_id: 5,
                change: ReplaceChange::Price(Price::new(168900, 2).unwrap()),
            }),
        });
        up_round_trip(LinkUp {
            session_id: 9,
            full_account: Some(fa()),
            body: UpBody::Query(client::Query {
                full_account: fa(),
                request_id: 1,
                kind: client::QueryKind::Orders,
            }),
        });
        up_round_trip(LinkUp {
            session_id: 0,
            full_account: Some(fa()),
            body: UpBody::ReplyForward(vec![11, 0, 0, 0, 0, 0, 1]),
        });
        up_round_trip(LinkUp {
            session_id: 0,
            full_account: None,
            body: UpBody::Hello(Hello {
                boot_id: 77,
                protocol_version: LINK_PROTOCOL_VERSION,
            }),
        });
        up_round_trip(LinkUp {
            session_id: 0,
            full_account: None,
            body: UpBody::Heartbeat(5),
        });
    }

    #[test]
    fn up_header_layout() {
        let msg = LinkUp {
            session_id: 0x0102,
            full_account: Some(fa()),
            body: UpBody::NewOrder(new_order()),
        };
        let bytes = msg.encode().unwrap();
        assert_eq!(bytes[0], UpKind::NewOrder as u8);
        assert_eq!(&bytes[1..9], &0x0102u64.to_be_bytes());
        assert_eq!(&bytes[9..20], b"A0010000001");
        let hb = LinkUp {
            session_id: 0,
            full_account: None,
            body: UpBody::Heartbeat(1),
        }
        .encode()
        .unwrap();
        assert_eq!(&hb[9..20], &[0u8; 11]);
    }

    #[test]
    fn up_rejects_account_mismatch() {
        let other: FullAccount = "B0020000002".parse().unwrap();
        let msg = LinkUp {
            session_id: 1,
            full_account: Some(other),
            body: UpBody::NewOrder(new_order()),
        };
        assert!(msg.encode().is_err());
        let missing = LinkUp {
            session_id: 1,
            full_account: None,
            body: UpBody::NewOrder(new_order()),
        };
        assert!(missing.encode().is_err());
    }

    #[test]
    fn down_round_trips_and_client_mapping() {
        let status = client::OrderStatus {
            full_account: fa(),
            order_id: 100001,
            client_order_id: "Nrcrr9idbTdz".into(),
            client_ref: 1,
            ord_status: OrdStatus::New,
            reject_code: 0,
            ts_us: 1,
            text: String::new(),
        };
        let msg = LinkDown {
            target: Target::Session(9),
            body: DownBody::OrderStatus(status.clone()),
        };
        down_round_trip(msg.clone());
        assert_eq!(msg.body.to_client(), Some(Downstream::OrderStatus(status)));
        assert_eq!(msg.body.client_msg_type(), Some(MsgType::OrderStatus));
        down_round_trip(LinkDown {
            target: Target::Account(fa()),
            body: DownBody::Reject(client::Reject::new(RejectCode::RiskRejected, MsgType::NewOrder, 1, "")),
        });
        down_round_trip(LinkDown {
            target: Target::All,
            body: DownBody::Notification(client::Notification {
                kind: client::NotificationKind::MarketHalted as u16,
                market: Some(Market::Fx),
                ts_ms: 1,
                text: "halt".into(),
            }),
        });
        down_round_trip(LinkDown {
            target: Target::Session(9),
            body: DownBody::QueryResponse(client::QueryResponse {
                request_id: 1,
                is_last: true,
                status: 0,
                body: client::QueryBody::Empty,
            }),
        });
        let ack = LinkDown {
            target: Target::All,
            body: DownBody::HelloAck(Hello {
                boot_id: 1,
                protocol_version: LINK_PROTOCOL_VERSION,
            }),
        };
        down_round_trip(ack.clone());
        assert_eq!(ack.body.to_client(), None);
        down_round_trip(LinkDown {
            target: Target::All,
            body: DownBody::HeartbeatAck(3),
        });
    }

    #[test]
    fn decode_rejects_unknown_kinds() {
        assert!(matches!(LinkUp::decode(&[0x55; 20]), Err(WireError::UnknownType(0x55))));
        assert!(LinkDown::decode(&[0x81, 9]).is_err());
        assert!(LinkUp::decode_framed(&[0, 0, 0, 9, 1]).is_err());
    }
}
