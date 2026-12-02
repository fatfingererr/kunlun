//! Accept loop and per-connection handling.
//!
//! Every listener (`[gateway] bind` and each backup port) runs its own accept loop with the same
//! shared [`Gateway`], so a connection is handled the same whichever port it came in on; an accept
//! failure only pauses the loop of its own listener.
//!
//! ```text
//! Accept -> blocklist and connection gate -> TLS handshake -> first login frame before deadline
//! -> 0x01 Login:        connect to dispatch relay    -> write RelayHeader and Login -> bidirectional relay
//! -> 0x02 ManagerLogin: connect to kunlun-system K24 -> write RelayHeader and login -> bidirectional relay
//! -> 0x03 UpdateHello:  connect to kunlun-system K29 -> write RelayHeader and hello -> bidirectional relay
//! ```
//!
//! The handshake deadline starts at accept and covers TLS and the first frame. Subsequent relay
//! traffic has no such deadline. If dispatch is unreachable, send a login response indicating
//! temporary dispatch unavailability before closing. A manager login gets a `0x82` with E6003
//! when kunlun-system is unreachable or `[manager]` is off (`reason` `system_unavailable` or
//! `not_served`); an update hello gets a `0x83` with E6003 `system_unavailable` when
//! kunlun-system is unreachable and E4004 `not_served` when `[client_update]` is off. None of
//! these counts as a failure of the client's address. A manager login that kunlun-system refuses
//! for its credentials (a wrong username or password, or a username or address locked there)
//! counts as a login failure of the client's address, toward the same blocklist as protocol
//! failures.
//!
//! With `[market]` enabled every client socket gets TCP keepalive (`[market] client_keepalive`).
//! With `[market]`, `[bars]` or `[instruments]` enabled the relay runs with a [`Session`] that
//! answers those requests; the session ends with the relay, whatever ended it (client close, dispatch close,
//! I/O error, a dead peer found by keepalive, shutdown), and every subscription of the connection
//! ends with it.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use kunlun_common::graceful_shutdown::ShutdownToken;
use kunlun_common::ip_defense::{silent_reject, ConnectionPermit, FailureKind};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::relay::{self, ManagerLoginAnswer, RelayEnd};
use crate::relay_header::RelayHeader;
use crate::server::login::{
    manager_unavailable_response, read_login_frame, unavailable_response, update_refusal_response, ConnectionKind,
    FirstFrameError, REASON_NOT_SERVED, REASON_SYSTEM_UNAVAILABLE, UPDATE_NOT_SERVED, UPDATE_UNAVAILABLE,
};
use crate::server::{now_ms, Gateway};
use crate::session::{set_client_keepalive, Session, SessionLimits};

/// One listener of the gateway: its place in `[gateway]`, its address, and what it accepted.
#[derive(Debug)]
pub struct ListenerTag {
    /// 0 for `[gateway] bind`, 1 for the first backup port, and so on.
    pub index: usize,
    /// The address the listener is bound to.
    pub addr: SocketAddr,
    /// Sockets accepted, whether the connection gate admitted them or not.
    pub accepted: AtomicU64,
}

impl ListenerTag {
    /// Listener `index` bound to `addr`, with nothing accepted yet.
    pub fn new(index: usize, addr: SocketAddr) -> Self {
        Self {
            index,
            addr,
            accepted: AtomicU64::new(0),
        }
    }

    /// Name of the listener's accept task: `accept` for the primary listener, `accept.backup1`,
    /// `accept.backup2`, … for the backup ports.
    pub fn task_name(&self) -> String {
        match self.index {
            0 => "accept".to_string(),
            n => format!("accept.backup{n}"),
        }
    }

    /// Sockets accepted so far.
    pub fn accepted(&self) -> u64 {
        self.accepted.load(Ordering::Relaxed)
    }
}

/// Run the accept loop of the listener `tag` until shutdown.
pub async fn run_accept_loop(
    listener: TcpListener,
    gw: Arc<Gateway>,
    tag: Arc<ListenerTag>,
    mut shutdown: ShutdownToken,
) {
    let mut consecutive_errors: u32 = 0;
    loop {
        let accepted = tokio::select! {
            _ = shutdown.wait() => break,
            r = listener.accept() => r,
        };
        let (stream, peer) = match accepted {
            Ok(x) => {
                consecutive_errors = 0;
                tag.accepted.fetch_add(1, Ordering::Relaxed);
                x
            }
            Err(e) => {
                consecutive_errors = consecutive_errors.saturating_add(1);
                if consecutive_errors <= 3 || consecutive_errors.is_power_of_two() {
                    warn!(
                        "gateway.accept: failed listener=\"{}\" err=\"{e}\" consecutive={consecutive_errors}",
                        tag.addr
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
        };
        let permit = match gw.guard.admit(peer.ip()) {
            Ok(p) => p,
            Err(reason) => {
                gw.metrics.inc(&gw.metrics.rejected);
                tokio::spawn(silent_reject(stream, reason));
                continue;
            }
        };
        gw.metrics.inc(&gw.metrics.accepted);
        let _ = stream.set_nodelay(true);
        if gw.market.is_some() {
            let ka = &gw.cfg.market.client_keepalive;
            if let Err(e) = set_client_keepalive(&stream, ka.idle(), ka.interval(), ka.retries) {
                debug!("gateway.accept: keepalive.failed peer=\"{peer}\" err=\"{e}\"");
            }
        }
        tokio::spawn(handle_connection(gw.clone(), stream, peer, permit));
    }
    info!("gateway.accept: stopped listener=\"{}\"", tag.addr);
}

async fn handle_connection(gw: Arc<Gateway>, stream: TcpStream, peer: SocketAddr, permit: ConnectionPermit) {
    let accept_ts_ms = now_ms();
    let deadline = Instant::now() + gw.cfg.handshake_timeout();
    match gw.tls.clone() {
        None => serve(gw, stream, peer, accept_ts_ms, deadline).await,
        Some(acceptor) => match tokio::time::timeout_at(deadline, acceptor.accept(stream)).await {
            Ok(Ok(tls)) => serve(gw, tls, peer, accept_ts_ms, deadline).await,
            Ok(Err(e)) => {
                gw.metrics.inc(&gw.metrics.tls_failed);
                gw.guard.record_failure(peer.ip(), FailureKind::TlsHandshakeFail);
                debug!("gateway.conn: tls.failed peer=\"{peer}\" err=\"{e}\"");
            }
            Err(_) => {
                gw.metrics.inc(&gw.metrics.handshake_timeouts);
                gw.guard.record_failure(peer.ip(), FailureKind::SlowHandshake);
                debug!("gateway.conn: tls.timeout peer=\"{peer}\"");
            }
        },
    }
    drop(permit);
}

async fn serve<S>(gw: Arc<Gateway>, mut client: S, peer: SocketAddr, accept_ts_ms: u64, deadline: Instant)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    // 1. First Login frame.
    let login =
        match tokio::time::timeout_at(deadline, read_login_frame(&mut client, gw.cfg.gateway.max_frame_bytes)).await {
            Ok(Ok(f)) => f,
            Ok(Err(FirstFrameError::Io(e))) => {
                debug!("gateway.conn: first.frame.io peer=\"{peer}\" err=\"{e}\"");
                return;
            }
            Ok(Err(e)) => {
                gw.metrics.inc(&gw.metrics.bad_first_frame);
                let banned = gw.guard.record_failure(peer.ip(), FailureKind::BadFrame);
                warn!("gateway.conn: first.frame.rejected peer=\"{peer}\" err=\"{e}\" banned={banned}");
                let _ = client.shutdown().await;
                return;
            }
            Err(_) => {
                gw.metrics.inc(&gw.metrics.handshake_timeouts);
                gw.guard.record_failure(peer.ip(), FailureKind::SlowHandshake);
                debug!("gateway.conn: first.frame.timeout peer=\"{peer}\"");
                return;
            }
        };

    match ConnectionKind::of(&login) {
        ConnectionKind::Manager => {
            serve_manager(gw, client, peer, accept_ts_ms, login).await;
            return;
        }
        ConnectionKind::Update => {
            serve_update(gw, client, peer, accept_ts_ms, login).await;
            return;
        }
        ConnectionKind::Trading => {}
    }

    // 2. Connect to dispatch and send the relay header and Login.
    let Some(target) = gw.router.select(peer) else {
        reply_unavailable(&gw, &mut client, &login, peer, "no dispatch available").await;
        return;
    };
    let mut dispatch = match tokio::time::timeout(gw.cfg.dispatch_connect_timeout(), TcpStream::connect(&target)).await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            reply_unavailable(&gw, &mut client, &login, peer, &format!("connect {target} failed: {e}")).await;
            return;
        }
        Err(_) => {
            reply_unavailable(&gw, &mut client, &login, peer, &format!("connect {target} timed out")).await;
            return;
        }
    };
    let _ = dispatch.set_nodelay(true);
    let header = RelayHeader::new(peer, accept_ts_ms).encode();
    let mut first = Vec::with_capacity(header.len() + login.len());
    first.extend_from_slice(&header);
    first.extend_from_slice(&login);
    if let Err(e) = dispatch.write_all(&first).await {
        reply_unavailable(
            &gw,
            &mut client,
            &login,
            peer,
            &format!("write to dispatch failed: {e}"),
        )
        .await;
        return;
    }

    // 3. Bidirectional relay.
    gw.metrics.inc(&gw.metrics.relays_total);
    gw.metrics
        .relays_active
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    debug!("gateway.conn: relay.start peer=\"{peer}\" dispatch=\"{target}\"");
    let (end, frames) = if gw.cfg.serves_any() {
        let limits = SessionLimits {
            max_requests_per_sec: gw.cfg.market.max_requests_per_sec,
            bar_pages_per_sec: gw.cfg.bars.max_pages_per_sec,
            bar_inflight: gw.cfg.bars.max_inflight_per_session,
            instrument_pages_per_sec: gw.cfg.instruments.max_pages_per_sec,
            instrument_inflight: gw.cfg.instruments.max_inflight_per_session,
            fill_pages_per_sec: gw.cfg.fills.max_pages_per_sec,
            fill_inflight: gw.cfg.fills.max_inflight_per_session,
        };
        let session = Session::serving(gw.market.clone(), gw.bars.clone(), gw.instruments.clone(), peer, limits)
            .with_fills(gw.fills.clone());
        relay::run_with_session(client, dispatch, gw.cfg.gateway.max_frame_bytes, session).await
    } else {
        relay::run(client, dispatch, gw.cfg.gateway.max_frame_bytes).await
    };
    gw.metrics
        .relays_active
        .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    gw.metrics.add(&gw.metrics.c2d_frames, frames);
    if end.is_protocol_violation() {
        gw.metrics.inc(&gw.metrics.protocol_violations);
        gw.guard.record_failure(peer.ip(), FailureKind::ProtocolAbuse);
        warn!("gateway.conn: relay.violation peer=\"{peer}\" end={end:?}");
    } else {
        match end {
            RelayEnd::ClientClosed | RelayEnd::DispatchClosed => {
                debug!("gateway.conn: relay.end peer=\"{peer}\" end={end:?} frames={frames}");
            }
            _ => info!("gateway.conn: relay.end peer=\"{peer}\" end={end:?} frames={frames}"),
        }
    }
}

/// A manager-app connection: kunlun-system's manager listener gets the relay header and the
/// login, then the bytes of both directions.
async fn serve_manager<S>(gw: Arc<Gateway>, mut client: S, peer: SocketAddr, accept_ts_ms: u64, login: Vec<u8>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let cfg = &gw.cfg.manager;
    if !cfg.enabled {
        gw.metrics.inc(&gw.metrics.manager_refused);
        info!("gateway.conn: manager.not_served peer=\"{peer}\"");
        reply_manager_unavailable(
            &mut client,
            REASON_NOT_SERVED,
            "manager connections are not served by this gateway",
        )
        .await;
        return;
    }
    let target = cfg.system_addr.as_str();
    let connected = match tokio::time::timeout(cfg.connect_timeout(), TcpStream::connect(target)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(format!("connect {target} failed: {e}")),
        Err(_) => Err(format!("connect {target} timed out")),
    };
    let mut system = match connected {
        Ok(s) => s,
        Err(why) => {
            system_unavailable(&gw, &mut client, peer, &why).await;
            return;
        }
    };
    let _ = system.set_nodelay(true);
    let header = RelayHeader::new(peer, accept_ts_ms).encode();
    let mut first = Vec::with_capacity(header.len() + login.len());
    first.extend_from_slice(&header);
    first.extend_from_slice(&login);
    if let Err(e) = system.write_all(&first).await {
        system_unavailable(&gw, &mut client, peer, &format!("write to {target} failed: {e}")).await;
        return;
    }

    gw.metrics.inc(&gw.metrics.manager_relays_total);
    gw.metrics
        .relays_active
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    debug!("gateway.conn: manager.relay.start peer=\"{peer}\" system=\"{target}\"");
    let (end, frames, answer) = relay::run_manager(client, system, gw.cfg.gateway.max_frame_bytes).await;
    gw.metrics
        .relays_active
        .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    gw.metrics.add(&gw.metrics.c2d_frames, frames);
    if answer.as_ref().is_some_and(ManagerLoginAnswer::is_credential_failure) {
        gw.metrics.inc(&gw.metrics.manager_login_failed);
        let banned = gw.guard.record_failure(peer.ip(), FailureKind::LoginFail);
        info!("gateway.conn: manager.login.failed peer=\"{peer}\" answer={answer:?} banned={banned}");
    }
    if end.is_protocol_violation() {
        gw.metrics.inc(&gw.metrics.protocol_violations);
        gw.guard.record_failure(peer.ip(), FailureKind::ProtocolAbuse);
        warn!("gateway.conn: manager.relay.violation peer=\"{peer}\" end={end:?}");
    } else {
        match end {
            RelayEnd::ClientClosed | RelayEnd::DispatchClosed => {
                debug!("gateway.conn: manager.relay.end peer=\"{peer}\" end={end:?} frames={frames}");
            }
            _ => info!("gateway.conn: manager.relay.end peer=\"{peer}\" end={end:?} frames={frames}"),
        }
    }
}

/// A trading App's update connection: kunlun-system's client-update listener gets the relay
/// header and the hello, then the bytes of both directions.
async fn serve_update<S>(gw: Arc<Gateway>, mut client: S, peer: SocketAddr, accept_ts_ms: u64, hello: Vec<u8>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let cfg = &gw.cfg.client_update;
    if !cfg.enabled {
        gw.metrics.inc(&gw.metrics.update_refused);
        info!("gateway.conn: update.not_served peer=\"{peer}\"");
        reply_update_refused(
            &mut client,
            UPDATE_NOT_SERVED,
            REASON_NOT_SERVED,
            "updates are not served by this gateway",
        )
        .await;
        return;
    }
    let target = cfg.system_addr.as_str();
    let connected = match tokio::time::timeout(cfg.connect_timeout(), TcpStream::connect(target)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(format!("connect {target} failed: {e}")),
        Err(_) => Err(format!("connect {target} timed out")),
    };
    let mut system = match connected {
        Ok(s) => s,
        Err(why) => {
            update_system_unavailable(&gw, &mut client, peer, &why).await;
            return;
        }
    };
    let _ = system.set_nodelay(true);
    let header = RelayHeader::new(peer, accept_ts_ms).encode();
    let mut first = Vec::with_capacity(header.len() + hello.len());
    first.extend_from_slice(&header);
    first.extend_from_slice(&hello);
    if let Err(e) = system.write_all(&first).await {
        update_system_unavailable(&gw, &mut client, peer, &format!("write to {target} failed: {e}")).await;
        return;
    }

    gw.metrics.inc(&gw.metrics.update_relays_total);
    gw.metrics
        .relays_active
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    debug!("gateway.conn: update.relay.start peer=\"{peer}\" system=\"{target}\"");
    let (end, frames) = relay::run_update(client, system, gw.cfg.gateway.max_frame_bytes).await;
    gw.metrics
        .relays_active
        .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    gw.metrics.add(&gw.metrics.c2d_frames, frames);
    if end.is_protocol_violation() {
        gw.metrics.inc(&gw.metrics.protocol_violations);
        gw.guard.record_failure(peer.ip(), FailureKind::ProtocolAbuse);
        warn!("gateway.conn: update.relay.violation peer=\"{peer}\" end={end:?}");
    } else {
        match end {
            RelayEnd::ClientClosed | RelayEnd::DispatchClosed => {
                debug!("gateway.conn: update.relay.end peer=\"{peer}\" end={end:?} frames={frames}");
            }
            _ => info!("gateway.conn: update.relay.end peer=\"{peer}\" end={end:?} frames={frames}"),
        }
    }
}

async fn update_system_unavailable<S>(gw: &Gateway, client: &mut S, peer: SocketAddr, why: &str)
where
    S: AsyncWrite + Unpin,
{
    gw.metrics.inc(&gw.metrics.system_unavailable);
    warn!("gateway.conn: update.system.unavailable peer=\"{peer}\" err=\"{why}\"");
    reply_update_refused(
        client,
        UPDATE_UNAVAILABLE,
        REASON_SYSTEM_UNAVAILABLE,
        "kunlun-system is temporarily unavailable",
    )
    .await;
}

/// Answers an update hello with a `0x83` refusal and closes.
async fn reply_update_refused<S>(client: &mut S, code: u32, reason: &str, message: &str)
where
    S: AsyncWrite + Unpin,
{
    if let Some(resp) = update_refusal_response(code, reason, message) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            client.write_all(&resp).await?;
            client.flush().await
        })
        .await;
    }
    let _ = client.shutdown().await;
}

async fn system_unavailable<S>(gw: &Gateway, client: &mut S, peer: SocketAddr, why: &str)
where
    S: AsyncWrite + Unpin,
{
    gw.metrics.inc(&gw.metrics.system_unavailable);
    warn!("gateway.conn: system.unavailable peer=\"{peer}\" err=\"{why}\"");
    reply_manager_unavailable(
        client,
        REASON_SYSTEM_UNAVAILABLE,
        "kunlun-system is temporarily unavailable",
    )
    .await;
}

/// Answers a manager login with E6003 and closes.
async fn reply_manager_unavailable<S>(client: &mut S, reason: &str, message: &str)
where
    S: AsyncWrite + Unpin,
{
    if let Some(resp) = manager_unavailable_response(reason, message) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            client.write_all(&resp).await?;
            client.flush().await
        })
        .await;
    }
    let _ = client.shutdown().await;
}

async fn reply_unavailable<S>(gw: &Gateway, client: &mut S, login: &[u8], peer: SocketAddr, why: &str)
where
    S: AsyncWrite + Unpin,
{
    gw.metrics.inc(&gw.metrics.dispatch_unavailable);
    warn!("gateway.conn: dispatch.unavailable peer=\"{peer}\" err=\"{why}\"");
    if let Some(resp) = unavailable_response(login, now_ms()) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            client.write_all(&resp).await?;
            client.flush().await
        })
        .await;
    }
    let _ = client.shutdown().await;
}
