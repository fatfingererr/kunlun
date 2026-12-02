//! Manager frames: client frame v1 carrying the manager protocol between kunlun-manager-app
//! and kunlun-system (K1 → gateway → K24).
//!
//! The frame is the one of [`super::client`]: `[u32 BE len][u8 msg_type][payload]` with `len` in
//! `1 ..= 65536`. A connection whose first frame is `0x02` is a manager connection: the gateway
//! relays it to kunlun-system's manager listener instead of dispatch, and from then on only the
//! message types below are valid on it. Each payload is a small binary header followed by UTF-8
//! JSON defined in [`crate::manager`].
//!
//! | Direction | msg_type | Message | Payload |
//! |---|---|---|---|
//! | Upstream | `0x02` | [`ManagerLogin`] | `[JSON LoginRequest]` |
//! | Upstream | `0x30` | [`ManagerRequest`] | `[u32 request_id][JSON Call]` |
//! | Both | `0x7F` | [`Heartbeat`] | `[u64 ts_ms]` |
//! | Downstream | `0x82` | [`ManagerLoginResponse`] | `[u16 status][JSON Reply<LoginResult>]` |
//! | Downstream | `0xB0` | [`ManagerResponse`] | `[u32 request_id][u16 status][u8 is_last][JSON chunk]` |
//! | Downstream | `0xB1` | [`ManagerEvent`] | `[JSON Event]` |
//!
//! - `request_id` (`u32`, non-zero) pairs a request with the frames answering it on one
//!   connection; the client chooses it. The idempotency key that survives retries and
//!   reconnects is the JSON `request_id` of the call.
//! - `status` is 0 on success, otherwise the error catalog code that the JSON `error.code`
//!   repeats.
//! - An answer longer than one frame is split: the JSON text is cut into chunks of at most
//!   [`MAX_RESPONSE_CHUNK`] bytes, sent in order under the same `request_id` and `status`, the
//!   last with `is_last = 1`; the answer is the concatenation ([`split_response`],
//!   [`ResponseAssembler`]). Most answers fit in one frame.
//! - Requests, logins and events always fit in one frame.

use std::collections::HashMap;

use bytes::{Bytes, BytesMut};
use tokio_util::codec::{Decoder, Encoder};

use super::client::{decode_frame, encode_frame, CodecError, FrameCodec, Heartbeat, RawFrame, MAX_FRAME_LEN};
use super::codec::{Reader, WireError, WriteExt};

/// Header of a `0xB0` payload: `request_id`, `status`, `is_last`.
pub const RESPONSE_HEADER_LEN: usize = 4 + 2 + 1;
/// Most JSON bytes in one `0xB0` frame.
pub const MAX_RESPONSE_CHUNK: usize = MAX_FRAME_LEN - 1 - RESPONSE_HEADER_LEN;
/// Most JSON bytes in one `0x30` frame.
pub const MAX_REQUEST_JSON: usize = MAX_FRAME_LEN - 1 - 4;
/// Default upper bound of one assembled answer.
pub const MAX_ASSEMBLED_RESPONSE: usize = 16 * 1024 * 1024;

/// Message types of a manager connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ManagerMsgType {
    /// Login, the first frame of a manager connection
    Login = 0x02,
    /// Request
    Request = 0x30,
    /// Heartbeat (both directions)
    Heartbeat = 0x7f,
    /// Login response
    LoginResponse = 0x82,
    /// Response (one or more frames per request)
    Response = 0xb0,
    /// Event pushed by the server
    Event = 0xb1,
}

impl ManagerMsgType {
    /// Restore from the wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0x02 => ManagerMsgType::Login,
            0x30 => ManagerMsgType::Request,
            0x7f => ManagerMsgType::Heartbeat,
            0x82 => ManagerMsgType::LoginResponse,
            0xb0 => ManagerMsgType::Response,
            0xb1 => ManagerMsgType::Event,
            _ => {
                return None;
            }
        })
    }

    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Whether a connection whose first frame has this `msg_type` is a manager connection.
pub const fn is_manager_login(msg_type: u8) -> bool {
    msg_type == ManagerMsgType::Login as u8
}

fn json_body(r: &mut Reader<'_>, field: &'static str) -> Result<Bytes, WireError> {
    let body = r.rest();
    if body.is_empty() {
        return Err(WireError::invalid(field, "JSON body must not be empty"));
    }
    if std::str::from_utf8(body).is_err() {
        return Err(WireError::invalid(field, "JSON body is not valid UTF-8"));
    }
    Ok(Bytes::copy_from_slice(body))
}

fn check_request_id(request_id: u32) -> Result<(), WireError> {
    if request_id == 0 {
        Err(WireError::invalid("request_id", "must not be 0"))
    } else {
        Ok(())
    }
}

/// `0x02`: the login (JSON [`crate::manager::LoginRequest`]). `Debug` shows only the JSON's
/// length: it carries a password or a resume token.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagerLogin {
    /// UTF-8 JSON.
    pub json: Bytes,
}

impl std::fmt::Debug for ManagerLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagerLogin")
            .field("json_len", &self.json.len())
            .finish()
    }
}

/// `0x30`: one request (JSON [`crate::manager::Call`]). `Debug` shows only the JSON's length:
/// some operations carry passwords.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagerRequest {
    /// Correlation number on the connection; non-zero.
    pub request_id: u32,
    /// UTF-8 JSON.
    pub json: Bytes,
}

impl std::fmt::Debug for ManagerRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagerRequest")
            .field("request_id", &self.request_id)
            .field("json_len", &self.json.len())
            .finish()
    }
}

impl ManagerRequest {
    /// Request `request_id` carrying `json`.
    pub fn new(request_id: u32, json: impl Into<Bytes>) -> Self {
        Self {
            request_id,
            json: json.into(),
        }
    }

    /// Checks the correlation number and that the JSON fits one frame.
    pub fn validate(&self) -> Result<(), WireError> {
        check_request_id(self.request_id)?;
        if self.json.len() > MAX_REQUEST_JSON {
            return Err(WireError::TooLong {
                field: "json",
                max: MAX_REQUEST_JSON,
                actual: self.json.len(),
            });
        }
        Ok(())
    }
}

/// `0x82`: the answer to the login (JSON [`crate::manager::Reply`] of
/// [`crate::manager::LoginResult`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerLoginResponse {
    /// 0 when logged in, otherwise the error code.
    pub status: u16,
    /// UTF-8 JSON.
    pub json: Bytes,
}

/// `0xB0`: one frame of the answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerResponse {
    /// The request's correlation number.
    pub request_id: u32,
    /// 0 on success, otherwise the error code; the same on every frame of one answer.
    pub status: u16,
    /// Whether this is the last frame of the answer.
    pub is_last: bool,
    /// A chunk of the UTF-8 JSON of [`crate::manager::Reply`].
    pub json: Bytes,
}

/// `0xB1`: an event (JSON [`crate::manager::Event`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerEvent {
    /// UTF-8 JSON.
    pub json: Bytes,
}

/// A message from the manager-app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerUpstream {
    /// Login.
    Login(ManagerLogin),
    /// Request.
    Request(ManagerRequest),
    /// Heartbeat.
    Heartbeat(Heartbeat),
}

impl ManagerUpstream {
    /// Message type.
    pub fn msg_type(&self) -> ManagerMsgType {
        match self {
            ManagerUpstream::Login(_) => ManagerMsgType::Login,
            ManagerUpstream::Request(_) => ManagerMsgType::Request,
            ManagerUpstream::Heartbeat(_) => ManagerMsgType::Heartbeat,
        }
    }

    /// Encode only the payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(64);
        match self {
            ManagerUpstream::Login(m) => {
                if m.json.is_empty() {
                    return Err(WireError::invalid("json", "JSON body must not be empty"));
                }
                out.extend_from_slice(&m.json);
            }
            ManagerUpstream::Request(m) => {
                m.validate()?;
                if m.json.is_empty() {
                    return Err(WireError::invalid("json", "JSON body must not be empty"));
                }
                out.put_u32(m.request_id);
                out.extend_from_slice(&m.json);
            }
            ManagerUpstream::Heartbeat(h) => out.put_u64(h.ts_ms),
        }
        Ok(out)
    }

    /// Encode a complete frame.
    pub fn to_frame(&self) -> Result<Vec<u8>, WireError> {
        encode_frame(self.msg_type().as_u8(), &self.encode_payload()?)
    }

    /// Decode from `msg_type` and payload; downstream and unknown types are rejected.
    pub fn decode(msg_type: u8, payload: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(payload);
        let msg = match ManagerMsgType::from_u8(msg_type) {
            Some(ManagerMsgType::Login) => ManagerUpstream::Login(ManagerLogin {
                json: json_body(&mut r, "json")?,
            }),
            Some(ManagerMsgType::Request) => {
                let request_id = r.u32()?;
                check_request_id(request_id)?;
                ManagerUpstream::Request(ManagerRequest {
                    request_id,
                    json: json_body(&mut r, "json")?,
                })
            }
            Some(ManagerMsgType::Heartbeat) => ManagerUpstream::Heartbeat(Heartbeat { ts_ms: r.u64()? }),
            _ => {
                return Err(WireError::UnknownType(msg_type));
            }
        };
        r.finish()?;
        Ok(msg)
    }

    /// Decode from a [`RawFrame`].
    pub fn from_raw(frame: &RawFrame) -> Result<Self, WireError> {
        Self::decode(frame.msg_type, &frame.payload)
    }
}

/// A message from kunlun-system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerDownstream {
    /// Login response.
    LoginResponse(ManagerLoginResponse),
    /// Response frame.
    Response(ManagerResponse),
    /// Event.
    Event(ManagerEvent),
    /// Heartbeat.
    Heartbeat(Heartbeat),
}

impl ManagerDownstream {
    /// Message type.
    pub fn msg_type(&self) -> ManagerMsgType {
        match self {
            ManagerDownstream::LoginResponse(_) => ManagerMsgType::LoginResponse,
            ManagerDownstream::Response(_) => ManagerMsgType::Response,
            ManagerDownstream::Event(_) => ManagerMsgType::Event,
            ManagerDownstream::Heartbeat(_) => ManagerMsgType::Heartbeat,
        }
    }

    /// Encode only the payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(64);
        let non_empty = |json: &Bytes| {
            if json.is_empty() {
                Err(WireError::invalid("json", "JSON body must not be empty"))
            } else {
                Ok(())
            }
        };
        match self {
            ManagerDownstream::LoginResponse(m) => {
                non_empty(&m.json)?;
                out.put_u16(m.status);
                out.extend_from_slice(&m.json);
            }
            ManagerDownstream::Response(m) => {
                check_request_id(m.request_id)?;
                non_empty(&m.json)?;
                out.put_u32(m.request_id);
                out.put_u16(m.status);
                out.put_u8(u8::from(m.is_last));
                out.extend_from_slice(&m.json);
            }
            ManagerDownstream::Event(m) => {
                non_empty(&m.json)?;
                out.extend_from_slice(&m.json);
            }
            ManagerDownstream::Heartbeat(h) => out.put_u64(h.ts_ms),
        }
        Ok(out)
    }

    /// Encode a complete frame.
    pub fn to_frame(&self) -> Result<Vec<u8>, WireError> {
        encode_frame(self.msg_type().as_u8(), &self.encode_payload()?)
    }

    /// Decode from `msg_type` and payload; upstream and unknown types are rejected.
    pub fn decode(msg_type: u8, payload: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(payload);
        let msg = match ManagerMsgType::from_u8(msg_type) {
            Some(ManagerMsgType::LoginResponse) => {
                let status = r.u16()?;
                ManagerDownstream::LoginResponse(ManagerLoginResponse {
                    status,
                    json: json_body(&mut r, "json")?,
                })
            }
            Some(ManagerMsgType::Response) => {
                let request_id = r.u32()?;
                check_request_id(request_id)?;
                let status = r.u16()?;
                let is_last = match r.u8()? {
                    0 => false,
                    1 => true,
                    other => {
                        return Err(WireError::invalid("is_last", format!("{other} is not 0 or 1")));
                    }
                };
                // A chunk need not be valid UTF-8 on its own: a cut may fall inside a character.
                let json = Bytes::copy_from_slice(r.rest());
                if json.is_empty() {
                    return Err(WireError::invalid("json", "JSON body must not be empty"));
                }
                ManagerDownstream::Response(ManagerResponse {
                    request_id,
                    status,
                    is_last,
                    json,
                })
            }
            Some(ManagerMsgType::Event) => ManagerDownstream::Event(ManagerEvent {
                json: json_body(&mut r, "json")?,
            }),
            Some(ManagerMsgType::Heartbeat) => ManagerDownstream::Heartbeat(Heartbeat { ts_ms: r.u64()? }),
            _ => {
                return Err(WireError::UnknownType(msg_type));
            }
        };
        r.finish()?;
        Ok(msg)
    }

    /// Decode from a [`RawFrame`].
    pub fn from_raw(frame: &RawFrame) -> Result<Self, WireError> {
        Self::decode(frame.msg_type, &frame.payload)
    }
}

/// The frames of one answer: `json` cut into chunks of at most [`MAX_RESPONSE_CHUNK`] bytes,
/// the last with `is_last` set. An answer always has JSON; an empty `json` gives no frames.
pub fn split_response(request_id: u32, status: u16, json: &[u8]) -> Vec<ManagerResponse> {
    let chunks: Vec<&[u8]> = json.chunks(MAX_RESPONSE_CHUNK).collect();
    let n = chunks.len();
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, c)| ManagerResponse {
            request_id,
            status,
            is_last: i + 1 == n,
            json: Bytes::copy_from_slice(c),
        })
        .collect()
}

/// A complete answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledResponse {
    /// The request's correlation number.
    pub request_id: u32,
    /// Status of the answer.
    pub status: u16,
    /// The whole JSON text.
    pub json: Vec<u8>,
}

/// Why the frames of an answer cannot be put together.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AssembleError {
    /// A later frame of the answer carries another status.
    #[error("request {request_id}: a later frame has status {later}, the first one {first}")]
    StatusChanged {
        /// Correlation number.
        request_id: u32,
        /// Status of the first frame.
        first: u16,
        /// Status of the later frame.
        later: u16,
    },
    /// The answer grew beyond the limit.
    #[error("request {request_id}: answer exceeds {max} bytes")]
    TooLarge {
        /// Correlation number.
        request_id: u32,
        /// The limit.
        max: usize,
    },
}

/// Puts multi-frame answers together, per `request_id`.
#[derive(Debug)]
pub struct ResponseAssembler {
    max_bytes: usize,
    partial: HashMap<u32, (u16, Vec<u8>)>,
}

impl Default for ResponseAssembler {
    fn default() -> Self {
        Self::new(MAX_ASSEMBLED_RESPONSE)
    }
}

impl ResponseAssembler {
    /// Assembler refusing answers longer than `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            partial: HashMap::new(),
        }
    }

    /// Adds one frame; returns the answer when the frame is its last. A failed answer is
    /// dropped.
    pub fn push(&mut self, frame: ManagerResponse) -> Result<Option<AssembledResponse>, AssembleError> {
        let id = frame.request_id;
        let entry = self.partial.entry(id).or_insert_with(|| (frame.status, Vec::new()));
        if entry.0 != frame.status {
            let first = entry.0;
            self.partial.remove(&id);
            return Err(AssembleError::StatusChanged {
                request_id: id,
                first,
                later: frame.status,
            });
        }
        if entry.1.len() + frame.json.len() > self.max_bytes {
            self.partial.remove(&id);
            return Err(AssembleError::TooLarge {
                request_id: id,
                max: self.max_bytes,
            });
        }
        entry.1.extend_from_slice(&frame.json);
        if !frame.is_last {
            return Ok(None);
        }
        let (status, json) = self.partial.remove(&id).unwrap_or_default();
        Ok(Some(AssembledResponse {
            request_id: id,
            status,
            json,
        }))
    }

    /// Answers waiting for more frames.
    pub fn pending(&self) -> usize {
        self.partial.len()
    }

    /// Drops every partial answer (after a disconnect).
    pub fn clear(&mut self) {
        self.partial.clear();
    }
}

/// Server codec of a manager connection: decodes upstream and encodes downstream messages.
#[derive(Debug, Clone, Copy, Default)]
pub struct ManagerServerCodec;

impl Decoder for ManagerServerCodec {
    type Item = ManagerUpstream;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<ManagerUpstream>, CodecError> {
        match FrameCodec.decode(src)? {
            Some(frame) => Ok(Some(ManagerUpstream::from_raw(&frame)?)),
            None => Ok(None),
        }
    }
}

impl Encoder<&ManagerDownstream> for ManagerServerCodec {
    type Error = CodecError;

    fn encode(&mut self, item: &ManagerDownstream, dst: &mut BytesMut) -> Result<(), CodecError> {
        FrameCodec.encode(
            RawFrame {
                msg_type: item.msg_type().as_u8(),
                payload: Bytes::from(item.encode_payload()?),
            },
            dst,
        )
    }
}

/// Client codec of a manager connection: decodes downstream and encodes upstream messages.
#[derive(Debug, Clone, Copy, Default)]
pub struct ManagerClientCodec;

impl Decoder for ManagerClientCodec {
    type Item = ManagerDownstream;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<ManagerDownstream>, CodecError> {
        match FrameCodec.decode(src)? {
            Some(frame) => Ok(Some(ManagerDownstream::from_raw(&frame)?)),
            None => Ok(None),
        }
    }
}

impl Encoder<&ManagerUpstream> for ManagerClientCodec {
    type Error = CodecError;

    fn encode(&mut self, item: &ManagerUpstream, dst: &mut BytesMut) -> Result<(), CodecError> {
        FrameCodec.encode(
            RawFrame {
                msg_type: item.msg_type().as_u8(),
                payload: Bytes::from(item.encode_payload()?),
            },
            dst,
        )
    }
}

/// Decode one frame from the front of `buf` as a manager upstream message; `Ok(None)` when more
/// bytes are needed, else the message and the bytes consumed.
pub fn decode_upstream(buf: &[u8]) -> Result<Option<(ManagerUpstream, usize)>, WireError> {
    match decode_frame(buf)? {
        Some((raw, used)) => Ok(Some((ManagerUpstream::from_raw(&raw)?, used))),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::event::SessionRevokedEvent;
    use crate::manager::ops::{Empty, NoParams, Op};
    use crate::manager::{
        Call, Event, EventBody, LoginCredential, LoginRequest, ManagerError, Reply, Secret, StoreUnavailableReason,
        MANAGER_PROTOCOL_VERSION,
    };
    use crate::wire::client::{Downstream, Upstream};

    fn up(msg: ManagerUpstream) {
        let frame = msg.to_frame().unwrap();
        let (raw, used) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(used, frame.len());
        assert_eq!(ManagerUpstream::from_raw(&raw).unwrap(), msg);
    }

    fn down(msg: ManagerDownstream) {
        let frame = msg.to_frame().unwrap();
        let (raw, _) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(ManagerDownstream::from_raw(&raw).unwrap(), msg);
    }

    fn login_json() -> Vec<u8> {
        LoginRequest {
            credential: LoginCredential::Password {
                username: "mgr01".into(),
                password: Secret::new("a-long-password"),
            },
            protocol_version: MANAGER_PROTOCOL_VERSION,
            client_version: None,
        }
        .encode()
        .unwrap()
    }

    #[test]
    fn debug_of_logins_and_requests_hides_their_json() {
        let login = ManagerUpstream::Login(ManagerLogin {
            json: Bytes::from(login_json()),
        });
        let request = ManagerUpstream::Request(ManagerRequest::new(
            5,
            &br#"{"op":"user.create","params":{"password":"another-secret"}}"#[..],
        ));
        let text = format!("{login:?} {request:?}");
        assert!(
            !text.contains("a-long-password") && !text.contains("another-secret"),
            "{text}"
        );
        assert!(text.contains("json_len") && text.contains("request_id: 5"), "{text}");
    }

    #[test]
    fn every_message_round_trips() {
        up(ManagerUpstream::Login(ManagerLogin {
            json: Bytes::from(login_json()),
        }));
        let call = Call::read(Op::StoreStatus(NoParams {})).encode().unwrap();
        up(ManagerUpstream::Request(ManagerRequest::new(u32::MAX, call)));
        up(ManagerUpstream::Heartbeat(Heartbeat { ts_ms: 123 }));
        let err: Reply<Empty> = Reply::err(ManagerError::store_unavailable(
            StoreUnavailableReason::Degraded,
            10_000,
            1,
        ));
        down(ManagerDownstream::LoginResponse(ManagerLoginResponse {
            status: err.status(),
            json: Bytes::from(err.encode().unwrap()),
        }));
        down(ManagerDownstream::Response(ManagerResponse {
            request_id: 7,
            status: 0,
            is_last: true,
            json: Bytes::from_static(br#"{"result":{}}"#),
        }));
        down(ManagerDownstream::Response(ManagerResponse {
            request_id: 7,
            status: 6100,
            is_last: false,
            json: Bytes::from_static(b"{\"err"),
        }));
        let ev = Event {
            seq: 1,
            ts_us: 2,
            body: EventBody::SessionRevoked(SessionRevokedEvent {
                reason: "user_disabled".into(),
            }),
        };
        down(ManagerDownstream::Event(ManagerEvent {
            json: Bytes::from(ev.encode().unwrap()),
        }));
        down(ManagerDownstream::Heartbeat(Heartbeat { ts_ms: 9 }));
    }

    #[test]
    fn layouts_match_the_spec() {
        // 0xB0 = [u32 request_id][u16 status][u8 is_last][JSON]
        let frame = ManagerDownstream::Response(ManagerResponse {
            request_id: 77,
            status: 6100,
            is_last: true,
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 10, 0xb0, 0, 0, 0, 77, 0x17, 0xd4, 1, b'{', b'}']);
        // 0x30 = [u32 request_id][JSON]
        let frame = ManagerUpstream::Request(ManagerRequest::new(5, &b"{}"[..]))
            .to_frame()
            .unwrap();
        assert_eq!(frame, [0, 0, 0, 7, 0x30, 0, 0, 0, 5, b'{', b'}']);
        // 0x82 = [u16 status][JSON]
        let frame = ManagerDownstream::LoginResponse(ManagerLoginResponse {
            status: 0,
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 5, 0x82, 0, 0, b'{', b'}']);
        // 0x02 and 0xB1 are the JSON alone.
        let frame = ManagerUpstream::Login(ManagerLogin {
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 3, 0x02, b'{', b'}']);
        let frame = ManagerDownstream::Event(ManagerEvent {
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 3, 0xb1, b'{', b'}']);
        // Downstream codes are upstream + 0x80.
        assert_eq!(
            ManagerMsgType::Login.as_u8() + 0x80,
            ManagerMsgType::LoginResponse.as_u8()
        );
        assert_eq!(ManagerMsgType::Request.as_u8() + 0x80, ManagerMsgType::Response.as_u8());
        for t in [
            ManagerMsgType::Login,
            ManagerMsgType::Request,
            ManagerMsgType::Heartbeat,
            ManagerMsgType::LoginResponse,
            ManagerMsgType::Response,
            ManagerMsgType::Event,
        ] {
            assert_eq!(ManagerMsgType::from_u8(t.as_u8()), Some(t));
        }
        assert!(is_manager_login(0x02));
        assert!(!is_manager_login(0x01));
    }

    #[test]
    fn manager_and_trading_types_do_not_mix() {
        // A trading login is not a manager message and a manager login is not a trading one.
        let trading = Upstream::Heartbeat(Heartbeat { ts_ms: 1 }).to_frame().unwrap();
        let (raw, _) = decode_frame(&trading).unwrap().unwrap();
        assert!(ManagerUpstream::from_raw(&raw).is_ok(), "heartbeats are shared");
        assert!(matches!(
            ManagerUpstream::decode(0x01, b"x"),
            Err(WireError::UnknownType(0x01))
        ));
        assert!(matches!(
            ManagerUpstream::decode(0x10, b"x"),
            Err(WireError::UnknownType(0x10))
        ));
        assert!(matches!(
            Upstream::decode(0x02, b"{}"),
            Err(WireError::UnknownType(0x02))
        ));
        assert!(matches!(
            Upstream::decode(0x30, b"\0\0\0\x01{}"),
            Err(WireError::UnknownType(0x30))
        ));
        assert!(matches!(
            Downstream::decode(0xb0, b"\0\0\0\x01\0\0\x01{}"),
            Err(WireError::UnknownType(0xb0))
        ));
        assert!(matches!(
            ManagerDownstream::decode(0x30, b"\0\0\0\x01{}"),
            Err(WireError::UnknownType(0x30))
        ));
        assert!(matches!(
            ManagerUpstream::decode(0xb1, b"{}"),
            Err(WireError::UnknownType(0xb1))
        ));
    }

    #[test]
    fn malformed_messages_are_rejected() {
        assert!(ManagerUpstream::decode(0x02, b"").is_err(), "empty login");
        assert!(ManagerUpstream::decode(0x02, b"\xff\xfe").is_err(), "not UTF-8");
        assert!(ManagerUpstream::decode(0x30, b"\0\0\0\0{}").is_err(), "request_id 0");
        assert!(ManagerUpstream::decode(0x30, b"\0\0\0\x01").is_err(), "no JSON");
        assert!(matches!(
            ManagerUpstream::decode(0x7f, &[0; 9]),
            Err(WireError::TrailingBytes(1))
        ));
        assert!(
            ManagerDownstream::decode(0xb0, b"\0\0\0\x01\0\0\x02{}").is_err(),
            "is_last 2"
        );
        assert!(
            ManagerDownstream::decode(0xb0, b"\0\0\0\x01\0\0\x01").is_err(),
            "no JSON"
        );
        assert!(ManagerDownstream::decode(0x82, b"\0").is_err(), "truncated status");
        assert!(ManagerUpstream::Request(ManagerRequest::new(0, &b"{}"[..]))
            .to_frame()
            .is_err());
        assert!(
            ManagerUpstream::Request(ManagerRequest::new(1, vec![b' '; MAX_REQUEST_JSON + 1]))
                .to_frame()
                .is_err()
        );
        assert!(
            ManagerUpstream::Request(ManagerRequest::new(1, vec![b' '; MAX_REQUEST_JSON]))
                .to_frame()
                .is_ok()
        );
        assert!(ManagerDownstream::Event(ManagerEvent { json: Bytes::new() })
            .to_frame()
            .is_err());
    }

    #[test]
    fn long_answers_are_split_and_assembled() {
        // A chunk boundary may fall inside a multi-byte character.
        let mut text = String::from(r#"{"result":{"items":["#);
        while text.len() < 3 * MAX_RESPONSE_CHUNK {
            text.push_str(r#""账户名称","#);
        }
        text.push_str(r#""end"]}}"#);
        let frames = split_response(9, 0, text.as_bytes());
        assert_eq!(frames.len(), 4);
        assert!(frames.iter().all(|f| f.json.len() <= MAX_RESPONSE_CHUNK));
        assert_eq!(frames.iter().filter(|f| f.is_last).count(), 1);
        assert!(frames.last().unwrap().is_last);
        let mut asm = ResponseAssembler::default();
        let mut done = None;
        for f in frames {
            // Every frame fits the frame limit.
            let bytes = ManagerDownstream::Response(f.clone()).to_frame().unwrap();
            assert!(bytes.len() <= MAX_FRAME_LEN + 4);
            let (raw, _) = decode_frame(&bytes).unwrap().unwrap();
            let ManagerDownstream::Response(back) = ManagerDownstream::from_raw(&raw).unwrap() else {
                panic!("not a response")
            };
            done = asm.push(back).unwrap();
        }
        let done = done.unwrap();
        assert_eq!((done.request_id, done.status), (9, 0));
        assert_eq!(done.json, text.as_bytes());
        assert_eq!(asm.pending(), 0);
        // A short answer is one frame.
        let one = split_response(3, 6100, br#"{"error":{}}"#);
        assert_eq!(one.len(), 1);
        assert!(one[0].is_last);
        // A status change or an oversized answer drops the answer.
        let mut asm = ResponseAssembler::new(10);
        assert_eq!(
            asm.push(ManagerResponse {
                request_id: 1,
                status: 0,
                is_last: false,
                json: Bytes::from_static(b"{\"a\"")
            })
            .unwrap(),
            None
        );
        assert!(matches!(
            asm.push(ManagerResponse {
                request_id: 1,
                status: 9000,
                is_last: true,
                json: Bytes::from_static(b"}")
            }),
            Err(AssembleError::StatusChanged { .. })
        ));
        assert_eq!(asm.pending(), 0);
        assert!(matches!(
            asm.push(ManagerResponse {
                request_id: 2,
                status: 0,
                is_last: true,
                json: Bytes::from(vec![b' '; 11])
            }),
            Err(AssembleError::TooLarge { .. })
        ));
        asm.push(ManagerResponse {
            request_id: 3,
            status: 0,
            is_last: false,
            json: Bytes::from_static(b"{"),
        })
        .unwrap();
        asm.clear();
        assert_eq!(asm.pending(), 0);
    }

    #[test]
    fn codecs_split_partial_input() {
        let mut client = ManagerClientCodec;
        let mut server = ManagerServerCodec;
        let call = Call::write("r-1", Op::StoreStatus(NoParams {})).encode().unwrap();
        let msg = ManagerUpstream::Request(ManagerRequest::new(1, call));
        let mut buf = BytesMut::new();
        client.encode(&msg, &mut buf).unwrap();
        let full = buf.clone();
        let mut partial = BytesMut::from(&full[..6]);
        assert!(server.decode(&mut partial).unwrap().is_none());
        partial.extend_from_slice(&full[6..]);
        assert_eq!(server.decode(&mut partial).unwrap(), Some(msg.clone()));
        assert!(partial.is_empty());
        let (back, used) = decode_upstream(&full).unwrap().unwrap();
        assert_eq!((back, used), (msg, full.len()));
        assert_eq!(decode_upstream(&full[..3]).unwrap(), None);
        let reply = ManagerDownstream::Response(ManagerResponse {
            request_id: 1,
            status: 0,
            is_last: true,
            json: Bytes::from_static(br#"{"result":{}}"#),
        });
        let mut buf = BytesMut::new();
        server.encode(&reply, &mut buf).unwrap();
        assert_eq!(client.decode(&mut buf).unwrap(), Some(reply));
    }
}
