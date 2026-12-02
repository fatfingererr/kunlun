//! What the client reports besides answers: server events, connection changes, queue changes.
//!
//! Every [`ManagerEvent`] serializes with a `kind` tag, so the manager-app can forward the
//! stream to its window unchanged (a Tauri `ipc::Channel<ManagerEvent>`).

use std::time::Duration;

use kunlun_common::manager::{Event, SessionInfo};
use serde::Serialize;
use tokio::sync::mpsc;

use crate::error::Error;
use crate::queue::QueueChange;

/// Why a session ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum DisconnectReason {
    /// [`crate::ManagerClient::close`] or every handle dropped.
    ClientClosed,
    /// The server (or the gateway) closed the connection.
    ServerClosed,
    /// kunlun-system closed the session (`session.revoked` with this reason).
    Revoked(String),
    /// The socket failed.
    Io(String),
    /// Nothing arrived for twice the heartbeat interval.
    HeartbeatTimeout,
    /// A frame could not be split from the stream.
    Protocol(String),
}

/// State of the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConnState {
    /// Logged in.
    Online {
        /// Session id.
        session_id: u64,
    },
    /// Between sessions, reconnecting with the resume token.
    Reconnecting,
    /// The resume token was refused; [`crate::ManagerClient::relogin`] continues with a password.
    LoginRequired,
    /// Stopped for good.
    Closed,
}

/// One item of the client's event stream.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManagerEvent {
    /// A login succeeded (the first one, a resume after a reconnect, or a relogin).
    LoggedIn {
        /// The session.
        session: Box<SessionInfo>,
        /// Logged in with the resume token.
        resumed: bool,
    },
    /// The session ended; the client reconnects unless the reason or the options say not to.
    Disconnected {
        /// Why.
        reason: DisconnectReason,
    },
    /// A reconnect attempt is scheduled.
    Reconnecting {
        /// Attempt number from 1.
        attempt: u32,
        /// Wait before it (milliseconds).
        delay_ms: u64,
        /// The previous attempt's error.
        last_error: Option<Error>,
    },
    /// The resume token was refused (expired, revoked, kunlun-system restarted); call
    /// [`crate::ManagerClient::relogin`] with the password, or close the client.
    LoginRequired {
        /// The refusal.
        error: Error,
    },
    /// The client stopped; nothing follows.
    Closed {
        /// The error that stopped it; `None` after a local close.
        error: Option<Error>,
    },
    /// An event kunlun-system pushed (`0xB1`).
    Server {
        /// The event.
        event: Box<Event>,
    },
    /// An entry of the retry queue changed.
    Queue {
        /// The change.
        change: Box<QueueChange>,
    },
}

impl ManagerEvent {
    pub(crate) fn reconnecting(attempt: u32, delay: Duration, last_error: Option<Error>) -> Self {
        ManagerEvent::Reconnecting {
            attempt,
            delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            last_error,
        }
    }
}

/// The client's event stream; ends after [`ManagerEvent::Closed`].
#[derive(Debug)]
pub struct Events {
    rx: mpsc::UnboundedReceiver<ManagerEvent>,
}

impl Events {
    pub(crate) fn new(rx: mpsc::UnboundedReceiver<ManagerEvent>) -> Self {
        Self { rx }
    }

    /// The next event; `None` once the client stopped and every event was read.
    pub async fn recv(&mut self) -> Option<ManagerEvent> {
        self.rx.recv().await
    }

    /// The next event if one is waiting.
    pub fn try_recv(&mut self) -> Option<ManagerEvent> {
        self.rx.try_recv().ok()
    }
}
