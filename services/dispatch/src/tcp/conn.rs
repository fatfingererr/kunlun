//! Shared client connection lifecycle: login, open session, uplink loop, and close.
//!
//! Relay (Internet) and DMA connections follow the same flow after their first frame, differing
//! only in login authentication (see [`crate::tcp::login`]).
//!
//! - `FrameCodec` splits inbound frames and `Upstream::from_raw` parses each one. Invalid frame
//!   content produces a Reject without closing the connection; invalid frame length is a protocol error.
//! - A separate writer task sends frames from the session downlink queue. On session close, it
//!   attempts to flush queued frames before closing, subject to slow-consumer limits.
//! - `SessionOpened` reaches account before the login response is sent, so account sees the session before orders.
//! - Right after the login response, and before any upstream message is handled, the session gets
//!   the system announcements still lasting (tombstones of ended ones included; [`crate::announce`]).
//! - Login success, login failure, and session close are recorded on the audit sink (see
//!   [`crate::audit`]); recording never blocks the connection.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use kunlun_common::ip_defense::{ConnectionPermit, FailureKind};
use kunlun_common::wire::client::{CodecError, FrameCodec};
use kunlun_common::wire::link::{CloseReason, SessionOrigin};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::time::Instant;
use tokio_util::codec::FramedRead;
use tracing::{debug, info, warn};

use crate::audit;
use crate::bootstrap::Context;
use crate::session::{SessionHandle, SessionMeta, SessionOutbound};
use crate::tcp::login::{self, LoginFailure};
use crate::tcp::reject::{login_accepted_frame, login_rejected_frame, now_ms, reject_frame};
use crate::tcp::upstream::{handle_frame, FrameOutcome};

/// Deadline for draining queued frames on close.
const CLOSE_DRAIN: Duration = Duration::from_millis(300);

/// Handle a client connection that passed the accept gate and relay-header or TLS checks.
pub async fn serve<S>(
    ctx: Arc<Context>,
    stream: S,
    origin: SessionOrigin,
    client: SocketAddr,
    deadline: Instant,
    permit: ConnectionPermit,
) where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (rd, mut wr) = tokio::io::split(stream);
    let mut reader = FramedRead::new(rd, FrameCodec);
    let client_ip = client.ip().to_canonical();

    // 1. First frame, before the handshake deadline.
    let first = match tokio::time::timeout_at(deadline, reader.next()).await {
        Err(_) => {
            ctx.metrics.inc(&ctx.metrics.handshake_timeouts);
            ctx.blacklist.record_failure(client_ip, FailureKind::SlowHandshake);
            debug!("dispatch.conn: handshake.timeout origin={origin:?} peer=\"{client}\"");
            return;
        }
        Ok(None) => {
            return;
        }
        Ok(Some(Err(e))) => {
            ctx.metrics.inc(&ctx.metrics.protocol_errors);
            ctx.blacklist.record_failure(client_ip, FailureKind::BadFrame);
            warn!("dispatch.conn: first.frame.invalid origin={origin:?} peer=\"{client}\" err=\"{e}\"");
            return;
        }
        Ok(Some(Ok(f))) => f,
    };

    // 2. Login.
    let verifiers = login::Verifiers {
        auth: ctx.auth.as_ref(),
        dma_acl: ctx.dma_acl.as_ref(),
        backoff: &ctx.login_backoff,
        metrics: &ctx.metrics,
    };
    let verified = login::authenticate(verifiers, origin, client_ip, now_ms(), &first).await;
    let ok = match verified {
        Ok(ok) => ok,
        Err(fail) => {
            reject_login(&ctx, &mut wr, origin, client, first.msg_type, fail).await;
            return;
        }
    };
    ctx.metrics.inc(&ctx.metrics.login_ok);

    // 3. Open session, start writer, notify account, and confirm login.
    let meta = SessionMeta {
        origin,
        full_account: ok.full_account,
        peer: client,
        user_id: ok.user_id,
        opened_ms: now_ms(),
        rate_limit_per_sec: ok.rate_limit_per_sec,
    };
    let (guard, handle, outbound) = ctx.sessions.open(meta);
    info!(
        "dispatch.session: opened session_id={} origin={origin:?} account={} peer=\"{client}\"",
        handle.id(),
        handle.full_account()
    );
    ctx.audit.record(audit::login(&handle));
    let writer = tokio::spawn(writer_task(wr, outbound, handle.clone()));
    ctx.link.announce(&handle).await;
    handle.deliver(login_accepted_frame(ok.full_account, handle.id()));
    if let Some(hub) = &ctx.announce {
        hub.replay_to(&handle);
    }

    // 4. Uplink loop.
    let reason = business_loop(&ctx, &handle, &mut reader).await;
    handle.close(reason);
    // The first close reason wins (for example a slow-consumer close before the loop noticed).
    ctx.audit.record(audit::session_closed(
        &handle,
        handle.close_reason().unwrap_or(reason),
        now_ms(),
    ));
    let _ = tokio::time::timeout(CLOSE_DRAIN + Duration::from_millis(200), writer).await;
    drop(guard);
    drop(permit);
}

async fn reject_login<S>(
    ctx: &Context,
    wr: &mut WriteHalf<S>,
    origin: SessionOrigin,
    client: SocketAddr,
    first_msg_type: u8,
    fail: LoginFailure,
) where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    ctx.metrics.inc(&ctx.metrics.login_failed);
    let ip = client.ip().to_canonical();
    let escalation = ctx.blacklist.record_failure(ip, fail.failure);
    warn!(
        "dispatch.conn: login.failed origin={origin:?} peer=\"{client}\" account={} code={} text=\"{}\" failures={}",
        fail.full_account.map(|f| f.to_string()).unwrap_or_else(|| "-".into()),
        fail.code.as_u16(),
        fail.text,
        escalation.escalate_count
    );
    ctx.audit.record(audit::login_failed(origin, client, &fail));
    // Return LoginResponse when the account can be decoded; otherwise reject a non-Login first frame (for example, 2205 not_logged_in).
    let frame = match fail.full_account {
        Some(fa) => login_rejected_frame(fa, fail.code, &fail.text),
        None => reject_frame(fail.code, first_msg_type, 0, &fail.text),
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        wr.write_all(&frame).await?;
        wr.flush().await
    })
    .await;
    let _ = tokio::time::timeout(Duration::from_millis(200), wr.shutdown()).await;
}

async fn business_loop<S>(
    ctx: &Context,
    handle: &Arc<SessionHandle>,
    reader: &mut FramedRead<ReadHalf<S>, FrameCodec>,
) -> CloseReason
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let idle = Duration::from_millis(ctx.cfg.limits.idle_timeout_ms);
    let max_errors = ctx.cfg.limits.max_protocol_errors.max(1);
    let mut consecutive_errors: u32 = 0;
    loop {
        let next = async {
            if idle.is_zero() {
                Ok(reader.next().await)
            } else {
                tokio::time::timeout(idle, reader.next()).await
            }
        };
        let item = tokio::select! {
            biased;
            _ = handle.closed() => return handle.close_reason().unwrap_or(CloseReason::Other),
            r = next => r,
        };
        let frame = match item {
            Err(_) => {
                return CloseReason::Timeout;
            }
            Ok(None) => {
                return CloseReason::ClientClosed;
            }
            Ok(Some(Err(CodecError::Io(_)))) => {
                return CloseReason::ClientClosed;
            }
            Ok(Some(Err(CodecError::Wire(e)))) => {
                ctx.metrics.inc(&ctx.metrics.protocol_errors);
                warn!("dispatch.conn: frame.invalid session_id={} err=\"{e}\"", handle.id());
                return CloseReason::ProtocolError;
            }
            Ok(Some(Ok(f))) => f,
        };
        match handle_frame(ctx, handle, frame).await {
            FrameOutcome::Handled => {
                consecutive_errors = 0;
            }
            FrameOutcome::ProtocolError => {
                consecutive_errors += 1;
                if consecutive_errors >= max_errors {
                    warn!(
                        "dispatch.conn: too.many.protocol.errors session_id={} count={consecutive_errors}",
                        handle.id()
                    );
                    return CloseReason::ProtocolError;
                }
            }
        }
    }
}

/// Write a session's downlink queue to the socket.
async fn writer_task<W>(mut wr: W, mut out: SessionOutbound, handle: Arc<SessionHandle>)
where
    W: AsyncWrite + Unpin,
{
    loop {
        let frame = tokio::select! {
            biased;
            _ = handle.closed() => break,
            f = out.recv() => match f {
                Some(f) => f,
                None => break,
            },
        };
        let wrote = tokio::select! {
            biased;
            _ = handle.closed() => break,
            r = write_batch(&mut wr, frame, &mut out) => r,
        };
        if wrote.is_err() {
            handle.close(CloseReason::ClientClosed);
            break;
        }
    }
    if handle.close_reason() != Some(CloseReason::SlowConsumer) {
        let _ = tokio::time::timeout(CLOSE_DRAIN, async {
            while let Some(f) = out.try_recv() {
                wr.write_all(&f).await?;
            }
            wr.flush().await
        })
        .await;
    }
    let _ = tokio::time::timeout(Duration::from_millis(200), wr.shutdown()).await;
}

/// Write one frame and any other ready queued frames before flushing.
async fn write_batch<W>(wr: &mut W, first: bytes::Bytes, out: &mut SessionOutbound) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    wr.write_all(&first).await?;
    let mut n = 1;
    while n < 64 {
        let Some(f) = out.try_recv() else {
            break;
        };
        wr.write_all(&f).await?;
        n += 1;
    }
    wr.flush().await
}
