//! Connection lifecycle: dial, log in, run the session, and reconnect after it ends.
//!
//! ```text
//! dial (TCP [+ TLS]) -> login -> session loop -> Disconnected
//!        ^                                           |
//!        +---- Reconnecting {attempt, delay} <-------+  resume-token login; the queue waits
//!        |                                           |
//!        +---- relogin(password) <- LoginRequired <--+  token refused or revoked
//!                                                    |
//!                                                    +--> Closed  (local close, logout, no reconnect, TLS/configuration error)
//! ```
//!
//! - Delays follow [`kunlun_client::ReconnectPolicy`] (0.5 s doubling to 30 s with ±20 %,
//!   far below the gateway's per-address limits), at least `closed_before_login_delay` after a
//!   connection closed without a login answer (what a banned address looks like), and at least
//!   the `retry_after_ms` of a refused login (E6100 `degraded`: every 10 s).
//! - A reconnect logs in with the last session's resume token. A refusal the error catalog does
//!   not mark retriable (an expired or used token, a disabled user), or a `session.revoked`
//!   other than `server_stopping`, waits for [`crate::ManagerClient::relogin`] with the password.
//! - `logged_out` ends the client.
//! - Through the gateway one dial is one round over its address and backup ports
//!   ([`kunlun_client::TlsDialer`]): one reconnect attempt covers them all, only a failure to
//!   connect moves on to the next port (a login answered, refused or cut off stays on its port),
//!   and the port of an accepted login is where the next round starts.

use std::sync::Arc;
use std::time::Duration;

use kunlun_client::{DialTimeouts, ReconnectPolicy, TlsDialer};
use kunlun_common::manager::{
    LoginCredential, LoginRequest, ManagerError, Secret, SessionInfo, MANAGER_PROTOCOL_VERSION,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::client::Shared;
use crate::config::{Endpoint, ManagerOptions};
use crate::error::Error;
use crate::event::{ConnState, DisconnectReason, ManagerEvent};
use crate::session::{self, Established, HandshakeError};

/// A byte stream to kunlun-system (TLS through the gateway, or plain TCP).
pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// The connection type every session runs on.
pub(crate) type BoxIo = Box<dyn Io>;

/// Opens connections to the endpoint.
pub(crate) enum Dialer {
    Tls(TlsDialer),
    Tcp { addr: String, timeout: Duration },
}

/// A connection a [`Dialer`] opened: the stream, the address it goes to, and for the gateway the
/// index of that address among the gateway's targets.
pub(crate) struct Dialed {
    stream: BoxIo,
    pub(crate) addr: String,
    target: Option<usize>,
}

impl Dialer {
    pub(crate) fn new(endpoint: &Endpoint, timeout: Duration) -> Result<Self, Error> {
        Ok(match endpoint {
            Endpoint::Gateway {
                addr,
                trust,
                backup_ports,
            } => Dialer::Tls(TlsDialer::to_targets(
                addr,
                backup_ports,
                trust,
                DialTimeouts::new(timeout),
            )?),
            Endpoint::Direct { addr } => Dialer::Tcp {
                addr: addr.clone(),
                timeout,
            },
        })
    }

    async fn dial(&self) -> Result<Dialed, Error> {
        match self {
            Dialer::Tls(d) => {
                let dialed = d.connect().await?;
                Ok(Dialed {
                    stream: Box::new(dialed.stream),
                    addr: dialed.target.addr,
                    target: Some(dialed.target.index),
                })
            }
            Dialer::Tcp { addr, timeout } => {
                let tcp = match tokio::time::timeout(*timeout, TcpStream::connect(addr.as_str())).await {
                    Ok(r) => r?,
                    Err(_) => {
                        return Err(Error::Timeout("TCP connect"));
                    }
                };
                let _ = tcp.set_nodelay(true);
                Ok(Dialed {
                    stream: Box::new(tcp),
                    addr: addr.clone(),
                    target: None,
                })
            }
        }
    }

    /// The next round starts at the target of a login that was accepted.
    fn mark_good(&self, target: Option<usize>) {
        if let (Dialer::Tls(d), Some(index)) = (self, target) {
            d.mark_good(index);
        }
    }
}

/// A failed dial or login.
#[derive(Debug)]
pub(crate) struct DialFailure {
    pub(crate) error: Error,
    /// The connection closed after the login was sent, without an answer.
    closed_before_login: bool,
}

impl DialFailure {
    fn retry_after(&self) -> Option<Duration> {
        self.error
            .manager_error()
            .and_then(|e| e.retry_after_ms)
            .map(Duration::from_millis)
    }

    /// A refusal that trying again with the same credential cannot change.
    fn needs_new_credential(&self) -> bool {
        matches!(&self.error, Error::LoginRejected(_)) && !self.error.is_retriable()
    }

    /// A failure no reconnect can fix.
    fn is_fatal(&self) -> bool {
        matches!(self.error, Error::Tls(_) | Error::Config(_))
    }
}

/// The login JSON of `credential`.
pub(crate) fn login_request(opts: &ManagerOptions, credential: LoginCredential) -> LoginRequest {
    LoginRequest {
        credential,
        protocol_version: MANAGER_PROTOCOL_VERSION,
        client_version: opts.client_version.clone(),
    }
}

/// Dials and logs in once; returns the session and the address it logged in on, which becomes
/// the start of the dialer's next round.
pub(crate) async fn dial_and_login(
    dialer: &Dialer,
    login: &LoginRequest,
    timeout: Duration,
) -> Result<(Established<BoxIo>, String), DialFailure> {
    let Dialed { stream, addr, target } = dialer.dial().await.map_err(|error| DialFailure {
        error,
        closed_before_login: false,
    })?;
    let est = session::handshake(stream, login, timeout)
        .await
        .map_err(|e| DialFailure {
            closed_before_login: matches!(e, HandshakeError::ClosedBeforeResponse),
            error: e.into(),
        })?;
    dialer.mark_good(target);
    Ok((est, addr))
}

/// A password login asked for by [`crate::ManagerClient::relogin`].
pub(crate) struct Relogin {
    pub(crate) username: String,
    pub(crate) password: Secret,
    pub(crate) reply: oneshot::Sender<Result<SessionInfo, Error>>,
}

/// Marks the client stopped when the connection task ends in any way.
struct StopOnDrop(Arc<Shared>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.finish(None);
    }
}

type NextSession = (Established<BoxIo>, mpsc::UnboundedReceiver<Vec<u8>>);

/// Runs sessions back to back until the client stops.
pub(crate) async fn supervise(
    shared: Arc<Shared>,
    dialer: Dialer,
    est: Established<BoxIo>,
    out_rx: mpsc::UnboundedReceiver<Vec<u8>>,
    mut relogin: mpsc::Receiver<Relogin>,
) {
    let _stop = StopOnDrop(shared.clone());
    let mut current = Some((est, out_rx));
    while let Some((est, mut out_rx)) = current.take() {
        let reason = session::run(est, &mut out_rx, &shared).await;
        drop(out_rx);
        let local = reason == DisconnectReason::ClientClosed || shared.cancel.is_cancelled();
        shared.end_session(reason.clone(), local);
        if local {
            shared.finish(None);
            return;
        }
        let need_login = match &reason {
            DisconnectReason::Revoked(r) if r == "logged_out" => {
                shared.finish(None);
                return;
            }
            DisconnectReason::Revoked(r) if r != "server_stopping" => {
                let e = ManagerError::from_code(2205, format!("kunlun-system closed the session: {r}"))
                    .with_reason(r.clone());
                Some(Error::LoginRejected(Box::new(e)))
            }
            _ => None,
        };
        let Some(policy) = shared.opts.reconnect.clone() else {
            shared.finish(None);
            return;
        };
        match reconnect(&shared, &dialer, &policy, &mut relogin, need_login).await {
            Ok(next) => {
                current = Some(next);
            }
            Err(error) => {
                shared.finish(error);
                return;
            }
        }
    }
}

/// Retries until a login succeeds; `Err` carries the error that stopped it (`None` when the
/// client was closed meanwhile).
async fn reconnect(
    shared: &Arc<Shared>,
    dialer: &Dialer,
    policy: &ReconnectPolicy,
    relogin: &mut mpsc::Receiver<Relogin>,
    mut need_login: Option<Error>,
) -> Result<NextSession, Option<Error>> {
    let mut attempt: u32 = 0;
    let mut last: Option<DialFailure> = None;
    loop {
        if let Some(error) = need_login.take() {
            shared.set_state(ConnState::LoginRequired);
            info!("manager.client: login.required err=\"{error}\"");
            shared.emit(ManagerEvent::LoginRequired { error });
            let req = tokio::select! {
                _ = shared.cancel.cancelled() => return Err(None),
                r = relogin.recv() => r,
            };
            let Some(req) = req else {
                return Err(None);
            };
            let login = login_request(
                &shared.opts,
                LoginCredential::Password {
                    username: req.username,
                    password: req.password,
                },
            );
            let result = tokio::select! {
                _ = shared.cancel.cancelled() => return Err(None),
                r = dial_and_login(dialer, &login, shared.opts.login_timeout) => r,
            };
            drop(login);
            match result {
                Ok((est, addr)) => {
                    let out_rx = shared.begin_session(&est.result, false, &addr);
                    let _ = req.reply.send(Ok(est.result.session.clone()));
                    return Ok((est, out_rx));
                }
                Err(f) if f.is_fatal() => {
                    let _ = req.reply.send(Err(f.error.clone()));
                    return Err(Some(f.error));
                }
                Err(f) => {
                    warn!("manager.client: relogin.failed err=\"{}\"", f.error);
                    let _ = req.reply.send(Err(f.error.clone()));
                    need_login = Some(f.error);
                    continue;
                }
            }
        }
        attempt = attempt.saturating_add(1);
        if policy.max_attempts.is_some_and(|max| attempt > max) {
            warn!("manager.client: reconnect.gave_up attempts={}", attempt - 1);
            return Err(last.map(|f| f.error));
        }
        let mut delay = policy.delay(attempt, last.as_ref().is_some_and(|f| f.closed_before_login));
        if let Some(after) = last.as_ref().and_then(DialFailure::retry_after) {
            delay = delay.max(after);
        }
        shared.set_state(ConnState::Reconnecting);
        shared.emit(ManagerEvent::reconnecting(
            attempt,
            delay,
            last.as_ref().map(|f| f.error.clone()),
        ));
        tokio::select! {
            _ = shared.cancel.cancelled() => return Err(None),
            _ = tokio::time::sleep(delay) => {}
        }
        let Some(token) = shared.resume_token() else {
            need_login = Some(Error::LoginRejected(Box::new(
                ManagerError::from_code(2200, "no resume token").with_reason("invalid_token"),
            )));
            continue;
        };
        let login = login_request(&shared.opts, LoginCredential::Resume { token });
        let result = tokio::select! {
            _ = shared.cancel.cancelled() => return Err(None),
            r = dial_and_login(dialer, &login, shared.opts.login_timeout) => r,
        };
        match result {
            Ok((est, addr)) => {
                info!("manager.client: reconnect.ok attempt={attempt} addr=\"{addr}\"");
                let out_rx = shared.begin_session(&est.result, true, &addr);
                return Ok((est, out_rx));
            }
            Err(f) if f.is_fatal() => {
                warn!(
                    "manager.client: reconnect.stopped attempt={attempt} err=\"{}\"",
                    f.error
                );
                return Err(Some(f.error));
            }
            Err(f) if f.needs_new_credential() => {
                need_login = Some(f.error);
            }
            Err(f) => {
                warn!(
                    "manager.client: reconnect.failed attempt={attempt} closed_before_login={} err=\"{}\"",
                    f.closed_before_login, f.error
                );
                last = Some(f);
            }
        }
    }
}
