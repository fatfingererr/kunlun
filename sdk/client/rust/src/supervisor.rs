//! Connection lifecycle: dial, log in, run the session, and reconnect after it ends.
//!
//! ```text
//! dial (TCP + TLS) -> login -> session loop -> Disconnected
//!        ^                                         |
//!        +---- Reconnecting {attempt, delay} <-----+  (reconnect enabled, error retryable)
//!                                                  |
//!                                                  +--> Closed {error}  (otherwise)
//! ```
//!
//! - Delays follow [`crate::ReconnectPolicy`]: exponential with jitter, and at least
//!   `closed_before_login_delay` after the server closed a connection without answering the
//!   login, which is how an IP ban presents itself.
//! - A login rejection that the error catalog marks as not retryable (for example `2200`,
//!   `2201`) stops reconnecting, as does any other non-retryable error.
//! - After a successful re-login the backfill query, then the desired market-data subscriptions,
//!   are queued before any user traffic.
//! - One dial is one round over the gateway's addresses (the primary, then its backup ports; see
//!   [`crate::TlsDialer`]), so one attempt covers them all and the delay only follows a whole
//!   round that failed; the first login runs a whole round too. Only a failure to connect moves on
//!   to the next address: once the login is sent, its answer (or the lack of one) is handled as
//!   above on the same address. A login accepted on an address makes it the start of the next
//!   round.

use std::future::Future;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::client::{Client, Events, Shared};
use crate::config::{ConnectOptions, ReconnectPolicy};
use crate::error::ClientError;
use crate::event::{DisconnectReason, Event};
use crate::session::{self, Established, Outbound};
use crate::tls::{Dialed, TargetInfo};

/// Opens a transport to the gateway.
pub(crate) trait Dial: Send + Sync + 'static {
    /// The connected byte stream
    type Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static;

    /// Opens one connection: one round over the dialer's targets.
    fn dial(&self) -> impl Future<Output = Result<Dialed<Self::Stream>, ClientError>> + Send;

    /// Remembers the target whose login was accepted, where the next round starts.
    fn mark_good(&self, index: usize);
}

/// A failed dial or login.
#[derive(Debug)]
pub(crate) struct DialFailure {
    pub(crate) error: ClientError,
    /// The server closed the connection after the login was sent, without answering
    pub(crate) closed_before_login: bool,
}

/// Dials and logs in once; returns the logged-in connection and its target, which becomes the
/// start of the dialer's next round.
pub(crate) async fn dial_and_login<D: Dial>(
    opts: &ConnectOptions,
    dialer: &D,
) -> Result<(Established<D::Stream>, TargetInfo), DialFailure> {
    let Dialed { stream, target } = dialer.dial().await.map_err(|error| DialFailure {
        error,
        closed_before_login: false,
    })?;
    let login = session::password_login(opts.account, &opts.password);
    let est = session::handshake(stream, login, opts.login_timeout)
        .await
        .map_err(|e| DialFailure {
            closed_before_login: e.closed_before_response(),
            error: e.into(),
        })?;
    dialer.mark_good(target.index);
    Ok((est, target))
}

/// Performs the first login and starts the background task that owns the connection.
pub(crate) async fn start<D: Dial>(opts: ConnectOptions, dialer: D) -> Result<(Client, Events), ClientError> {
    opts.validate()?;
    let (est, target) = dial_and_login(&opts, &dialer).await.map_err(|f| f.error)?;
    let (tx, rx) = mpsc::unbounded_channel();
    let events = Events::from_receiver(rx);
    let shared = Arc::new(Shared::new(opts, tx));
    let out_rx = shared.begin_session(&est.response, false, target);
    let client = Client::from_shared(shared.clone());
    tokio::spawn(supervise(shared, dialer, est, out_rx));
    Ok((client, events))
}

/// Marks the client stopped when the connection task ends in any way.
struct StopOnDrop(Arc<Shared>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.mark_stopped();
    }
}

/// Runs sessions back to back until the client stops.
async fn supervise<D: Dial>(
    shared: Arc<Shared>,
    dialer: D,
    est: Established<D::Stream>,
    out_rx: mpsc::UnboundedReceiver<Outbound>,
) {
    let _stop = StopOnDrop(shared.clone());
    let mut current = Some((est, out_rx));
    while let Some((est, mut out_rx)) = current.take() {
        let reason = session::run(est, &mut out_rx, &shared).await;
        drop(out_rx);
        let client_closed = reason == DisconnectReason::ClientClosed || shared.cancel.is_cancelled();
        shared.end_session(reason);
        if client_closed {
            shared.finish(None);
            return;
        }
        let Some(policy) = shared.opts.reconnect.clone() else {
            shared.finish(None);
            return;
        };
        match reconnect(&shared, &dialer, &policy).await {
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

type NextSession<S> = (Established<S>, mpsc::UnboundedReceiver<Outbound>);

/// Retries until a login succeeds; `Err` carries the error that stopped retrying (`None`
/// when the client was closed meanwhile).
async fn reconnect<D: Dial>(
    shared: &Shared,
    dialer: &D,
    policy: &ReconnectPolicy,
) -> Result<NextSession<D::Stream>, Option<ClientError>> {
    let mut attempt: u32 = 0;
    let mut last: Option<DialFailure> = None;
    loop {
        attempt = attempt.saturating_add(1);
        if policy.max_attempts.is_some_and(|max| attempt > max) {
            warn!("client.reconnect: gave_up attempts={}", attempt - 1);
            return Err(last.map(|f| f.error));
        }
        let delay = policy.delay(attempt, last.as_ref().is_some_and(|f| f.closed_before_login));
        shared.emit(Event::Reconnecting {
            attempt,
            delay,
            last_error: last.as_ref().map(|f| f.error.clone()),
        });
        tokio::select! {
            _ = shared.cancel.cancelled() => return Err(None),
            _ = tokio::time::sleep(delay) => {}
        }
        let result = tokio::select! {
            _ = shared.cancel.cancelled() => return Err(None),
            r = dial_and_login(&shared.opts, dialer) => r,
        };
        match result {
            Ok((est, target)) => {
                info!(
                    "client.reconnect: succeeded attempt={attempt} addr=\"{}\" target={}",
                    target.addr, target.index
                );
                let out_rx = shared.begin_session(&est.response, true, target);
                return Ok((est, out_rx));
            }
            Err(f) if !f.error.is_retryable() => {
                warn!("client.reconnect: stopped attempt={attempt} err=\"{}\"", f.error);
                return Err(Some(f.error));
            }
            Err(f) => {
                warn!(
                    "client.reconnect: failed attempt={attempt} closed_before_login={} err=\"{}\"",
                    f.closed_before_login, f.error
                );
                last = Some(f);
            }
        }
    }
}
