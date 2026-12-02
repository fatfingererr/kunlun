//! Trading-App updates: a blocking client of the update protocol (feature `update`).
//!
//! An update connection is a K1 connection whose first frame is `UpdateHello` (`0x03`); the
//! gateway relays it to kunlun-system's client-update listener (K29), which serves the releases
//! of the trading App. No login is needed. The protocol is `docs/protocols/update-v1.md`; the
//! frames and JSON are [`kunlun_common::wire::update`], the release format
//! [`kunlun_common::client_update`].
//!
//! | Item | Use |
//! |---|---|
//! | [`check`] | open a connection, send the [`Hello`], return the [`HelloResult`] (the newest release and whether it is newer), close |
//! | [`UpdateConnection::open`] | the same, keeping the connection for requests |
//! | [`UpdateConnection::manifest`] | the raw `update-manifest.json` and its signature of a version ([`ManifestReply`]) |
//! | [`UpdateConnection::download`] | one file of a version, from an offset, streamed into a writer |
//!
//! | [`Endpoint`] | Transport |
//! |---|---|
//! | [`Endpoint::Gateway`] | TLS to the gateway, verified with a [`TrustAnchor`] and reached exactly as the trading connection ([`TlsDialer`]): the primary address, then its backup ports; the host of the address is the TLS name |
//! | [`Endpoint::Direct`] | plain TCP to kunlun-system's client-update listener, which accepts it only from a loopback address (tests, tools on host B) |
//!
//! Every call blocks the calling thread: the connection owns a current-thread tokio runtime and
//! runs each call on it. Do not call it from inside an async runtime; GUI code runs it on a worker
//! thread.
//!
//! # Example
//!
//! ```no_run
//! use std::sync::atomic::AtomicBool;
//!
//! use kunlun_client::common::client_update::{ verify_manifest, AppVersion, TrustedKeys };
//! use kunlun_client::common::wire::update::Hello;
//! use kunlun_client::update::{ check, Endpoint, UpdateConnection, UpdateTimeouts };
//! use kunlun_client::TrustAnchor;
//!
//! fn update(keys: &TrustedKeys) -> Result<(), Box<dyn std::error::Error>> {
//!     let endpoint = Endpoint::Gateway {
//!         addr: "gw.example.com:8888".into(),
//!         trust: TrustAnchor::CaPemFile("ca.pem".into()),
//!         backup_ports: vec![8889, 8890],
//!     };
//!     let hello = Hello::new("kunlun-trading-app", "windows", "x86_64-pc-windows-msvc", AppVersion::new(0, 0, 1));
//!     let answer = check(&endpoint, &hello, UpdateTimeouts::default())?;
//!     let Some(latest) = answer.latest.filter(|_| answer.update_available) else {
//!         return Ok(());
//!     };
//!     let mut conn = UpdateConnection::open(&endpoint, &hello, UpdateTimeouts::default())?;
//!     let reply = conn.manifest(latest.version)?;
//!     let signature = reply.signature.ok_or("the release is not signed")?;
//!     let manifest = verify_manifest(reply.manifest.as_bytes(), &signature, keys)?.manifest;
//!     for file in &manifest.files {
//!         let mut bytes = Vec::new();
//!         conn.download(latest.version, &file.path, 0, file.size, &mut bytes, |_pos| {}, &AtomicBool::new(false))?;
//!         // Compare the SHA-256 of `bytes` with file.sha256 before using them.
//!     }
//!     conn.close();
//!     Ok(())
//! }
//! ```
//!
//! # Requests
//!
//! One request runs at a time. The answer of a `manifest` request is put together from its `0xC0`
//! frames; a `download` writes the data of its `0xC1` frames to the writer as they arrive and
//! checks that:
//!
//! - the first piece starts at the requested offset and each further piece where the previous one
//!   ended;
//! - no piece reaches beyond `size`, the file's size in the manifest: the download stops with
//!   [`UpdateClientError::SizeExceeded`] before writing such a piece, so the writer never holds
//!   more than the manifest allows;
//! - the last piece ends exactly at `size`.
//!
//! A `0xC0` error answer, also after some data, ends the request with
//! [`UpdateClientError::Server`] carrying the server's [`UpdateError`] (code, slug, reason,
//! `retry_after_ms`); the connection stays usable. Any other failure leaves the connection
//! unusable: later calls return [`UpdateClientError::Closed`]. A download watches its cancel flag
//! at least every 100 ms, also while the server sends nothing. Heartbeats (`0x7F`) from the
//! server are skipped.
//!
//! # Timeouts
//!
//! [`UpdateTimeouts::connect`] bounds TCP connect plus TLS handshake of one address (with backup
//! ports, the TCP connect of each address also stops after
//! [`crate::DEFAULT_TCP_CONNECT_TIMEOUT`]); [`UpdateTimeouts::read`] bounds each wait for the next
//! frame (the hello answer, a piece of the manifest or of a file) and each write of a request.
//!
//! # Retries
//!
//! The client never retries. A gateway that predates update connections closes one without an
//! answer and counts a failure against the client's address (five in a minute block the address,
//! trading logins included), so a check is one connection that reaches the server per user
//! action. Opening that connection is one round over the gateway's addresses: an address that
//! cannot be connected to (refused, timed out, closed during the TLS handshake) moves on to the
//! next backup port, an unverifiable certificate ends it, and once TLS is up nothing moves on
//! (a hello closed without an answer is [`UpdateClientError::Closed`]). A download that lost its
//! connection ([`UpdateClientError::is_connection_lost`]) can be resumed on a new connection from
//! the bytes already received, a few times and with growing pauses.

use std::fmt;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::BytesMut;
use kunlun_common::client_update::AppVersion;
use kunlun_common::wire::client::CodecError;
use kunlun_common::wire::update::{
    Hello, HelloResult, ManifestReply, ResponseAssembler, UpdateCall, UpdateClientCodec, UpdateDownstream, UpdateError,
    UpdateHello, UpdateReply, UpdateRequest, UpdateUpstream,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::time::Instant;
use tokio_util::codec::{Decoder, Encoder};

use crate::config::TrustAnchor;
use crate::error::ClientError;
use crate::tls::{DialTimeouts, TlsDialer};

/// Default upper bound of TCP connect plus TLS handshake.
pub const DEFAULT_UPDATE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default upper bound of each wait for the next frame and of each write. A hello may make
/// kunlun-system rescan its release root first, which hashes the files of a changed release.
pub const DEFAULT_UPDATE_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest time a download goes without looking at its cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// Time allowed for closing the connection.
const CLOSE_GRACE: Duration = Duration::from_secs(1);

/// Where an update connection goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// TLS to the gateway, which relays the connection to kunlun-system.
    Gateway {
        /// `host:port`; the host is the TLS name and must be in the gateway certificate.
        addr: String,
        /// How the gateway certificate is verified.
        trust: TrustAnchor,
        /// Backup ports of the gateway on the host of `addr`, tried in this order when `addr`
        /// cannot be connected to (at most [`crate::MAX_BACKUP_PORTS`], none of them 0; empty for
        /// none).
        backup_ports: Vec<u16>,
    },
    /// Plain TCP to kunlun-system's client-update listener (loopback only).
    Direct {
        /// `host:port`.
        addr: String,
    },
}

impl Endpoint {
    /// The address dialed first: the primary address of the gateway.
    pub fn addr(&self) -> &str {
        match self {
            Endpoint::Gateway { addr, .. } | Endpoint::Direct { addr } => addr,
        }
    }

    /// Whether the endpoint is the gateway with certificate verification switched off
    /// ([`TrustAnchor::InsecureDev`]).
    pub fn is_insecure(&self) -> bool {
        matches!(
            self,
            Endpoint::Gateway {
                trust: TrustAnchor::InsecureDev,
                ..
            }
        )
    }
}

/// Timeouts of an update connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateTimeouts {
    /// TCP connect plus TLS handshake (default [`DEFAULT_UPDATE_CONNECT_TIMEOUT`]).
    pub connect: Duration,
    /// Each wait for the next frame and each write (default [`DEFAULT_UPDATE_READ_TIMEOUT`]).
    pub read: Duration,
}

impl Default for UpdateTimeouts {
    fn default() -> Self {
        Self {
            connect: DEFAULT_UPDATE_CONNECT_TIMEOUT,
            read: DEFAULT_UPDATE_READ_TIMEOUT,
        }
    }
}

/// Why an update call failed. `Display` is English.
#[derive(Debug, thiserror::Error)]
pub enum UpdateClientError {
    /// The address, the trust anchor or the hello is not usable; nothing was sent.
    #[error("invalid configuration: {0}")]
    Config(String),
    /// Network I/O failed: connection refused or reset, DNS failure.
    #[error("I/O error: {0}")]
    Io(#[source] std::io::Error),
    /// The TLS handshake failed, typically because the gateway certificate could not be verified.
    #[error("TLS error: {0}")]
    Tls(String),
    /// Nothing arrived in time; the text names what was awaited.
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    /// The server closed the connection, or an earlier failure left it unusable.
    #[error("the connection is closed")]
    Closed,
    /// The server sent something the protocol does not allow at this point.
    #[error("protocol violation: {0}")]
    Protocol(String),
    /// The server refused the hello or the request.
    #[error("refused by the server: {0}")]
    Server(UpdateError),
    /// A file piece reached beyond the file's size in the manifest; nothing of it was written.
    #[error("{path}: the server sent more than the {size} bytes of the manifest")]
    SizeExceeded {
        /// The file's path in the manifest
        path: String,
        /// Its size in the manifest
        size: u64,
    },
    /// The cancel flag was set.
    #[error("cancelled")]
    Cancelled,
    /// Writing received bytes to the writer failed.
    #[error("writing the received bytes failed: {0}")]
    Sink(#[source] std::io::Error),
}

impl UpdateClientError {
    /// Whether the connection was lost (network failure, timeout, closed by the server): the
    /// bytes received so far are good, and a download can go on from them on a new connection.
    pub fn is_connection_lost(&self) -> bool {
        matches!(
            self,
            UpdateClientError::Io(_) | UpdateClientError::Timeout(_) | UpdateClientError::Closed
        )
    }

    /// The server's error, for [`UpdateClientError::Server`].
    pub fn server_error(&self) -> Option<&UpdateError> {
        match self {
            UpdateClientError::Server(e) => Some(e),
            _ => None,
        }
    }
}

impl From<ClientError> for UpdateClientError {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::Io(io) => UpdateClientError::Io(std::io::Error::new(io.kind(), io.to_string())),
            ClientError::Tls(text) => UpdateClientError::Tls(text),
            ClientError::Timeout(what) => UpdateClientError::Timeout(what),
            ClientError::Config(text) => UpdateClientError::Config(text),
            ClientError::Wire(w) => UpdateClientError::Protocol(w.to_string()),
            ClientError::Closed | ClientError::LoginRejected { .. } => UpdateClientError::Closed,
        }
    }
}

fn codec_error(e: CodecError) -> UpdateClientError {
    match e {
        CodecError::Io(io) => UpdateClientError::Io(io),
        CodecError::Wire(w) => UpdateClientError::Protocol(format!("undecodable frame: {w}")),
    }
}

/// A byte stream of an update connection.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

async fn dial(endpoint: &Endpoint, timeout: Duration) -> Result<Box<dyn Io>, UpdateClientError> {
    match endpoint {
        Endpoint::Gateway {
            addr,
            trust,
            backup_ports,
        } => {
            let dialer = TlsDialer::to_targets(addr, backup_ports, trust, DialTimeouts::new(timeout))?;
            Ok(Box::new(dialer.connect().await?.stream))
        }
        Endpoint::Direct { addr } => {
            let tcp = match tokio::time::timeout(timeout, TcpStream::connect(addr.as_str())).await {
                Err(_) => {
                    return Err(UpdateClientError::Timeout("TCP connect"));
                }
                Ok(r) => r.map_err(UpdateClientError::Io)?,
            };
            let _ = tcp.set_nodelay(true);
            Ok(Box::new(tcp))
        }
    }
}

async fn send<S: AsyncWrite + Unpin + ?Sized>(
    io: &mut S,
    msg: &UpdateUpstream,
    timeout: Duration,
) -> Result<(), UpdateClientError> {
    let mut out = BytesMut::new();
    UpdateClientCodec.encode(msg, &mut out).map_err(codec_error)?;
    let write = async {
        io.write_all(&out).await?;
        io.flush().await
    };
    match tokio::time::timeout(timeout, write).await {
        Err(_) => Err(UpdateClientError::Timeout("sending a frame")),
        Ok(Err(e)) => Err(UpdateClientError::Io(e)),
        Ok(Ok(())) => Ok(()),
    }
}

/// Reads the next frame within `wait`; with a cancel flag, looks at it at least every
/// [`CANCEL_POLL`].
async fn next_frame<S: AsyncRead + Unpin + ?Sized>(
    io: &mut S,
    buf: &mut BytesMut,
    wait: Duration,
    what: &'static str,
    cancel: Option<&AtomicBool>,
) -> Result<UpdateDownstream, UpdateClientError> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(msg) = UpdateClientCodec.decode(buf).map_err(codec_error)? {
            return Ok(msg);
        }
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(UpdateClientError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(UpdateClientError::Timeout(what));
        }
        let slice = if cancel.is_some() {
            (deadline - now).min(CANCEL_POLL)
        } else {
            deadline - now
        };
        match tokio::time::timeout(slice, io.read_buf(buf)).await {
            Err(_) => {}
            Ok(Ok(0)) => {
                return Err(UpdateClientError::Closed);
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                return Err(UpdateClientError::Io(e));
            }
        }
    }
}

/// The result of an answer: its `result`, or the server's error. Undecodable JSON is a protocol
/// violation, unless the frame's status already says it is an error.
fn answer<T>(
    status: u16,
    json: &[u8],
    decode: impl FnOnce(&[u8]) -> Result<UpdateReply<T>, String>,
) -> Result<T, UpdateClientError> {
    match decode(json) {
        Ok(reply) => reply.into_result().map_err(UpdateClientError::Server),
        Err(e) if status != 0 => Err(UpdateClientError::Server(UpdateError::from_code(
            u32::from(status),
            format!("undecodable error answer: {e}"),
        ))),
        Err(e) => Err(UpdateClientError::Protocol(e)),
    }
}

fn unexpected(msg: &UpdateDownstream, request_id: u32) -> UpdateClientError {
    let id = match msg {
        UpdateDownstream::Response(r) => Some(r.request_id),
        UpdateDownstream::Data(d) => Some(d.request_id),
        _ => None,
    };
    match id {
        Some(other) => UpdateClientError::Protocol(format!(
            "a frame 0x{:02X} of request {other} while request {request_id} runs",
            msg.msg_type().as_u8()
        )),
        None => UpdateClientError::Protocol(format!("an unexpected frame 0x{:02X}", msg.msg_type().as_u8())),
    }
}

/// An open update connection whose hello was answered.
pub struct UpdateConnection {
    rt: Runtime,
    io: Box<dyn Io>,
    buf: BytesMut,
    timeouts: UpdateTimeouts,
    hello: HelloResult,
    next_id: u32,
    broken: bool,
}

impl fmt::Debug for UpdateConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateConnection")
            .field("hello", &self.hello)
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

/// Opens a connection to `endpoint`, sends `hello`, returns its answer and closes the connection.
pub fn check(endpoint: &Endpoint, hello: &Hello, timeouts: UpdateTimeouts) -> Result<HelloResult, UpdateClientError> {
    let conn = UpdateConnection::open(endpoint, hello, timeouts)?;
    let result = conn.hello().clone();
    conn.close();
    Ok(result)
}

impl UpdateConnection {
    /// Dials `endpoint`, sends `hello` and reads its answer. A refused hello is
    /// [`UpdateClientError::Server`] (the server closes the connection after it).
    pub fn open(endpoint: &Endpoint, hello: &Hello, timeouts: UpdateTimeouts) -> Result<Self, UpdateClientError> {
        hello
            .validate()
            .map_err(|e| UpdateClientError::Config(format!("invalid hello: {e}")))?;
        let json = hello
            .encode()
            .map_err(|e| UpdateClientError::Config(format!("cannot encode the hello: {e}")))?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(UpdateClientError::Io)?;
        let mut buf = BytesMut::with_capacity(70 * 1024);
        let (io, result) = rt.block_on(async {
            let mut io = dial(endpoint, timeouts.connect).await?;
            send(
                &mut io,
                &UpdateUpstream::Hello(UpdateHello { json: json.into() }),
                timeouts.read,
            )
            .await?;
            loop {
                match next_frame(&mut io, &mut buf, timeouts.read, "the hello answer", None).await? {
                    UpdateDownstream::Heartbeat(_) => {}
                    UpdateDownstream::HelloResponse(r) => {
                        let result = answer(r.status, &r.json, UpdateReply::<HelloResult>::decode)?;
                        return Ok((io, result));
                    }
                    other => {
                        return Err(unexpected(&other, 0));
                    }
                }
            }
        })?;
        Ok(Self {
            rt,
            io,
            buf,
            timeouts,
            hello: result,
            next_id: 1,
            broken: false,
        })
    }

    /// The answer to the hello.
    pub fn hello(&self) -> &HelloResult {
        &self.hello
    }

    fn request_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        id
    }

    fn usable(&self) -> Result<(), UpdateClientError> {
        if self.broken {
            Err(UpdateClientError::Closed)
        } else {
            Ok(())
        }
    }

    /// Marks the connection unusable after any failure but a server's error answer.
    fn settle<T>(&mut self, result: Result<T, UpdateClientError>) -> Result<T, UpdateClientError> {
        if let Err(e) = &result {
            if !matches!(e, UpdateClientError::Server(_)) {
                self.broken = true;
            }
        }
        result
    }

    /// The raw manifest and signature of `version` (a version the server offers for the hello's
    /// platform).
    pub fn manifest(&mut self, version: AppVersion) -> Result<ManifestReply, UpdateClientError> {
        self.usable()?;
        let id = self.request_id();
        let call = UpdateCall::Manifest { version }
            .encode()
            .map_err(|e| UpdateClientError::Config(e.to_string()))?;
        let Self {
            rt, io, buf, timeouts, ..
        } = self;
        let result = rt.block_on(async {
            send(
                io,
                &UpdateUpstream::Request(UpdateRequest::new(id, call)),
                timeouts.read,
            )
            .await?;
            let mut assembler = ResponseAssembler::default();
            loop {
                match next_frame(io, buf, timeouts.read, "the manifest", None).await? {
                    UpdateDownstream::Heartbeat(_) => {}
                    UpdateDownstream::Response(r) if r.request_id == id => {
                        if let Some(done) = assembler
                            .push(r)
                            .map_err(|e| UpdateClientError::Protocol(e.to_string()))?
                        {
                            return answer(done.status, &done.json, UpdateReply::<ManifestReply>::decode);
                        }
                    }
                    other => {
                        return Err(unexpected(&other, id));
                    }
                }
            }
        });
        self.settle(result)
    }

    /// Streams the file `path` of `version` from byte `offset` into `sink` and returns the position
    /// reached, `size` on success. `size` is the file's size in the manifest; see the module
    /// documentation for what is checked. `progress` is called with the position after each piece
    /// written. With `cancel` set the download stops within about 100 ms with
    /// [`UpdateClientError::Cancelled`]; what was written stays written.
    #[allow(clippy::too_many_arguments)]
    pub fn download<W: Write + ?Sized>(
        &mut self,
        version: AppVersion,
        path: &str,
        offset: u64,
        size: u64,
        sink: &mut W,
        mut progress: impl FnMut(u64),
        cancel: &AtomicBool,
    ) -> Result<u64, UpdateClientError> {
        self.usable()?;
        if offset > size {
            return Err(UpdateClientError::Config(format!(
                "{path}: offset {offset} is beyond the size {size}"
            )));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateClientError::Cancelled);
        }
        let id = self.request_id();
        let call = UpdateCall::File {
            version,
            path: path.to_string(),
            offset,
        }
        .encode()
        .map_err(|e| UpdateClientError::Config(e.to_string()))?;
        let Self {
            rt, io, buf, timeouts, ..
        } = self;
        let result = rt.block_on(async {
            send(
                io,
                &UpdateUpstream::Request(UpdateRequest::new(id, call)),
                timeouts.read,
            )
            .await?;
            let mut pos = offset;
            let mut assembler = ResponseAssembler::default();
            loop {
                if cancel.load(Ordering::Acquire) {
                    return Err(UpdateClientError::Cancelled);
                }
                match next_frame(io, buf, timeouts.read, "file data", Some(cancel)).await? {
                    UpdateDownstream::Heartbeat(_) => {}
                    UpdateDownstream::Data(d) if d.request_id == id => {
                        if d.offset != pos {
                            return Err(UpdateClientError::Protocol(format!(
                                "{path}: a piece starts at byte {} where {pos} was expected",
                                d.offset
                            )));
                        }
                        let end = pos
                            .checked_add(d.data.len() as u64)
                            .filter(|end| *end <= size)
                            .ok_or_else(|| UpdateClientError::SizeExceeded {
                                path: path.to_string(),
                                size,
                            })?;
                        sink.write_all(&d.data).map_err(UpdateClientError::Sink)?;
                        pos = end;
                        progress(pos);
                        if d.is_last {
                            if pos != size {
                                return Err(UpdateClientError::Protocol(format!(
                                    "{path}: the file ended at byte {pos}, the manifest says {size}"
                                )));
                            }
                            return Ok(pos);
                        }
                    }
                    UpdateDownstream::Response(r) if r.request_id == id => {
                        if let Some(done) = assembler
                            .push(r)
                            .map_err(|e| UpdateClientError::Protocol(e.to_string()))?
                        {
                            // Only a failure is answered with JSON.
                            return match done.status {
                                0 => Err(UpdateClientError::Protocol(format!(
                                    "{path}: a file request was answered with JSON"
                                ))),
                                status => answer(status, &done.json, UpdateReply::<()>::decode).and_then(|()| {
                                    Err(UpdateClientError::Protocol(format!(
                                        "{path}: an error status carried a result"
                                    )))
                                }),
                            };
                        }
                    }
                    other => {
                        return Err(unexpected(&other, id));
                    }
                }
            }
        });
        self.settle(result)
    }

    /// Closes the connection, waiting at most a second.
    pub fn close(self) {
        let Self { rt, mut io, .. } = self;
        rt.block_on(async {
            let _ = tokio::time::timeout(CLOSE_GRACE, io.shutdown()).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Arc;

    use bytes::Bytes;
    use kunlun_common::client_update::ReleaseNotes;
    use kunlun_common::wire::client::Heartbeat;
    use kunlun_common::wire::update::{
        error_json, hello_refusal, split_response, ReleaseSummary, UpdateData, UpdateHelloResponse, UpdateResponse,
        UpdateServerCodec, MAX_DATA_CHUNK, MAX_RESPONSE_CHUNK, REASON_DOWNLOADS_BUSY, REASON_FILE_CHANGED,
        REASON_NOT_SERVED,
    };
    use tokio::net::TcpListener;

    use super::*;

    const V1: AppVersion = AppVersion::new(0, 0, 1);
    const V2: AppVersion = AppVersion::new(0, 0, 2);

    /// The server side of one test connection.
    struct Peer {
        stream: TcpStream,
        buf: BytesMut,
    }

    impl Peer {
        async fn recv(&mut self) -> Option<UpdateUpstream> {
            loop {
                if let Some(m) = UpdateServerCodec.decode(&mut self.buf).unwrap() {
                    return Some(m);
                }
                if self.stream.read_buf(&mut self.buf).await.ok()? == 0 {
                    return None;
                }
            }
        }

        async fn send(&mut self, msg: UpdateDownstream) {
            let mut out = BytesMut::new();
            UpdateServerCodec.encode(&msg, &mut out).unwrap();
            let _ = self.stream.write_all(&out).await;
        }

        /// Reads the hello and answers it with `result`.
        async fn hello(&mut self, result: &HelloResult) -> Hello {
            let Some(UpdateUpstream::Hello(h)) = self.recv().await else {
                panic!("no hello")
            };
            let json = UpdateReply::ok(result.clone()).encode().unwrap();
            self.send(UpdateDownstream::HelloResponse(UpdateHelloResponse {
                status: 0,
                json: json.into(),
            }))
            .await;
            Hello::decode(&h.json).unwrap()
        }

        /// Reads the next request.
        async fn request(&mut self) -> (u32, UpdateCall) {
            loop {
                match self.recv().await {
                    Some(UpdateUpstream::Request(r)) => {
                        return (r.request_id, UpdateCall::decode(&r.json).unwrap());
                    }
                    Some(UpdateUpstream::Heartbeat(_)) => {}
                    other => panic!("expected a request, got {other:?}"),
                }
            }
        }

        async fn data(&mut self, request_id: u32, offset: u64, data: &[u8], is_last: bool) {
            self.send(UpdateDownstream::Data(UpdateData {
                request_id,
                offset,
                is_last,
                data: Bytes::copy_from_slice(data),
            }))
            .await;
        }

        async fn error(&mut self, request_id: u32, e: &UpdateError) {
            for f in split_response(request_id, e.status(), &error_json(e)) {
                self.send(UpdateDownstream::Response(f)).await;
            }
        }

        /// Sends `content[offset..]` in pieces of at most `MAX_DATA_CHUNK` bytes.
        async fn file(&mut self, request_id: u32, content: &[u8], offset: u64) {
            let rest = &content[offset as usize..];
            if rest.is_empty() {
                return self.data(request_id, offset, &[], true).await;
            }
            let n = rest.len().div_ceil(MAX_DATA_CHUNK);
            for (i, piece) in rest.chunks(MAX_DATA_CHUNK).enumerate() {
                self.data(request_id, offset + (i * MAX_DATA_CHUNK) as u64, piece, i + 1 == n)
                    .await;
            }
        }
    }

    /// A one-connection server running `script`, and its address.
    struct Scripted {
        addr: String,
        rt: tokio::runtime::Runtime,
        done: Option<tokio::task::JoinHandle<()>>,
    }

    impl Scripted {
        fn endpoint(&self) -> Endpoint {
            Endpoint::Direct {
                addr: self.addr.clone(),
            }
        }

        /// Waits for the script to end (its assertions fail the test).
        fn finish(mut self) {
            if let Some(done) = self.done.take() {
                self.rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(10), done)
                        .await
                        .expect("the script ended")
                        .unwrap()
                });
            }
        }
    }

    fn serve<F, Fut>(script: F) -> Scripted
    where
        F: FnOnce(Peer) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let done = rt.spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            script(Peer {
                stream,
                buf: BytesMut::new(),
            })
            .await;
        });
        Scripted {
            addr,
            rt,
            done: Some(done),
        }
    }

    fn hello() -> Hello {
        let mut h = Hello::new("kunlun-trading-app", "windows", "x86_64-pc-windows-msvc", V1);
        h.build = Some("cc1f5bc".into());
        h.lang = Some("zh-CN".into());
        h
    }

    fn offered() -> HelloResult {
        HelloResult {
            server_time_ms: 1_793_846_400_000,
            current: V1,
            latest: Some(ReleaseSummary {
                version: V2,
                published_at: "2026-11-20T08:00:00Z".into(),
                notes: Some(ReleaseNotes {
                    en: Some("notes".into()),
                    zh_cn: Some("说明".into()),
                }),
                files: 2,
                total_bytes: 150_000,
                manifest_sha256: "0".repeat(64),
                signed: true,
            }),
            update_available: true,
        }
    }

    fn timeouts() -> UpdateTimeouts {
        UpdateTimeouts {
            connect: Duration::from_secs(5),
            read: Duration::from_secs(5),
        }
    }

    fn content(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn the_hello_is_answered_and_the_manifest_comes_in_chunks() {
        // A manifest longer than one frame, so its answer takes two 0xC0 frames.
        let manifest = format!("{{\"padding\":\"{}\"}}", "x".repeat(MAX_RESPONSE_CHUNK));
        let reply = ManifestReply {
            manifest: manifest.clone(),
            signature: Some("untrusted comment: x\n".into()),
        };
        let expected = reply.clone();
        let server = serve(move |mut peer| async move {
            let h = peer.hello(&offered()).await;
            assert_eq!(h, hello(), "the hello arrives as it was built");
            let (id, call) = peer.request().await;
            assert_eq!(call, UpdateCall::Manifest { version: V2 });
            let json = UpdateReply::ok(reply).encode().unwrap();
            let frames = split_response(id, 0, &json);
            assert_eq!(frames.len(), 2);
            peer.send(UpdateDownstream::Heartbeat(Heartbeat { ts_ms: 1 })).await;
            for f in frames {
                peer.send(UpdateDownstream::Response(f)).await;
            }
            assert!(peer.recv().await.is_none(), "the client closes the connection");
        });
        let mut conn = UpdateConnection::open(&server.endpoint(), &hello(), timeouts()).unwrap();
        assert_eq!(conn.hello(), &offered());
        assert_eq!(conn.manifest(V2).unwrap(), expected);
        conn.close();
        server.finish();
    }

    #[test]
    fn check_returns_the_answer_and_a_refused_hello_is_a_server_error() {
        let server = serve(|mut peer| async move {
            peer.hello(&offered()).await;
            assert!(peer.recv().await.is_none());
        });
        assert_eq!(check(&server.endpoint(), &hello(), timeouts()).unwrap(), offered());
        server.finish();

        let server = serve(|mut peer| async move {
            let _ = peer.recv().await;
            peer.send(hello_refusal(
                &UpdateError::unsupported("updates are not relayed").with_reason(REASON_NOT_SERVED),
            ))
            .await;
        });
        let err = check(&server.endpoint(), &hello(), timeouts()).unwrap_err();
        let e = err.server_error().unwrap_or_else(|| panic!("{err:?}"));
        assert_eq!((e.code, e.slug.as_str()), (4004, "unsupported_message"));
        assert!(e.has_reason(REASON_NOT_SERVED));
        assert!(!err.is_connection_lost());
        server.finish();
    }

    #[test]
    fn a_hello_that_is_not_valid_is_not_sent() {
        let mut h = hello();
        h.platform = "Windows".into();
        let err = check(
            &Endpoint::Direct {
                addr: "127.0.0.1:1".into(),
            },
            &h,
            timeouts(),
        )
        .unwrap_err();
        assert!(matches!(err, UpdateClientError::Config(_)), "{err:?}");
    }

    #[test]
    fn a_closed_or_silent_server_is_a_lost_connection() {
        // Closed without an answer, like a gateway that predates update connections.
        let server = serve(|mut peer| async move {
            let _ = peer.recv().await;
        });
        let err = check(&server.endpoint(), &hello(), timeouts()).unwrap_err();
        assert!(matches!(err, UpdateClientError::Closed), "{err:?}");
        assert!(err.is_connection_lost());
        server.finish();

        let server = serve(|mut peer| async move {
            let _ = peer.recv().await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        let short = UpdateTimeouts {
            connect: Duration::from_secs(5),
            read: Duration::from_millis(300),
        };
        let err = check(&server.endpoint(), &hello(), short).unwrap_err();
        assert!(matches!(err, UpdateClientError::Timeout("the hello answer")), "{err:?}");
        assert!(err.is_connection_lost());
        server.finish();
    }

    #[test]
    fn a_file_is_written_piece_by_piece_and_resumes_from_an_offset() {
        let file = content(150_000);
        let served = file.clone();
        let server = serve(move |mut peer| async move {
            peer.hello(&offered()).await;
            let (id, call) = peer.request().await;
            assert_eq!(
                call,
                UpdateCall::File {
                    version: V2,
                    path: "kunlun-trading-app.exe".into(),
                    offset: 0
                }
            );
            peer.file(id, &served, 0).await;
            let (id2, call) = peer.request().await;
            assert_ne!(id2, id, "every request has its own id");
            assert_eq!(
                call,
                UpdateCall::File {
                    version: V2,
                    path: "kunlun-trading-app.exe".into(),
                    offset: 70_000
                }
            );
            peer.send(UpdateDownstream::Heartbeat(Heartbeat { ts_ms: 2 })).await;
            peer.file(id2, &served, 70_000).await;
            let (id3, _) = peer.request().await;
            peer.file(id3, &[], 0).await;
            assert!(peer.recv().await.is_none());
        });
        let mut conn = UpdateConnection::open(&server.endpoint(), &hello(), timeouts()).unwrap();
        let never = AtomicBool::new(false);
        let mut sink = Vec::new();
        let mut seen = Vec::new();
        let end = conn
            .download(
                V2,
                "kunlun-trading-app.exe",
                0,
                file.len() as u64,
                &mut sink,
                |p| seen.push(p),
                &never,
            )
            .unwrap();
        assert_eq!(end, 150_000);
        assert_eq!(sink, file);
        assert_eq!(seen, [65_522, 131_044, 150_000], "progress after each piece");

        let mut tail = Vec::new();
        let end = conn
            .download(
                V2,
                "kunlun-trading-app.exe",
                70_000,
                file.len() as u64,
                &mut tail,
                |_| {},
                &never,
            )
            .unwrap();
        assert_eq!(end, 150_000);
        assert_eq!(tail, &file[70_000..]);

        // An empty file is one empty last piece.
        let mut empty = Vec::new();
        assert_eq!(
            conn.download(V2, "empty.txt", 0, 0, &mut empty, |_| {}, &never)
                .unwrap(),
            0
        );
        assert!(empty.is_empty());
        conn.close();
        server.finish();
    }

    #[test]
    fn an_error_answer_ends_the_request_and_keeps_the_connection() {
        let file = content(100_000);
        let served = file.clone();
        let server = serve(move |mut peer| async move {
            peer.hello(&offered()).await;
            let (id, _) = peer.request().await;
            peer.data(id, 0, &served[..MAX_DATA_CHUNK], false).await;
            peer.error(
                id,
                &UpdateError::internal("the file changed").with_reason(REASON_FILE_CHANGED),
            )
            .await;
            let (id, _) = peer.request().await;
            peer.error(
                id,
                &UpdateError::rate_limited("all 4 download slots are taken")
                    .with_reason(REASON_DOWNLOADS_BUSY)
                    .with_retry_after_ms(5_000),
            )
            .await;
            let (id, call) = peer.request().await;
            assert_eq!(call, UpdateCall::Manifest { version: V2 });
            let json = UpdateReply::ok(ManifestReply {
                manifest: "{}".into(),
                signature: None,
            })
            .encode()
            .unwrap();
            for f in split_response(id, 0, &json) {
                peer.send(UpdateDownstream::Response(f)).await;
            }
            assert!(peer.recv().await.is_none());
        });
        let mut conn = UpdateConnection::open(&server.endpoint(), &hello(), timeouts()).unwrap();
        let never = AtomicBool::new(false);
        let mut sink = Vec::new();
        let err = conn
            .download(V2, "a", 0, file.len() as u64, &mut sink, |_| {}, &never)
            .unwrap_err();
        let e = err.server_error().unwrap_or_else(|| panic!("{err:?}"));
        assert_eq!((e.code, e.has_reason(REASON_FILE_CHANGED)), (9000, true));
        assert_eq!(sink.len(), MAX_DATA_CHUNK, "the piece before the error was written");

        let err = conn
            .download(V2, "a", 0, file.len() as u64, &mut Vec::new(), |_| {}, &never)
            .unwrap_err();
        let e = err.server_error().unwrap_or_else(|| panic!("{err:?}"));
        assert_eq!((e.code, e.retriable, e.retry_after_ms), (6001, true, Some(5_000)));
        assert!(e.has_reason(REASON_DOWNLOADS_BUSY));

        assert_eq!(
            conn.manifest(V2).unwrap(),
            ManifestReply {
                manifest: "{}".into(),
                signature: None
            }
        );
        conn.close();
        server.finish();
    }

    /// Runs a download of a 100 000-byte file against a server that answers the request with
    /// `misbehave`; returns the error and what was written.
    fn misbehaving<F, Fut>(misbehave: F) -> (UpdateClientError, Vec<u8>, UpdateConnection, Scripted)
    where
        F: FnOnce(Peer, u32) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let server = serve(move |mut peer| async move {
            peer.hello(&offered()).await;
            let (id, _) = peer.request().await;
            misbehave(peer, id).await;
        });
        let mut conn = UpdateConnection::open(&server.endpoint(), &hello(), timeouts()).unwrap();
        let mut sink = Vec::new();
        let err = conn
            .download(V2, "f", 0, 100_000, &mut sink, |_| {}, &AtomicBool::new(false))
            .unwrap_err();
        (err, sink, conn, server)
    }

    #[test]
    fn pieces_must_follow_each_other_and_end_at_the_size() {
        let data = content(100_000);
        let d = data.clone();
        let (err, sink, mut conn, server) = misbehaving(move |mut peer, id| async move {
            peer.data(id, 0, &d[..1000], false).await;
            peer.data(id, 2000, &d[2000..3000], false).await;
        });
        assert!(
            matches!(&err, UpdateClientError::Protocol(t) if t.contains("starts at byte 2000 where 1000")),
            "{err:?}"
        );
        assert_eq!(sink.len(), 1000);
        assert!(
            matches!(conn.manifest(V2), Err(UpdateClientError::Closed)),
            "a violation leaves the connection unusable"
        );
        server.finish();

        let d = data.clone();
        let (err, _, _, server) = misbehaving(move |mut peer, id| async move {
            peer.data(id, 0, &d[..1000], true).await;
        });
        assert!(
            matches!(&err, UpdateClientError::Protocol(t) if t.contains("ended at byte 1000")),
            "{err:?}"
        );
        server.finish();

        let (err, _, _, server) = misbehaving(move |mut peer, id| async move {
            peer.data(id + 1, 0, &[1, 2, 3], false).await;
        });
        assert!(matches!(&err, UpdateClientError::Protocol(_)), "{err:?}");
        server.finish();

        let (err, _, _, server) = misbehaving(move |mut peer, id| async move {
            let json = UpdateReply::ok(ManifestReply {
                manifest: "{}".into(),
                signature: None,
            })
            .encode()
            .unwrap();
            peer.send(UpdateDownstream::Response(UpdateResponse {
                request_id: id,
                status: 0,
                is_last: true,
                json: json.into(),
            }))
            .await;
        });
        assert!(
            matches!(&err, UpdateClientError::Protocol(t) if t.contains("answered with JSON")),
            "{err:?}"
        );
        server.finish();
    }

    #[test]
    fn bytes_beyond_the_manifest_size_are_never_written() {
        let data = content(100_001);
        let d = data.clone();
        let (err, sink, _, server) = misbehaving(move |mut peer, id| async move {
            peer.data(id, 0, &d[..MAX_DATA_CHUNK], false).await;
            peer.data(id, MAX_DATA_CHUNK as u64, &d[MAX_DATA_CHUNK..], true).await;
        });
        assert!(
            matches!(&err, UpdateClientError::SizeExceeded { path, size: 100_000 } if path == "f"),
            "{err:?}"
        );
        assert_eq!(
            sink,
            &data[..MAX_DATA_CHUNK],
            "the piece reaching beyond the size was not written"
        );
        server.finish();
    }

    #[test]
    fn a_connection_lost_in_the_middle_of_a_file_keeps_what_arrived() {
        let data = content(100_000);
        let d = data.clone();
        let (err, sink, _, server) = misbehaving(move |mut peer, id| async move {
            peer.data(id, 0, &d[..MAX_DATA_CHUNK], false).await;
        });
        assert!(matches!(err, UpdateClientError::Closed), "{err:?}");
        assert!(err.is_connection_lost());
        assert_eq!(sink, &data[..MAX_DATA_CHUNK]);
        server.finish();
    }

    #[test]
    fn cancel_stops_a_stalled_download_quickly() {
        let server = serve(|mut peer| async move {
            peer.hello(&offered()).await;
            let (id, _) = peer.request().await;
            peer.data(id, 0, &[7; 1000], false).await;
            // Stalls until the client goes away.
            let _ = peer.recv().await;
        });
        let mut conn = UpdateConnection::open(&server.endpoint(), &hello(), timeouts()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let mut sink = Vec::new();
        let err = conn
            .download(V2, "f", 0, 100_000, &mut sink, |_| {}, &cancel)
            .unwrap_err();
        assert!(matches!(err, UpdateClientError::Cancelled), "{err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stopped after {:?}",
            started.elapsed()
        );
        assert_eq!(sink.len(), 1000);
        setter.join().unwrap();
        // A set flag stops the next call before anything is sent.
        drop(conn);
        server.finish();
        let server = serve(|mut peer| async move {
            peer.hello(&offered()).await;
            assert!(peer.recv().await.is_none(), "no request was sent");
        });
        let mut conn = UpdateConnection::open(&server.endpoint(), &hello(), timeouts()).unwrap();
        assert!(matches!(
            conn.download(V2, "f", 0, 1, &mut Vec::new(), |_| {}, &cancel),
            Err(UpdateClientError::Cancelled)
        ));
        conn.close();
        server.finish();
    }

    #[test]
    fn endpoints_and_errors() {
        let gw = Endpoint::Gateway {
            addr: "gw.example.com:8888".into(),
            trust: TrustAnchor::InsecureDev,
            backup_ports: vec![8889, 8890],
        };
        assert_eq!(gw.addr(), "gw.example.com:8888", "the primary address");
        assert!(gw.is_insecure());
        let verified = Endpoint::Gateway {
            addr: "gw.example.com:8888".into(),
            trust: TrustAnchor::CaPem(b"x".to_vec()),
            backup_ports: Vec::new(),
        };
        assert!(!verified.is_insecure());
        let direct = Endpoint::Direct {
            addr: "127.0.0.1:7780".into(),
        };
        assert!(!direct.is_insecure() && direct.addr() == "127.0.0.1:7780");
        // An unusable trust anchor fails before anything is dialed.
        let err = check(&verified, &hello(), timeouts()).unwrap_err();
        assert!(matches!(err, UpdateClientError::Tls(_)), "{err:?}");
        assert!(!err.is_connection_lost());
        // So do backup ports that are not ports.
        let zero = Endpoint::Gateway {
            addr: "127.0.0.1:1".into(),
            trust: TrustAnchor::InsecureDev,
            backup_ports: vec![0],
        };
        assert!(matches!(
            check(&zero, &hello(), timeouts()),
            Err(UpdateClientError::Config(_))
        ));
        let refused = check(
            &Endpoint::Direct {
                addr: format!("127.0.0.1:{}", unused_port()),
            },
            &hello(),
            timeouts(),
        )
        .unwrap_err();
        assert!(matches!(refused, UpdateClientError::Io(_)), "{refused:?}");
        assert!(refused.is_connection_lost());
        assert_eq!(UpdateClientError::Cancelled.to_string(), "cancelled");
        let size = UpdateClientError::SizeExceeded {
            path: "a.exe".into(),
            size: 3,
        };
        assert_eq!(
            size.to_string(),
            "a.exe: the server sent more than the 3 bytes of the manifest"
        );
    }

    fn unused_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }
}
