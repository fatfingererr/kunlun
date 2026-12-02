//! Events delivered on the client's event stream.
//!
//! Every downstream message becomes one [`Event`], next to connection lifecycle events
//! (login, disconnect, reconnect attempts, backfill completion, final close). Execution
//! reports are decoded and deduplicated before they are delivered as [`ExecEvent`]s. Market
//! data arrives as [`Event::SubscribeResult`] (one per subscribe or unsubscribe request),
//! [`Event::MarketData`] (the latest bar of a subscribed symbol), and [`Event::MarketNotice`];
//! bar pages asked for with [`crate::Client::submit_bars`] arrive as [`Event::BarsResult`].

use std::time::Duration;

use bytes::Bytes;
use kunlun_common::account_id::FullAccount;
use kunlun_common::fix_protocol::dialect::{DecodedReport, ValidatedReport};
use kunlun_common::wire::client::{MarketData, MarketNotice, Notification, OrderStatus, Reject, SubscribeResponse};

use crate::bars::BarsPage;
use crate::error::ClientError;
use crate::query::QueryResult;

/// Connection state of a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnState {
    /// Dialing and logging in for the first time
    Connecting,
    /// Logged in; orders and queries can be sent
    LoggedIn,
    /// Disconnected and waiting for, or performing, a reconnect attempt
    Reconnecting,
    /// Stopped for good; no further events follow [`Event::Closed`]
    Closed,
}

/// Why a logged-in connection ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DisconnectReason {
    /// The server closed the connection
    ServerClosed,
    /// No downstream traffic for twice the heartbeat interval
    HeartbeatTimeout,
    /// The server announced a shutdown (`Notification` kind 5) and then closed the connection
    ServiceShutdown,
    /// The downstream byte stream is corrupt (for example an invalid frame length); the
    /// connection cannot be resynchronised
    Protocol(String),
    /// Reading or writing the socket failed
    Io(String),
    /// [`crate::Client::close`] was called, or every client handle was dropped
    ClientClosed,
}

/// How an execution report reached the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecSource {
    /// Pushed by the server as it happened
    Live,
    /// Recovered by a `RepliesSinceSeq` query after a reconnect
    Backfill,
}

/// A decoded FIX 4.4 execution report (35=8) or order cancel reject (35=9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecEvent {
    /// Report sequence number assigned by the reply service; increasing per account but not
    /// contiguous, and only meaningful as a backfill starting point
    pub reply_seq: u64,
    /// Account the report belongs to
    pub full_account: FullAccount,
    /// Header summary: Tags 49, 56, 34, 43, 57 + 1, 37, 11, 17, and the dedup key
    pub meta: ValidatedReport,
    /// Decoded body
    pub report: DecodedReport,
    /// Trading day of the dedup key (`YYYYMMDD`)
    pub trading_day: u32,
    /// The same `(49, 56, 34)` plus trading day was delivered before; only ever `true` with
    /// [`crate::DedupMode::Flag`]
    pub duplicate: bool,
    /// The report carries `43=Y` (a resend by the order service)
    pub poss_resend: bool,
    /// Live push or backfill
    pub source: ExecSource,
    /// Raw FIX bytes
    pub raw: Bytes,
    /// Local receive time (unix microseconds)
    pub recv_ts_us: u64,
}

/// Something that happened on the connection.
// `QueryResult` carries one list per kind of answer; the event holds it unboxed so that consumers
// match and move the result directly.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Event {
    /// Login succeeded; on a reconnect a backfill query follows automatically.
    LoggedIn {
        /// Session ID assigned by the server; a new one on every login
        session_id: u64,
        /// Server time at login (unix milliseconds)
        server_time_ms: u64,
        /// `true` for logins performed by automatic reconnect
        reconnect: bool,
    },
    /// Execution report or cancel reject (already deduplicated).
    Exec(Box<ExecEvent>),
    /// Order acknowledgement or rejection from the account service. `client_ref` is the value
    /// [`crate::Client::new_order`] returned (zero when the status answers no request of this
    /// session); `client_order_id` is the server-assigned ClOrdID, empty for a new order
    /// rejected before one was assigned.
    OrderStatus(OrderStatus),
    /// An upstream message was not accepted; `code` is a [`crate::RejectCode`] value,
    /// `client_ref` the value the send call returned (the request ID for a query; zero when the
    /// frame could not be parsed), and `text` the English server text.
    Reject(Reject),
    /// Market halted or resumed, service shutting down, and other notices.
    Notification(Notification),
    /// The answer to a market-data request ([`crate::Client::subscribe_market`] and its
    /// siblings, or the SDK's own re-subscription after a login): `status` 0 with the
    /// connection's whole set in `active` and the refused items in `rejected`, or the code of a
    /// [`Event::Reject`] that ended the request (then `active` is the set last confirmed).
    SubscribeResult(SubscribeResponse),
    /// The latest bar of a subscribed symbol (prices, volume in shares, whether it is complete,
    /// the previous close, the freshness deadline, the market state). Values of a symbol replace
    /// each other: a slow reader may skip intermediate ones but always gets the latest.
    MarketData(MarketData),
    /// A market-data notice: a market changed state, the data source failed or recovered (also
    /// `quote unavailable` / `quote available` from the gateway), a symbol is unknown, or the
    /// market-data service is stopping.
    MarketNotice(MarketNotice),
    /// A page of bars asked for with [`crate::Client::submit_bars`]: its result, bars, next
    /// cursor and whether more follow (a rejected request: `unavailable` with the reject code).
    BarsResult {
        /// Request ID returned by `submit_bars`
        request_id: u32,
        /// The page, or [`ClientError::Closed`] if the connection ended first
        result: Result<BarsPage, ClientError>,
    },
    /// Result of a query started with [`crate::Client::submit_query`], all parts assembled.
    QueryResult {
        /// Request ID returned by `submit_query`
        request_id: u32,
        /// Assembled result, or [`ClientError::Closed`] if the connection ended first
        result: Result<QueryResult, ClientError>,
    },
    /// The logged-in connection ended.
    Disconnected {
        /// Why it ended
        reason: DisconnectReason,
    },
    /// A reconnect attempt is scheduled after `delay`.
    Reconnecting {
        /// Attempt number since the disconnect, starting at 1
        attempt: u32,
        /// Wait before the attempt
        delay: Duration,
        /// Why the previous attempt failed; `None` before the first attempt
        last_error: Option<ClientError>,
    },
    /// The post-reconnect backfill finished.
    BackfillDone {
        /// The query asked for reports after this `reply_seq`
        since_reply_seq: u64,
        /// Number of reports delivered by the backfill that had not been seen before
        replayed: usize,
    },
    /// A downstream frame could not be decoded (an unknown message type, an invalid field,
    /// or an execution report whose FIX body is malformed); the connection stays open.
    UndecodableFrame {
        /// Message type byte of the frame
        msg_type: u8,
        /// English description of the problem
        error: String,
    },
    /// The client stopped for good: closed by the caller, reconnect disabled, or reconnect
    /// gave up. The event stream ends after this event.
    Closed {
        /// The error that stopped reconnecting (for example a non-retryable login
        /// rejection); `None` when closed by the caller or when reconnect is disabled
        error: Option<ClientError>,
    },
}
