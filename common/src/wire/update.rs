//! Update frames: client frame v1 carrying the update protocol between the trading App and
//! kunlun-system's client-update listener (K1 → gateway → K29).
//!
//! The frame is the one of [`super::client`]: `[u32 BE len][u8 msg_type][payload]` with `len` in
//! `1 ..= 65536`. A connection whose first frame is `0x03` is an update connection: the gateway
//! relays it to kunlun-system's client-update listener, and from then on only the message types
//! below are valid on it. No login is needed; the connection only reads releases.
//!
//! | Direction | msg_type | Message | Payload |
//! |---|---|---|---|
//! | Upstream | `0x03` | [`UpdateHello`] | `[JSON Hello]` (first frame, exactly once) |
//! | Upstream | `0x40` | [`UpdateRequest`] | `[u32 request_id][JSON UpdateCall]` |
//! | Both | `0x7F` | [`Heartbeat`] | `[u64 ts_ms]` |
//! | Downstream | `0x83` | [`UpdateHelloResponse`] | `[u16 status][JSON UpdateReply<HelloResult>]` |
//! | Downstream | `0xC0` | [`UpdateResponse`] | `[u32 request_id][u16 status][u8 is_last][JSON chunk]` |
//! | Downstream | `0xC1` | [`UpdateData`] | `[u32 request_id][u64 offset][u8 is_last][bytes]` |
//!
//! - `request_id` (`u32`, non-zero) pairs a request with the frames answering it; the client
//!   chooses it.
//! - `status` is 0 on success, otherwise the error catalog code that the JSON `error.code`
//!   repeats ([`UpdateError`]).
//! - A JSON answer longer than one frame is split like the manager's `0xB0`: chunks of at most
//!   [`MAX_RESPONSE_CHUNK`] bytes under the same `request_id` and `status`, the last with
//!   `is_last = 1` ([`split_response`], [`ResponseAssembler`]).
//! - A `file` request is answered by `0xC1` frames of at most [`MAX_DATA_CHUNK`] bytes, in order,
//!   `offset` counting from the start of the file; the last has `is_last = 1` (a file of zero
//!   bytes, or a request at its end, gets one empty last frame). A failure is one `0xC0` with a
//!   non-zero status, possibly after some `0xC1` frames of the same `request_id`.
//! - `0xC0` frames of a `manifest` request may come between the `0xC1` frames of a `file`
//!   request; a client tells them apart by `request_id`.
//!
//! # JSON
//!
//! ```json
//! Hello        {"protocol_version": 1, "app": "kunlun-trading-app", "platform": "windows",
//!               "target": "x86_64-pc-windows-msvc", "version": "0.0.1", "build": "cc1f5bc", "lang": "zh-CN"}
//! HelloResult  {"result": {"server_time_ms": 1793846400000, "current": "0.0.1",
//!               "latest": {"version": "0.0.2", "published_at": "2026-11-20T08:00:00Z",
//!                          "notes": {"en": "…", "zh-CN": "…"}, "files": 12, "total_bytes": 10485760,
//!                          "manifest_sha256": "<64 hex>", "signed": true},
//!               "update_available": true}}
//! UpdateCall   {"op": "manifest", "version": "0.0.2"}
//!              {"op": "file", "version": "0.0.2", "path": "kunlun-trading-app.exe", "offset": 0}
//! manifest     {"result": {"manifest": "<update-manifest.json as a JSON string>", "signature": "<.minisig text or null>"}}
//! error        {"error": {"code": 6001, "slug": "rate_limited", "retriable": true,
//!               "reason": "downloads_busy", "retry_after_ms": 5000, "message": "…"}}
//! ```
//!
//! The manifest and its signature travel as their raw text, so the signature is verified against
//! exactly the bytes that were signed.

use std::collections::HashMap;
use std::fmt;

use bytes::{Bytes, BytesMut};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio_util::codec::{Decoder, Encoder};

use super::client::{decode_frame, encode_frame, CodecError, FrameCodec, Heartbeat, RawFrame, MAX_FRAME_LEN};
use super::codec::{Reader, WireError, WriteExt};
use crate::client_update::{is_valid_app_name, is_valid_platform, AppVersion, ReleaseNotes};
use crate::error::RejectCode;
use crate::error_catalog::{is_retriable, lookup};

/// Version of the update protocol this build speaks; a Hello with another one is refused (4005
/// `unsupported_protocol`).
pub const UPDATE_PROTOCOL_VERSION: u32 = 1;
/// Header of a `0xC0` payload: `request_id`, `status`, `is_last`.
pub const RESPONSE_HEADER_LEN: usize = 4 + 2 + 1;
/// Most JSON bytes in one `0xC0` frame.
pub const MAX_RESPONSE_CHUNK: usize = MAX_FRAME_LEN - 1 - RESPONSE_HEADER_LEN;
/// Header of a `0xC1` payload: `request_id`, `offset`, `is_last`.
pub const DATA_HEADER_LEN: usize = 4 + 8 + 1;
/// Most file bytes in one `0xC1` frame (65 522), so the frame stays within the client frame limit.
pub const MAX_DATA_CHUNK: usize = MAX_FRAME_LEN - 1 - DATA_HEADER_LEN;
/// Most JSON bytes in one `0x03` frame.
pub const MAX_HELLO_JSON: usize = MAX_FRAME_LEN - 1;
/// Most JSON bytes in one `0x40` frame.
pub const MAX_REQUEST_JSON: usize = MAX_FRAME_LEN - 1 - 4;
/// Default upper bound of one assembled `0xC0` answer: a manifest of the largest size
/// ([`crate::client_update::MAX_MANIFEST_BYTES`]) escaped into a JSON string, and its signature.
pub const MAX_ASSEMBLED_RESPONSE: usize = 8 * 1024 * 1024;

/// `reason` of a Hello the gateway refuses because it does not relay update connections (4004).
pub const REASON_NOT_SERVED: &str = "not_served";
/// `reason` of a Hello the gateway refuses because kunlun-system could not be reached (6003).
pub const REASON_SYSTEM_UNAVAILABLE: &str = "system_unavailable";
/// `reason` of a Hello whose `protocol_version` this server does not speak (4005).
pub const REASON_UNSUPPORTED_PROTOCOL: &str = "unsupported_protocol";
/// `reason` of a Hello naming an application the server has no releases of (4005).
pub const REASON_UNKNOWN_APP: &str = "unknown_app";
/// `reason` of a request whose `op` this server does not know (4004).
pub const REASON_UNKNOWN_OP: &str = "unknown_op";
/// `reason` of a request for a version the server does not offer on the Hello's platform (4005).
pub const REASON_UNKNOWN_VERSION: &str = "unknown_version";
/// `reason` of a `file` request whose path is not a file of the version's manifest (4005).
pub const REASON_UNKNOWN_PATH: &str = "unknown_path";
/// `reason` of a `file` request whose offset is beyond the end of the file (4005).
pub const REASON_BAD_OFFSET: &str = "bad_offset";
/// `reason` of a `file` request refused because every download slot of the server is taken
/// (6001, with `retry_after_ms`).
pub const REASON_DOWNLOADS_BUSY: &str = "downloads_busy";
/// `reason` of a `file` request sent while another one of the connection is still streaming (6001).
pub const REASON_FILE_IN_FLIGHT: &str = "file_in_flight";
/// `reason` of a Hello or request the server cannot answer because its release catalog cannot be
/// read (6000).
pub const REASON_CATALOG_UNAVAILABLE: &str = "catalog_unavailable";
/// `reason` of a `file` request whose file changed on the server after the catalog checked it (9000).
pub const REASON_FILE_CHANGED: &str = "file_changed";
/// `reason` of a `file` request that failed reading the file (9000).
pub const REASON_READ_FAILED: &str = "read_failed";

/// Message types of an update connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UpdateMsgType {
    /// Hello, the first frame of an update connection
    Hello = 0x03,
    /// Request
    Request = 0x40,
    /// Heartbeat (both directions)
    Heartbeat = 0x7f,
    /// Answer to the Hello
    HelloResponse = 0x83,
    /// JSON answer (one or more frames per request)
    Response = 0xc0,
    /// File data (one or more frames per `file` request)
    Data = 0xc1,
}

impl UpdateMsgType {
    /// Restore from the wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0x03 => UpdateMsgType::Hello,
            0x40 => UpdateMsgType::Request,
            0x7f => UpdateMsgType::Heartbeat,
            0x83 => UpdateMsgType::HelloResponse,
            0xc0 => UpdateMsgType::Response,
            0xc1 => UpdateMsgType::Data,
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

/// Whether a connection whose first frame has this `msg_type` is an update connection.
pub const fn is_update_hello(msg_type: u8) -> bool {
    msg_type == UpdateMsgType::Hello as u8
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

fn is_last_flag(r: &mut Reader<'_>) -> Result<bool, WireError> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(WireError::invalid("is_last", format!("{other} is not 0 or 1"))),
    }
}

/// `0x03`: the Hello (JSON [`Hello`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateHello {
    /// UTF-8 JSON.
    pub json: Bytes,
}

/// `0x40`: one request (JSON [`UpdateCall`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRequest {
    /// Correlation number on the connection; non-zero.
    pub request_id: u32,
    /// UTF-8 JSON.
    pub json: Bytes,
}

impl UpdateRequest {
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
        if self.json.is_empty() {
            return Err(WireError::invalid("json", "JSON body must not be empty"));
        }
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

/// `0x83`: the answer to the Hello (JSON [`UpdateReply`] of [`HelloResult`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateHelloResponse {
    /// 0 when the Hello was accepted, otherwise the error code.
    pub status: u16,
    /// UTF-8 JSON.
    pub json: Bytes,
}

/// `0xC0`: one frame of the JSON answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateResponse {
    /// The request's correlation number.
    pub request_id: u32,
    /// 0 on success, otherwise the error code; the same on every frame of one answer.
    pub status: u16,
    /// Whether this is the last frame of the answer.
    pub is_last: bool,
    /// A chunk of the UTF-8 JSON of [`UpdateReply`].
    pub json: Bytes,
}

/// `0xC1`: one piece of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateData {
    /// The `file` request's correlation number.
    pub request_id: u32,
    /// Position of the first byte of `data` in the file.
    pub offset: u64,
    /// Whether this is the last piece (it ends at the end of the file).
    pub is_last: bool,
    /// At most [`MAX_DATA_CHUNK`] bytes; empty only in a last piece.
    pub data: Bytes,
}

/// A message from the App.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateUpstream {
    /// Hello.
    Hello(UpdateHello),
    /// Request.
    Request(UpdateRequest),
    /// Heartbeat.
    Heartbeat(Heartbeat),
}

impl UpdateUpstream {
    /// Message type.
    pub fn msg_type(&self) -> UpdateMsgType {
        match self {
            UpdateUpstream::Hello(_) => UpdateMsgType::Hello,
            UpdateUpstream::Request(_) => UpdateMsgType::Request,
            UpdateUpstream::Heartbeat(_) => UpdateMsgType::Heartbeat,
        }
    }

    /// Encode only the payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(64);
        match self {
            UpdateUpstream::Hello(m) => {
                if m.json.is_empty() {
                    return Err(WireError::invalid("json", "JSON body must not be empty"));
                }
                out.extend_from_slice(&m.json);
            }
            UpdateUpstream::Request(m) => {
                m.validate()?;
                out.put_u32(m.request_id);
                out.extend_from_slice(&m.json);
            }
            UpdateUpstream::Heartbeat(h) => out.put_u64(h.ts_ms),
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
        let msg = match UpdateMsgType::from_u8(msg_type) {
            Some(UpdateMsgType::Hello) => UpdateUpstream::Hello(UpdateHello {
                json: json_body(&mut r, "json")?,
            }),
            Some(UpdateMsgType::Request) => {
                let request_id = r.u32()?;
                check_request_id(request_id)?;
                UpdateUpstream::Request(UpdateRequest {
                    request_id,
                    json: json_body(&mut r, "json")?,
                })
            }
            Some(UpdateMsgType::Heartbeat) => UpdateUpstream::Heartbeat(Heartbeat { ts_ms: r.u64()? }),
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
pub enum UpdateDownstream {
    /// Answer to the Hello.
    HelloResponse(UpdateHelloResponse),
    /// JSON answer frame.
    Response(UpdateResponse),
    /// File data frame.
    Data(UpdateData),
    /// Heartbeat.
    Heartbeat(Heartbeat),
}

impl UpdateDownstream {
    /// Message type.
    pub fn msg_type(&self) -> UpdateMsgType {
        match self {
            UpdateDownstream::HelloResponse(_) => UpdateMsgType::HelloResponse,
            UpdateDownstream::Response(_) => UpdateMsgType::Response,
            UpdateDownstream::Data(_) => UpdateMsgType::Data,
            UpdateDownstream::Heartbeat(_) => UpdateMsgType::Heartbeat,
        }
    }

    /// Encode only the payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let non_empty = |json: &Bytes| {
            if json.is_empty() {
                Err(WireError::invalid("json", "JSON body must not be empty"))
            } else {
                Ok(())
            }
        };
        let mut out = Vec::with_capacity(64);
        match self {
            UpdateDownstream::HelloResponse(m) => {
                non_empty(&m.json)?;
                out.put_u16(m.status);
                out.extend_from_slice(&m.json);
            }
            UpdateDownstream::Response(m) => {
                check_request_id(m.request_id)?;
                non_empty(&m.json)?;
                out.put_u32(m.request_id);
                out.put_u16(m.status);
                out.put_u8(u8::from(m.is_last));
                out.extend_from_slice(&m.json);
            }
            UpdateDownstream::Data(m) => {
                check_request_id(m.request_id)?;
                if m.data.len() > MAX_DATA_CHUNK {
                    return Err(WireError::TooLong {
                        field: "data",
                        max: MAX_DATA_CHUNK,
                        actual: m.data.len(),
                    });
                }
                if m.data.is_empty() && !m.is_last {
                    return Err(WireError::invalid("data", "only the last piece may be empty"));
                }
                out.reserve(DATA_HEADER_LEN + m.data.len());
                out.put_u32(m.request_id);
                out.put_u64(m.offset);
                out.put_u8(u8::from(m.is_last));
                out.extend_from_slice(&m.data);
            }
            UpdateDownstream::Heartbeat(h) => out.put_u64(h.ts_ms),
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
        let msg = match UpdateMsgType::from_u8(msg_type) {
            Some(UpdateMsgType::HelloResponse) => {
                let status = r.u16()?;
                UpdateDownstream::HelloResponse(UpdateHelloResponse {
                    status,
                    json: json_body(&mut r, "json")?,
                })
            }
            Some(UpdateMsgType::Response) => {
                let request_id = r.u32()?;
                check_request_id(request_id)?;
                let status = r.u16()?;
                let is_last = is_last_flag(&mut r)?;
                // A chunk need not be valid UTF-8 on its own: a cut may fall inside a character.
                let json = Bytes::copy_from_slice(r.rest());
                if json.is_empty() {
                    return Err(WireError::invalid("json", "JSON body must not be empty"));
                }
                UpdateDownstream::Response(UpdateResponse {
                    request_id,
                    status,
                    is_last,
                    json,
                })
            }
            Some(UpdateMsgType::Data) => {
                let request_id = r.u32()?;
                check_request_id(request_id)?;
                let offset = r.u64()?;
                let is_last = is_last_flag(&mut r)?;
                let data = Bytes::copy_from_slice(r.rest());
                if data.is_empty() && !is_last {
                    return Err(WireError::invalid("data", "only the last piece may be empty"));
                }
                UpdateDownstream::Data(UpdateData {
                    request_id,
                    offset,
                    is_last,
                    data,
                })
            }
            Some(UpdateMsgType::Heartbeat) => UpdateDownstream::Heartbeat(Heartbeat { ts_ms: r.u64()? }),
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

/// The frames of one JSON answer: `json` cut into chunks of at most [`MAX_RESPONSE_CHUNK`]
/// bytes, the last with `is_last` set. An answer always has JSON; an empty `json` gives no frames.
pub fn split_response(request_id: u32, status: u16, json: &[u8]) -> Vec<UpdateResponse> {
    let chunks: Vec<&[u8]> = json.chunks(MAX_RESPONSE_CHUNK).collect();
    let n = chunks.len();
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, c)| UpdateResponse {
            request_id,
            status,
            is_last: i + 1 == n,
            json: Bytes::copy_from_slice(c),
        })
        .collect()
}

/// A complete JSON answer.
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

/// Puts multi-frame JSON answers together, per `request_id`.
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
    pub fn push(&mut self, frame: UpdateResponse) -> Result<Option<AssembledResponse>, AssembleError> {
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

/// Server codec of an update connection: decodes upstream and encodes downstream messages.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdateServerCodec;

impl Decoder for UpdateServerCodec {
    type Item = UpdateUpstream;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<UpdateUpstream>, CodecError> {
        match FrameCodec.decode(src)? {
            Some(frame) => Ok(Some(UpdateUpstream::from_raw(&frame)?)),
            None => Ok(None),
        }
    }
}

impl Encoder<&UpdateDownstream> for UpdateServerCodec {
    type Error = CodecError;

    fn encode(&mut self, item: &UpdateDownstream, dst: &mut BytesMut) -> Result<(), CodecError> {
        FrameCodec.encode(
            RawFrame {
                msg_type: item.msg_type().as_u8(),
                payload: Bytes::from(item.encode_payload()?),
            },
            dst,
        )
    }
}

/// Client codec of an update connection: decodes downstream and encodes upstream messages.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdateClientCodec;

impl Decoder for UpdateClientCodec {
    type Item = UpdateDownstream;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<UpdateDownstream>, CodecError> {
        match FrameCodec.decode(src)? {
            Some(frame) => Ok(Some(UpdateDownstream::from_raw(&frame)?)),
            None => Ok(None),
        }
    }
}

impl Encoder<&UpdateUpstream> for UpdateClientCodec {
    type Error = CodecError;

    fn encode(&mut self, item: &UpdateUpstream, dst: &mut BytesMut) -> Result<(), CodecError> {
        FrameCodec.encode(
            RawFrame {
                msg_type: item.msg_type().as_u8(),
                payload: Bytes::from(item.encode_payload()?),
            },
            dst,
        )
    }
}

/// Decode one frame from the front of `buf` as an update upstream message; `Ok(None)` when more
/// bytes are needed, else the message and the bytes consumed.
pub fn decode_upstream(buf: &[u8]) -> Result<Option<(UpdateUpstream, usize)>, WireError> {
    match decode_frame(buf)? {
        Some((raw, used)) => Ok(Some((UpdateUpstream::from_raw(&raw)?, used))),
        None => Ok(None),
    }
}

/// Decode one frame from the front of `buf` as an update downstream message; `Ok(None)` when
/// more bytes are needed, else the message and the bytes consumed.
pub fn decode_downstream(buf: &[u8]) -> Result<Option<(UpdateDownstream, usize)>, WireError> {
    match decode_frame(buf)? {
        Some((raw, used)) => Ok(Some((UpdateDownstream::from_raw(&raw)?, used))),
        None => Ok(None),
    }
}

// ============================================================================
// JSON
// ============================================================================

/// The error JSON of a refused Hello or request (the `error` member of [`UpdateReply`]).
///
/// Every field is always present (`null` when it does not apply). `slug` and `retriable` come
/// from the error catalog ([`crate::error_catalog`]); a client retries only codes the catalog
/// marks retriable, waiting at least `retry_after_ms` when it is given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateError {
    /// Error catalog code; equals the frame's `status`.
    pub code: u32,
    /// Catalog slug.
    pub slug: String,
    /// Whether the catalog marks the code retriable.
    pub retriable: bool,
    /// Finer reason, one of the `REASON_*` constants of this module, or `null`.
    #[serde(default)]
    pub reason: Option<String>,
    /// Shortest wait the server suggests before a retry.
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    /// English description; a client shows its own text for known codes and reasons.
    #[serde(default)]
    pub message: String,
}

impl UpdateError {
    /// Error of a catalog `code`: `slug` and `retriable` come from the catalog (an unknown code
    /// gets `unknown_error` and is not retriable).
    pub fn from_code(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            slug: lookup(code).map_or("unknown_error", |e| e.slug).to_string(),
            retriable: is_retriable(code),
            reason: None,
            retry_after_ms: None,
            message: message.into(),
        }
    }

    /// Error of a rejection code.
    pub fn new(code: RejectCode, message: impl Into<String>) -> Self {
        Self::from_code(code.code(), message)
    }

    /// E4004 `unsupported_message`.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(RejectCode::UnsupportedMessage, message)
    }

    /// E4005 `invalid_field`.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(RejectCode::InvalidField, message)
    }

    /// E6000 `service_not_ready`.
    pub fn not_ready(message: impl Into<String>) -> Self {
        Self::new(RejectCode::ServiceNotReady, message)
    }

    /// E6001 `rate_limited`.
    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(RejectCode::RateLimited, message)
    }

    /// E6003 `downstream_unavailable`.
    pub fn downstream_unavailable(message: impl Into<String>) -> Self {
        Self::new(RejectCode::DownstreamUnavailable, message)
    }

    /// E9000 `internal_error`.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(RejectCode::Internal, message)
    }

    /// Sets `reason`.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Sets `retry_after_ms`.
    pub fn with_retry_after_ms(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }

    /// Status value of the frame header; codes above `u16::MAX` (none exist) map to 9000.
    pub fn status(&self) -> u16 {
        u16::try_from(self.code).unwrap_or(9000)
    }

    /// Whether `reason` is `reason`.
    pub fn has_reason(&self, reason: &str) -> bool {
        self.reason.as_deref() == Some(reason)
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "E{:04} {}", self.code, self.slug)?;
        if let Some(r) = &self.reason {
            write!(f, " ({r})")?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for UpdateError {}

/// The JSON of a `0x83` or `0xC0` answer: `{"result": …}` on success, `{"error": …}` on failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReply<T> {
    /// The result (success).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    /// The error (failure).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<UpdateError>,
}

impl<T> UpdateReply<T> {
    /// A success.
    pub fn ok(result: T) -> Self {
        Self {
            result: Some(result),
            error: None,
        }
    }

    /// A failure.
    pub fn err(error: UpdateError) -> Self {
        Self {
            result: None,
            error: Some(error),
        }
    }

    /// Status of the frame header: 0 or the error code.
    pub fn status(&self) -> u16 {
        self.error.as_ref().map_or(0, UpdateError::status)
    }

    /// The result, or the error.
    pub fn into_result(self) -> Result<T, UpdateError> {
        match (self.result, self.error) {
            (_, Some(e)) => Err(e),
            (Some(r), None) => Ok(r),
            (None, None) => Err(UpdateError::internal("the answer carries neither result nor error")),
        }
    }
}

impl<T: Serialize> UpdateReply<T> {
    /// JSON text.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }
}

impl<T: DeserializeOwned> UpdateReply<T> {
    /// Decode JSON text and check that exactly one of `result` and `error` is present.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let reply: Self = serde_json::from_slice(bytes).map_err(|e| format!("answer is not an update reply: {e}"))?;
        if reply.result.is_some() == reply.error.is_some() {
            return Err("an answer carries exactly one of result and error".into());
        }
        Ok(reply)
    }
}

/// The JSON text of an error answer; it cannot fail to encode.
pub fn error_json(error: &UpdateError) -> Vec<u8> {
    UpdateReply::<()>::err(error.clone())
        .encode()
        .unwrap_or_else(|_| br#"{"error":{"code":9000,"slug":"internal_error","retriable":false,"reason":null,"retry_after_ms":null,"message":"cannot encode the answer"}}"#.to_vec())
}

/// A `0x83` refusing the Hello with `error`.
pub fn hello_refusal(error: &UpdateError) -> UpdateDownstream {
    UpdateDownstream::HelloResponse(UpdateHelloResponse {
        status: error.status(),
        json: Bytes::from(error_json(error)),
    })
}

/// Longest `build` of a Hello.
pub const MAX_BUILD_CHARS: usize = 64;
/// Longest `lang` of a Hello.
pub const MAX_LANG_CHARS: usize = 16;

/// The first frame's JSON: who asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// [`UPDATE_PROTOCOL_VERSION`].
    pub protocol_version: u32,
    /// Application, `kunlun-trading-app` ([`crate::client_update::TRADING_APP_NAME`]).
    pub app: String,
    /// Platform directory of its releases: `windows`, `macos` (equal to `std::env::consts::OS`).
    pub platform: String,
    /// Rust target triple the running executable was built for.
    pub target: String,
    /// Version of the running App.
    pub version: AppVersion,
    /// Build note for the server's log (short commit hash); informational only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Interface language (`en`, `zh-CN`); informational only, the answer carries every
    /// language of the release notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

/// `protocol_version` alone, read before the rest so a newer Hello is refused as such rather than
/// as a malformed one.
#[derive(Deserialize)]
struct ProtocolProbe {
    protocol_version: u64,
}

fn is_valid_target(target: &str) -> bool {
    (1..=64).contains(&target.len())
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

impl Hello {
    /// A Hello of this protocol version.
    pub fn new(
        app: impl Into<String>,
        platform: impl Into<String>,
        target: impl Into<String>,
        version: AppVersion,
    ) -> Self {
        Self {
            protocol_version: UPDATE_PROTOCOL_VERSION,
            app: app.into(),
            platform: platform.into(),
            target: target.into(),
            version,
            build: None,
            lang: None,
        }
    }

    /// JSON text.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode and check a Hello: `protocol_version` first (another one is E4005
    /// `unsupported_protocol`), then every field (E4005). Unknown fields are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, UpdateError> {
        let probe: ProtocolProbe = serde_json::from_slice(bytes)
            .map_err(|e| UpdateError::invalid(format!("the hello is not valid JSON with a protocol_version: {e}")))?;
        if probe.protocol_version != u64::from(UPDATE_PROTOCOL_VERSION) {
            return Err(UpdateError::invalid(format!(
                "protocol_version {} is not supported; this server speaks {UPDATE_PROTOCOL_VERSION}",
                probe.protocol_version
            ))
            .with_reason(REASON_UNSUPPORTED_PROTOCOL));
        }
        let hello: Self =
            serde_json::from_slice(bytes).map_err(|e| UpdateError::invalid(format!("the hello is not valid: {e}")))?;
        hello.validate()?;
        Ok(hello)
    }

    /// Check every field (the protocol version included).
    pub fn validate(&self) -> Result<(), UpdateError> {
        if self.protocol_version != UPDATE_PROTOCOL_VERSION {
            return Err(
                UpdateError::invalid(format!("protocol_version {} is not supported", self.protocol_version))
                    .with_reason(REASON_UNSUPPORTED_PROTOCOL),
            );
        }
        if !is_valid_app_name(&self.app) {
            return Err(UpdateError::invalid("app must be 1-64 of a-z 0-9 -"));
        }
        if !is_valid_platform(&self.platform) {
            return Err(UpdateError::invalid("platform must be 1-32 of a-z 0-9 -"));
        }
        if !is_valid_target(&self.target) {
            return Err(UpdateError::invalid(
                "target must be a Rust target triple (1-64 of A-Z a-z 0-9 _ . -)",
            ));
        }
        if let Some(build) = &self.build {
            if build.len() > MAX_BUILD_CHARS || !build.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(UpdateError::invalid(format!(
                    "build must be at most {MAX_BUILD_CHARS} printable ASCII characters without spaces"
                )));
            }
        }
        if let Some(lang) = &self.lang {
            if lang.is_empty()
                || lang.len() > MAX_LANG_CHARS
                || !lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err(UpdateError::invalid(format!(
                    "lang must be 1-{MAX_LANG_CHARS} of A-Z a-z 0-9 -"
                )));
            }
        }
        Ok(())
    }
}

/// The newest release the server offers to the Hello's platform and target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseSummary {
    /// Its version.
    pub version: AppVersion,
    /// Packing time (RFC 3339) from its manifest.
    pub published_at: String,
    /// Release notes from its manifest; `null` when it has none.
    #[serde(default)]
    pub notes: Option<ReleaseNotes>,
    /// Number of files of the manifest.
    pub files: u32,
    /// Summed size of the files.
    pub total_bytes: u64,
    /// SHA-256 (64 lowercase hex) of the raw `update-manifest.json` the `manifest` request returns.
    pub manifest_sha256: String,
    /// Whether the version directory holds a signature file (the App always verifies it).
    pub signed: bool,
}

/// The successful answer to a Hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    /// The server's clock (Unix milliseconds).
    pub server_time_ms: u64,
    /// The Hello's `version`.
    pub current: AppVersion,
    /// The newest release for the Hello's platform whose `targets` hold the Hello's target;
    /// `null` when there is none.
    pub latest: Option<ReleaseSummary>,
    /// Whether `latest` is newer than `current` (an older release is never offered).
    pub update_available: bool,
}

/// One request (`0x40`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UpdateCall {
    /// The raw manifest and signature of `version` (answered by `0xC0`, [`ManifestReply`]).
    Manifest {
        /// A version of the Hello's platform.
        version: AppVersion,
    },
    /// The bytes of one file of `version` from `offset` on (answered by `0xC1` frames).
    File {
        /// A version of the Hello's platform.
        version: AppVersion,
        /// A `path` of that version's manifest, byte for byte.
        path: String,
        /// First byte wanted; at most the file's size (equal to it gives one empty last piece).
        #[serde(default)]
        offset: u64,
    },
}

/// `op` alone, read first so an unknown operation is told apart from a malformed one.
#[derive(Deserialize)]
struct OpProbe {
    op: String,
}

impl UpdateCall {
    /// Every `op` this build knows.
    pub const OPS: [&'static str; 2] = ["manifest", "file"];

    /// Name of the operation.
    pub fn op(&self) -> &'static str {
        match self {
            UpdateCall::Manifest { .. } => "manifest",
            UpdateCall::File { .. } => "file",
        }
    }

    /// The version asked for.
    pub fn version(&self) -> AppVersion {
        match self {
            UpdateCall::Manifest { version } | UpdateCall::File { version, .. } => *version,
        }
    }

    /// JSON text.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode a request: an unknown `op` is E4004 `unknown_op`, anything else malformed E4005.
    /// Unknown fields are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, UpdateError> {
        let probe: OpProbe = serde_json::from_slice(bytes)
            .map_err(|e| UpdateError::invalid(format!("the request is not valid JSON with an op: {e}")))?;
        if !Self::OPS.contains(&probe.op.as_str()) {
            let shown: String = probe.op.chars().take(32).collect();
            return Err(UpdateError::unsupported(format!("unknown op {shown:?}")).with_reason(REASON_UNKNOWN_OP));
        }
        serde_json::from_slice(bytes)
            .map_err(|e| UpdateError::invalid(format!("the {} request is not valid: {e}", probe.op)))
    }
}

/// The successful answer to a `manifest` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestReply {
    /// `update-manifest.json` exactly as stored (its bytes are `manifest.as_bytes()`).
    pub manifest: String,
    /// `update-manifest.json.minisig` exactly as stored; `null` when the version has none.
    #[serde(default)]
    pub signature: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::client::{Downstream, Upstream};
    use crate::wire::manager::{ManagerDownstream, ManagerUpstream};

    fn up(msg: UpdateUpstream) {
        let frame = msg.to_frame().unwrap();
        let (raw, used) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(used, frame.len());
        assert_eq!(UpdateUpstream::from_raw(&raw).unwrap(), msg);
        assert_eq!(decode_upstream(&frame).unwrap(), Some((msg, frame.len())));
    }

    fn down(msg: UpdateDownstream) {
        let frame = msg.to_frame().unwrap();
        let (raw, _) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(UpdateDownstream::from_raw(&raw).unwrap(), msg);
        assert_eq!(decode_downstream(&frame).unwrap(), Some((msg, frame.len())));
    }

    fn hello() -> Hello {
        Hello::new(
            "kunlun-trading-app",
            "windows",
            "x86_64-pc-windows-msvc",
            AppVersion::new(0, 0, 1),
        )
    }

    #[test]
    fn every_message_round_trips() {
        up(UpdateUpstream::Hello(UpdateHello {
            json: Bytes::from(hello().encode().unwrap()),
        }));
        let call = UpdateCall::Manifest {
            version: AppVersion::new(0, 0, 2),
        }
        .encode()
        .unwrap();
        up(UpdateUpstream::Request(UpdateRequest::new(u32::MAX, call)));
        up(UpdateUpstream::Heartbeat(Heartbeat { ts_ms: 123 }));
        down(hello_refusal(
            &UpdateError::downstream_unavailable("down").with_reason(REASON_SYSTEM_UNAVAILABLE),
        ));
        down(UpdateDownstream::Response(UpdateResponse {
            request_id: 7,
            status: 0,
            is_last: true,
            json: Bytes::from_static(br#"{"result":{}}"#),
        }));
        down(UpdateDownstream::Response(UpdateResponse {
            request_id: 7,
            status: 4005,
            is_last: false,
            json: Bytes::from_static(b"{\"err"),
        }));
        down(UpdateDownstream::Data(UpdateData {
            request_id: 3,
            offset: 1 << 40,
            is_last: false,
            data: Bytes::from(vec![9u8; MAX_DATA_CHUNK]),
        }));
        down(UpdateDownstream::Data(UpdateData {
            request_id: 3,
            offset: 5,
            is_last: true,
            data: Bytes::new(),
        }));
        down(UpdateDownstream::Heartbeat(Heartbeat { ts_ms: 9 }));
    }

    #[test]
    fn layouts_match_the_spec() {
        // 0xC0 = [u32 request_id][u16 status][u8 is_last][JSON]
        let frame = UpdateDownstream::Response(UpdateResponse {
            request_id: 77,
            status: 6001,
            is_last: true,
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 10, 0xc0, 0, 0, 0, 77, 0x17, 0x71, 1, b'{', b'}']);
        // 0xC1 = [u32 request_id][u64 offset][u8 is_last][bytes]
        let frame = UpdateDownstream::Data(UpdateData {
            request_id: 2,
            offset: 0x0102,
            is_last: false,
            data: Bytes::from_static(b"ab"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(
            frame,
            [0, 0, 0, 16, 0xc1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 1, 2, 0, b'a', b'b']
        );
        // 0x40 = [u32 request_id][JSON]
        let frame = UpdateUpstream::Request(UpdateRequest::new(5, &b"{}"[..]))
            .to_frame()
            .unwrap();
        assert_eq!(frame, [0, 0, 0, 7, 0x40, 0, 0, 0, 5, b'{', b'}']);
        // 0x83 = [u16 status][JSON]
        let frame = UpdateDownstream::HelloResponse(UpdateHelloResponse {
            status: 0,
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 5, 0x83, 0, 0, b'{', b'}']);
        // 0x03 is the JSON alone.
        let frame = UpdateUpstream::Hello(UpdateHello {
            json: Bytes::from_static(b"{}"),
        })
        .to_frame()
        .unwrap();
        assert_eq!(frame, [0, 0, 0, 3, 0x03, b'{', b'}']);
        // Downstream codes are upstream + 0x80.
        assert_eq!(
            UpdateMsgType::Hello.as_u8() + 0x80,
            UpdateMsgType::HelloResponse.as_u8()
        );
        assert_eq!(UpdateMsgType::Request.as_u8() + 0x80, UpdateMsgType::Response.as_u8());
        for t in [
            UpdateMsgType::Hello,
            UpdateMsgType::Request,
            UpdateMsgType::Heartbeat,
            UpdateMsgType::HelloResponse,
            UpdateMsgType::Response,
            UpdateMsgType::Data,
        ] {
            assert_eq!(UpdateMsgType::from_u8(t.as_u8()), Some(t));
        }
        assert!(is_update_hello(0x03));
        assert!(!is_update_hello(0x01) && !is_update_hello(0x02));
    }

    #[test]
    fn limits_follow_the_frame_limit() {
        assert_eq!(MAX_DATA_CHUNK, 65_522);
        assert_eq!(MAX_RESPONSE_CHUNK, 65_528);
        // The largest data frame is exactly the largest frame.
        let biggest = UpdateDownstream::Data(UpdateData {
            request_id: 1,
            offset: u64::MAX,
            is_last: true,
            data: Bytes::from(vec![0u8; MAX_DATA_CHUNK]),
        })
        .to_frame()
        .unwrap();
        assert_eq!(biggest.len(), 4 + MAX_FRAME_LEN);
        let too_big = UpdateDownstream::Data(UpdateData {
            request_id: 1,
            offset: 0,
            is_last: true,
            data: Bytes::from(vec![0u8; MAX_DATA_CHUNK + 1]),
        });
        assert!(matches!(
            too_big.to_frame(),
            Err(WireError::TooLong { field: "data", .. })
        ));
        let biggest = UpdateDownstream::Response(UpdateResponse {
            request_id: 1,
            status: 0,
            is_last: true,
            json: Bytes::from(vec![b' '; MAX_RESPONSE_CHUNK]),
        })
        .to_frame()
        .unwrap();
        assert_eq!(biggest.len(), 4 + MAX_FRAME_LEN);
        assert!(
            UpdateUpstream::Request(UpdateRequest::new(1, vec![b' '; MAX_REQUEST_JSON + 1]))
                .to_frame()
                .is_err()
        );
        assert!(
            UpdateUpstream::Request(UpdateRequest::new(1, vec![b' '; MAX_REQUEST_JSON]))
                .to_frame()
                .is_ok()
        );
        assert!(UpdateUpstream::Hello(UpdateHello {
            json: Bytes::from(vec![b' '; MAX_HELLO_JSON])
        })
        .to_frame()
        .is_ok());
        assert!(UpdateUpstream::Hello(UpdateHello {
            json: Bytes::from(vec![b' '; MAX_HELLO_JSON + 1])
        })
        .to_frame()
        .is_err());
    }

    #[test]
    fn update_manager_and_trading_types_do_not_mix() {
        assert!(matches!(
            UpdateUpstream::decode(0x01, b"x"),
            Err(WireError::UnknownType(0x01))
        ));
        assert!(matches!(
            UpdateUpstream::decode(0x02, b"{}"),
            Err(WireError::UnknownType(0x02))
        ));
        assert!(matches!(
            UpdateUpstream::decode(0x30, b"\0\0\0\x01{}"),
            Err(WireError::UnknownType(0x30))
        ));
        assert!(matches!(
            UpdateUpstream::decode(0xc0, b"\0\0\0\x01\0\0\x01{}"),
            Err(WireError::UnknownType(0xc0))
        ));
        assert!(matches!(
            UpdateDownstream::decode(0x40, b"\0\0\0\x01{}"),
            Err(WireError::UnknownType(0x40))
        ));
        assert!(matches!(
            UpdateDownstream::decode(0xb0, b"\0\0\0\x01\0\0\x01{}"),
            Err(WireError::UnknownType(0xb0))
        ));
        assert!(matches!(
            ManagerUpstream::decode(0x03, b"{}"),
            Err(WireError::UnknownType(0x03))
        ));
        assert!(matches!(
            ManagerDownstream::decode(0xc0, b"\0\0\0\x01\0\0\x01{}"),
            Err(WireError::UnknownType(0xc0))
        ));
        assert!(matches!(
            Upstream::decode(0x03, b"{}"),
            Err(WireError::UnknownType(0x03))
        ));
        assert!(matches!(
            Upstream::decode(0x40, b"\0\0\0\x01{}"),
            Err(WireError::UnknownType(0x40))
        ));
        assert!(matches!(
            Downstream::decode(0xc1, b"\0\0\0\x01\0\0\0\0\0\0\0\0\x01"),
            Err(WireError::UnknownType(0xc1))
        ));
        // Heartbeats are shared.
        assert!(UpdateUpstream::decode(0x7f, &[0; 8]).is_ok());
    }

    #[test]
    fn malformed_messages_are_rejected() {
        assert!(UpdateUpstream::decode(0x03, b"").is_err(), "empty hello");
        assert!(UpdateUpstream::decode(0x03, b"\xff\xfe").is_err(), "not UTF-8");
        assert!(UpdateUpstream::decode(0x40, b"\0\0\0\0{}").is_err(), "request_id 0");
        assert!(UpdateUpstream::decode(0x40, b"\0\0\0\x01").is_err(), "no JSON");
        assert!(matches!(
            UpdateUpstream::decode(0x7f, &[0; 9]),
            Err(WireError::TrailingBytes(1))
        ));
        assert!(
            UpdateDownstream::decode(0xc0, b"\0\0\0\x01\0\0\x02{}").is_err(),
            "is_last 2"
        );
        assert!(
            UpdateDownstream::decode(0xc0, b"\0\0\0\x01\0\0\x01").is_err(),
            "no JSON"
        );
        assert!(UpdateDownstream::decode(0x83, b"\0").is_err(), "truncated status");
        assert!(
            UpdateDownstream::decode(0xc1, b"\0\0\0\x01\0\0\0\0\0\0\0\0\x00").is_err(),
            "an empty piece that is not the last"
        );
        assert!(
            UpdateDownstream::decode(0xc1, b"\0\0\0\x01\0\0\0\0\0\0\0\0\x02x").is_err(),
            "is_last 2"
        );
        assert!(
            UpdateDownstream::decode(0xc1, b"\0\0\0\0\0\0\0\0\0\0\0\0\x01").is_err(),
            "request_id 0"
        );
        assert!(
            UpdateDownstream::decode(0xc1, b"\0\0\0\x01\0\0\0\0\0\0\0").is_err(),
            "truncated offset"
        );
        assert!(UpdateUpstream::Request(UpdateRequest::new(0, &b"{}"[..]))
            .to_frame()
            .is_err());
        assert!(UpdateUpstream::Request(UpdateRequest::new(1, Bytes::new()))
            .to_frame()
            .is_err());
        assert!(UpdateDownstream::Data(UpdateData {
            request_id: 1,
            offset: 0,
            is_last: false,
            data: Bytes::new()
        })
        .to_frame()
        .is_err());
        assert!(UpdateDownstream::Response(UpdateResponse {
            request_id: 1,
            status: 0,
            is_last: true,
            json: Bytes::new()
        })
        .to_frame()
        .is_err());
    }

    #[test]
    fn long_answers_are_split_and_assembled() {
        // A raw manifest escaped into a JSON string, cut inside multi-byte characters.
        let mut manifest = String::from("{\"notes\":{\"zh-CN\":\"");
        while manifest.len() < 3 * MAX_RESPONSE_CHUNK {
            manifest.push_str("新增设置菜单、关于与在线更新。\\n");
        }
        manifest.push_str("\"}}");
        let reply = UpdateReply::ok(ManifestReply {
            manifest: manifest.clone(),
            signature: Some("untrusted comment: x\nRW..\n".into()),
        });
        let json = reply.encode().unwrap();
        let frames = split_response(9, 0, &json);
        assert!(frames.len() >= 4);
        assert!(frames.iter().all(|f| f.json.len() <= MAX_RESPONSE_CHUNK));
        assert_eq!(frames.iter().filter(|f| f.is_last).count(), 1);
        assert!(frames.last().unwrap().is_last);
        let mut asm = ResponseAssembler::default();
        let mut done = None;
        for f in frames {
            let bytes = UpdateDownstream::Response(f).to_frame().unwrap();
            assert!(bytes.len() <= MAX_FRAME_LEN + 4);
            let (UpdateDownstream::Response(back), _) = decode_downstream(&bytes).unwrap().unwrap() else {
                panic!("not a response")
            };
            done = asm.push(back).unwrap();
        }
        let done = done.unwrap();
        assert_eq!((done.request_id, done.status), (9, 0));
        let back = UpdateReply::<ManifestReply>::decode(&done.json)
            .unwrap()
            .into_result()
            .unwrap();
        assert_eq!(
            back.manifest.as_bytes(),
            manifest.as_bytes(),
            "the raw text survives byte for byte"
        );
        assert_eq!(asm.pending(), 0);
        // A short answer is one frame; an empty one none.
        let one = split_response(3, 4005, &error_json(&UpdateError::invalid("x")));
        assert_eq!(one.len(), 1);
        assert!(one[0].is_last);
        assert!(split_response(3, 0, b"").is_empty());
        // A status change or an oversized answer drops the answer.
        let mut asm = ResponseAssembler::new(10);
        assert_eq!(
            asm.push(UpdateResponse {
                request_id: 1,
                status: 0,
                is_last: false,
                json: Bytes::from_static(b"{\"a\"")
            })
            .unwrap(),
            None
        );
        assert!(matches!(
            asm.push(UpdateResponse {
                request_id: 1,
                status: 9000,
                is_last: true,
                json: Bytes::from_static(b"}")
            }),
            Err(AssembleError::StatusChanged { .. })
        ));
        assert_eq!(asm.pending(), 0);
        assert!(matches!(
            asm.push(UpdateResponse {
                request_id: 2,
                status: 0,
                is_last: true,
                json: Bytes::from(vec![b' '; 11])
            }),
            Err(AssembleError::TooLarge { .. })
        ));
        asm.push(UpdateResponse {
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
        let mut client = UpdateClientCodec;
        let mut server = UpdateServerCodec;
        let msg = UpdateUpstream::Request(UpdateRequest::new(
            1,
            UpdateCall::File {
                version: AppVersion::new(0, 0, 2),
                path: "a.exe".into(),
                offset: 7,
            }
            .encode()
            .unwrap(),
        ));
        let mut buf = BytesMut::new();
        client.encode(&msg, &mut buf).unwrap();
        let full = buf.clone();
        let mut partial = BytesMut::from(&full[..6]);
        assert!(server.decode(&mut partial).unwrap().is_none());
        partial.extend_from_slice(&full[6..]);
        assert_eq!(server.decode(&mut partial).unwrap(), Some(msg.clone()));
        assert!(partial.is_empty());
        assert_eq!(decode_upstream(&full[..3]).unwrap(), None);
        let data = UpdateDownstream::Data(UpdateData {
            request_id: 1,
            offset: 7,
            is_last: true,
            data: Bytes::from_static(b"xyz"),
        });
        let mut buf = BytesMut::new();
        server.encode(&data, &mut buf).unwrap();
        assert_eq!(client.decode(&mut buf).unwrap(), Some(data));
    }

    #[test]
    fn hello_json_and_its_checks() {
        let mut h = hello();
        h.build = Some("cc1f5bc-dirty".into());
        h.lang = Some("zh-CN".into());
        let json = h.encode().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&json).unwrap(),
            serde_json::json!({"protocol_version": 1, "app": "kunlun-trading-app", "platform": "windows",
                "target": "x86_64-pc-windows-msvc", "version": "0.0.1", "build": "cc1f5bc-dirty", "lang": "zh-CN"})
        );
        assert_eq!(Hello::decode(&json).unwrap(), h);
        // Optional fields may be absent; unknown fields are ignored.
        let minimal = br#"{"protocol_version":1,"app":"kunlun-trading-app","platform":"macos","target":"aarch64-apple-darwin","version":"1.2.3","extra":[1]}"#;
        let m = Hello::decode(minimal).unwrap();
        assert_eq!(
            (m.platform.as_str(), m.version, m.build, m.lang),
            ("macos", AppVersion::new(1, 2, 3), None, None)
        );

        // Another protocol version is refused before the rest is read.
        let e = Hello::decode(br#"{"protocol_version":2,"whatever":true}"#).unwrap_err();
        assert_eq!((e.code, e.slug.as_str(), e.retriable), (4005, "invalid_field", false));
        assert!(e.has_reason(REASON_UNSUPPORTED_PROTOCOL), "{e}");
        assert!(e.message.contains("protocol_version 2"), "{e}");
        assert!(Hello::decode(br#"{"protocol_version":0}"#)
            .unwrap_err()
            .has_reason(REASON_UNSUPPORTED_PROTOCOL));

        let bad = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut v = serde_json::to_value(hello()).unwrap();
            edit(&mut v);
            let e = Hello::decode(&serde_json::to_vec(&v).unwrap()).unwrap_err();
            assert_eq!(e.code, 4005, "{e}");
            assert!(e.reason.is_none(), "{e}");
            e.message
        };
        assert!(bad(&|v| v["version"] = "v0.0.1".into()).contains("invalid version"));
        assert!(bad(&|v| v["version"] = "0.0.3-rc1".into()).contains("invalid version"));
        assert!(bad(&|v| v["platform"] = "Windows".into()).contains("platform"));
        assert!(bad(&|v| v["platform"] = "".into()).contains("platform"));
        assert!(bad(&|v| v["app"] = "Kunlun App".into()).contains("app"));
        assert!(bad(&|v| v["target"] = "x86 64".into()).contains("target"));
        assert!(bad(&|v| v["build"] = "two words".into()).contains("build"));
        assert!(bad(&|v| v["build"] = "x".repeat(65).into()).contains("build"));
        assert!(bad(&|v| v["lang"] = "zh_CN".into()).contains("lang"));
        assert!(bad(&|v| {
            v.as_object_mut().unwrap().remove("target");
        })
        .contains("target"));
        assert!(Hello::decode(b"not json").unwrap_err().code == 4005);
    }

    #[test]
    fn hello_result_json() {
        let r = UpdateReply::ok(HelloResult {
            server_time_ms: 1_793_846_400_000,
            current: AppVersion::new(0, 0, 1),
            latest: Some(ReleaseSummary {
                version: AppVersion::new(0, 0, 2),
                published_at: "2026-11-20T08:00:00Z".into(),
                notes: Some(ReleaseNotes {
                    en: Some("Settings".into()),
                    zh_cn: Some("设置".into()),
                }),
                files: 12,
                total_bytes: 10_485_760,
                manifest_sha256: "9f".repeat(32),
                signed: true,
            }),
            update_available: true,
        });
        let v: serde_json::Value = serde_json::from_slice(&r.encode().unwrap()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"result": {"server_time_ms": 1_793_846_400_000_u64, "current": "0.0.1",
                "latest": {"version": "0.0.2", "published_at": "2026-11-20T08:00:00Z", "notes": {"en": "Settings", "zh-CN": "设置"},
                    "files": 12, "total_bytes": 10_485_760, "manifest_sha256": "9f".repeat(32), "signed": true},
                "update_available": true}})
        );
        assert_eq!(
            UpdateReply::<HelloResult>::decode(&serde_json::to_vec(&v).unwrap()).unwrap(),
            r
        );
        let none = UpdateReply::ok(HelloResult {
            server_time_ms: 1,
            current: AppVersion::new(0, 0, 1),
            latest: None,
            update_available: false,
        });
        let text = String::from_utf8(none.encode().unwrap()).unwrap();
        assert!(text.contains("\"latest\":null"), "{text}");
        assert_eq!(none.status(), 0);
    }

    #[test]
    fn calls_and_their_errors() {
        let file = UpdateCall::File {
            version: AppVersion::new(0, 0, 2),
            path: "docs/a.md".into(),
            offset: 65_522,
        };
        let json = file.encode().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&json).unwrap(),
            serde_json::json!({"op": "file", "version": "0.0.2", "path": "docs/a.md", "offset": 65_522})
        );
        assert_eq!(UpdateCall::decode(&json).unwrap(), file);
        assert_eq!(file.op(), "file");
        assert_eq!(file.version(), AppVersion::new(0, 0, 2));
        let manifest = UpdateCall::decode(br#"{"op":"manifest","version":"0.0.2","extra":1}"#).unwrap();
        assert_eq!(
            manifest,
            UpdateCall::Manifest {
                version: AppVersion::new(0, 0, 2)
            }
        );
        assert_eq!(
            UpdateCall::decode(br#"{"op":"file","version":"0.0.2","path":"a"}"#).unwrap(),
            UpdateCall::File {
                version: AppVersion::new(0, 0, 2),
                path: "a".into(),
                offset: 0,
            }
        );

        let e = UpdateCall::decode(br#"{"op":"delete","version":"0.0.2"}"#).unwrap_err();
        assert_eq!((e.code, e.slug.as_str()), (4004, "unsupported_message"));
        assert!(e.has_reason(REASON_UNKNOWN_OP));
        let malformed: [&[u8]; 5] = [
            br#"{"version":"0.0.2"}"#,
            b"[]",
            br#"{"op":"file","version":"0.0.2"}"#,
            br#"{"op":"manifest","version":"0.2"}"#,
            br#"{"op":"file","version":"0.0.2","path":"a","offset":-1}"#,
        ];
        for bad in malformed {
            let e = UpdateCall::decode(bad).unwrap_err();
            assert_eq!(e.code, 4005, "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn errors_have_the_manager_shape() {
        let e = UpdateError::rate_limited("all download slots are taken")
            .with_reason(REASON_DOWNLOADS_BUSY)
            .with_retry_after_ms(5_000);
        let v = serde_json::from_slice::<serde_json::Value>(&error_json(&e)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"error": {"code": 6001, "slug": "rate_limited", "retriable": true, "reason": "downloads_busy",
                "retry_after_ms": 5000, "message": "all download slots are taken"}})
        );
        let back = UpdateReply::<HelloResult>::decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(back.status(), 6001);
        assert_eq!(back.into_result().unwrap_err(), e);
        assert_eq!(
            e.to_string(),
            "E6001 rate_limited (downloads_busy): all download slots are taken"
        );
        for (err, code, slug, retriable) in [
            (UpdateError::unsupported("x"), 4004, "unsupported_message", false),
            (UpdateError::invalid("x"), 4005, "invalid_field", false),
            (UpdateError::not_ready("x"), 6000, "service_not_ready", true),
            (
                UpdateError::downstream_unavailable("x"),
                6003,
                "downstream_unavailable",
                true,
            ),
            (UpdateError::internal("x"), 9000, "internal_error", false),
        ] {
            assert_eq!(
                (err.code, err.slug.as_str(), err.retriable, err.status()),
                (code, slug, retriable, code as u16)
            );
        }
        // The refusal frame carries the code as its status.
        let f = hello_refusal(&UpdateError::unsupported("off").with_reason(REASON_NOT_SERVED))
            .to_frame()
            .unwrap();
        let (UpdateDownstream::HelloResponse(r), _) = decode_downstream(&f).unwrap().unwrap() else {
            panic!("not a hello response")
        };
        assert_eq!(r.status, 4004);
        let e = UpdateReply::<HelloResult>::decode(&r.json).unwrap().error.unwrap();
        assert!(e.has_reason(REASON_NOT_SERVED));
        // A minimal error from an older or newer peer; an answer must carry exactly one member.
        let min: UpdateError =
            serde_json::from_str(r#"{"code":6000,"slug":"service_not_ready","retriable":true,"extra":1}"#).unwrap();
        assert_eq!((min.reason, min.retry_after_ms, min.message.as_str()), (None, None, ""));
        assert!(UpdateReply::<HelloResult>::decode(b"{}").is_err());
    }
}
