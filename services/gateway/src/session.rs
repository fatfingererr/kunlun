//! Per-connection context of a relay on which the gateway answers requests itself (`[market]`,
//! `[bars]`, `[instruments]`): who is logged in, the frames the gateway itself sends to the client,
//! and the request limits.
//!
//! ```text
//! client ──0x20, 0x21──► Session::on_request ──► MarketHub (subscribe / unsubscribe)
//! client ──0x22────────► Session::on_request ──► Bars (one page from kunlun-data, in a task)
//! client ──0x23────────► Session::on_request ──► Instruments (one page from kunlun-data, in a task)
//! client ──0x24────────► Session::on_request ──► Fills (one page of the logged-in account, in a task)
//!                              │ Reject (2205, 2206, 4004, 4005, 6001)          │
//!                              ▼                                                 ▼
//!                         Outbox: answers (in order) + latest value per symbol and bar + notices
//!                              │
//! dispatch ──frames──► relay (dispatch frames first) ──whole frames──► client
//! ```
//!
//! - Which requests the session takes ([`Session::serves`]): with `[market]` the whole family
//!   `0x20..=0x2F` (types the gateway does not serve are rejected with 4004, `0x23` among them
//!   while `[instruments]` is off); with `[bars]` or `[instruments]` alone only `0x22` or `0x23`,
//!   everything else going to dispatch as before.
//! - The connection counts as logged in once dispatch's first `LoginResponse` with `accepted`
//!   has passed through; requests before that are rejected with 2205, requests for another
//!   account with 2206.
//! - At most `max_requests_per_sec` subscribe and unsubscribe requests per second (a burst of the
//!   same size); more are rejected with 6001. A malformed request is rejected with 4005; after
//!   [`MAX_PROTOCOL_ERRORS`] of them the connection ends as a protocol violation.
//! - Bar requests are answered with a `BarsResponse` whatever happens: the query rules
//!   (`unknown_symbol`, `unsupported_period`, `invalid_range`) at once, then the limits — at most
//!   `[bars] max_inflight_per_session` open at once and `[bars] max_pages_per_sec` per second
//!   (`rate_limited`) — then the page kunlun-data sends, fetched by a task of its own so the
//!   connection keeps flowing meanwhile. Instrument requests follow the same steps with their own
//!   rules (`invalid`) and limits (`[instruments] max_inflight_per_session`, `max_pages_per_sec`), and so do fill requests
//!   (`invalid`; `[fills] max_inflight_per_session`, `max_pages_per_sec`), which are only answered
//!   for the account the connection logged in as (another one is rejected with 2206).
//! - The outbox keeps every answer, only the latest value of each bar of a symbol (a newer
//!   value of the same bar replaces one not yet written, so the final value of a bar is never
//!   replaced by the first value of the next one), at most [`MAX_PENDING_BARS`] bars per symbol,
//!   and up to [`MAX_NOTICES`] notices. A client that lets more than [`MAX_CONTROL_BACKLOG`]
//!   answers pile up is disconnected.
//! - Dropping the session ends every subscription of the connection, however the relay ended.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::fills::FillsResult;
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::data_query::BarsResult;
use kunlun_common::error::RejectCode;
use kunlun_common::wire::client::{
    is_market_request, BarsResponse, Downstream, FillsRequest, FillsResponse, InstrumentsResponse, LoginResponse,
    MarketItem, MsgType, RawFrame, Reject, Upstream,
};
use kunlun_common::wire::WireError;
use tokio::sync::Notify;
use tokio::time::Instant;
use tracing::{debug, info};

use crate::bars::{empty_response, Bars};
use crate::fills::{self as fl, Fills};
use crate::instruments::{self as inst, Instruments};
use crate::market::hub::MarketHub;

/// Answers that may wait for the client before the connection is closed as a slow consumer.
pub const MAX_CONTROL_BACKLOG: usize = 256;
/// Notices kept for a client that has not read them yet; older ones are dropped.
pub const MAX_NOTICES: usize = 32;
/// Bars of one symbol waiting to be written; beyond it the oldest is dropped.
pub const MAX_PENDING_BARS: usize = 4;
/// Malformed market-data requests tolerated on one connection.
pub const MAX_PROTOCOL_ERRORS: u32 = 32;

/// Text of the Reject of a market-data request before the login was accepted.
pub const NOT_LOGGED_IN_TEXT: &str = "not logged in";
/// Text of the Reject of a market-data request for another account.
pub const ACCOUNT_MISMATCH_TEXT: &str = "the request's account does not match the logged-in account";
/// Text of the Reject of a market-data request over the rate limit.
pub const RATE_LIMITED_TEXT: &str = "market-data request rate limit exceeded";
/// Text of the Reject of a market-data type the gateway does not serve.
pub const NOT_SERVED_TEXT: &str = "this market-data request is not served by the gateway";

#[derive(Default)]
struct OutboxState {
    control: VecDeque<Bytes>,
    /// Values (keyed by symbol and bar end) and notices (no key), in the order they were queued.
    market: Vec<(Option<(MarketItem, i64)>, Bytes)>,
    notices: usize,
}

/// Frames the gateway itself sends to one client, waiting for the relay to write them.
#[derive(Default)]
pub struct Outbox {
    state: Mutex<OutboxState>,
    notify: Notify,
}

impl std::fmt::Debug for Outbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.lock();
        f.debug_struct("Outbox")
            .field("control", &st.control.len())
            .field("market", &st.market.len())
            .finish()
    }
}

impl Outbox {
    /// Empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, OutboxState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Queue answers in order; `false` when the backlog is over [`MAX_CONTROL_BACKLOG`] (they
    /// are queued anyway; the connection should end).
    pub fn push_control(&self, frames: impl IntoIterator<Item = Bytes>) -> bool {
        let ok = {
            let mut st = self.lock();
            st.control.extend(frames);
            st.control.len() <= MAX_CONTROL_BACKLOG
        };
        self.notify.notify_one();
        ok
    }

    /// Queue the latest value of the bar of `item` ending at `bar_end_us`; returns whether it
    /// replaced a value of that bar not yet written (or the oldest waiting bar of `item`).
    pub fn put_data(&self, item: &MarketItem, bar_end_us: i64, frame: Bytes) -> bool {
        let replaced = {
            let mut st = self.lock();
            let same = |k: &Option<(MarketItem, i64)>| k.as_ref().is_some_and(|(i, e)| i == item && *e == bar_end_us);
            match st.market.iter_mut().find(|(k, _)| same(k)) {
                Some(slot) => {
                    slot.1 = frame;
                    true
                }
                None => {
                    st.market.push((Some((item.clone(), bar_end_us)), frame));
                    let of_item = |k: &Option<(MarketItem, i64)>| k.as_ref().is_some_and(|(i, _)| i == item);
                    if st.market.iter().filter(|(k, _)| of_item(k)).count() > MAX_PENDING_BARS {
                        if let Some(pos) = st.market.iter().position(|(k, _)| of_item(k)) {
                            st.market.remove(pos);
                        }
                        true
                    } else {
                        false
                    }
                }
            }
        };
        self.notify.notify_one();
        replaced
    }

    /// Queue a notice; the oldest notice is dropped beyond [`MAX_NOTICES`].
    pub fn put_notice(&self, frame: Bytes) {
        {
            let mut st = self.lock();
            if st.notices >= MAX_NOTICES {
                if let Some(pos) = st.market.iter().position(|(k, _)| k.is_none()) {
                    st.market.remove(pos);
                    st.notices -= 1;
                }
            }
            st.market.push((None, frame));
            st.notices += 1;
        }
        self.notify.notify_one();
    }

    /// Drop the values of `items` not written yet.
    pub fn forget(&self, items: &[MarketItem]) {
        if items.is_empty() {
            return;
        }
        self.lock()
            .market
            .retain(|(k, _)| k.as_ref().is_none_or(|(i, _)| !items.contains(i)));
    }

    /// Everything queued: answers first, then values and notices in queue order.
    pub fn take(&self) -> Vec<Bytes> {
        let mut st = self.lock();
        let mut out: Vec<Bytes> = st.control.drain(..).collect();
        out.extend(st.market.drain(..).map(|(_, f)| f));
        st.notices = 0;
        out
    }

    /// Wait until something was queued since the last wake-up.
    pub async fn ready(&self) {
        self.notify.notified().await;
    }
}

/// Token bucket of market-data requests: `rate` per second, at most `rate` at once.
#[derive(Debug)]
pub struct RequestLimiter {
    rate: u64,
    milli: u64,
    last: Instant,
}

impl RequestLimiter {
    /// Full bucket of `rate` requests per second.
    pub fn new(rate: u32) -> Self {
        let rate = u64::from(rate.max(1));
        Self {
            rate,
            milli: rate * 1_000,
            last: Instant::now(),
        }
    }

    /// Take one request at `now`; `false` when the bucket is empty.
    pub fn allow(&mut self, now: Instant) -> bool {
        let elapsed = u64::try_from(now.saturating_duration_since(self.last).as_millis()).unwrap_or(u64::MAX);
        self.last = now;
        self.milli = self
            .milli
            .saturating_add(elapsed.saturating_mul(self.rate))
            .min(self.rate * 1_000);
        if self.milli >= 1_000 {
            self.milli -= 1_000;
            true
        } else {
            false
        }
    }
}

/// Request limits of a session.
#[derive(Debug, Clone, Copy)]
pub struct SessionLimits {
    /// Subscribe and unsubscribe requests per second (and burst).
    pub max_requests_per_sec: u32,
    /// Bar requests per second (and burst).
    pub bar_pages_per_sec: u32,
    /// Bar requests open at once.
    pub bar_inflight: u32,
    /// Instrument requests per second (and burst).
    pub instrument_pages_per_sec: u32,
    /// Instrument requests open at once.
    pub instrument_inflight: u32,
    /// Fill requests per second (and burst).
    pub fill_pages_per_sec: u32,
    /// Fill requests open at once.
    pub fill_inflight: u32,
}

impl SessionLimits {
    /// Limits of a session that only answers market-data subscriptions.
    pub fn market(max_requests_per_sec: u32) -> Self {
        Self {
            max_requests_per_sec,
            bar_pages_per_sec: 1,
            bar_inflight: 1,
            instrument_pages_per_sec: 1,
            instrument_inflight: 1,
            fill_pages_per_sec: 1,
            fill_inflight: 1,
        }
    }
}

/// Requests of one kind sent to kunlun-data: a rate and a number open at once.
#[derive(Debug)]
struct PageLimits {
    limiter: Mutex<RequestLimiter>,
    inflight: Arc<AtomicU32>,
    max_inflight: u32,
}

impl PageLimits {
    fn new(per_sec: u32, max_inflight: u32) -> Self {
        Self {
            limiter: Mutex::new(RequestLimiter::new(per_sec)),
            inflight: Arc::new(AtomicU32::new(0)),
            max_inflight: max_inflight.max(1),
        }
    }

    /// Whether one more request may go out now; the number open when it may not.
    fn admit(&self) -> Result<(), u32> {
        let open = self.inflight.load(Ordering::Acquire);
        let allowed = open < self.max_inflight
            && self
                .limiter
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .allow(Instant::now());
        if allowed {
            Ok(())
        } else {
            Err(open)
        }
    }
}

/// Connection numbers, unique within the process.
static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

/// The gateway's own context of one client connection.
pub struct Session {
    hub: Option<Arc<MarketHub>>,
    bars: Option<Arc<Bars>>,
    instruments: Option<Arc<Instruments>>,
    fills: Option<Arc<Fills>>,
    id: u64,
    peer: SocketAddr,
    outbox: Arc<Outbox>,
    login: OnceLock<FullAccount>,
    limiter: Mutex<RequestLimiter>,
    bar_limiter: Mutex<RequestLimiter>,
    bar_inflight: Arc<AtomicU32>,
    max_bar_inflight: u32,
    instrument_limits: PageLimits,
    fill_limits: PageLimits,
    protocol_errors: AtomicU32,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("peer", &self.peer)
            .field("login", &self.login.get())
            .field("market", &self.hub.is_some())
            .field("bars", &self.bars.is_some())
            .field("instruments", &self.instruments.is_some())
            .field("fills", &self.fills.is_some())
            .finish()
    }
}

/// Why a session ends the relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// Too many malformed market-data requests.
    ProtocolErrors(u32),
    /// The client does not read its answers.
    Backlog,
}

/// `request_id` of a market-data request payload (`[11B full_account][u32 request_id]...`), or 0.
fn request_id_of(payload: &[u8]) -> u32 {
    payload
        .get(11..15)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_be_bytes)
        .unwrap_or(0)
}

impl Session {
    /// Session of a new connection from `peer` that answers market-data subscriptions.
    pub fn new(hub: Arc<MarketHub>, peer: SocketAddr, limits: SessionLimits) -> Self {
        Self::serving(Some(hub), None, None, peer, limits)
    }

    /// Session of a new connection from `peer` that answers market-data subscriptions (with a
    /// `hub`), bar requests (with `bars`) and instrument requests (with `instruments`).
    pub fn serving(
        hub: Option<Arc<MarketHub>>,
        bars: Option<Arc<Bars>>,
        instruments: Option<Arc<Instruments>>,
        peer: SocketAddr,
        limits: SessionLimits,
    ) -> Self {
        Self {
            hub,
            bars,
            instruments,
            fills: None,
            id: NEXT_CONN.fetch_add(1, Ordering::Relaxed),
            peer,
            outbox: Arc::new(Outbox::new()),
            login: OnceLock::new(),
            limiter: Mutex::new(RequestLimiter::new(limits.max_requests_per_sec)),
            bar_limiter: Mutex::new(RequestLimiter::new(limits.bar_pages_per_sec)),
            bar_inflight: Arc::new(AtomicU32::new(0)),
            max_bar_inflight: limits.bar_inflight.max(1),
            instrument_limits: PageLimits::new(limits.instrument_pages_per_sec, limits.instrument_inflight),
            fill_limits: PageLimits::new(limits.fill_pages_per_sec, limits.fill_inflight),
            protocol_errors: AtomicU32::new(0),
        }
    }

    /// The same session answering fill history requests with `fills` (with `[fills]` on).
    pub fn with_fills(mut self, fills: Option<Arc<Fills>>) -> Self {
        self.fills = fills;
        self
    }

    /// Whether the session answers a client request of `msg_type` itself instead of relaying it:
    /// the market-data family with `[market]`, bar requests with `[bars]`, instrument requests
    /// with `[instruments]`, fill requests with `[fills]`.
    pub fn serves(&self, msg_type: u8) -> bool {
        is_market_request(msg_type)
            && (self.hub.is_some()
                || (msg_type == MsgType::BarsRequest.as_u8() && self.bars.is_some())
                || (msg_type == MsgType::InstrumentsRequest.as_u8() && self.instruments.is_some())
                || (msg_type == MsgType::FillsRequest.as_u8() && self.fills.is_some()))
    }

    /// Connection number within the hub.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The frames waiting for the client.
    pub fn outbox(&self) -> &Arc<Outbox> {
        &self.outbox
    }

    /// The logged-in account, once dispatch accepted the login.
    pub fn account(&self) -> Option<FullAccount> {
        self.login.get().copied()
    }

    /// A frame from dispatch before the login answer passed: the first `LoginResponse` decides
    /// whether the connection is logged in. Returns whether it was the login answer.
    pub fn on_dispatch_frame(&self, raw: &RawFrame) -> bool {
        if raw.msg_type != MsgType::LoginResponse.as_u8() {
            return false;
        }
        if let Ok(Downstream::LoginResponse(LoginResponse {
            accepted: true,
            full_account,
            session_id,
            ..
        })) = Downstream::from_raw(raw)
        {
            if self.login.set(full_account).is_ok() {
                if let Some(hub) = &self.hub {
                    hub.attach(self.id, &self.outbox);
                }
                debug!(
                    "gateway.market: conn.login conn={} peer=\"{}\" account={full_account} session_id={session_id}",
                    self.id, self.peer
                );
            }
        }
        true
    }

    fn reject(&self, code: RejectCode, msg_type: u8, client_ref: u32, text: &str) -> Result<(), SessionEnd> {
        if let Some(hub) = &self.hub {
            hub.metrics.reject();
        }
        let frame = Downstream::Reject(Reject {
            code: code.as_u16(),
            ref_msg_type: msg_type,
            client_ref,
            text: text.to_string(),
        })
        .to_frame()
        .map(Bytes::from);
        match frame {
            Ok(f) => {
                if self.outbox.push_control([f]) {
                    Ok(())
                } else {
                    Err(SessionEnd::Backlog)
                }
            }
            Err(_) => Ok(()),
        }
    }

    /// A malformed request: rejected with 4005, and the end of the connection after
    /// [`MAX_PROTOCOL_ERRORS`] of them.
    fn malformed(&self, msg_type: u8, client_ref: u32, e: &WireError) -> Result<(), SessionEnd> {
        let n = self.protocol_errors.fetch_add(1, Ordering::Relaxed) + 1;
        self.reject(RejectCode::InvalidField, msg_type, client_ref, &e.to_string())?;
        if n >= MAX_PROTOCOL_ERRORS {
            info!(
                "gateway.market: conn.protocol_errors conn={} peer=\"{}\" n={n}",
                self.id, self.peer
            );
            return Err(SessionEnd::ProtocolErrors(n));
        }
        Ok(())
    }

    /// The login check of a request for `account`: 2205 before the login answer, 2206 for
    /// another account. `Ok(true)` when the request may go on.
    fn logged_in_as(&self, account: Option<&FullAccount>, msg_type: u8, client_ref: u32) -> Result<bool, SessionEnd> {
        let Some(own) = self.login.get() else {
            self.reject(RejectCode::NotLoggedIn, msg_type, client_ref, NOT_LOGGED_IN_TEXT)?;
            return Ok(false);
        };
        if account != Some(own) {
            self.reject(
                RejectCode::SessionAccountMismatch,
                msg_type,
                client_ref,
                ACCOUNT_MISMATCH_TEXT,
            )?;
            return Ok(false);
        }
        Ok(true)
    }

    /// One request the session serves (`msg_type` in `0x20..=0x2F`, its payload).
    pub fn on_request(&self, msg_type: u8, payload: &[u8]) -> Result<(), SessionEnd> {
        if msg_type == MsgType::BarsRequest.as_u8() {
            if let Some(bars) = &self.bars {
                return self.on_bars(bars, payload);
            }
        }
        if msg_type == MsgType::InstrumentsRequest.as_u8() {
            if let Some(instruments) = &self.instruments {
                return self.on_instruments(instruments, payload);
            }
        }
        if msg_type == MsgType::FillsRequest.as_u8() {
            if let Some(fills) = &self.fills {
                return self.on_fills(fills, payload);
            }
        }
        let client_ref = request_id_of(payload);
        let Some(hub) = &self.hub else {
            return self.reject(RejectCode::UnsupportedMessage, msg_type, client_ref, NOT_SERVED_TEXT);
        };
        hub.metrics.request();
        let allowed = self
            .limiter
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .allow(Instant::now());
        if !allowed {
            return self.reject(RejectCode::RateLimited, msg_type, client_ref, RATE_LIMITED_TEXT);
        }
        let msg = match Upstream::decode(msg_type, payload) {
            Ok(m) => m,
            Err(WireError::UnknownType(_)) => {
                return self.reject(RejectCode::UnsupportedMessage, msg_type, client_ref, NOT_SERVED_TEXT);
            }
            Err(e) => {
                return self.malformed(msg_type, client_ref, &e);
            }
        };
        if !self.logged_in_as(msg.full_account(), msg_type, client_ref)? {
            return Ok(());
        }
        let ok = match &msg {
            Upstream::MarketSubscribe(m) => hub.subscribe(self.id, &self.outbox, m),
            Upstream::MarketUnsubscribe(m) => hub.unsubscribe(self.id, &self.outbox, m),
            _ => {
                return self.reject(RejectCode::UnsupportedMessage, msg_type, client_ref, NOT_SERVED_TEXT);
            }
        };
        if ok {
            Ok(())
        } else {
            Err(SessionEnd::Backlog)
        }
    }

    /// Queue the answer to a bar request.
    fn answer_bars(&self, bars: &Bars, resp: BarsResponse) -> Result<(), SessionEnd> {
        if let Some(result) = BarsResult::from_u8(resp.result) {
            bars.metrics.answered(result);
        }
        match Downstream::BarsResponse(resp).to_frame() {
            Ok(f) => {
                if self.outbox.push_control([Bytes::from(f)]) {
                    Ok(())
                } else {
                    Err(SessionEnd::Backlog)
                }
            }
            Err(_) => Ok(()),
        }
    }

    /// One bar request: checks and limits here, the page from kunlun-data in a task.
    fn on_bars(&self, bars: &Arc<Bars>, payload: &[u8]) -> Result<(), SessionEnd> {
        let msg_type = MsgType::BarsRequest.as_u8();
        let client_ref = request_id_of(payload);
        let req = match Upstream::decode(msg_type, payload) {
            Ok(Upstream::BarsRequest(r)) => r,
            Ok(_) => {
                return self.reject(RejectCode::UnsupportedMessage, msg_type, client_ref, NOT_SERVED_TEXT);
            }
            Err(e) => {
                return self.malformed(msg_type, client_ref, &e);
            }
        };
        if !self.logged_in_as(Some(&req.full_account), msg_type, client_ref)? {
            return Ok(());
        }
        let query = match bars.prepare(&req) {
            Ok(q) => q,
            Err(result) => {
                return self.answer_bars(bars, empty_response(req.request_id, result, req.cursor_us));
            }
        };
        let open = self.bar_inflight.load(Ordering::Acquire);
        let allowed = open < self.max_bar_inflight
            && self
                .bar_limiter
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .allow(Instant::now());
        if !allowed {
            debug!(
                "gateway.bars: rate_limited conn={} peer=\"{}\" request_id={} open={open}",
                self.id, self.peer, req.request_id
            );
            return self.answer_bars(
                bars,
                empty_response(req.request_id, BarsResult::RateLimited, req.cursor_us),
            );
        }
        self.bar_inflight.fetch_add(1, Ordering::AcqRel);
        bars.metrics.inflight.fetch_add(1, Ordering::Relaxed);
        let (bars, outbox, inflight) = (bars.clone(), self.outbox.clone(), self.bar_inflight.clone());
        tokio::spawn(async move {
            let resp = bars.fetch(req.request_id, &query).await;
            if let Some(result) = BarsResult::from_u8(resp.result) {
                bars.metrics.answered(result);
            }
            if let Ok(f) = Downstream::BarsResponse(resp).to_frame() {
                outbox.push_control([Bytes::from(f)]);
            }
            inflight.fetch_sub(1, Ordering::AcqRel);
            bars.metrics.inflight.fetch_sub(1, Ordering::Relaxed);
        });
        Ok(())
    }

    /// Queue the answer to an instrument request.
    fn answer_instruments(&self, instruments: &Instruments, resp: InstrumentsResponse) -> Result<(), SessionEnd> {
        if let Some(result) = InstrumentsResult::from_u8(resp.result) {
            instruments.metrics.answered(result);
        }
        match inst::response_frame(resp) {
            Some(f) => {
                if self.outbox.push_control([f]) {
                    Ok(())
                } else {
                    Err(SessionEnd::Backlog)
                }
            }
            None => Ok(()),
        }
    }

    /// One instrument request: checks and limits here, the page from kunlun-data in a task.
    fn on_instruments(&self, instruments: &Arc<Instruments>, payload: &[u8]) -> Result<(), SessionEnd> {
        let msg_type = MsgType::InstrumentsRequest.as_u8();
        let client_ref = request_id_of(payload);
        let req = match Upstream::decode(msg_type, payload) {
            Ok(Upstream::InstrumentsRequest(r)) => r,
            Ok(_) => {
                return self.reject(RejectCode::UnsupportedMessage, msg_type, client_ref, NOT_SERVED_TEXT);
            }
            Err(e) => {
                return self.malformed(msg_type, client_ref, &e);
            }
        };
        if !self.logged_in_as(Some(&req.full_account), msg_type, client_ref)? {
            return Ok(());
        }
        let query = match instruments.prepare(&req) {
            Ok(q) => q,
            Err(result) => {
                return self.answer_instruments(instruments, inst::empty_response(&req, result));
            }
        };
        if let Err(open) = self.instrument_limits.admit() {
            debug!(
                "gateway.instruments: rate_limited conn={} peer=\"{}\" request_id={} open={open}",
                self.id, self.peer, req.request_id
            );
            return self.answer_instruments(instruments, inst::empty_response(&req, InstrumentsResult::RateLimited));
        }
        let inflight = self.instrument_limits.inflight.clone();
        inflight.fetch_add(1, Ordering::AcqRel);
        instruments.metrics.inflight.fetch_add(1, Ordering::Relaxed);
        let (instruments, outbox) = (instruments.clone(), self.outbox.clone());
        tokio::spawn(async move {
            let resp = instruments.fetch(&req, &query).await;
            if let Some(result) = InstrumentsResult::from_u8(resp.result) {
                instruments.metrics.answered(result);
            }
            if let Some(f) = inst::response_frame(resp) {
                outbox.push_control([f]);
            }
            inflight.fetch_sub(1, Ordering::AcqRel);
            instruments.metrics.inflight.fetch_sub(1, Ordering::Relaxed);
        });
        Ok(())
    }
}

impl Session {
    /// Queue the answer to a fill request.
    fn answer_fills(&self, fills: &Fills, req: &FillsRequest, resp: FillsResponse) -> Result<(), SessionEnd> {
        if let Some(result) = FillsResult::from_u8(resp.result) {
            fills.metrics.answered(result);
        }
        match fl::response_frame(req, resp) {
            Some(f) => {
                if self.outbox.push_control([f]) {
                    Ok(())
                } else {
                    Err(SessionEnd::Backlog)
                }
            }
            None => Ok(()),
        }
    }

    /// One fill request: the account check (only the logged-in account's fills), the query
    /// rules and limits here, the page from kunlun-data in a task.
    fn on_fills(&self, fills: &Arc<Fills>, payload: &[u8]) -> Result<(), SessionEnd> {
        let msg_type = MsgType::FillsRequest.as_u8();
        let client_ref = request_id_of(payload);
        let req = match Upstream::decode(msg_type, payload) {
            Ok(Upstream::FillsRequest(r)) => r,
            Ok(_) => {
                return self.reject(RejectCode::UnsupportedMessage, msg_type, client_ref, NOT_SERVED_TEXT);
            }
            Err(e) => {
                return self.malformed(msg_type, client_ref, &e);
            }
        };
        if !self.logged_in_as(Some(&req.full_account), msg_type, client_ref)? {
            return Ok(());
        }
        let query = match fills.prepare(&req) {
            Ok(q) => q,
            Err(result) => {
                return self.answer_fills(fills, &req, FillsResponse::empty(&req, result));
            }
        };
        if let Err(open) = self.fill_limits.admit() {
            debug!(
                "gateway.fills: rate_limited conn={} peer=\"{}\" request_id={} open={open}",
                self.id, self.peer, req.request_id
            );
            return self.answer_fills(fills, &req, FillsResponse::empty(&req, FillsResult::RateLimited));
        }
        let inflight = self.fill_limits.inflight.clone();
        inflight.fetch_add(1, Ordering::AcqRel);
        fills.metrics.inflight.fetch_add(1, Ordering::Relaxed);
        let (fills, outbox) = (fills.clone(), self.outbox.clone());
        tokio::spawn(async move {
            let resp = fills.fetch(&req, &query).await;
            if let Some(result) = FillsResult::from_u8(resp.result) {
                fills.metrics.answered(result);
            }
            if let Some(f) = fl::response_frame(&req, resp) {
                outbox.push_control([f]);
            }
            inflight.fetch_sub(1, Ordering::AcqRel);
            fills.metrics.inflight.fetch_sub(1, Ordering::Relaxed);
        });
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(hub) = &self.hub {
            hub.close(self.id);
        }
    }
}

/// Turn on TCP keepalive of a client socket: first probe after `idle`, then every `interval`,
/// `retries` probes where the platform lets the count be set.
pub fn set_client_keepalive(
    stream: &tokio::net::TcpStream,
    idle: Duration,
    interval: Duration,
    retries: u32,
) -> std::io::Result<()> {
    let ka = socket2::TcpKeepalive::new().with_time(idle).with_interval(interval);
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd"
    ))]
    let ka = ka.with_retries(retries);
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd"
    )))]
    let _ = retries;
    socket2::SockRef::from(stream).set_tcp_keepalive(&ka)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::Market;

    fn item(s: &str) -> MarketItem {
        MarketItem::new(Market::CnA, s)
    }

    #[test]
    fn the_outbox_keeps_the_final_value_of_a_bar_when_the_next_bar_arrives() {
        let b = Outbox::new();
        assert!(!b.put_data(&item("600519"), 10, Bytes::from_static(b"10-forming")));
        assert!(
            b.put_data(&item("600519"), 10, Bytes::from_static(b"10-final")),
            "same bar: the newer value replaces it"
        );
        assert!(
            !b.put_data(&item("600519"), 15, Bytes::from_static(b"15-forming")),
            "the next bar does not replace the final value"
        );
        assert_eq!(
            b.take(),
            vec![Bytes::from_static(b"10-final"), Bytes::from_static(b"15-forming")]
        );
        for end in 0..(MAX_PENDING_BARS as i64 + 2) {
            b.put_data(&item("600519"), end, Bytes::from(format!("bar{end}")));
        }
        let waiting = b.take();
        assert_eq!(
            waiting.len(),
            MAX_PENDING_BARS,
            "a stalled client keeps a bounded number of bars per symbol"
        );
        assert_eq!(waiting[0], Bytes::from("bar2"), "the oldest bars are dropped");
    }

    #[test]
    fn the_outbox_keeps_answers_and_the_latest_value_per_symbol() {
        let b = Outbox::new();
        assert!(!b.put_data(&item("600519"), 5, Bytes::from_static(b"v1")));
        b.put_notice(Bytes::from_static(b"n1"));
        assert!(
            b.put_data(&item("600519"), 5, Bytes::from_static(b"v2")),
            "v1 was not written yet"
        );
        assert!(!b.put_data(&item("000001"), 5, Bytes::from_static(b"w1")));
        assert!(b.push_control([Bytes::from_static(b"answer")]));
        assert_eq!(
            b.take(),
            vec![
                Bytes::from_static(b"answer"),
                Bytes::from_static(b"v2"),
                Bytes::from_static(b"n1"),
                Bytes::from_static(b"w1")
            ]
        );
        assert!(b.take().is_empty());
        b.put_data(&item("600519"), 5, Bytes::from_static(b"v3"));
        b.put_data(&item("000001"), 5, Bytes::from_static(b"w2"));
        b.forget(&[item("600519")]);
        assert_eq!(b.take(), vec![Bytes::from_static(b"w2")]);
        for i in 0..(MAX_NOTICES + 3) {
            b.put_notice(Bytes::from(format!("n{i}")));
        }
        let all = b.take();
        assert_eq!(all.len(), MAX_NOTICES);
        assert_eq!(all[0], Bytes::from("n3"), "the oldest notices are dropped");
        assert!(b.push_control((0..MAX_CONTROL_BACKLOG).map(|_| Bytes::from_static(b"x"))));
        assert!(!b.push_control([Bytes::from_static(b"y")]), "over the backlog");
    }

    #[test]
    fn the_limiter_allows_a_burst_then_the_rate() {
        let t0 = Instant::now();
        let mut l = RequestLimiter {
            rate: 5,
            milli: 5_000,
            last: t0,
        };
        assert!((0..5).all(|_| l.allow(t0)));
        assert!(!l.allow(t0));
        assert!(!l.allow(t0 + Duration::from_millis(150)));
        assert!(l.allow(t0 + Duration::from_millis(201)), "one request every 200 ms");
        assert!(!l.allow(t0 + Duration::from_millis(250)));
        let later = t0 + Duration::from_secs(10);
        assert!((0..5).all(|_| l.allow(later)), "the bucket refills up to the burst");
        assert!(!l.allow(later));
    }

    #[test]
    fn request_ids_are_read_from_the_fixed_prefix() {
        let mut p = vec![0u8; 11];
        p.extend_from_slice(&7u32.to_be_bytes());
        assert_eq!(request_id_of(&p), 7);
        assert_eq!(request_id_of(&p[..14]), 0);
    }

    #[tokio::test]
    async fn keepalive_is_set_on_client_sockets() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();
        assert!(!socket2::SockRef::from(&server).keepalive().unwrap());
        set_client_keepalive(&server, Duration::from_secs(30), Duration::from_secs(10), 3).unwrap();
        assert!(socket2::SockRef::from(&server).keepalive().unwrap());
        drop(client);
    }
}
