//! One logged-in connection: the login handshake, then a single loop that reads downstream
//! frames, writes queued upstream frames, sends heartbeats, and detects a dead peer.
//!
//! - Frames are split with `FrameCodec` and decoded one by one, so a frame the client does
//!   not understand is reported and skipped instead of ending the connection. Only a broken
//!   frame header (which makes resynchronisation impossible) ends it.
//! - A heartbeat is sent when nothing has been sent for one interval, or when nothing has
//!   been received for one interval and no heartbeat went out during it. Heartbeat answers
//!   are paired with sends in order to measure the round-trip time.
//! - No downstream traffic for twice the interval ends the connection.
//!
//! The transport is any `AsyncRead + AsyncWrite`, so tests run the same code over an
//! in-memory pipe.

use std::collections::VecDeque;
use std::time::Duration;

use futures::StreamExt;
use kunlun_common::wire::client::{
    CodecError, Credential, Downstream, FrameCodec, Heartbeat, Login, LoginResponse, Upstream,
};
use kunlun_common::wire::WireError;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_util::codec::FramedRead;
use tracing::debug;

use crate::client::{Inbound, Shared};
use crate::error::ClientError;
use crate::event::DisconnectReason;

/// Frames queued in one batch before a flush.
const WRITE_BATCH: usize = 64;
/// Time allowed to flush queued frames and close the TLS session on a local close.
const CLOSE_FLUSH: Duration = Duration::from_secs(1);

/// Work for the session loop.
#[derive(Debug)]
pub(crate) enum Outbound {
    /// An encoded upstream frame
    Frame(Vec<u8>),
    /// Send a heartbeat now and report its round-trip time
    Ping(oneshot::Sender<Duration>),
}

/// Why a login handshake failed.
#[derive(Debug)]
pub(crate) enum HandshakeError {
    /// `LoginResponse` with `accepted = 0`, or a `Reject` in its place
    Rejected { code: u16, text: String },
    /// The server closed the connection before answering (what an IP ban looks like)
    ClosedBeforeResponse,
    /// No answer within the login timeout
    Timeout,
    /// The socket failed
    Io(std::io::Error),
    /// The answer could not be decoded or was not a login answer
    Wire(WireError),
}

impl HandshakeError {
    pub(crate) fn closed_before_response(&self) -> bool {
        matches!(self, HandshakeError::ClosedBeforeResponse)
    }
}

impl From<HandshakeError> for ClientError {
    fn from(e: HandshakeError) -> Self {
        match e {
            HandshakeError::Rejected { code, text } => ClientError::LoginRejected { code, text },
            HandshakeError::ClosedBeforeResponse => ClientError::io(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before the login response",
            ),
            HandshakeError::Timeout => ClientError::Timeout("login response"),
            HandshakeError::Io(e) => ClientError::from(e),
            HandshakeError::Wire(e) => ClientError::Wire(e),
        }
    }
}

/// A connection whose login was accepted.
pub(crate) struct Established<S> {
    reader: FramedRead<ReadHalf<S>, FrameCodec>,
    writer: WriteHalf<S>,
    /// The accepted login response
    pub(crate) response: LoginResponse,
}

fn is_disconnect(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::*;
    matches!(kind, UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe)
}

/// Sends the login and waits for its answer.
pub(crate) async fn handshake<S>(stream: S, login: Login, timeout: Duration) -> Result<Established<S>, HandshakeError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let account = login.full_account;
    let frame = Upstream::Login(login).to_frame().map_err(HandshakeError::Wire)?;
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
            return Err(HandshakeError::Wire(e));
        }
        Ok(Ok(Some(Ok(raw)))) => raw,
    };
    match Downstream::from_raw(&first).map_err(HandshakeError::Wire)? {
        Downstream::LoginResponse(r) if r.accepted => {
            debug!(
                "client.session: login.accepted account={account} session_id={}",
                r.session_id
            );
            Ok(Established {
                reader,
                writer,
                response: r,
            })
        }
        Downstream::LoginResponse(r) => Err(HandshakeError::Rejected {
            code: r.reject_code,
            text: r.text,
        }),
        Downstream::Reject(r) => Err(HandshakeError::Rejected {
            code: r.code,
            text: r.text,
        }),
        other => Err(HandshakeError::Wire(WireError::InvalidField {
            field: "msg_type",
            reason: format!(
                "expected a login response, got message type 0x{:02X}",
                other.msg_type().as_u8()
            ),
        })),
    }
}

/// Builds the login message for a password credential.
pub(crate) fn password_login(account: kunlun_common::account_id::FullAccount, password: &str) -> Login {
    Login {
        full_account: account,
        credential: Credential::Password(password.to_string()),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn heartbeat_frame() -> Result<Vec<u8>, WireError> {
    Upstream::Heartbeat(Heartbeat { ts_ms: now_ms() }).to_frame()
}

async fn write_frames<W: AsyncWrite + Unpin>(writer: &mut W, frames: &[Vec<u8>]) -> std::io::Result<()> {
    for f in frames {
        writer.write_all(f).await?;
    }
    writer.flush().await
}

/// Heartbeats sent and not yet answered, oldest first.
#[derive(Default)]
struct Pings {
    sent: VecDeque<(Instant, Option<oneshot::Sender<Duration>>)>,
}

impl Pings {
    fn sent(&mut self, at: Instant, waiter: Option<oneshot::Sender<Duration>>) {
        self.sent.push_back((at, waiter));
    }

    /// Pairs an answer with the oldest send; records the round-trip time, then wakes the
    /// caller waiting for it.
    fn answered(&mut self, at: Instant, shared: &Shared) {
        let Some((sent_at, waiter)) = self.sent.pop_front() else {
            return;
        };
        let rtt = at.saturating_duration_since(sent_at);
        shared.set_rtt(rtt);
        if let Some(w) = waiter {
            let _ = w.send(rtt);
        }
    }
}

/// Runs a logged-in connection until it ends.
pub(crate) async fn run<S>(
    est: Established<S>,
    out_rx: &mut mpsc::UnboundedReceiver<Outbound>,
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
    let mut pings = Pings::default();
    let mut shutdown_notified = false;
    let closed = |shutdown_notified: bool, other: DisconnectReason| {
        if shutdown_notified {
            DisconnectReason::ServiceShutdown
        } else {
            other
        }
    };

    loop {
        let quiet_since = last_tx.min(last_rx);
        let hb_due = match last_hb {
            Some(t) => (quiet_since + interval).max(t + interval),
            None => quiet_since + interval,
        };
        let dead_at = last_rx + interval * 2;
        let mut batch: Vec<Vec<u8>> = Vec::new();

        // Unbiased: a burst in one direction must not starve the other.
        tokio::select! {
            _ = shared.cancel.cancelled() => {
                let mut rest = Vec::new();
                while let Ok(item) = out_rx.try_recv() {
                    if let Outbound::Frame(f) = item {
                        rest.push(f);
                    }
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
                        return closed(shutdown_notified, DisconnectReason::ServerClosed);
                    }
                    Some(Err(CodecError::Io(e))) => {
                        return closed(shutdown_notified, DisconnectReason::Io(e.to_string()));
                    }
                    Some(Err(CodecError::Wire(e))) => {
                        return DisconnectReason::Protocol(e.to_string());
                    }
                    Some(Ok(raw)) => {
                        let now = Instant::now();
                        last_rx = now;
                        match shared.on_frame(raw) {
                            Inbound::Heartbeat => pings.answered(now, shared),
                            Inbound::ShutdownNotice => {
                                shutdown_notified = true;
                            }
                            Inbound::Other => {}
                        }
                    }
                }
            }
            out = out_rx.recv() => {
                let Some(first) = out else {
                    return DisconnectReason::ClientClosed;
                };
                let mut next = Some(first);
                while let Some(item) = next.take() {
                    match item {
                        Outbound::Frame(f) => batch.push(f),
                        Outbound::Ping(w) => {
                            match heartbeat_frame() {
                                Ok(f) => batch.push(f),
                                Err(e) => {
                                    return DisconnectReason::Protocol(e.to_string());
                                }
                            }
                            let now = Instant::now();
                            pings.sent(now, Some(w));
                            last_hb = Some(now);
                        }
                    }
                    if batch.len() < WRITE_BATCH {
                        next = out_rx.try_recv().ok();
                    }
                }
            }
            _ = tokio::time::sleep_until(hb_due) => {
                match heartbeat_frame() {
                    Ok(f) => batch.push(f),
                    Err(e) => {
                        return DisconnectReason::Protocol(e.to_string());
                    }
                }
                let now = Instant::now();
                pings.sent(now, None);
                last_hb = Some(now);
            }
            _ = tokio::time::sleep_until(dead_at) => {
                return DisconnectReason::HeartbeatTimeout;
            }
        }

        if !batch.is_empty() {
            // A peer that stops reading for as long as the dead-peer limit counts as gone.
            match tokio::time::timeout(interval * 2, write_frames(&mut writer, &batch)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return closed(shutdown_notified, DisconnectReason::Io(e.to_string()));
                }
                Err(_) => {
                    return DisconnectReason::HeartbeatTimeout;
                }
            }
            last_tx = Instant::now();
        }
    }
}
