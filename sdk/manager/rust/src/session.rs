//! One logged-in connection: the login handshake, then a single loop that reads downstream
//! frames, writes queued upstream frames, sends heartbeats, and detects a dead peer.
//!
//! - Frames are split with the client frame codec and decoded one by one: `0xB0` frames go to
//!   the response assembler and the complete answer to the request waiting for it, `0xB1` events
//!   to the client, `0x7F` answers only refresh the liveness. A frame the client does not
//!   understand is logged and skipped; only a broken frame header ends the connection.
//! - A heartbeat goes out when nothing was sent for one interval, or nothing was received for one
//!   interval and no heartbeat went out during it; kunlun-system closes a connection without any
//!   frame for 60 s. No downstream traffic for twice the interval ends the connection.
//! - A `session.revoked` event names why kunlun-system is about to close the connection.

use std::time::Duration;

use futures::StreamExt;
use kunlun_common::manager::{Event, EventBody, LoginRequest, LoginResult, Reply};
use kunlun_common::wire::client::{CodecError, FrameCodec, Heartbeat};
use kunlun_common::wire::manager::{ManagerDownstream, ManagerLogin, ManagerUpstream, ResponseAssembler};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::codec::FramedRead;
use tracing::{debug, warn};

use crate::client::Shared;
use crate::error::Error;
use crate::event::DisconnectReason;

/// Frames written in one batch before a flush.
const WRITE_BATCH: usize = 64;
/// Time allowed to flush queued frames on a local close.
const CLOSE_FLUSH: Duration = Duration::from_secs(1);

/// Why a login handshake failed.
#[derive(Debug)]
pub(crate) enum HandshakeError {
    /// `0x82` with a non-zero status.
    Rejected(Box<kunlun_common::manager::ManagerError>),
    /// The connection closed before the answer (what a refused or banned address looks like).
    ClosedBeforeResponse,
    /// No answer in time.
    Timeout,
    /// The socket failed.
    Io(std::io::Error),
    /// The answer could not be decoded.
    Protocol(String),
}

impl From<HandshakeError> for Error {
    fn from(e: HandshakeError) -> Self {
        match e {
            HandshakeError::Rejected(e) => Error::LoginRejected(e),
            HandshakeError::ClosedBeforeResponse => Error::from(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before the login answer",
            )),
            HandshakeError::Timeout => Error::Timeout("the login answer"),
            HandshakeError::Io(e) => Error::from(e),
            HandshakeError::Protocol(p) => Error::Protocol(p),
        }
    }
}

/// A connection whose login was accepted.
pub(crate) struct Established<S> {
    reader: FramedRead<ReadHalf<S>, FrameCodec>,
    writer: WriteHalf<S>,
    /// The login's result.
    pub(crate) result: LoginResult,
}

fn is_disconnect(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::*;
    matches!(kind, UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe)
}

/// Sends the login and waits for its answer.
pub(crate) async fn handshake<S>(
    stream: S,
    login: &LoginRequest,
    timeout: Duration,
) -> Result<Established<S>, HandshakeError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let json = login
        .encode()
        .map_err(|e| HandshakeError::Protocol(format!("cannot encode the login: {e}")))?;
    let frame = ManagerUpstream::Login(ManagerLogin { json: json.into() })
        .to_frame()
        .map_err(|e| HandshakeError::Protocol(e.to_string()))?;
    let (rd, mut writer) = tokio::io::split(stream);
    let mut reader = FramedRead::new(rd, FrameCodec);
    let exchange = async {
        writer.write_all(&frame).await?;
        writer.flush().await?;
        Ok::<_, std::io::Error>(reader.next().await)
    };
    let first = match tokio::time::timeout(timeout, exchange).await {
        Err(_) => {
            return Err(HandshakeError::Timeout);
        }
        Ok(Err(e)) if is_disconnect(e.kind()) => {
            return Err(HandshakeError::ClosedBeforeResponse);
        }
        Ok(Err(e)) => {
            return Err(HandshakeError::Io(e));
        }
        Ok(Ok(None)) => {
            return Err(HandshakeError::ClosedBeforeResponse);
        }
        Ok(Ok(Some(Err(CodecError::Io(e))))) if is_disconnect(e.kind()) => {
            return Err(HandshakeError::ClosedBeforeResponse);
        }
        Ok(Ok(Some(Err(CodecError::Io(e))))) => {
            return Err(HandshakeError::Io(e));
        }
        Ok(Ok(Some(Err(CodecError::Wire(e))))) => {
            return Err(HandshakeError::Protocol(e.to_string()));
        }
        Ok(Ok(Some(Ok(raw)))) => raw,
    };
    let ManagerDownstream::LoginResponse(answer) =
        ManagerDownstream::from_raw(&first).map_err(|e| HandshakeError::Protocol(e.to_string()))?
    else {
        return Err(HandshakeError::Protocol(format!(
            "expected a login answer (0x82), got message type 0x{:02X}",
            first.msg_type
        )));
    };
    let reply = Reply::<LoginResult>::decode(&answer.json).map_err(HandshakeError::Protocol)?;
    match reply.into_result() {
        Ok(result) if answer.status == 0 => {
            debug!(
                "manager.client: login.ok session={} user={}",
                result.session.session_id, result.session.user.username
            );
            Ok(Established { reader, writer, result })
        }
        Ok(_) => Err(HandshakeError::Protocol(format!(
            "login answer with status {} carries a result",
            answer.status
        ))),
        Err(e) => Err(HandshakeError::Rejected(e)),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn heartbeat_frame() -> Vec<u8> {
    ManagerUpstream::Heartbeat(Heartbeat { ts_ms: now_ms() })
        .to_frame()
        .unwrap_or_default()
}

async fn write_frames<W: AsyncWrite + Unpin>(writer: &mut W, frames: &[Vec<u8>]) -> std::io::Result<()> {
    for f in frames {
        writer.write_all(f).await?;
    }
    writer.flush().await
}

/// Runs a logged-in connection until it ends.
pub(crate) async fn run<S>(
    est: Established<S>,
    out_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>,
    shared: &Shared,
) -> DisconnectReason
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let Established {
        mut reader, mut writer, ..
    } = est;
    let interval = shared.opts.heartbeat_interval;
    let start = Instant::now();
    let mut last_tx = start;
    let mut last_rx = start;
    let mut last_hb: Option<Instant> = None;
    let mut assembler = ResponseAssembler::default();
    let mut revoked: Option<String> = None;
    let closed = |revoked: &Option<String>, other: DisconnectReason| match revoked {
        Some(r) => DisconnectReason::Revoked(r.clone()),
        None => other,
    };

    loop {
        let quiet_since = last_tx.min(last_rx);
        let hb_due = match last_hb {
            Some(t) => (quiet_since + interval).max(t + interval),
            None => quiet_since + interval,
        };
        let dead_at = last_rx + interval * 2;
        let mut batch: Vec<Vec<u8>> = Vec::new();

        tokio::select! {
            _ = shared.cancel.cancelled() => {
                let mut rest = Vec::new();
                while let Ok(f) = out_rx.try_recv() {
                    rest.push(f);
                }
                let _ = tokio::time::timeout(CLOSE_FLUSH, async {
                    write_frames(&mut writer, &rest).await?;
                    writer.shutdown().await
                }).await;
                return DisconnectReason::ClientClosed;
            }
            item = reader.next() => {
                match item {
                    None => {
                        return closed(&revoked, DisconnectReason::ServerClosed);
                    }
                    Some(Err(CodecError::Io(e))) => {
                        return closed(&revoked, DisconnectReason::Io(e.to_string()));
                    }
                    Some(Err(CodecError::Wire(e))) => {
                        return closed(&revoked, DisconnectReason::Protocol(e.to_string()));
                    }
                    Some(Ok(raw)) => {
                        last_rx = Instant::now();
                        match ManagerDownstream::from_raw(&raw) {
                            Ok(ManagerDownstream::Response(f)) => {
                                let id = f.request_id;
                                match assembler.push(f) {
                                    Ok(Some(done)) => shared.complete(done.request_id, Ok(done)),
                                    Ok(None) => {}
                                    Err(e) => {
                                        warn!("manager.client: answer.garbled request={id} err=\"{e}\"");
                                        shared.complete(id, Err("bad_answer"));
                                    }
                                }
                            }
                            Ok(ManagerDownstream::Event(e)) => match Event::decode(&e.json) {
                                Ok(ev) => {
                                    if let EventBody::SessionRevoked(r) = &ev.body {
                                        revoked = Some(r.reason.clone());
                                    }
                                    shared.on_server_event(ev);
                                }
                                Err(err) => warn!("manager.client: event.undecodable err=\"{err}\""),
                            },
                            Ok(ManagerDownstream::Heartbeat(_)) => {}
                            Ok(ManagerDownstream::LoginResponse(_)) => debug!("manager.client: login.answer.unexpected"),
                            Err(e) => warn!("manager.client: frame.undecodable msg_type=0x{:02X} err=\"{e}\"", raw.msg_type),
                        }
                    }
                }
            }
            out = out_rx.recv() => {
                let Some(first) = out else {
                    return DisconnectReason::ClientClosed;
                };
                batch.push(first);
                while batch.len() < WRITE_BATCH {
                    match out_rx.try_recv() {
                        Ok(f) => batch.push(f),
                        Err(_) => break,
                    }
                }
            }
            _ = tokio::time::sleep_until(hb_due) => {
                batch.push(heartbeat_frame());
                last_hb = Some(Instant::now());
            }
            _ = tokio::time::sleep_until(dead_at) => {
                return closed(&revoked, DisconnectReason::HeartbeatTimeout);
            }
        }

        if !batch.is_empty() {
            // A peer that stops reading for as long as the dead-peer limit counts as gone.
            match tokio::time::timeout(interval * 2, write_frames(&mut writer, &batch)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return closed(&revoked, DisconnectReason::Io(e.to_string()));
                }
                Err(_) => {
                    return DisconnectReason::HeartbeatTimeout;
                }
            }
            last_tx = Instant::now();
        }
    }
}
