//! One manager connection: relay header, login, then requests, heartbeats and events until the
//! connection closes or the session is revoked.
//!
//! A reader loop decodes upstream frames; each request runs in its own task (at most
//! `max_inflight_per_session` at once) and queues its answer frames; a writer task sends the
//! queued frames and events in order and closes the connection after a `session.revoked` event.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::BytesMut;
use kunlun_common::manager::event::Event;
use kunlun_common::manager::model::{StoreMode, UserStatus};
use kunlun_common::manager::{
    Call, LoginCredential, LoginRequest, LoginResult, ManagerError, Op, Reply, StoreUnavailableReason,
};
use kunlun_common::wire::client::{CodecError, Heartbeat};
use kunlun_common::wire::manager::{
    split_response, ManagerDownstream, ManagerEvent, ManagerLoginResponse, ManagerRequest, ManagerServerCodec,
    ManagerUpstream,
};
use kunlun_common::wire::relay::{RelayHeader, RELAY_HEADER_LEN, RELAY_HEADER_MAGIC};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use tokio_util::codec::{Decoder, Encoder};
use tracing::{debug, info, warn};

use super::auth::login_failed;
use super::ops::{self, Principal, SessionCtx};
use super::sessions::{Outbound, SessionRegistry};
use super::ManagerContext;
use crate::store::actor::now_us;

/// Depth of a connection's outbound queue.
const OUTBOUND_QUEUE: usize = 256;

/// Why reading a frame stopped.
#[derive(Debug)]
enum ReadEnd {
    Timeout,
    Closed,
    Bad(String),
}

/// Reads until `buf` holds `n` bytes or `deadline` passes.
async fn fill<R: AsyncRead + Unpin>(r: &mut R, buf: &mut BytesMut, n: usize, deadline: Instant) -> Result<(), ReadEnd> {
    while buf.len() < n {
        match tokio::time::timeout_at(deadline, r.read_buf(buf)).await {
            Err(_) => return Err(ReadEnd::Timeout),
            Ok(Ok(0)) => return Err(ReadEnd::Closed),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(ReadEnd::Bad(e.to_string())),
        }
    }
    Ok(())
}

/// Reads one upstream frame before `deadline`.
async fn next_frame<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut BytesMut,
    deadline: Instant,
) -> Result<ManagerUpstream, ReadEnd> {
    loop {
        match ManagerServerCodec.decode(buf) {
            Ok(Some(m)) => return Ok(m),
            Ok(None) => {}
            Err(CodecError::Io(e)) => return Err(ReadEnd::Bad(e.to_string())),
            Err(CodecError::Wire(e)) => return Err(ReadEnd::Bad(e.to_string())),
        }
        match tokio::time::timeout_at(deadline, r.read_buf(buf)).await {
            Err(_) => return Err(ReadEnd::Timeout),
            Ok(Ok(0)) => return Err(ReadEnd::Closed),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(ReadEnd::Bad(e.to_string())),
        }
    }
}

async fn send_now(stream: &mut TcpStream, msg: &ManagerDownstream) {
    let mut out = BytesMut::new();
    if ManagerServerCodec.encode(msg, &mut out).is_ok() {
        let _ = stream.write_all(&out).await;
        let _ = stream.flush().await;
    }
}

fn login_response(reply: &Reply<LoginResult>) -> ManagerDownstream {
    let json = reply.encode().unwrap_or_else(|_| br#"{"error":{"code":9000,"slug":"internal_error","retriable":false,"reason":null,"retry_after_ms":null,"request_id":null,"in_doubt":null,"since_us":null,"message":"cannot encode the answer"}}"#.to_vec());
    ManagerDownstream::LoginResponse(ManagerLoginResponse {
        status: reply.status(),
        json: json.into(),
    })
}

/// Serves one accepted connection from `peer`.
pub async fn serve(
    ctx: Arc<ManagerContext>,
    mut stream: TcpStream,
    peer: SocketAddr,
    relay_allowed: bool,
    _permit: OwnedSemaphorePermit,
) {
    let _ = stream.set_nodelay(true);
    let deadline = Instant::now() + Duration::from_millis(ctx.cfg.handshake_timeout_ms);
    let mut buf = BytesMut::with_capacity(4096);
    if let Err(e) = fill(&mut stream, &mut buf, 4, deadline).await {
        debug!("system.manager: handshake.ended peer=\"{peer}\" err={e:?}");
        return;
    }
    let client = if buf[..4] == RELAY_HEADER_MAGIC {
        if !relay_allowed {
            warn!("system.manager: relay.not_allowed peer=\"{peer}\"");
            return;
        }
        if let Err(e) = fill(&mut stream, &mut buf, RELAY_HEADER_LEN, deadline).await {
            warn!("system.manager: relay.header.incomplete peer=\"{peer}\" err={e:?}");
            return;
        }
        let head = buf.split_to(RELAY_HEADER_LEN);
        let mut raw = [0u8; RELAY_HEADER_LEN];
        raw.copy_from_slice(&head);
        match RelayHeader::decode(&raw) {
            Ok(h) => h.client_addr(),
            Err(e) => {
                warn!("system.manager: relay.header.invalid peer=\"{peer}\" err=\"{e}\"");
                return;
            }
        }
    } else if peer.ip().to_canonical().is_loopback() {
        peer
    } else {
        warn!("system.manager: relay.header.missing peer=\"{peer}\"");
        return;
    };
    let login = match next_frame(&mut stream, &mut buf, deadline).await {
        Ok(ManagerUpstream::Login(l)) => l,
        Ok(other) => {
            ctx.metrics.logins.inc("invalid");
            warn!(
                "system.manager: login.expected client=\"{client}\" got={:?}",
                other.msg_type()
            );
            let e = ManagerError::from_code(2205, "the first frame of a manager connection is a login (0x02)");
            send_now(&mut stream, &login_response(&Reply::err(e))).await;
            return;
        }
        Err(e) => {
            debug!("system.manager: login.not_received client=\"{client}\" err={e:?}");
            return;
        }
    };
    let (session, reply) = match login_once(&ctx, &login.json, client).await {
        Ok((sess, result)) => (sess, Reply::ok(result)),
        Err(e) => {
            send_now(&mut stream, &login_response(&Reply::err(e))).await;
            return;
        }
    };
    send_now(&mut stream, &login_response(&reply)).await;
    run_session(ctx, stream, buf, session).await;
}

/// Checks the login; on success the session exists (registered by the caller). Failed password
/// logins count against the username from `client` (the relay header's client address, or the
/// loopback peer of a direct connection) and against `client` itself ([`super::auth::LoginGuard`]).
async fn login_once(
    ctx: &Arc<ManagerContext>,
    json: &[u8],
    client: SocketAddr,
) -> Result<(SessionCtx, LoginResult), ManagerError> {
    let req = LoginRequest::decode(json).map_err(|e| {
        ctx.metrics.logins.inc("invalid");
        e.to_error()
    })?;
    if req.protocol_version == 0 {
        ctx.metrics.logins.inc("invalid");
        return Err(ManagerError::from_code(4005, "protocol_version must be at least 1"));
    }
    let mode = ctx.store.mode();
    if mode.mode == StoreMode::Degraded {
        ctx.metrics.logins.inc("degraded");
        info!(
            "system.manager: login.degraded client=\"{client}\" reason=\"{}\"",
            mode.reason.as_deref().unwrap_or("")
        );
        return Err(ManagerError::store_unavailable(
            StoreUnavailableReason::Degraded,
            10_000,
            mode.since_us,
        ));
    }
    let now = now_us();
    let source = client.ip();
    let (user_id, resumed) = match &req.credential {
        LoginCredential::Password { username, password } => {
            ctx.guard.check(username, source, now).inspect_err(|_| {
                ctx.metrics.logins.inc("locked");
                info!("system.manager: login.locked user={username} client=\"{client}\"");
            })?;
            let found = ctx
                .store
                .read()
                .user_by_name(username)
                .map(|u| (u.id, u.password_hash.clone(), u.status, u.locked_until_us));
            let ok = ctx
                .passwords
                .verify(found.as_ref().map(|f| f.1.clone()), password)
                .await;
            if !ok {
                ctx.metrics.logins.inc("failed");
                match ctx.guard.fail(username, source, now) {
                    Some(until) => {
                        warn!("system.manager: login.locked user={username} client=\"{client}\" until_us={until}")
                    }
                    None => info!("system.manager: login.failed user={username} client=\"{client}\""),
                }
                return Err(login_failed("invalid_credentials", "wrong username or password"));
            }
            let (id, _, status, stored_lock) = found.unwrap_or((0, String::new(), UserStatus::Disabled, None));
            if stored_lock.is_some_and(|t| t > now) {
                ctx.metrics.logins.inc("locked");
                return Err(login_failed("locked", "the username is locked"));
            }
            if status != UserStatus::Active {
                ctx.metrics.logins.inc("disabled");
                info!("system.manager: login.disabled user={username} client=\"{client}\"");
                return Err(ManagerError::from_code(2201, "the user is disabled"));
            }
            ctx.guard.succeed(username, source, id, now);
            (id, None)
        }
        LoginCredential::Resume { token } => {
            let Some(r) = ctx.tokens.redeem(token, now) else {
                ctx.metrics.logins.inc("failed");
                info!("system.manager: login.resume.invalid client=\"{client}\"");
                return Err(login_failed("invalid_token", "the resume token is unknown or expired"));
            };
            let active = ctx.store.read().user(r.user_id).map(|u| (u.status, u.username.clone()));
            match active {
                Some((UserStatus::Active, name)) => {
                    ctx.guard.succeed(&name, source, r.user_id, now);
                    (r.user_id, Some(r.old_session))
                }
                _ => {
                    ctx.metrics.logins.inc("disabled");
                    return Err(ManagerError::from_code(2201, "the user is disabled"));
                }
            }
        }
    };
    if let Some(old) = resumed {
        ctx.sessions.revoke_session(old, "resumed");
    }
    let session_id = ctx.sessions.next_id();
    let sess = SessionCtx {
        session_id,
        user_id,
        peer_ip: client.ip().to_string(),
        client_version: req.client_version.clone(),
    };
    let principal = {
        let state = ctx.store.read();
        Principal::of(&state, &sess)?
    };
    let info = ops::session::session_info(ctx, &principal)?;
    let token = ctx.tokens.issue(user_id, session_id, now);
    ctx.metrics.logins.inc(if resumed.is_some() { "resumed" } else { "ok" });
    info!(
        "system.manager: login.ok user={} id={user_id} session={session_id} client=\"{client}\" resumed={} must_change={}",
        principal.username,
        resumed.is_some(),
        principal.must_change_password
    );
    Ok((
        sess,
        LoginResult {
            session: info,
            resume_token: token,
            resume_expires_us: now + ctx.tokens.ttl_us(),
        },
    ))
}

/// Requests, heartbeats and events of a logged-in session.
async fn run_session(ctx: Arc<ManagerContext>, stream: TcpStream, mut buf: BytesMut, sess: SessionCtx) {
    let session_id = sess.session_id;
    let (tx, rx) = mpsc::channel::<Outbound>(OUTBOUND_QUEUE);
    let peer = stream
        .peer_addr()
        .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
    ctx.sessions.register(session_id, sess.user_id, peer, tx.clone());
    // The current mode, so a client sees it without waiting for a change.
    let _ = tx.try_send(Outbound::Event(super::mode_event(&ctx.store.mode())));
    let (mut reader, writer) = stream.into_split();
    let mut writer_task = tokio::spawn(write_loop(writer, rx));
    let inflight = Arc::new(Semaphore::new(ctx.cfg.max_inflight_per_session));
    let idle = Duration::from_millis(ctx.cfg.idle_timeout_ms);
    let end = loop {
        let deadline = Instant::now() + idle;
        tokio::select! {
            _ = &mut writer_task => break "closed by the server".to_string(),
            frame = next_frame(&mut reader, &mut buf, deadline) => match frame {
                Ok(ManagerUpstream::Request(req)) => {
                    let Ok(permit) = inflight.clone().acquire_owned().await else {
                        break "stopping".to_string();
                    };
                    tokio::spawn(handle_request(ctx.clone(), sess.clone(), req, tx.clone(), permit));
                }
                Ok(ManagerUpstream::Heartbeat(_)) => {
                    let ts_ms = u64::try_from(now_us() / 1_000).unwrap_or(0);
                    let _ = tx.send(Outbound::Frame(ManagerDownstream::Heartbeat(Heartbeat { ts_ms }))).await;
                }
                Ok(ManagerUpstream::Login(_)) => break "a second login on the connection".to_string(),
                Err(ReadEnd::Timeout) => break format!("no frame for {} ms", idle.as_millis()),
                Err(ReadEnd::Closed) => break "closed by the client".to_string(),
                Err(ReadEnd::Bad(e)) => break format!("bad frame: {e}"),
            },
        }
    };
    ctx.sessions.remove(session_id);
    ctx.tokens.release(session_id, now_us());
    drop(tx);
    if !writer_task.is_finished() {
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut writer_task).await;
        writer_task.abort();
    }
    info!(
        "system.manager: session.closed session={session_id} user={} reason=\"{end}\"",
        sess.user_id
    );
}

async fn handle_request(
    ctx: Arc<ManagerContext>,
    sess: SessionCtx,
    req: ManagerRequest,
    tx: mpsc::Sender<Outbound>,
    _permit: OwnedSemaphorePermit,
) {
    let started = Instant::now();
    let (reply, op, logout): (Reply<Value>, &str, bool) = match Call::decode(&req.json) {
        Err(e) => (Reply::err(e.to_error()), "?", false),
        Ok(call) => {
            let op = call.op.name();
            let logout = matches!(call.op, Op::SessionLogout(_));
            let r = ops::execute(&ctx, &sess, call).await;
            let ok = r.error.is_none();
            (r, op, logout && ok)
        }
    };
    ctx.metrics
        .requests
        .inc(if reply.error.is_none() { "ok" } else { "error" });
    let status = reply.status();
    debug!(
        "system.manager: request session={} id={} op={op} status={status} ms={}",
        sess.session_id,
        req.request_id,
        started.elapsed().as_millis()
    );
    let json = reply.encode().unwrap_or_else(|e| format!(r#"{{"error":{{"code":9000,"slug":"internal_error","retriable":false,"reason":null,"retry_after_ms":null,"request_id":null,"in_doubt":null,"since_us":null,"message":"cannot encode the answer: {e}"}}}}"#).into_bytes());
    for frame in split_response(req.request_id, status, &json) {
        if tx
            .send(Outbound::Frame(ManagerDownstream::Response(frame)))
            .await
            .is_err()
        {
            return;
        }
    }
    if logout {
        let _ = tx.send(Outbound::Revoke("logged_out".into())).await;
    }
}

async fn write_loop(mut w: tokio::net::tcp::OwnedWriteHalf, mut rx: mpsc::Receiver<Outbound>) {
    let mut seq = 0u64;
    let mut out = BytesMut::with_capacity(8192);
    while let Some(item) = rx.recv().await {
        let (msg, last) = match item {
            Outbound::Frame(f) => (f, false),
            Outbound::Event(body) => {
                seq += 1;
                (event_frame(seq, body), false)
            }
            Outbound::Revoke(reason) => {
                seq += 1;
                (event_frame(seq, SessionRegistry::revoked_event(&reason)), true)
            }
        };
        out.clear();
        if ManagerServerCodec.encode(&msg, &mut out).is_err() {
            continue;
        }
        if w.write_all(&out).await.is_err() {
            return;
        }
        if last {
            let _ = w.flush().await;
            let _ = w.shutdown().await;
            return;
        }
    }
    let _ = w.shutdown().await;
}

fn event_frame(seq: u64, body: kunlun_common::manager::EventBody) -> ManagerDownstream {
    let ev = Event {
        seq,
        ts_us: now_us(),
        body,
    };
    let json = ev.encode().unwrap_or_default();
    ManagerDownstream::Event(ManagerEvent { json: json.into() })
}
