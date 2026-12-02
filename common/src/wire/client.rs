//! Client frame v1: the single order-entry format shared by Internet clients (via the gateway) and DMA clients.
//!
//! # Frame
//!
//! ```text
//! [u32 BE len][u8 msg_type][payload]
//! ```
//!
//! `len` is the byte count of `msg_type` plus `payload`, in the range `1 ..= 65536` (64 KiB).
//!
//! # Message types
//!
//! | Direction | msg_type | Message |
//! |---|---|---|
//! | Upstream | `0x01` | [`Login`] |
//! | Upstream | `0x10` | [`NewOrder`] |
//! | Upstream | `0x11` | [`Cancel`] |
//! | Upstream | `0x12` | [`Replace`] |
//! | Upstream | `0x13` | [`Query`] |
//! | Upstream | `0x14` | [`TargetSet`] |
//! | Upstream | `0x20` | [`MarketSubscribe`] |
//! | Upstream | `0x21` | [`MarketUnsubscribe`] |
//! | Upstream | `0x22` | [`BarsRequest`] |
//! | Upstream | `0x23` | [`InstrumentsRequest`] |
//! | Upstream | `0x24` | [`FillsRequest`] |
//! | Both | `0x7F` | [`Heartbeat`] |
//! | Downstream | `0x81` | [`LoginResponse`] |
//! | Downstream | `0x90` | [`ExecReport`] |
//! | Downstream | `0x91` | [`OrderStatus`] |
//! | Downstream | `0x92` | [`QueryResponse`] |
//! | Downstream | `0x93` | [`Reject`] |
//! | Downstream | `0x94` | [`Notification`] |
//! | Downstream | `0xA0` | [`SubscribeResponse`] |
//! | Downstream | `0xA1` | [`MarketData`] |
//! | Downstream | `0xA2` | [`BarsResponse`] |
//! | Downstream | `0xA3` | [`MarketNotice`] |
//! | Downstream | `0xA4` | [`InstrumentsResponse`] |
//! | Downstream | `0xA5` | [`FillsResponse`] |
//!
//! A connection whose first frame is `0x02` is a manager connection (kunlun-manager-app); it uses
//! the same frame with the message types of [`super::manager`] (`0x02`, `0x30`, `0x82`, `0xB0`,
//! `0xB1`, and `0x7F`), which this module does not decode.
//!
//! # Payload encoding (big-endian; `str8` = `u8` length-prefixed string, `str16` = `u16` length-prefixed string)
//!
//! ```text
//! Login         [u8 kind][11B full_account] + kind=1: [str16 password]
//!                                           + kind=2: [str8 user_id][u64 ts_ms][32B signature]
//! NewOrder      [11B full_account][u32 client_ref][u8 market][str8 symbol]
//!               [u8 side][u8 ord_type][u8 tif][i64 price_mantissa][u8 price_scale][u64 qty]
//! Cancel        [11B full_account][u32 client_ref][u64 order_id]
//! Replace       [11B full_account][u32 client_ref][u64 order_id][replace_change]
//! Query         [11B full_account][u32 request_id][u8 kind][u64 arg]
//! TargetSet     [11B full_account][u32 request_id][u8 market][str8 symbol][u8 action][u8 side]
//!               [u64 amount_minor][u32 base_rev][str8 note]
//! Heartbeat     [u64 ts_ms]
//! LoginResponse [u8 accepted][u16 reject_code][11B full_account][u64 session_id][u64 server_time_ms][str16 text]
//! ExecReport    [u64 reply_seq][4B fund][7B account][FIX 4.4 bytes until end of frame]
//! OrderStatus   [11B full_account][u64 order_id][str8 client_order_id][u32 client_ref][u8 ord_status]
//!               [u16 reject_code][u64 ts_us][str16 text]
//! QueryResponse [u32 request_id][u8 body_kind][u8 is_last][u16 status][u32 count][items...]
//!               body_kind 1: [u32 count][count x order]
//!               body_kind 3–7, 9, 11–13: [u32 count][u8 amount_scale][items...] (see crate::position::wire)
//!               body_kind 8:   [u32 count][u8 amount_scale][items...] (see crate::risk::plan)
//!               body_kind 10:  [u32 count][u8 amount_scale][items...] (see crate::task::wire)
//! Reject        [u16 code][u8 ref_msg_type][u32 client_ref][str16 text]
//! Notification  [u16 kind][u8 market][u64 ts_ms][str16 text]
//!
//! MarketSubscribe   [11B full_account][u32 request_id][u8 flags][u16 count][count x item]
//! MarketUnsubscribe [11B full_account][u32 request_id][u8 flags][u16 count][count x item]
//! BarsRequest       [11B full_account][u32 request_id][u8 market][str8 symbol][u32 period_s]
//!                   [i64 from_us][i64 to_us][i64 cursor_us][u16 limit][u8 flags]
//! InstrumentsRequest [11B full_account][u32 request_id][u8 market][u32 trading_day][u32 rev]
//!                   [str8 cursor][u16 limit]
//! FillsRequest      [11B full_account][u32 request_id][u8 market][str8 symbol][i64 from_us][i64 to_us]
//!                   [str8 cursor][u16 limit]
//! SubscribeResponse [u32 request_id][u16 status][u16 n_active][n_active x item]
//!                   [u16 n_rejected][n_rejected x (item, u8 reason)]
//! MarketData        [u8 market][str8 symbol][u32 trading_day][u16 period_s][i64 bar_end_us]
//!                   [price open][price high][price low][price close][u64 volume][u8 final]
//!                   [u8 has_prev_close][price prev_close if has_prev_close][i64 fresh_until_us][u8 state]
//! BarsResponse      [u32 request_id][u8 result][u16 count][count x bar][i64 next_cursor_us][u8 has_more]
//! MarketNotice      [u8 market][u8 kind][u8 state][str8 symbol][i64 until_us][str16 text]
//! InstrumentsResponse [u32 request_id][u8 result][u8 market][u32 trading_day][u32 rev][u8 phase]
//!                   [u32 total][u32 latest_day][u8 latest_status][i64 published_us][u8 px_scale]
//!                   [u16 count][count x instrument][str8 next_cursor][u8 flags]
//! FillsResponse     [u32 request_id][u8 result][u8 market][str8 symbol][u16 count][count x fill]
//!                   [str8 next_cursor][u8 flags]
//!
//! replace_change [u8 1][i64 mantissa][u8 scale] | [u8 2][u64 qty]
//! item           [u8 market][str8 symbol]
//! price          [i64 mantissa][u8 scale]
//! opt_price      [u8 present][i64 mantissa][u8 scale], all zero when absent
//! order          [u64 order_id][str8 client_order_id][u8 market][str8 symbol][u8 side][u8 ord_type]
//!                [u8 tif][price][u64 qty][u64 cum_qty][u64 leaves_qty][u8 ord_status][u64 updated_us]
//!                [opt_price avg_px]
//! bar            [i64 bar_end_us][price open][price high][price low][price close][u64 volume][u8 final]
//! instrument     [u16 row_len][row_len bytes] (see crate::instrument::wire)
//! fill           [str8 exec_id][u64 order_id][u8 side][u8 trade_class][u64 qty][price][i64 transact_us]
//! ```
//!
//! - `client_ref`: correlation number the client library assigns to each request (non-zero,
//!   increasing per client). The server never interprets it and echoes it in the
//!   `OrderStatus` or `Reject` answering that request; it is not a FIX field.
//! - `client_order_id` (FIX tag 11): the ClOrdID the account service assigns
//!   ([`crate::clordid`]); clients cannot set one. It is empty in an `OrderStatus` for a new
//!   order rejected before an ID was assigned.
//! - Cancel and Replace name the original order by its `order_id` (FIX tag 37).
//! - `market`: `0` auto-detect, `1` FX, `2` China A-shares.
//! - `side`: 1 buy, 2 sell; `ord_type`: 1 market, 2 limit; `tif`: 0 DAY, 3 IOC, 4 FOK.
//! - Market orders fill the price field with `(0, 0)`; a limit order price must be greater than 0.
//! - `ord_status` is the ASCII code of the FIX 39 character; a `reject_code` of 0 means no rejection.
//! - DMA login signature: `HMAC-SHA256(api_secret, "{full_account}|{user_id}|{ts_ms}")`;
//!   see [`crate::customer::dma_signature`].
//!
//! # Queries
//!
//! | kind | code | arg | Answered by | Answer body (`body_kind`) |
//! |---|---|---|---|---|
//! | [`QueryKind::Orders`] | 1 | 0 | account | `Orders` (1) |
//! | [`QueryKind::Order`] | 2 | order_id | account | `Orders` (1); status 5006 when unknown |
//! | [`QueryKind::RepliesSinceSeq`] | 3 | reply_seq | account | `Replies` (2) |
//! | [`QueryKind::RepliesSinceUs`] | 4 | unix µs | account | `Replies` (2) |
//! | [`QueryKind::Positions`] | 5 | 0 | kunlun-position | `Positions` (3) |
//! | [`QueryKind::PositionsIntraday`] | 5 | 1 | kunlun-position | `PositionsIntraday` (9); a service that predates it answers `Positions` (3) |
//! | [`QueryKind::PositionsCosts`] | 5 | 2 | kunlun-position | `PositionsCosts` (11); a service that predates it answers `Positions` (3) |
//! | [`QueryKind::PositionsDrawdown`] | 5 | 3 | kunlun-position | `PositionsDrawdown` (12); a service that predates it answers `Positions` (3) |
//! | [`QueryKind::AccountPnl`] | 6 | 0 | kunlun-position | `Pnl` (4) |
//! | [`QueryKind::AccountPnlDrawdown`] | 6 | 1 | kunlun-position | `PnlDrawdown` (13); a service that predates it answers `Pnl` (4) |
//! | [`QueryKind::OrderPnls`] | 7 | order_id, 0 = all of today | kunlun-position | `OrderPnls` (5); status 5006 when unknown |
//! | [`QueryKind::Targets`] | 8 | 0 | kunlun-position | `Targets` (6) |
//! | [`QueryKind::AccountCash`] | 9 | 0 | kunlun-position | `Cash` (7) |
//! | [`QueryKind::RiskPlan`] | 10 | 0 | account | `RiskPlan` (8); status 4004 when the account service runs no risk engine |
//! | [`QueryKind::Tasks`] | 11 | 0 | account | `Tasks` (10); status 4004 when the account service applies no directory views |
//!
//! Every answer may span several `QueryResponse` frames with the same `request_id`; the last
//! one has `is_last` set. Kinds 1–4 and their bodies are unchanged by kinds 5–11: a client that
//! never sends 5–11 never receives body kinds 3–13; body kind 9 answers kind 5 with argument 1
//! only, body kind 11 kind 5 with argument 2 only, body kind 12 kind 5 with argument 3 only, and
//! body kind 13 kind 6 with argument 1 only. Kinds 5 and 6 take any other argument as 0. The
//! argument of kinds 8, 9, 10 and 11 is reserved and must be 0.
//!
//! # Targets
//!
//! [`TargetSet`] sets or clears the trading target of one symbol for the account; kunlun-position
//! keeps it. The answer is one `QueryResponse` with the `TargetSet`'s `request_id` and
//! `is_last` set: body kind 6 with one row (the target after the change, or the current one with
//! status 5013 `target_conflict`), or an empty body with any other status. `action` is
//! [`TargetAction`]; a `set` carries `side` 1 or 2 and an `amount_minor` above 0 in minor units
//! of the symbol's currency, a `clear` carries 0 in both. `note` is at most
//! [`MAX_TARGET_NOTE_LEN`] bytes of UTF-8. `market` 0 (auto-detect) is not accepted.
//!
//! # Market data
//!
//! The market-data family is `0x20..=0x2F` upstream and `0xA0..=0xAF` downstream (upstream +
//! `0x80`); the gateway answers it itself ([`is_market_request`]) and never forwards it to
//! dispatch, which rejects it with 4004 (DMA connections have no market data). Every upstream
//! message carries the session's `full_account` and a non-zero `request_id`, which a [`Reject`]
//! echoes as `client_ref`.
//!
//! - Subscriptions belong to the connection and end with it. `MarketSubscribe` adds `items`
//!   (flag bit 0 `replace`: the items become the connection's whole set);
//!   `MarketUnsubscribe` removes `items` (flag bit 0 `all`: every symbol, with no items).
//!   At most [`MAX_MARKET_ITEMS`] items per request; undefined flag bits are invalid (4005).
//! - The answer is one [`SubscribeResponse`]: `status` 0 or a [`RejectCode`]; `active` is the
//!   connection's whole set after the request; `rejected` lists refused items with a
//!   [`MarketRejectReason`] (an unsubscribe of a symbol the connection does not have is listed
//!   with `not_subscribed`). Each newly subscribed symbol's current value follows as a
//!   [`MarketData`].
//! - [`MarketData`] is the latest bar of one symbol: prices are [`Price`]s, `volume` is in
//!   shares (fund units for ETFs), `final` is 0 while the bar is forming, `state` is a
//!   [`MarketState`] code. The value is fresh until `fresh_until_us`.
//! - [`BarsRequest`] asks for one page of bars lying wholly inside `[from_us, to_us]` (UTC
//!   microseconds on whole minutes) after `cursor_us` (exclusive; 0 from the start); flag bit 0
//!   includes the last bar while it is still forming. [`BarsResponse`] carries a
//!   [`crate::data_query::BarsResult`] code, the bars, the next cursor and `has_more`; the
//!   client asks for the next page with `next_cursor_us` while `has_more` is set.
//! - [`MarketNotice`] reports a [`MarketNoticeKind`]; a client ignores kinds and states it does
//!   not know.
//! - [`InstrumentsRequest`] asks for one page of the A-share instrument master
//!   ([`crate::instrument`]) of `trading_day` (0: the newest ready day) after `cursor` (a code,
//!   exclusive; empty for the first page). `rev` 0 takes the day's current revision; a page asked
//!   with the `rev` of an earlier page answers `changed` when the day got a new revision meanwhile,
//!   and the client starts again from the first page. [`InstrumentsResponse`] carries an
//!   [`InstrumentsResult`] code, the day's revision, phase and row count, the newest stored day
//!   with its state (`latest_day`, `latest_status`: a client compares them with today's date in
//!   Shanghai to tell whether today's master is ready), the rows, the next cursor and `has_more`
//!   (flag bit 0). Each row carries its length, so rows may grow; a page holds at most 48 KiB of
//!   rows. When a new version is published the gateway sends every logged-in connection the
//!   notice [`MarketNoticeKind::InstrumentsUpdated`].
//! - [`FillsRequest`] asks for one page of the account's own A-share fills in `symbol` with
//!   `from_us <= transact_us < to_us` (UTC microseconds), oldest first, after `cursor` (exclusive;
//!   empty for the first page; see [`crate::data_query::fills`]). The gateway answers only for the
//!   account the connection logged in as. [`FillsResponse`] carries a [`FillsResult`] code, the
//!   fills (ExecID, order, side 1 buy / 2 sell, trade class, quantity in shares, price, time), the
//!   next cursor and `has_more` (flag bit 0); a page holds at most 48 KiB of fills.

use bytes::{Buf, Bytes, BytesMut};
use tokio_util::codec::{Decoder, Encoder};

use super::codec::{Reader, ReplaceChange, WireError, WriteExt};
use crate::account_id::{FullAccount, ACCOUNT_LEN, FUND_LEN};
use crate::data_query::fills::{exec_id_ok, FillRecord, FillsPage, FillsQuery, FillsResult, MAX_FILL_CURSOR_LEN};
use crate::data_query::instrument::{InstrumentsPage, InstrumentsQuery, InstrumentsResult};
use crate::data_query::{BarsQuery, BarsResult};
use crate::error::RejectCode;
use crate::instrument::wire::InstrumentItem;
use crate::instrument::{DayStatus, InstrumentPhase};
use crate::market::{Market, Price};
use crate::order_types::{OrdStatus, OrdType, Side, TimeInForce};
use crate::position::wire::{
    decode_items, encode_items, CashSnapshot, OrderPnlSnapshot, PnlDrawdown, PnlSnapshot, PositionCosts,
    PositionDrawdown, PositionIntraday, PositionSnapshot, TargetSnapshot,
};
use crate::risk::plan::RiskPlanItem;
use crate::task::wire::TasksItem;

/// Upper bound of the `len` field (`msg_type` + payload).
pub const MAX_FRAME_LEN: usize = 64 * 1024;
/// Frame header length (`len` + `msg_type`).
pub const HEADER_LEN: usize = 5;
/// Maximum password length.
pub const MAX_PASSWORD_LEN: usize = 256;
/// Maximum DMA user_id length.
pub const MAX_USER_ID_LEN: usize = 32;
/// Maximum length of a target's note, in bytes of UTF-8.
pub const MAX_TARGET_NOTE_LEN: usize = 64;

/// Message types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MsgType {
    /// Login
    Login = 0x01,
    /// New order
    NewOrder = 0x10,
    /// Cancel
    Cancel = 0x11,
    /// Replace (amend)
    Replace = 0x12,
    /// Query
    Query = 0x13,
    /// Set or clear the trading target of one symbol
    TargetSet = 0x14,
    /// Market-data subscribe
    MarketSubscribe = 0x20,
    /// Market-data unsubscribe
    MarketUnsubscribe = 0x21,
    /// Bar page request
    BarsRequest = 0x22,
    /// Instrument master page request
    InstrumentsRequest = 0x23,
    /// Fill history page request
    FillsRequest = 0x24,
    /// Heartbeat (both directions)
    Heartbeat = 0x7f,
    /// Login response
    LoginResponse = 0x81,
    /// FIX execution report
    ExecReport = 0x90,
    /// Order status
    OrderStatus = 0x91,
    /// Query response
    QueryResponse = 0x92,
    /// Reject
    Reject = 0x93,
    /// Notification
    Notification = 0x94,
    /// Answer to a market-data subscribe or unsubscribe
    SubscribeResponse = 0xa0,
    /// Latest bar of one symbol
    MarketData = 0xa1,
    /// One page of bars
    BarsResponse = 0xa2,
    /// Market-data notice
    MarketNotice = 0xa3,
    /// One page of the instrument master
    InstrumentsResponse = 0xa4,
    /// One page of the fill history
    FillsResponse = 0xa5,
}

impl MsgType {
    /// Restore from the wire value.
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0x01 => MsgType::Login,
            0x10 => MsgType::NewOrder,
            0x11 => MsgType::Cancel,
            0x12 => MsgType::Replace,
            0x13 => MsgType::Query,
            0x14 => MsgType::TargetSet,
            0x20 => MsgType::MarketSubscribe,
            0x21 => MsgType::MarketUnsubscribe,
            0x22 => MsgType::BarsRequest,
            0x23 => MsgType::InstrumentsRequest,
            0x24 => MsgType::FillsRequest,
            0x7f => MsgType::Heartbeat,
            0x81 => MsgType::LoginResponse,
            0x90 => MsgType::ExecReport,
            0x91 => MsgType::OrderStatus,
            0x92 => MsgType::QueryResponse,
            0x93 => MsgType::Reject,
            0x94 => MsgType::Notification,
            0xa0 => MsgType::SubscribeResponse,
            0xa1 => MsgType::MarketData,
            0xa2 => MsgType::BarsResponse,
            0xa3 => MsgType::MarketNotice,
            0xa4 => MsgType::InstrumentsResponse,
            0xa5 => MsgType::FillsResponse,
            _ => {
                return None;
            }
        })
    }

    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// A frame whose payload has not been parsed yet; used by the gateway when forwarding and by dispatch when routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    /// Message type (unvalidated)
    pub msg_type: u8,
    /// payload
    pub payload: Bytes,
}

impl RawFrame {
    /// Encode into a complete frame.
    pub fn to_bytes(&self) -> Result<Vec<u8>, WireError> {
        encode_frame(self.msg_type, &self.payload)
    }
}

/// Encode `msg_type` and the payload into a complete frame.
pub fn encode_frame(msg_type: u8, payload: &[u8]) -> Result<Vec<u8>, WireError> {
    let len = payload.len() + 1;
    if len > MAX_FRAME_LEN {
        return Err(WireError::FrameLength(len));
    }
    let mut out = Vec::with_capacity(4 + len);
    out.put_u32(len as u32);
    out.put_u8(msg_type);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Try to decode one frame from the front of the buffer; returns `Ok(None)` if there is not enough data, and the consumed byte count on success.
pub fn decode_frame(buf: &[u8]) -> Result<Option<(RawFrame, usize)>, WireError> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(WireError::FrameLength(len));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    let frame = RawFrame {
        msg_type: buf[4],
        payload: Bytes::copy_from_slice(&buf[5..4 + len]),
    };
    Ok(Some((frame, 4 + len)))
}

// ============================================================================
// Upstream messages
// ============================================================================

/// Login credential. `Debug` shows neither the password nor the signature.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// Internet clients: password (transport is protected by TLS)
    Password(String),
    /// DMA clients: user_id + API key signature
    ApiKey {
        /// User identifier
        user_id: String,
        /// Signature time (unix milliseconds)
        ts_ms: u64,
        /// `HMAC-SHA256(api_secret, "{full_account}|{user_id}|{ts_ms}")`
        signature: [u8; 32],
    },
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credential::Password(_) => f.debug_tuple("Password").field(&"***").finish(),
            Credential::ApiKey { user_id, ts_ms, .. } => f
                .debug_struct("ApiKey")
                .field("user_id", user_id)
                .field("ts_ms", ts_ms)
                .field("signature", &"***")
                .finish(),
        }
    }
}

/// Login request. `Debug` shows the account and the kind of credential, never its secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    /// Account to bind (one session binds one account)
    pub full_account: FullAccount,
    /// Credential
    pub credential: Credential,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("full_account", &self.full_account)
            .field("credential", &self.credential)
            .finish()
    }
}

impl Login {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        match &self.credential {
            Credential::Password(pw) => {
                if pw.len() > MAX_PASSWORD_LEN {
                    return Err(WireError::TooLong {
                        field: "password",
                        max: MAX_PASSWORD_LEN,
                        actual: pw.len(),
                    });
                }
                out.put_u8(1);
                out.put_full_account(&self.full_account);
                out.put_str_u16("password", pw)?;
            }
            Credential::ApiKey {
                user_id,
                ts_ms,
                signature,
            } => {
                validate_user_id(user_id)?;
                out.put_u8(2);
                out.put_full_account(&self.full_account);
                out.put_str_u8("user_id", user_id)?;
                out.put_u64(*ts_ms);
                out.extend_from_slice(signature);
            }
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let kind = r.u8()?;
        let full_account = r.full_account()?;
        let credential = match kind {
            1 => {
                let pw = r.str_u16("password")?;
                if pw.len() > MAX_PASSWORD_LEN {
                    return Err(WireError::TooLong {
                        field: "password",
                        max: MAX_PASSWORD_LEN,
                        actual: pw.len(),
                    });
                }
                Credential::Password(pw)
            }
            2 => {
                let user_id = r.str_u8("user_id")?;
                validate_user_id(&user_id)?;
                let ts_ms = r.u64()?;
                let signature = r.array::<32>()?;
                Credential::ApiKey {
                    user_id,
                    ts_ms,
                    signature,
                }
            }
            other => {
                return Err(WireError::invalid("login_kind", format!("unknown login kind {other}")));
            }
        };
        Ok(Login {
            full_account,
            credential,
        })
    }
}

/// Validate a DMA user_id: 1-32 alphanumeric, `-`, `_`, or `.` characters.
pub fn validate_user_id(s: &str) -> Result<(), WireError> {
    if s.is_empty() {
        return Err(WireError::invalid("user_id", "must not be empty"));
    }
    if s.len() > MAX_USER_ID_LEN {
        return Err(WireError::TooLong {
            field: "user_id",
            max: MAX_USER_ID_LEN,
            actual: s.len(),
        });
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(WireError::invalid(
            "user_id",
            "only alphanumerics, '-', '_', '.' are allowed",
        ));
    }
    Ok(())
}

/// New order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOrder {
    /// Account placing the order (must equal the account bound to the session)
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answering `OrderStatus` or `Reject`; non-zero
    pub client_ref: u32,
    /// Market; `None` lets the order service detect it automatically
    pub market: Option<Market>,
    /// Symbol
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Order type
    pub ord_type: OrdType,
    /// Time in force
    pub tif: TimeInForce,
    /// Price; `(0, 0)` for market orders
    pub price: Price,
    /// Quantity (base units for FX, shares for A-shares)
    pub qty: u64,
}

impl NewOrder {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.client_ref);
        out.put_u8(Market::encode_selector(self.market));
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u8(self.side.as_u8());
        out.put_u8(self.ord_type.as_u8());
        out.put_u8(self.tif.as_u8());
        out.put_price(&self.price);
        out.put_u64(self.qty);
        Ok(())
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let client_ref = r.u32()?;
        let market = decode_market(r.u8()?)?;
        let symbol = r.symbol()?;
        let side = decode_side(r.u8()?)?;
        let ord_type = decode_ord_type(r.u8()?)?;
        let tif = decode_tif(r.u8()?)?;
        let price = r.price("price")?;
        let qty = r.u64()?;
        let order = NewOrder {
            full_account,
            client_ref,
            market,
            symbol,
            side,
            ord_type,
            tif,
            price,
            qty,
        };
        order.validate()?;
        Ok(order)
    }

    /// Field-level checks (excluding market rules): non-zero `client_ref`, symbol format, quantity greater than 0, limit price greater than 0.
    pub fn validate(&self) -> Result<(), WireError> {
        validate_client_ref(self.client_ref)?;
        super::codec::validate_symbol(&self.symbol)?;
        validate_price_and_qty(self.ord_type, &self.price, self.qty)
    }
}

/// Validates a `client_ref`: it must not be 0.
pub fn validate_client_ref(client_ref: u32) -> Result<(), WireError> {
    if client_ref == 0 {
        Err(WireError::invalid("client_ref", "must not be 0"))
    } else {
        Ok(())
    }
}

fn validate_order_id(order_id: u64) -> Result<(), WireError> {
    if order_id == 0 {
        Err(WireError::invalid("order_id", "must not be 0"))
    } else {
        Ok(())
    }
}

pub(crate) fn validate_price_and_qty(ord_type: OrdType, price: &Price, qty: u64) -> Result<(), WireError> {
    if qty == 0 {
        return Err(WireError::invalid("qty", "must be greater than 0"));
    }
    match ord_type {
        OrdType::Limit if !price.is_positive() => {
            Err(WireError::invalid("price", "limit order price must be greater than 0"))
        }
        OrdType::Market if price.mantissa < 0 => Err(WireError::invalid("price", "price must not be negative")),
        _ => Ok(()),
    }
}

pub(crate) fn decode_market(v: u8) -> Result<Option<Market>, WireError> {
    Market::decode_selector(v).map_err(|v| WireError::invalid("market", format!("unknown market {v}")))
}

pub(crate) fn decode_side(v: u8) -> Result<Side, WireError> {
    Side::from_u8(v).ok_or_else(|| WireError::invalid("side", format!("unknown side {v}")))
}

pub(crate) fn decode_ord_type(v: u8) -> Result<OrdType, WireError> {
    OrdType::from_u8(v).ok_or_else(|| WireError::invalid("ord_type", format!("unknown order type {v}")))
}

pub(crate) fn decode_tif(v: u8) -> Result<TimeInForce, WireError> {
    TimeInForce::from_u8(v).ok_or_else(|| WireError::invalid("tif", format!("unknown time in force {v}")))
}

/// Cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cancel {
    /// Account placing the cancel
    pub full_account: FullAccount,
    /// Client correlation number of this cancel request; non-zero
    pub client_ref: u32,
    /// `order_id` of the original order to cancel; non-zero
    pub order_id: u64,
}

impl Cancel {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.client_ref);
        out.put_u64(self.order_id);
        Ok(())
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let cancel = Cancel {
            full_account: r.full_account()?,
            client_ref: r.u32()?,
            order_id: r.u64()?,
        };
        cancel.validate()?;
        Ok(cancel)
    }

    /// Field-level checks: non-zero `client_ref` and `order_id`.
    pub fn validate(&self) -> Result<(), WireError> {
        validate_client_ref(self.client_ref)?;
        validate_order_id(self.order_id)
    }
}

/// Replace (amend).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replace {
    /// Account placing the replace
    pub full_account: FullAccount,
    /// Client correlation number of this replace request; non-zero
    pub client_ref: u32,
    /// `order_id` of the original order to amend; non-zero
    pub order_id: u64,
    /// New price or new quantity
    pub change: ReplaceChange,
}

impl Replace {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.client_ref);
        out.put_u64(self.order_id);
        self.change.encode(out);
        Ok(())
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let client_ref = r.u32()?;
        let order_id = r.u64()?;
        let replace = Replace {
            full_account,
            client_ref,
            order_id,
            change: ReplaceChange::decode(r)?,
        };
        replace.validate()?;
        Ok(replace)
    }

    /// Field-level checks: non-zero `client_ref` and `order_id`.
    pub fn validate(&self) -> Result<(), WireError> {
        validate_client_ref(self.client_ref)?;
        validate_order_id(self.order_id)
    }
}

/// Query kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueryKind {
    /// All of the account's orders for the current day
    Orders,
    /// A single order
    Order(u64),
    /// Reports after the given reply_seq
    RepliesSinceSeq(u64),
    /// Reports after the given time (unix microseconds)
    RepliesSinceUs(u64),
    /// Positions of the account, one per symbol and trade class, with their figures
    /// (kunlun-position)
    Positions,
    /// [`QueryKind::Positions`] with the day's fills of each position matched against each other
    /// ([`crate::position::IntradayFigures`]; code 5, argument 1; kunlun-position)
    PositionsIntraday,
    /// [`QueryKind::PositionsIntraday`] with the round of each position and its liquidation cost
    /// ([`crate::position::RoundCosts`]; code 5, argument 2; kunlun-position)
    PositionsCosts,
    /// [`QueryKind::PositionsCosts`] with the drawdown of each position's round
    /// ([`crate::position::DrawdownTrack`]; code 5, argument 3; kunlun-position)
    PositionsDrawdown,
    /// PnL of the account, one row per (market, currency) (kunlun-position)
    AccountPnl,
    /// [`QueryKind::AccountPnl`] with the account's drawdown window in each (market, currency)
    /// ([`crate::position::DrawdownWindow`]; code 6, argument 1; kunlun-position)
    AccountPnlDrawdown,
    /// Order-level PnL of the account: the carry row of each position and every order of the
    /// current trading days; `0` asks for all, otherwise for that order only (kunlun-position)
    OrderPnls(u64),
    /// Targets of the account: one row per symbol with a position or an active target, with the
    /// day's buy and sell totals (kunlun-position)
    Targets,
    /// Cash of the account, one row per currency (kunlun-position)
    AccountCash,
    /// The risk engine's view of the account: the risk day, the limit pools and the inventory
    /// levels of every tracked market (account; see [`crate::risk::plan`])
    RiskPlan,
    /// The account's tasks: goals, deadline, status and the newest daily judgement of every
    /// assignment (account; see [`crate::task::wire`])
    Tasks,
}

impl QueryKind {
    fn code_and_arg(&self) -> (u8, u64) {
        match *self {
            QueryKind::Orders => (1, 0),
            QueryKind::Order(id) => (2, id),
            QueryKind::RepliesSinceSeq(seq) => (3, seq),
            QueryKind::RepliesSinceUs(us) => (4, us),
            QueryKind::Positions => (5, 0),
            QueryKind::PositionsIntraday => (5, 1),
            QueryKind::PositionsCosts => (5, 2),
            QueryKind::PositionsDrawdown => (5, 3),
            QueryKind::AccountPnl => (6, 0),
            QueryKind::AccountPnlDrawdown => (6, 1),
            QueryKind::OrderPnls(id) => (7, id),
            QueryKind::Targets => (8, 0),
            QueryKind::AccountCash => (9, 0),
            QueryKind::RiskPlan => (10, 0),
            QueryKind::Tasks => (11, 0),
        }
    }

    /// Wire code of the kind.
    pub fn code(&self) -> u8 {
        self.code_and_arg().0
    }

    /// Whether kunlun-position answers this kind (codes 5–9); account answers the others,
    /// [`QueryKind::RiskPlan`] (10) and [`QueryKind::Tasks`] (11) included.
    pub fn is_position(&self) -> bool {
        matches!(
            self,
            QueryKind::Positions
                | QueryKind::PositionsIntraday
                | QueryKind::PositionsCosts
                | QueryKind::PositionsDrawdown
                | QueryKind::AccountPnl
                | QueryKind::AccountPnlDrawdown
                | QueryKind::OrderPnls(_)
                | QueryKind::Targets
                | QueryKind::AccountCash
        )
    }

    fn from_code(code: u8, arg: u64) -> Result<Self, WireError> {
        let reserved = |kind: QueryKind| {
            if arg == 0 {
                Ok(kind)
            } else {
                Err(WireError::invalid(
                    "query_arg",
                    format!("query kind {code} takes no argument, got {arg}"),
                ))
            }
        };
        Ok(match code {
            1 => QueryKind::Orders,
            2 => QueryKind::Order(arg),
            3 => QueryKind::RepliesSinceSeq(arg),
            4 => QueryKind::RepliesSinceUs(arg),
            5 if arg == 1 => QueryKind::PositionsIntraday,
            5 if arg == 2 => QueryKind::PositionsCosts,
            5 if arg == 3 => QueryKind::PositionsDrawdown,
            5 => QueryKind::Positions,
            6 if arg == 1 => QueryKind::AccountPnlDrawdown,
            6 => QueryKind::AccountPnl,
            7 => QueryKind::OrderPnls(arg),
            8 => reserved(QueryKind::Targets)?,
            9 => reserved(QueryKind::AccountCash)?,
            10 => reserved(QueryKind::RiskPlan)?,
            11 => reserved(QueryKind::Tasks)?,
            other => {
                return Err(WireError::invalid("query_kind", format!("unknown query kind {other}")));
            }
        })
    }
}

/// Query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Account being queried
    pub full_account: FullAccount,
    /// Client-defined request ID, echoed unchanged in [`QueryResponse`]
    pub request_id: u32,
    /// Query content
    pub kind: QueryKind,
}

impl Query {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        let (code, arg) = self.kind.code_and_arg();
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(code);
        out.put_u64(arg);
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let code = r.u8()?;
        let arg = r.u64()?;
        Ok(Query {
            full_account,
            request_id,
            kind: QueryKind::from_code(code, arg)?,
        })
    }
}

/// What a [`TargetSet`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TargetAction {
    /// Set the target to a side and an amount.
    Set = 1,
    /// Clear the target.
    Clear = 2,
}

impl TargetAction {
    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Action of a wire code; `None` for any other value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(TargetAction::Set),
            2 => Some(TargetAction::Clear),
            _ => None,
        }
    }

    /// Text form: `set` or `clear`.
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetAction::Set => "set",
            TargetAction::Clear => "clear",
        }
    }
}

/// Set or clear the trading target of one symbol of the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSet {
    /// Account of the session
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answering [`QueryResponse`] or [`Reject`]; non-zero
    pub request_id: u32,
    /// Market (never auto-detected)
    pub market: Market,
    /// Symbol
    pub symbol: String,
    /// Set or clear
    pub action: TargetAction,
    /// Side of a `set`; `None` for a `clear`
    pub side: Option<Side>,
    /// Target traded amount of a `set` in minor units of the symbol's currency (fen for CNY),
    /// above 0; 0 for a `clear`
    pub amount_minor: u64,
    /// Version of the target the client saw: the active target's `rev`, otherwise the row's
    /// `rev`, 0 for a symbol without a row
    pub base_rev: u32,
    /// Optional note, at most [`MAX_TARGET_NOTE_LEN`] bytes of UTF-8
    pub note: String,
}

impl TargetSet {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u8(self.action.as_u8());
        out.put_u8(self.side.map_or(0, Side::as_u8));
        out.put_u64(self.amount_minor);
        out.put_u32(self.base_rev);
        out.put_str_u8("note", &self.note)
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let market = decode_known_market(r.u8()?)?;
        let symbol = r.symbol()?;
        let raw = r.u8()?;
        let action = TargetAction::from_u8(raw)
            .ok_or_else(|| WireError::invalid("action", format!("unknown target action {raw}")))?;
        let side = match r.u8()? {
            0 => None,
            v => Some(decode_side(v)?),
        };
        let amount_minor = r.u64()?;
        let base_rev = r.u32()?;
        let note = r.str_u8("note")?;
        let msg = TargetSet {
            full_account,
            request_id,
            market,
            symbol,
            action,
            side,
            amount_minor,
            base_rev,
            note,
        };
        msg.validate()?;
        Ok(msg)
    }

    /// Field-level checks (excluding the target rules of kunlun-position): non-zero
    /// `request_id`, symbol format, a side and an amount above 0 on a `set` and neither on a
    /// `clear`, and a note of at most [`MAX_TARGET_NOTE_LEN`] bytes.
    pub fn validate(&self) -> Result<(), WireError> {
        if self.request_id == 0 {
            return Err(WireError::invalid("request_id", "must not be 0"));
        }
        super::codec::validate_symbol(&self.symbol)?;
        match self.action {
            TargetAction::Set if self.side.is_none() => Err(WireError::invalid("side", "a target set needs a side")),
            TargetAction::Set if self.amount_minor == 0 => Err(WireError::invalid(
                "amount_minor",
                "a target set needs an amount above 0",
            )),
            TargetAction::Clear if self.side.is_some() => {
                Err(WireError::invalid("side", "a target clear carries no side"))
            }
            TargetAction::Clear if self.amount_minor != 0 => {
                Err(WireError::invalid("amount_minor", "a target clear carries no amount"))
            }
            _ => Ok(()),
        }?;
        if self.note.len() > MAX_TARGET_NOTE_LEN {
            return Err(WireError::TooLong {
                field: "note",
                max: MAX_TARGET_NOTE_LEN,
                actual: self.note.len(),
            });
        }
        Ok(())
    }
}

/// Heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heartbeat {
    /// Send time (unix milliseconds)
    pub ts_ms: u64,
}

// ============================================================================
// Downstream messages
// ============================================================================

/// Login response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginResponse {
    /// Whether the login succeeded
    pub accepted: bool,
    /// Failure reason (a [`RejectCode`] value; 0 on success)
    pub reject_code: u16,
    /// The bound account
    pub full_account: FullAccount,
    /// ID of this session
    pub session_id: u64,
    /// Server time (unix milliseconds)
    pub server_time_ms: u64,
    /// Descriptive text
    pub text: String,
}

impl LoginResponse {
    /// Typed form of the failure reason.
    pub fn reject(&self) -> Option<RejectCode> {
        RejectCode::from_u16(self.reject_code)
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u8(u8::from(self.accepted));
        out.put_u16(self.reject_code);
        out.put_full_account(&self.full_account);
        out.put_u64(self.session_id);
        out.put_u64(self.server_time_ms);
        out.put_str_u16("text", &self.text)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(LoginResponse {
            accepted: r.u8()? != 0,
            reject_code: r.u16()?,
            full_account: r.full_account()?,
            session_id: r.u64()?,
            server_time_ms: r.u64()?,
            text: r.str_u16("text")?,
        })
    }
}

/// FIX report: `[u64 reply_seq][4B fund][7B account][FIX bytes]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecReport {
    /// Report sequence number assigned by reply (u48 range).
    pub reply_seq: u64,
    /// Account associated with the report.
    pub full_account: FullAccount,
    /// Raw FIX 4.4 35=8 or 35=9 message.
    pub fix: Bytes,
}

impl ExecReport {
    fn encode(&self, out: &mut Vec<u8>) {
        out.put_u64(self.reply_seq);
        out.extend_from_slice(&self.full_account.fund);
        out.extend_from_slice(&self.full_account.account);
        out.extend_from_slice(&self.fix);
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let reply_seq = r.u64()?;
        let fund = r.bytes(FUND_LEN)?;
        let account = r.bytes(ACCOUNT_LEN)?;
        let full_account = FullAccount::new(fund, account)?;
        Ok(ExecReport {
            reply_seq,
            full_account,
            fix: Bytes::copy_from_slice(r.rest()),
        })
    }
}

/// Order status produced by account, including acknowledgments and rejections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderStatus {
    /// Account.
    pub full_account: FullAccount,
    /// Kunlun order ID; zero if rejected before an ID was assigned.
    pub order_id: u64,
    /// Server-assigned ClOrdID of the order; empty if rejected before an ID was assigned.
    pub client_order_id: String,
    /// `client_ref` of the request this status answers; zero when it answers no request of this session.
    pub client_ref: u32,
    /// Order status.
    pub ord_status: OrdStatus,
    /// Rejection reason (zero if none).
    pub reject_code: u16,
    /// Status timestamp in Unix microseconds.
    pub ts_us: u64,
    /// Description.
    pub text: String,
}

impl OrderStatus {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_full_account(&self.full_account);
        out.put_u64(self.order_id);
        out.put_str_u8("client_order_id", &self.client_order_id)?;
        out.put_u32(self.client_ref);
        out.put_u8(self.ord_status.as_u8());
        out.put_u16(self.reject_code);
        out.put_u64(self.ts_us);
        out.put_str_u16("text", &self.text)
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let order_id = r.u64()?;
        let client_order_id = r.str_u8("client_order_id")?;
        let client_ref = r.u32()?;
        let raw = r.u8()?;
        let ord_status = OrdStatus::from_u8(raw)
            .ok_or_else(|| WireError::invalid("ord_status", format!("unknown order status 0x{raw:02X}")))?;
        Ok(OrderStatus {
            full_account,
            order_id,
            client_order_id,
            client_ref,
            ord_status,
            reject_code: r.u16()?,
            ts_us: r.u64()?,
            text: r.str_u16("text")?,
        })
    }
}

/// Order snapshot in a query response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderSnapshot {
    /// Kunlun order ID.
    pub order_id: u64,
    /// Server-assigned ClOrdID of the order's new-order request.
    pub client_order_id: String,
    /// Market.
    pub market: Market,
    /// Instrument symbol.
    pub symbol: String,
    /// Buy or sell side.
    pub side: Side,
    /// Order type.
    pub ord_type: OrdType,
    /// Time in force.
    pub tif: TimeInForce,
    /// Order price.
    pub price: Price,
    /// Order quantity.
    pub qty: u64,
    /// Cumulative filled quantity.
    pub cum_qty: u64,
    /// Remaining quantity.
    pub leaves_qty: u64,
    /// Order status.
    pub ord_status: OrdStatus,
    /// Last update time in Unix microseconds.
    pub updated_us: u64,
    /// Average fill price (FIX tag 6) of the latest execution report that carried one; `None`
    /// before the first fill.
    pub avg_px: Option<Price>,
}

impl OrderSnapshot {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u64(self.order_id);
        out.put_str_u8("client_order_id", &self.client_order_id)?;
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u8(self.side.as_u8());
        out.put_u8(self.ord_type.as_u8());
        out.put_u8(self.tif.as_u8());
        out.put_price(&self.price);
        out.put_u64(self.qty);
        out.put_u64(self.cum_qty);
        out.put_u64(self.leaves_qty);
        out.put_u8(self.ord_status.as_u8());
        out.put_u64(self.updated_us);
        out.put_opt_price(self.avg_px);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let order_id = r.u64()?;
        let client_order_id = r.str_u8("client_order_id")?;
        let m = r.u8()?;
        let market = Market::from_u8(m).ok_or_else(|| WireError::invalid("market", format!("unknown market {m}")))?;
        let symbol = r.str_u8("symbol")?;
        let side = decode_side(r.u8()?)?;
        let ord_type = decode_ord_type(r.u8()?)?;
        let tif = decode_tif(r.u8()?)?;
        let price = r.price("price")?;
        let qty = r.u64()?;
        let cum_qty = r.u64()?;
        let leaves_qty = r.u64()?;
        let raw = r.u8()?;
        let ord_status = OrdStatus::from_u8(raw)
            .ok_or_else(|| WireError::invalid("ord_status", format!("unknown order status 0x{raw:02X}")))?;
        Ok(OrderSnapshot {
            order_id,
            client_order_id,
            market,
            symbol,
            side,
            ord_type,
            tif,
            price,
            qty,
            cum_qty,
            leaves_qty,
            ord_status,
            updated_us: r.u64()?,
            avg_px: r.opt_price("avg_px")?,
        })
    }
}

/// Historical report in a query response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyRecord {
    /// Report sequence number.
    pub reply_seq: u64,
    /// Receipt time in Unix microseconds.
    pub ts_us: u64,
    /// Raw FIX message.
    pub fix: Bytes,
}

/// Query response content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryBody {
    /// No content because the query failed or found no data.
    Empty,
    /// Order snapshots.
    Orders(Vec<OrderSnapshot>),
    /// Historical reports.
    Replies(Vec<ReplyRecord>),
    /// Positions of the account ([`QueryKind::Positions`]).
    Positions(Vec<PositionSnapshot>),
    /// PnL of the account per (market, currency) ([`QueryKind::AccountPnl`]).
    Pnl(Vec<PnlSnapshot>),
    /// Order rows of the account ([`QueryKind::OrderPnls`]).
    OrderPnls(Vec<OrderPnlSnapshot>),
    /// Target rows of the account ([`QueryKind::Targets`]), or the one row answering a
    /// [`TargetSet`].
    Targets(Vec<TargetSnapshot>),
    /// Cash of the account per currency ([`QueryKind::AccountCash`]).
    Cash(Vec<CashSnapshot>),
    /// Items of the account's risk plan ([`QueryKind::RiskPlan`]);
    /// [`crate::risk::RiskPlan::from_items`] assembles the items of every part.
    RiskPlan(Vec<RiskPlanItem>),
    /// Positions of the account with the day's fills matched against each other
    /// ([`QueryKind::PositionsIntraday`]).
    PositionsIntraday(Vec<PositionIntraday>),
    /// Positions of the account with the day's fills matched against each other and the round of
    /// each position ([`QueryKind::PositionsCosts`]).
    PositionsCosts(Vec<PositionCosts>),
    /// Items of the account's tasks ([`QueryKind::Tasks`]); [`crate::task::Tasks::from_items`]
    /// assembles the items of every part.
    Tasks(Vec<TasksItem>),
    /// Positions of the account with the day's fills matched against each other, the round of
    /// each position, and the drawdown of the round ([`QueryKind::PositionsDrawdown`]).
    PositionsDrawdown(Vec<PositionDrawdown>),
    /// PnL of the account per (market, currency) with the account's drawdown window
    /// ([`QueryKind::AccountPnlDrawdown`]).
    PnlDrawdown(Vec<PnlDrawdown>),
}

/// Query response; large results span multiple frames, with `is_last = true` on the final frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResponse {
    /// Corresponding request ID.
    pub request_id: u32,
    /// Whether this is the final segment.
    pub is_last: bool,
    /// Zero on success; otherwise a [`RejectCode`] value.
    pub status: u16,
    /// Response content.
    pub body: QueryBody,
}

impl QueryResponse {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u32(self.request_id);
        let kind = match &self.body {
            QueryBody::Empty => 0,
            QueryBody::Orders(_) => 1,
            QueryBody::Replies(_) => 2,
            QueryBody::Positions(_) => 3,
            QueryBody::Pnl(_) => 4,
            QueryBody::OrderPnls(_) => 5,
            QueryBody::Targets(_) => 6,
            QueryBody::Cash(_) => 7,
            QueryBody::RiskPlan(_) => 8,
            QueryBody::PositionsIntraday(_) => 9,
            QueryBody::Tasks(_) => 10,
            QueryBody::PositionsCosts(_) => 11,
            QueryBody::PositionsDrawdown(_) => 12,
            QueryBody::PnlDrawdown(_) => 13,
        };
        out.put_u8(kind);
        out.put_u8(u8::from(self.is_last));
        out.put_u16(self.status);
        match &self.body {
            QueryBody::Empty => out.put_u32(0),
            QueryBody::Orders(items) => {
                out.put_u32(items.len() as u32);
                for it in items {
                    it.encode(out)?;
                }
            }
            QueryBody::Replies(items) => {
                out.put_u32(items.len() as u32);
                for it in items {
                    out.put_u64(it.reply_seq);
                    out.put_u64(it.ts_us);
                    out.put_u32(it.fix.len() as u32);
                    out.extend_from_slice(&it.fix);
                }
            }
            QueryBody::Positions(items) => encode_items(out, items)?,
            QueryBody::Pnl(items) => encode_items(out, items)?,
            QueryBody::OrderPnls(items) => encode_items(out, items)?,
            QueryBody::Targets(items) => encode_items(out, items)?,
            QueryBody::Cash(items) => encode_items(out, items)?,
            QueryBody::RiskPlan(items) => encode_items(out, items)?,
            QueryBody::PositionsIntraday(items) => encode_items(out, items)?,
            QueryBody::Tasks(items) => encode_items(out, items)?,
            QueryBody::PositionsCosts(items) => encode_items(out, items)?,
            QueryBody::PositionsDrawdown(items) => encode_items(out, items)?,
            QueryBody::PnlDrawdown(items) => encode_items(out, items)?,
        }
        Ok(())
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let request_id = r.u32()?;
        let kind = r.u8()?;
        let is_last = r.u8()? != 0;
        let status = r.u16()?;
        let count = r.u32()? as usize;
        let body = match kind {
            0 => QueryBody::Empty,
            1 => {
                let mut items = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    items.push(OrderSnapshot::decode(r)?);
                }
                QueryBody::Orders(items)
            }
            2 => {
                let mut items = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    let reply_seq = r.u64()?;
                    let ts_us = r.u64()?;
                    let len = r.u32()? as usize;
                    let fix = Bytes::copy_from_slice(r.bytes(len)?);
                    items.push(ReplyRecord { reply_seq, ts_us, fix });
                }
                QueryBody::Replies(items)
            }
            3 => QueryBody::Positions(decode_items(r, count)?),
            4 => QueryBody::Pnl(decode_items(r, count)?),
            5 => QueryBody::OrderPnls(decode_items(r, count)?),
            6 => QueryBody::Targets(decode_items(r, count)?),
            7 => QueryBody::Cash(decode_items(r, count)?),
            8 => QueryBody::RiskPlan(crate::risk::plan::decode_items(r, count)?),
            9 => QueryBody::PositionsIntraday(decode_items(r, count)?),
            10 => QueryBody::Tasks(crate::task::wire::decode_items(r, count)?),
            11 => QueryBody::PositionsCosts(decode_items(r, count)?),
            12 => QueryBody::PositionsDrawdown(decode_items(r, count)?),
            13 => QueryBody::PnlDrawdown(decode_items(r, count)?),
            other => {
                return Err(WireError::invalid("body_kind", format!("unknown body kind {other}")));
            }
        };
        Ok(QueryResponse {
            request_id,
            is_last,
            status,
            body,
        })
    }
}

/// Rejection of an inbound client message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reject {
    /// [`RejectCode`] value.
    pub code: u16,
    /// Type of the rejected inbound message.
    pub ref_msg_type: u8,
    /// Correlation number of the rejected message ([`Upstream::client_ref`]); zero if the frame could not be parsed.
    pub client_ref: u32,
    /// Description.
    pub text: String,
}

impl Reject {
    /// Construct from a rejection code.
    pub fn new(code: RejectCode, ref_msg_type: MsgType, client_ref: u32, text: impl Into<String>) -> Self {
        Self {
            code: code.as_u16(),
            ref_msg_type: ref_msg_type.as_u8(),
            client_ref,
            text: text.into(),
        }
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u16(self.code);
        out.put_u8(self.ref_msg_type);
        out.put_u32(self.client_ref);
        out.put_str_u16("text", &self.text)
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Reject {
            code: r.u16()?,
            ref_msg_type: r.u8()?,
            client_ref: r.u32()?,
            text: r.str_u16("text")?,
        })
    }
}

/// Notification type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum NotificationKind {
    /// General message.
    Info = 1,
    /// Market stops accepting orders.
    MarketHalted = 2,
    /// Market resumes accepting orders.
    MarketResumed = 3,
    /// Server requests logout.
    ForceLogout = 4,
    /// Service is about to shut down.
    ServiceShutdown = 5,
    /// The account's risk plan changed (new settings or a new risk day); the text is
    /// `risk plan changed day=YYYY-MM-DD version=N` ([`crate::risk::RiskChanged`]) and a client
    /// reads [`QueryKind::RiskPlan`] again.
    RiskChanged = 6,
    /// The account's tasks changed (a task added, revised, judged or gone); the text is
    /// `tasks changed generation=N ids=12,15` ([`crate::task::TaskChanged`]) and a client reads
    /// [`QueryKind::Tasks`] again.
    TaskChanged = 7,
    /// A system announcement of kunlun-system; the text is the JSON of
    /// [`crate::announce::AnnouncementWire`] (at most 4096 bytes), one per announcement and
    /// revision, sent again at login while it lasts.
    Announcement = 8,
}

impl NotificationKind {
    /// Decode from the wire value.
    pub fn from_u16(v: u16) -> Option<Self> {
        Some(match v {
            1 => NotificationKind::Info,
            2 => NotificationKind::MarketHalted,
            3 => NotificationKind::MarketResumed,
            4 => NotificationKind::ForceLogout,
            5 => NotificationKind::ServiceShutdown,
            6 => NotificationKind::RiskChanged,
            7 => NotificationKind::TaskChanged,
            8 => NotificationKind::Announcement,
            _ => {
                return None;
            }
        })
    }
}

/// Notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// Type as a [`NotificationKind`] value.
    pub kind: u16,
    /// Related market (`None` if absent).
    pub market: Option<Market>,
    /// Timestamp in Unix milliseconds.
    pub ts_ms: u64,
    /// Description.
    pub text: String,
}

impl Notification {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u16(self.kind);
        out.put_u8(Market::encode_selector(self.market));
        out.put_u64(self.ts_ms);
        out.put_str_u16("text", &self.text)
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Notification {
            kind: r.u16()?,
            market: decode_market(r.u8()?)?,
            ts_ms: r.u64()?,
            text: r.str_u16("text")?,
        })
    }
}

// ============================================================================
// Market-data messages (answered by the gateway)
// ============================================================================

/// Most items in one [`MarketSubscribe`] or [`MarketUnsubscribe`].
pub const MAX_MARKET_ITEMS: usize = 50;

const FLAG_BIT0: u8 = 0x01;

/// Whether an upstream `msg_type` belongs to the market-data family (`0x20..=0x2F`), which the
/// gateway answers itself instead of forwarding it to dispatch.
pub const fn is_market_request(msg_type: u8) -> bool {
    msg_type & 0xF0 == 0x20
}

fn check_flags(flags: u8, defined: u8) -> Result<(), WireError> {
    if flags & !defined != 0 {
        Err(WireError::invalid(
            "flags",
            format!("undefined flag bits 0x{:02X}", flags & !defined),
        ))
    } else {
        Ok(())
    }
}

fn decode_known_market(v: u8) -> Result<Market, WireError> {
    Market::from_u8(v).ok_or_else(|| WireError::invalid("market", format!("unknown market {v}")))
}

/// One symbol of a market.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MarketItem {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
}

impl MarketItem {
    /// Item of `symbol` in `market`.
    pub fn new(market: Market, symbol: impl Into<String>) -> Self {
        Self {
            market,
            symbol: symbol.into(),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        super::codec::validate_symbol(&self.symbol)?;
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let market = decode_known_market(r.u8()?)?;
        Ok(Self {
            market,
            symbol: r.symbol()?,
        })
    }
}

fn put_market_items(out: &mut Vec<u8>, items: &[MarketItem]) -> Result<(), WireError> {
    let n = u16::try_from(items.len()).map_err(|_| WireError::TooLong {
        field: "items",
        max: u16::MAX as usize,
        actual: items.len(),
    })?;
    out.put_u16(n);
    items.iter().try_for_each(|it| it.encode(out))
}

fn read_market_items(r: &mut Reader<'_>) -> Result<Vec<MarketItem>, WireError> {
    let n = usize::from(r.u16()?);
    let mut items = Vec::with_capacity(n.min(MAX_MARKET_ITEMS));
    for _ in 0..n {
        items.push(MarketItem::decode(r)?);
    }
    Ok(items)
}

fn check_request(request_id: u32, items: &[MarketItem]) -> Result<(), WireError> {
    if request_id == 0 {
        return Err(WireError::invalid("request_id", "must not be 0"));
    }
    if items.len() > MAX_MARKET_ITEMS {
        return Err(WireError::TooLong {
            field: "items",
            max: MAX_MARKET_ITEMS,
            actual: items.len(),
        });
    }
    Ok(())
}

/// Subscribe the connection to the latest bars of some symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketSubscribe {
    /// Account of the session
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answer; non-zero
    pub request_id: u32,
    /// The items become the connection's whole set (flag bit 0)
    pub replace: bool,
    /// Symbols, at most [`MAX_MARKET_ITEMS`]
    pub items: Vec<MarketItem>,
}

impl MarketSubscribe {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(if self.replace { FLAG_BIT0 } else { 0 });
        put_market_items(out, &self.items)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let flags = r.u8()?;
        check_flags(flags, FLAG_BIT0)?;
        let msg = Self {
            full_account,
            request_id,
            replace: flags & FLAG_BIT0 != 0,
            items: read_market_items(r)?,
        };
        msg.validate()?;
        Ok(msg)
    }

    /// Field-level checks: non-zero `request_id` and at most [`MAX_MARKET_ITEMS`] items.
    pub fn validate(&self) -> Result<(), WireError> {
        check_request(self.request_id, &self.items)
    }
}

/// Unsubscribe the connection from some symbols, or from all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketUnsubscribe {
    /// Account of the session
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answer; non-zero
    pub request_id: u32,
    /// Every symbol of the connection (flag bit 0); `items` is then empty
    pub all: bool,
    /// Symbols, at most [`MAX_MARKET_ITEMS`]
    pub items: Vec<MarketItem>,
}

impl MarketUnsubscribe {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(if self.all { FLAG_BIT0 } else { 0 });
        put_market_items(out, &self.items)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let flags = r.u8()?;
        check_flags(flags, FLAG_BIT0)?;
        let msg = Self {
            full_account,
            request_id,
            all: flags & FLAG_BIT0 != 0,
            items: read_market_items(r)?,
        };
        msg.validate()?;
        Ok(msg)
    }

    /// Field-level checks: non-zero `request_id`, at most [`MAX_MARKET_ITEMS`] items, and no
    /// items with `all`.
    pub fn validate(&self) -> Result<(), WireError> {
        check_request(self.request_id, &self.items)?;
        if self.all && !self.items.is_empty() {
            return Err(WireError::invalid(
                "items",
                "an unsubscribe of all symbols carries no items",
            ));
        }
        Ok(())
    }
}

/// Ask for one page of bars of one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsRequest {
    /// Account of the session
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answer; non-zero
    pub request_id: u32,
    /// Market
    pub market: Market,
    /// Symbol
    pub symbol: String,
    /// Bar period in seconds (300)
    pub period_s: u32,
    /// Start of the range (UTC unix microseconds, whole minute)
    pub from_us: i64,
    /// End of the range (UTC unix microseconds, whole minute)
    pub to_us: i64,
    /// Bars ending after this time only (exclusive); 0 from the start
    pub cursor_us: i64,
    /// Bars per page; 0 lets the server choose
    pub limit: u16,
    /// Also return the last bar while it is still forming (flag bit 0)
    pub include_forming: bool,
}

impl BarsRequest {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u32(self.period_s);
        out.put_i64(self.from_us);
        out.put_i64(self.to_us);
        out.put_i64(self.cursor_us);
        out.put_u16(self.limit);
        out.put_u8(if self.include_forming { FLAG_BIT0 } else { 0 });
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let market = decode_known_market(r.u8()?)?;
        let symbol = r.symbol()?;
        let period_s = r.u32()?;
        let from_us = r.i64()?;
        let to_us = r.i64()?;
        let cursor_us = r.i64()?;
        let limit = r.u16()?;
        let flags = r.u8()?;
        check_flags(flags, FLAG_BIT0)?;
        let msg = Self {
            full_account,
            request_id,
            market,
            symbol,
            period_s,
            from_us,
            to_us,
            cursor_us,
            limit,
            include_forming: flags & FLAG_BIT0 != 0,
        };
        msg.validate()?;
        Ok(msg)
    }

    /// Field-level checks: non-zero `request_id` and the symbol format. The range rules are
    /// answered with a [`BarsResult`] ([`BarsQuery::check`]), not rejected.
    pub fn validate(&self) -> Result<(), WireError> {
        if self.request_id == 0 {
            return Err(WireError::invalid("request_id", "must not be 0"));
        }
        super::codec::validate_symbol(&self.symbol)
    }

    /// The data-service query for this page, under the sender's own `request_id`.
    pub fn to_query(&self, request_id: u64) -> BarsQuery {
        BarsQuery {
            request_id,
            market: self.market.as_u8(),
            symbol: self.symbol.clone(),
            period_s: self.period_s,
            from_us: self.from_us,
            to_us: self.to_us,
            cursor_us: self.cursor_us,
            limit: self.limit,
            include_forming: self.include_forming,
        }
    }
}

/// Why one item of a market-data request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MarketRejectReason {
    /// The symbol is not known.
    UnknownSymbol = 1,
    /// The connection already has its maximum number of symbols.
    ConnectionLimit = 2,
    /// The market has no market data.
    MarketNotSupported = 3,
    /// An unsubscribe of a symbol the connection does not have.
    NotSubscribed = 4,
}

impl MarketRejectReason {
    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Reason of a wire code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => MarketRejectReason::UnknownSymbol,
            2 => MarketRejectReason::ConnectionLimit,
            3 => MarketRejectReason::MarketNotSupported,
            4 => MarketRejectReason::NotSubscribed,
            _ => {
                return None;
            }
        })
    }
}

/// A refused item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedItem {
    /// The item.
    pub item: MarketItem,
    /// [`MarketRejectReason`] code.
    pub reason: u8,
}

/// Answer to a [`MarketSubscribe`] or [`MarketUnsubscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscribeResponse {
    /// The request's `request_id`.
    pub request_id: u32,
    /// 0 on success; otherwise a [`RejectCode`] value.
    pub status: u16,
    /// The connection's whole set after the request.
    pub active: Vec<MarketItem>,
    /// Refused items.
    pub rejected: Vec<RejectedItem>,
}

impl SubscribeResponse {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u32(self.request_id);
        out.put_u16(self.status);
        put_market_items(out, &self.active)?;
        let n = u16::try_from(self.rejected.len()).map_err(|_| WireError::TooLong {
            field: "rejected",
            max: u16::MAX as usize,
            actual: self.rejected.len(),
        })?;
        out.put_u16(n);
        for r in &self.rejected {
            r.item.encode(out)?;
            out.put_u8(r.reason);
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let request_id = r.u32()?;
        let status = r.u16()?;
        let active = read_market_items(r)?;
        let n = usize::from(r.u16()?);
        let mut rejected = Vec::with_capacity(n.min(MAX_MARKET_ITEMS));
        for _ in 0..n {
            let item = MarketItem::decode(r)?;
            rejected.push(RejectedItem { item, reason: r.u8()? });
        }
        Ok(Self {
            request_id,
            status,
            active,
            rejected,
        })
    }
}

/// Trading state of a market on [`MarketData`] and [`MarketNotice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MarketState {
    /// Inside a trading session.
    Open = 1,
    /// Between two sessions of the day (lunch break).
    Break = 2,
    /// Before the first or after the last session of a trading day.
    Closed = 3,
    /// Not a trading day.
    NonTrading = 4,
    /// The data source is failing; prices are not refreshed.
    SourceDegraded = 5,
}

impl MarketState {
    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// State of a wire code; `None` for 0 (unknown) and codes this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => MarketState::Open,
            2 => MarketState::Break,
            3 => MarketState::Closed,
            4 => MarketState::NonTrading,
            5 => MarketState::SourceDegraded,
            _ => {
                return None;
            }
        })
    }
}

/// Latest bar of one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketData {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Bar period in seconds.
    pub period_s: u16,
    /// End of the bar (UTC unix microseconds).
    pub bar_end_us: i64,
    /// Opening price.
    pub open: Price,
    /// Highest price.
    pub high: Price,
    /// Lowest price.
    pub low: Price,
    /// Closing (latest, while forming) price.
    pub close: Price,
    /// Traded quantity in shares (fund units for ETFs).
    pub volume: u64,
    /// Whether the bar is complete.
    pub is_final: bool,
    /// Close of the previous trading day.
    pub prev_close: Option<Price>,
    /// Time until which the value is fresh (UTC unix microseconds).
    pub fresh_until_us: i64,
    /// [`MarketState`] code; 0 when unknown.
    pub state: u8,
}

impl MarketData {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        super::codec::validate_symbol(&self.symbol)?;
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u32(self.trading_day);
        out.put_u16(self.period_s);
        out.put_i64(self.bar_end_us);
        for p in [&self.open, &self.high, &self.low, &self.close] {
            out.put_price(p);
        }
        out.put_u64(self.volume);
        out.put_u8(u8::from(self.is_final));
        match &self.prev_close {
            Some(p) => {
                out.put_u8(1);
                out.put_price(p);
            }
            None => out.put_u8(0),
        }
        out.put_i64(self.fresh_until_us);
        out.put_u8(self.state);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let market = decode_known_market(r.u8()?)?;
        let symbol = r.symbol()?;
        let trading_day = r.u32()?;
        let period_s = r.u16()?;
        let bar_end_us = r.i64()?;
        let open = r.price("open")?;
        let high = r.price("high")?;
        let low = r.price("low")?;
        let close = r.price("close")?;
        let volume = r.u64()?;
        let is_final = r.u8()? != 0;
        let prev_close = match r.u8()? {
            0 => None,
            _ => Some(r.price("prev_close")?),
        };
        Ok(Self {
            market,
            symbol,
            trading_day,
            period_s,
            bar_end_us,
            open,
            high,
            low,
            close,
            volume,
            is_final,
            prev_close,
            fresh_until_us: r.i64()?,
            state: r.u8()?,
        })
    }

    /// Typed form of `state`.
    pub fn market_state(&self) -> Option<MarketState> {
        MarketState::from_u8(self.state)
    }
}

/// One bar of a [`BarsResponse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarItem {
    /// End of the bar (UTC unix microseconds).
    pub bar_end_us: i64,
    /// Opening price.
    pub open: Price,
    /// Highest price.
    pub high: Price,
    /// Lowest price.
    pub low: Price,
    /// Closing price.
    pub close: Price,
    /// Traded quantity in shares (fund units for ETFs).
    pub volume: u64,
    /// Whether the bar is complete.
    pub is_final: bool,
}

impl BarItem {
    fn encode(&self, out: &mut Vec<u8>) {
        out.put_i64(self.bar_end_us);
        for p in [&self.open, &self.high, &self.low, &self.close] {
            out.put_price(p);
        }
        out.put_u64(self.volume);
        out.put_u8(u8::from(self.is_final));
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self {
            bar_end_us: r.i64()?,
            open: r.price("open")?,
            high: r.price("high")?,
            low: r.price("low")?,
            close: r.price("close")?,
            volume: r.u64()?,
            is_final: r.u8()? != 0,
        })
    }
}

/// One page of bars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsResponse {
    /// The request's `request_id`.
    pub request_id: u32,
    /// [`BarsResult`] code.
    pub result: u8,
    /// Bars in ascending `bar_end_us`.
    pub bars: Vec<BarItem>,
    /// Cursor of the next page.
    pub next_cursor_us: i64,
    /// Whether more bars follow.
    pub has_more: bool,
}

impl BarsResponse {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u32(self.request_id);
        out.put_u8(self.result);
        let n = u16::try_from(self.bars.len()).map_err(|_| WireError::TooLong {
            field: "bars",
            max: u16::MAX as usize,
            actual: self.bars.len(),
        })?;
        out.put_u16(n);
        for b in &self.bars {
            b.encode(out);
        }
        out.put_i64(self.next_cursor_us);
        out.put_u8(u8::from(self.has_more));
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let request_id = r.u32()?;
        let result = r.u8()?;
        let n = usize::from(r.u16()?);
        let mut bars = Vec::with_capacity(n.min(1_024));
        for _ in 0..n {
            bars.push(BarItem::decode(r)?);
        }
        Ok(Self {
            request_id,
            result,
            bars,
            next_cursor_us: r.i64()?,
            has_more: r.u8()? != 0,
        })
    }

    /// Typed form of `result`.
    pub fn bars_result(&self) -> Option<BarsResult> {
        BarsResult::from_u8(self.result)
    }
}

/// Kind of a [`MarketNotice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MarketNoticeKind {
    /// The market changed state (`state`); values stay fresh until `until_us`.
    MarketState = 1,
    /// The market's data source is failing (or the gateway lost the quote service) until about `until_us`.
    SourceDegraded = 2,
    /// The market's data source works again.
    SourceRecovered = 3,
    /// The data source does not know `symbol`.
    SymbolUnknown = 4,
    /// The market-data service is stopping.
    ServiceShutdown = 5,
    /// A new version of the instrument master is published; `until_us` is its publication time
    /// and `text` names it (`instruments day=20261112 rev=2 phase=confirmed rows=5310`, see
    /// [`crate::instrument::InstrumentsHead`]). Sent to every logged-in connection.
    InstrumentsUpdated = 6,
}

impl MarketNoticeKind {
    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Kind of a wire code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => MarketNoticeKind::MarketState,
            2 => MarketNoticeKind::SourceDegraded,
            3 => MarketNoticeKind::SourceRecovered,
            4 => MarketNoticeKind::SymbolUnknown,
            5 => MarketNoticeKind::ServiceShutdown,
            6 => MarketNoticeKind::InstrumentsUpdated,
            _ => {
                return None;
            }
        })
    }
}

/// Market-data notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketNotice {
    /// Market (`None` for every market).
    pub market: Option<Market>,
    /// [`MarketNoticeKind`] code.
    pub kind: u8,
    /// [`MarketState`] code for `market_state`; 0 otherwise.
    pub state: u8,
    /// Symbol the notice is about; empty when about the market.
    pub symbol: String,
    /// Time the notice refers to (UTC unix microseconds; 0 when none).
    pub until_us: i64,
    /// Description.
    pub text: String,
}

impl MarketNotice {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        if !self.symbol.is_empty() {
            super::codec::validate_symbol(&self.symbol)?;
        }
        out.put_u8(Market::encode_selector(self.market));
        out.put_u8(self.kind);
        out.put_u8(self.state);
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_i64(self.until_us);
        out.put_str_u16("text", &self.text)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let market = decode_market(r.u8()?)?;
        let kind = r.u8()?;
        let state = r.u8()?;
        let symbol = r.str_u8("symbol")?;
        if !symbol.is_empty() {
            super::codec::validate_symbol(&symbol)?;
        }
        Ok(Self {
            market,
            kind,
            state,
            symbol,
            until_us: r.i64()?,
            text: r.str_u16("text")?,
        })
    }

    /// Typed form of `kind`.
    pub fn notice_kind(&self) -> Option<MarketNoticeKind> {
        MarketNoticeKind::from_u8(self.kind)
    }
}

/// Ask for one page of the instrument master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentsRequest {
    /// Account of the session
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answer; non-zero
    pub request_id: u32,
    /// Market (2 A-shares)
    pub market: Market,
    /// Trading day (`YYYYMMDD`); 0 for the newest ready day
    pub trading_day: u32,
    /// Revision of the earlier pages; 0 for the first page
    pub rev: u32,
    /// Rows after this code (exclusive); empty for the first page
    pub cursor: String,
    /// Rows per page; 0 lets the server choose
    pub limit: u16,
}

impl InstrumentsRequest {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(self.market.as_u8());
        out.put_u32(self.trading_day);
        out.put_u32(self.rev);
        out.put_str_u8("cursor", &self.cursor)?;
        out.put_u16(self.limit);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let market = decode_known_market(r.u8()?)?;
        let trading_day = r.u32()?;
        let rev = r.u32()?;
        let cursor = r.str_u8("cursor")?;
        let msg = Self {
            full_account,
            request_id,
            market,
            trading_day,
            rev,
            cursor,
            limit: r.u16()?,
        };
        msg.validate()?;
        Ok(msg)
    }

    /// Field-level checks: non-zero `request_id` and an empty or well-formed cursor. The other
    /// rules (market, day) are answered with an [`InstrumentsResult`], not rejected.
    pub fn validate(&self) -> Result<(), WireError> {
        if self.request_id == 0 {
            return Err(WireError::invalid("request_id", "must not be 0"));
        }
        if self.cursor.is_empty() {
            Ok(())
        } else {
            super::codec::validate_symbol(&self.cursor)
        }
    }

    /// The data-service query for this page, under the sender's own `request_id`, with the byte
    /// budget `max_bytes` of the page's rows.
    pub fn to_query(&self, request_id: u64, max_bytes: u32) -> InstrumentsQuery {
        InstrumentsQuery {
            request_id,
            trading_day: self.trading_day,
            rev: self.rev,
            cursor: self.cursor.clone(),
            limit: u32::from(self.limit),
            max_bytes,
        }
    }
}

const INSTRUMENTS_HAS_MORE: u8 = 0x01;

/// One page of the instrument master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentsResponse {
    /// The request's `request_id`.
    pub request_id: u32,
    /// [`InstrumentsResult`] code.
    pub result: u8,
    /// Market code of the request.
    pub market: u8,
    /// Trading day of the rows; 0 when none.
    pub trading_day: u32,
    /// Current revision of the day (with `changed`, the one to start again with).
    pub rev: u32,
    /// [`InstrumentPhase`] code; 0 when none.
    pub phase: u8,
    /// Rows of the revision.
    pub total: u32,
    /// The newest stored trading day; 0 when none.
    pub latest_day: u32,
    /// [`DayStatus`] code of `latest_day`; 0 when none.
    pub latest_status: u8,
    /// Publication of the revision (UTC unix microseconds); 0 when none.
    pub published_us: i64,
    /// Price scale of the rows' prices.
    pub px_scale: u8,
    /// Rows in ascending code order.
    pub items: Vec<InstrumentItem>,
    /// Cursor of the next page.
    pub next_cursor: String,
    /// Whether more rows follow (flag bit 0).
    pub has_more: bool,
}

impl InstrumentsResponse {
    /// The client page of the data-service `page`, answering request `request_id` for `market`.
    pub fn from_page(request_id: u32, market: u8, page: &InstrumentsPage) -> Self {
        Self {
            request_id,
            result: page.result.as_u8(),
            market,
            trading_day: page.trading_day,
            rev: page.rev,
            phase: page.phase.map_or(0, InstrumentPhase::as_u8),
            total: page.total,
            latest_day: page.latest_day,
            latest_status: page.latest_status.map_or(0, DayStatus::as_u8),
            published_us: page.published_us,
            px_scale: page.px_scale,
            items: page.rows.iter().map(InstrumentItem::from).collect(),
            next_cursor: page.next_cursor.clone(),
            has_more: page.has_more,
        }
    }

    /// A page without rows with `result` (an answer of the gateway itself).
    pub fn empty(request_id: u32, market: u8, result: InstrumentsResult, cursor: &str) -> Self {
        Self {
            request_id,
            result: result.as_u8(),
            market,
            trading_day: 0,
            rev: 0,
            phase: 0,
            total: 0,
            latest_day: 0,
            latest_status: 0,
            published_us: 0,
            px_scale: crate::instrument::CNA_PX_SCALE,
            items: Vec::new(),
            next_cursor: cursor.to_string(),
            has_more: false,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u32(self.request_id);
        out.put_u8(self.result);
        out.put_u8(self.market);
        out.put_u32(self.trading_day);
        out.put_u32(self.rev);
        out.put_u8(self.phase);
        out.put_u32(self.total);
        out.put_u32(self.latest_day);
        out.put_u8(self.latest_status);
        out.put_i64(self.published_us);
        out.put_u8(self.px_scale);
        let n = u16::try_from(self.items.len()).map_err(|_| WireError::TooLong {
            field: "items",
            max: u16::MAX as usize,
            actual: self.items.len(),
        })?;
        out.put_u16(n);
        for it in &self.items {
            it.encode(out)?;
        }
        out.put_str_u8("next_cursor", &self.next_cursor)?;
        out.put_u8(if self.has_more { INSTRUMENTS_HAS_MORE } else { 0 });
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let request_id = r.u32()?;
        let result = r.u8()?;
        let market = r.u8()?;
        let trading_day = r.u32()?;
        let rev = r.u32()?;
        let phase = r.u8()?;
        let total = r.u32()?;
        let latest_day = r.u32()?;
        let latest_status = r.u8()?;
        let published_us = r.i64()?;
        let px_scale = r.u8()?;
        let n = usize::from(r.u16()?);
        let mut items = Vec::with_capacity(n.min(2_048));
        for _ in 0..n {
            items.push(InstrumentItem::decode(r)?);
        }
        let next_cursor = r.str_u8("next_cursor")?;
        let has_more = r.u8()? & INSTRUMENTS_HAS_MORE != 0;
        Ok(Self {
            request_id,
            result,
            market,
            trading_day,
            rev,
            phase,
            total,
            latest_day,
            latest_status,
            published_us,
            px_scale,
            items,
            next_cursor,
            has_more,
        })
    }

    /// Typed form of `result`.
    pub fn instruments_result(&self) -> Option<InstrumentsResult> {
        InstrumentsResult::from_u8(self.result)
    }

    /// Typed form of `phase`.
    pub fn phase(&self) -> Option<InstrumentPhase> {
        InstrumentPhase::from_u8(self.phase)
    }

    /// Typed form of `latest_status`.
    pub fn latest_status(&self) -> Option<DayStatus> {
        DayStatus::from_u8(self.latest_status)
    }
}

/// Ask for one page of the account's own fills in one A-share symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillsRequest {
    /// Account of the session
    pub full_account: FullAccount,
    /// Client correlation number, echoed in the answer; non-zero
    pub request_id: u32,
    /// Market (2 A-shares)
    pub market: Market,
    /// A-share code
    pub symbol: String,
    /// Start of the range (UTC microseconds, inclusive)
    pub from_us: i64,
    /// End of the range (UTC microseconds, exclusive)
    pub to_us: i64,
    /// Fills after this one (exclusive); empty for the first page
    pub cursor: String,
    /// Fills per page; 0 lets the server choose
    pub limit: u16,
}

impl FillsRequest {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.validate()?;
        out.put_full_account(&self.full_account);
        out.put_u32(self.request_id);
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_i64(self.from_us);
        out.put_i64(self.to_us);
        out.put_str_u8("cursor", &self.cursor)?;
        out.put_u16(self.limit);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let full_account = r.full_account()?;
        let request_id = r.u32()?;
        let market = decode_known_market(r.u8()?)?;
        let symbol = r.symbol()?;
        let from_us = r.i64()?;
        let to_us = r.i64()?;
        let cursor = r.str_u8("cursor")?;
        let msg = Self {
            full_account,
            request_id,
            market,
            symbol,
            from_us,
            to_us,
            cursor,
            limit: r.u16()?,
        };
        msg.validate()?;
        Ok(msg)
    }

    /// Field-level checks: non-zero `request_id`, a well-formed symbol and a cursor of at most
    /// [`MAX_FILL_CURSOR_LEN`] printable characters. The other rules (market, code, range, the
    /// cursor's form) are answered with a [`FillsResult`], not rejected.
    pub fn validate(&self) -> Result<(), WireError> {
        if self.request_id == 0 {
            return Err(WireError::invalid("request_id", "must not be 0"));
        }
        super::codec::validate_symbol(&self.symbol)?;
        if self.cursor.len() > MAX_FILL_CURSOR_LEN {
            return Err(WireError::TooLong {
                field: "cursor",
                max: MAX_FILL_CURSOR_LEN,
                actual: self.cursor.len(),
            });
        }
        if self.cursor.is_empty()
            || self
                .cursor
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'=' && b != b'|')
        {
            Ok(())
        } else {
            Err(WireError::invalid(
                "cursor",
                "only printable ASCII without '=' or '|' is allowed",
            ))
        }
    }

    /// The data-service query for this page, under the sender's own `request_id`, with the byte
    /// budget `max_bytes` of the page's fills.
    pub fn to_query(&self, request_id: u64, max_bytes: u32) -> FillsQuery {
        FillsQuery {
            request_id,
            full_account: self.full_account,
            symbol: self.symbol.clone(),
            from_us: self.from_us,
            to_us: self.to_us,
            cursor: self.cursor.clone(),
            limit: u32::from(self.limit),
            max_bytes,
        }
    }
}

/// One fill of a [`FillsResponse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillItem {
    /// Tag 17
    pub exec_id: String,
    /// Tag 37
    pub order_id: u64,
    /// Tag 54
    pub side: Side,
    /// 0 cash, 1 margin buy, 2 short sale
    pub trade_class: u8,
    /// Shares filled
    pub qty: u64,
    /// Fill price
    pub price: Price,
    /// Tag 60 (UTC microseconds)
    pub transact_us: i64,
}

impl FillItem {
    /// The fill of the data-service row `r`, its price at two decimals or more; `Err` names what
    /// the client wire cannot carry.
    pub fn from_record(r: &FillRecord) -> Result<Self, String> {
        if !exec_id_ok(&r.exec_id) {
            return Err(format!("exec_id {:?} cannot be sent", r.exec_id));
        }
        let side = Side::from_u8(r.side).ok_or_else(|| format!("side {} of {}", r.side, r.exec_id))?;
        let px: Price =
            r.px.parse()
                .map_err(|e| format!("price {:?} of {}: {e}", r.px, r.exec_id))?;
        let px = px.normalized();
        let price = if px.scale < 2 { px.rescale(2).unwrap_or(px) } else { px };
        Ok(Self {
            exec_id: r.exec_id.clone(),
            order_id: r.order_id,
            side,
            trade_class: r.trade_class,
            qty: r.qty,
            price,
            transact_us: r.transact_us,
        })
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_str_u8("exec_id", &self.exec_id)?;
        out.put_u64(self.order_id);
        out.put_u8(self.side.as_u8());
        out.put_u8(self.trade_class);
        out.put_u64(self.qty);
        out.put_price(&self.price);
        out.put_i64(self.transact_us);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let exec_id = r.str_u8("exec_id")?;
        let order_id = r.u64()?;
        let side = Side::from_u8(r.u8()?).ok_or_else(|| WireError::invalid("side", "must be 1 or 2"))?;
        let trade_class = r.u8()?;
        let qty = r.u64()?;
        let price = r.price("price")?;
        Ok(Self {
            exec_id,
            order_id,
            side,
            trade_class,
            qty,
            price,
            transact_us: r.i64()?,
        })
    }
}

const FILLS_HAS_MORE: u8 = 0x01;

/// One page of the fill history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillsResponse {
    /// The request's `request_id`.
    pub request_id: u32,
    /// [`FillsResult`] code.
    pub result: u8,
    /// Market code of the request.
    pub market: u8,
    /// Symbol of the request.
    pub symbol: String,
    /// Fills in ascending `(transact_us, exec_id)` order.
    pub items: Vec<FillItem>,
    /// Cursor of the next page.
    pub next_cursor: String,
    /// Whether more fills follow (flag bit 0).
    pub has_more: bool,
}

impl FillsResponse {
    /// The client page of the data-service `page`, answering `req`; `Err` names a fill the
    /// client wire cannot carry.
    pub fn from_page(req: &FillsRequest, page: &FillsPage) -> Result<Self, String> {
        let ok = page.result == FillsResult::Ok;
        let items = if ok {
            page.rows
                .iter()
                .map(FillItem::from_record)
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        Ok(Self {
            request_id: req.request_id,
            result: page.result.as_u8(),
            market: req.market.as_u8(),
            symbol: req.symbol.clone(),
            items,
            next_cursor: if ok {
                page.next_cursor.clone()
            } else {
                req.cursor.clone()
            },
            has_more: ok && page.has_more,
        })
    }

    /// A page without fills with `result` (an answer of the gateway itself).
    pub fn empty(req: &FillsRequest, result: FillsResult) -> Self {
        Self {
            request_id: req.request_id,
            result: result.as_u8(),
            market: req.market.as_u8(),
            symbol: req.symbol.clone(),
            items: Vec::new(),
            next_cursor: req.cursor.clone(),
            has_more: false,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u32(self.request_id);
        out.put_u8(self.result);
        out.put_u8(self.market);
        out.put_str_u8("symbol", &self.symbol)?;
        let n = u16::try_from(self.items.len()).map_err(|_| WireError::TooLong {
            field: "items",
            max: u16::MAX as usize,
            actual: self.items.len(),
        })?;
        out.put_u16(n);
        for it in &self.items {
            it.encode(out)?;
        }
        out.put_str_u8("next_cursor", &self.next_cursor)?;
        out.put_u8(if self.has_more { FILLS_HAS_MORE } else { 0 });
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let request_id = r.u32()?;
        let result = r.u8()?;
        let market = r.u8()?;
        let symbol = r.str_u8("symbol")?;
        let n = usize::from(r.u16()?);
        let mut items = Vec::with_capacity(n.min(2_048));
        for _ in 0..n {
            items.push(FillItem::decode(r)?);
        }
        let next_cursor = r.str_u8("next_cursor")?;
        let has_more = r.u8()? & FILLS_HAS_MORE != 0;
        Ok(Self {
            request_id,
            result,
            market,
            symbol,
            items,
            next_cursor,
            has_more,
        })
    }

    /// Typed form of `result`.
    pub fn fills_result(&self) -> Option<FillsResult> {
        FillsResult::from_u8(self.result)
    }
}

// ============================================================================
// Typed inbound and outbound messages.
// ============================================================================

/// Inbound message (client to server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upstream {
    /// Login.
    Login(Login),
    /// New order.
    NewOrder(NewOrder),
    /// Cancel order.
    Cancel(Cancel),
    /// Replace order.
    Replace(Replace),
    /// Query.
    Query(Query),
    /// Set or clear a trading target.
    TargetSet(TargetSet),
    /// Market-data subscribe.
    MarketSubscribe(MarketSubscribe),
    /// Market-data unsubscribe.
    MarketUnsubscribe(MarketUnsubscribe),
    /// Bar page request.
    BarsRequest(BarsRequest),
    /// Instrument master page request.
    InstrumentsRequest(InstrumentsRequest),
    /// Fill history page request.
    FillsRequest(FillsRequest),
    /// Heartbeat.
    Heartbeat(Heartbeat),
}

impl Upstream {
    /// Message type.
    pub fn msg_type(&self) -> MsgType {
        match self {
            Upstream::Login(_) => MsgType::Login,
            Upstream::NewOrder(_) => MsgType::NewOrder,
            Upstream::Cancel(_) => MsgType::Cancel,
            Upstream::Replace(_) => MsgType::Replace,
            Upstream::Query(_) => MsgType::Query,
            Upstream::TargetSet(_) => MsgType::TargetSet,
            Upstream::MarketSubscribe(_) => MsgType::MarketSubscribe,
            Upstream::MarketUnsubscribe(_) => MsgType::MarketUnsubscribe,
            Upstream::BarsRequest(_) => MsgType::BarsRequest,
            Upstream::InstrumentsRequest(_) => MsgType::InstrumentsRequest,
            Upstream::FillsRequest(_) => MsgType::FillsRequest,
            Upstream::Heartbeat(_) => MsgType::Heartbeat,
        }
    }

    /// Encode only the payload, without the frame header.
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(64);
        match self {
            Upstream::Login(m) => m.encode(&mut out)?,
            Upstream::NewOrder(m) => m.encode(&mut out)?,
            Upstream::Cancel(m) => m.encode(&mut out)?,
            Upstream::Replace(m) => m.encode(&mut out)?,
            Upstream::Query(m) => m.encode(&mut out),
            Upstream::TargetSet(m) => m.encode(&mut out)?,
            Upstream::MarketSubscribe(m) => m.encode(&mut out)?,
            Upstream::MarketUnsubscribe(m) => m.encode(&mut out)?,
            Upstream::BarsRequest(m) => m.encode(&mut out)?,
            Upstream::InstrumentsRequest(m) => m.encode(&mut out)?,
            Upstream::FillsRequest(m) => m.encode(&mut out)?,
            Upstream::Heartbeat(m) => out.put_u64(m.ts_ms),
        }
        Ok(out)
    }

    /// Encode a complete frame.
    pub fn to_frame(&self) -> Result<Vec<u8>, WireError> {
        encode_frame(self.msg_type().as_u8(), &self.encode_payload()?)
    }

    /// Decode from `msg_type` and payload; reject outbound or unknown types.
    pub fn decode(msg_type: u8, payload: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(payload);
        let msg = match MsgType::from_u8(msg_type) {
            Some(MsgType::Login) => Upstream::Login(Login::decode(&mut r)?),
            Some(MsgType::NewOrder) => Upstream::NewOrder(NewOrder::decode(&mut r)?),
            Some(MsgType::Cancel) => Upstream::Cancel(Cancel::decode(&mut r)?),
            Some(MsgType::Replace) => Upstream::Replace(Replace::decode(&mut r)?),
            Some(MsgType::Query) => Upstream::Query(Query::decode(&mut r)?),
            Some(MsgType::TargetSet) => Upstream::TargetSet(TargetSet::decode(&mut r)?),
            Some(MsgType::MarketSubscribe) => Upstream::MarketSubscribe(MarketSubscribe::decode(&mut r)?),
            Some(MsgType::MarketUnsubscribe) => Upstream::MarketUnsubscribe(MarketUnsubscribe::decode(&mut r)?),
            Some(MsgType::BarsRequest) => Upstream::BarsRequest(BarsRequest::decode(&mut r)?),
            Some(MsgType::InstrumentsRequest) => Upstream::InstrumentsRequest(InstrumentsRequest::decode(&mut r)?),
            Some(MsgType::FillsRequest) => Upstream::FillsRequest(FillsRequest::decode(&mut r)?),
            Some(MsgType::Heartbeat) => Upstream::Heartbeat(Heartbeat { ts_ms: r.u64()? }),
            _ => {
                return Err(WireError::UnknownType(msg_type));
            }
        };
        r.finish()?;
        Ok(msg)
    }

    /// Decode from a [`RawFrame`].
    pub fn from_raw(frame: &RawFrame) -> Result<Self, WireError> {
        Self::decode(frame.msg_type, &frame.payload)
    }

    /// Account carried by the message (absent for heartbeats).
    pub fn full_account(&self) -> Option<&FullAccount> {
        match self {
            Upstream::Login(m) => Some(&m.full_account),
            Upstream::NewOrder(m) => Some(&m.full_account),
            Upstream::Cancel(m) => Some(&m.full_account),
            Upstream::Replace(m) => Some(&m.full_account),
            Upstream::Query(m) => Some(&m.full_account),
            Upstream::TargetSet(m) => Some(&m.full_account),
            Upstream::MarketSubscribe(m) => Some(&m.full_account),
            Upstream::MarketUnsubscribe(m) => Some(&m.full_account),
            Upstream::BarsRequest(m) => Some(&m.full_account),
            Upstream::InstrumentsRequest(m) => Some(&m.full_account),
            Upstream::FillsRequest(m) => Some(&m.full_account),
            Upstream::Heartbeat(_) => None,
        }
    }

    /// Client correlation number carried by the message: `client_ref` of an order request,
    /// `request_id` of a query, a target change or a market-data request, zero otherwise. A
    /// [`Reject`] of the message echoes it.
    pub fn client_ref(&self) -> u32 {
        match self {
            Upstream::NewOrder(m) => m.client_ref,
            Upstream::Cancel(m) => m.client_ref,
            Upstream::Replace(m) => m.client_ref,
            Upstream::Query(m) => m.request_id,
            Upstream::TargetSet(m) => m.request_id,
            Upstream::MarketSubscribe(m) => m.request_id,
            Upstream::MarketUnsubscribe(m) => m.request_id,
            Upstream::BarsRequest(m) => m.request_id,
            Upstream::InstrumentsRequest(m) => m.request_id,
            Upstream::FillsRequest(m) => m.request_id,
            Upstream::Login(_) | Upstream::Heartbeat(_) => 0,
        }
    }
}

/// Outbound message (server to client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Downstream {
    /// Login response.
    LoginResponse(LoginResponse),
    /// FIX report.
    ExecReport(ExecReport),
    /// Order status.
    OrderStatus(OrderStatus),
    /// Query response.
    QueryResponse(QueryResponse),
    /// Rejection.
    Reject(Reject),
    /// Notification.
    Notification(Notification),
    /// Answer to a market-data subscribe or unsubscribe.
    SubscribeResponse(SubscribeResponse),
    /// Latest bar of one symbol.
    MarketData(MarketData),
    /// One page of bars.
    BarsResponse(BarsResponse),
    /// Market-data notice.
    MarketNotice(MarketNotice),
    /// One page of the instrument master.
    InstrumentsResponse(InstrumentsResponse),
    /// One page of the fill history.
    FillsResponse(FillsResponse),
    /// Heartbeat.
    Heartbeat(Heartbeat),
}

impl Downstream {
    /// Message type.
    pub fn msg_type(&self) -> MsgType {
        match self {
            Downstream::LoginResponse(_) => MsgType::LoginResponse,
            Downstream::ExecReport(_) => MsgType::ExecReport,
            Downstream::OrderStatus(_) => MsgType::OrderStatus,
            Downstream::QueryResponse(_) => MsgType::QueryResponse,
            Downstream::Reject(_) => MsgType::Reject,
            Downstream::Notification(_) => MsgType::Notification,
            Downstream::SubscribeResponse(_) => MsgType::SubscribeResponse,
            Downstream::MarketData(_) => MsgType::MarketData,
            Downstream::BarsResponse(_) => MsgType::BarsResponse,
            Downstream::MarketNotice(_) => MsgType::MarketNotice,
            Downstream::InstrumentsResponse(_) => MsgType::InstrumentsResponse,
            Downstream::FillsResponse(_) => MsgType::FillsResponse,
            Downstream::Heartbeat(_) => MsgType::Heartbeat,
        }
    }

    /// Encode only the payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(64);
        match self {
            Downstream::LoginResponse(m) => m.encode(&mut out)?,
            Downstream::ExecReport(m) => m.encode(&mut out),
            Downstream::OrderStatus(m) => m.encode(&mut out)?,
            Downstream::QueryResponse(m) => m.encode(&mut out)?,
            Downstream::Reject(m) => m.encode(&mut out)?,
            Downstream::Notification(m) => m.encode(&mut out)?,
            Downstream::SubscribeResponse(m) => m.encode(&mut out)?,
            Downstream::MarketData(m) => m.encode(&mut out)?,
            Downstream::BarsResponse(m) => m.encode(&mut out)?,
            Downstream::MarketNotice(m) => m.encode(&mut out)?,
            Downstream::InstrumentsResponse(m) => m.encode(&mut out)?,
            Downstream::FillsResponse(m) => m.encode(&mut out)?,
            Downstream::Heartbeat(m) => out.put_u64(m.ts_ms),
        }
        Ok(out)
    }

    /// Encode a complete frame. Encode a report once when sharing it across sessions.
    pub fn to_frame(&self) -> Result<Vec<u8>, WireError> {
        encode_frame(self.msg_type().as_u8(), &self.encode_payload()?)
    }

    /// Decode from `msg_type` and payload; reject inbound or unknown types.
    pub fn decode(msg_type: u8, payload: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(payload);
        let msg = match MsgType::from_u8(msg_type) {
            Some(MsgType::LoginResponse) => Downstream::LoginResponse(LoginResponse::decode(&mut r)?),
            Some(MsgType::ExecReport) => Downstream::ExecReport(ExecReport::decode(&mut r)?),
            Some(MsgType::OrderStatus) => Downstream::OrderStatus(OrderStatus::decode(&mut r)?),
            Some(MsgType::QueryResponse) => Downstream::QueryResponse(QueryResponse::decode(&mut r)?),
            Some(MsgType::Reject) => Downstream::Reject(Reject::decode(&mut r)?),
            Some(MsgType::Notification) => Downstream::Notification(Notification::decode(&mut r)?),
            Some(MsgType::SubscribeResponse) => Downstream::SubscribeResponse(SubscribeResponse::decode(&mut r)?),
            Some(MsgType::MarketData) => Downstream::MarketData(MarketData::decode(&mut r)?),
            Some(MsgType::BarsResponse) => Downstream::BarsResponse(BarsResponse::decode(&mut r)?),
            Some(MsgType::MarketNotice) => Downstream::MarketNotice(MarketNotice::decode(&mut r)?),
            Some(MsgType::InstrumentsResponse) => Downstream::InstrumentsResponse(InstrumentsResponse::decode(&mut r)?),
            Some(MsgType::FillsResponse) => Downstream::FillsResponse(FillsResponse::decode(&mut r)?),
            Some(MsgType::Heartbeat) => Downstream::Heartbeat(Heartbeat { ts_ms: r.u64()? }),
            _ => {
                return Err(WireError::UnknownType(msg_type));
            }
        };
        r.finish()?;
        Ok(msg)
    }

    /// Decode from a [`RawFrame`].
    pub fn from_raw(frame: &RawFrame) -> Result<Self, WireError> {
        Self::decode(frame.msg_type, &frame.payload)
    }
}

// ============================================================================
// tokio codec
// ============================================================================

fn decode_raw(src: &mut BytesMut) -> Result<Option<RawFrame>, WireError> {
    if src.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes([src[0], src[1], src[2], src[3]]) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(WireError::FrameLength(len));
    }
    if src.len() < 4 + len {
        src.reserve(4 + len - src.len());
        return Ok(None);
    }
    src.advance(4);
    let msg_type = src.get_u8();
    let payload = src.split_to(len - 1).freeze();
    Ok(Some(RawFrame { msg_type, payload }))
}

fn put_frame(dst: &mut BytesMut, msg_type: u8, payload: &[u8]) -> Result<(), WireError> {
    let len = payload.len() + 1;
    if len > MAX_FRAME_LEN {
        return Err(WireError::FrameLength(len));
    }
    dst.reserve(4 + len);
    dst.extend_from_slice(&(len as u32).to_be_bytes());
    dst.extend_from_slice(&[msg_type]);
    dst.extend_from_slice(payload);
    Ok(())
}

/// Codec error caused by I/O or wire format.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    /// I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Wire format error.
    #[error(transparent)]
    Wire(#[from] WireError),
}

/// Codec that splits frames without parsing payloads, for gateway forwarding and dispatch routing.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameCodec;

impl Decoder for FrameCodec {
    type Item = RawFrame;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<RawFrame>, CodecError> {
        Ok(decode_raw(src)?)
    }
}

impl Encoder<RawFrame> for FrameCodec {
    type Error = CodecError;

    fn encode(&mut self, item: RawFrame, dst: &mut BytesMut) -> Result<(), CodecError> {
        Ok(put_frame(dst, item.msg_type, &item.payload)?)
    }
}

/// Server codec: decodes inbound and encodes outbound messages.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServerCodec;

impl Decoder for ServerCodec {
    type Item = Upstream;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Upstream>, CodecError> {
        match decode_raw(src)? {
            Some(frame) => Ok(Some(Upstream::from_raw(&frame)?)),
            None => Ok(None),
        }
    }
}

impl Encoder<&Downstream> for ServerCodec {
    type Error = CodecError;

    fn encode(&mut self, item: &Downstream, dst: &mut BytesMut) -> Result<(), CodecError> {
        Ok(put_frame(dst, item.msg_type().as_u8(), &item.encode_payload()?)?)
    }
}

/// Client codec: decodes outbound and encodes inbound messages.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClientCodec;

impl Decoder for ClientCodec {
    type Item = Downstream;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Downstream>, CodecError> {
        match decode_raw(src)? {
            Some(frame) => Ok(Some(Downstream::from_raw(&frame)?)),
            None => Ok(None),
        }
    }
}

impl Encoder<&Upstream> for ClientCodec {
    type Error = CodecError;

    fn encode(&mut self, item: &Upstream, dst: &mut BytesMut) -> Result<(), CodecError> {
        Ok(put_frame(dst, item.msg_type().as_u8(), &item.encode_payload()?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn sample_new_order() -> NewOrder {
        NewOrder {
            full_account: fa(),
            client_ref: 1,
            market: Some(Market::Fx),
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(108345, 5).unwrap(),
            qty: 100_000,
        }
    }

    /// The `TargetSet` of the specification: buy 600519 for 3,000,000.00 CNY, base_rev 0, no note.
    fn sample_target_set() -> TargetSet {
        TargetSet {
            full_account: fa(),
            request_id: 12,
            market: Market::CnA,
            symbol: "600519".into(),
            action: TargetAction::Set,
            side: Some(Side::Buy),
            amount_minor: 300_000_000,
            base_rev: 0,
            note: String::new(),
        }
    }

    fn sample_target_clear() -> TargetSet {
        TargetSet {
            request_id: 13,
            action: TargetAction::Clear,
            side: None,
            amount_minor: 0,
            base_rev: 4,
            note: "x".into(),
            ..sample_target_set()
        }
    }

    fn round_trip_up(msg: Upstream) {
        let frame = msg.to_frame().unwrap();
        let (raw, used) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(used, frame.len());
        assert_eq!(Upstream::from_raw(&raw).unwrap(), msg);
    }

    fn round_trip_down(msg: Downstream) {
        let frame = msg.to_frame().unwrap();
        let (raw, _) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(Downstream::from_raw(&raw).unwrap(), msg);
    }

    #[test]
    fn login_debug_hides_the_password_and_the_signature() {
        let pw = Login {
            full_account: fa(),
            credential: Credential::Password("hunter2-secret".into()),
        };
        let text = format!("{pw:?} {:?} {:#?}", Upstream::Login(pw.clone()), pw);
        assert!(!text.contains("hunter2-secret"), "{text}");
        assert!(text.contains("***") && text.contains(&fa().to_string()), "{text}");
        let key = Login {
            full_account: fa(),
            credential: Credential::ApiKey {
                user_id: "dma01".into(),
                ts_ms: 1_700_000_000_123,
                signature: [0xab; 32],
            },
        };
        let text = format!("{key:?}");
        assert!(text.contains("dma01") && text.contains("1700000000123"), "{text}");
        assert!(
            !text.contains("171") && !text.contains("0xab") && !text.contains("ab, ab"),
            "{text}"
        );
    }

    #[test]
    fn upstream_round_trips() {
        round_trip_up(Upstream::Login(Login {
            full_account: fa(),
            credential: Credential::Password("pw".into()),
        }));
        round_trip_up(Upstream::Login(Login {
            full_account: fa(),
            credential: Credential::ApiKey {
                user_id: "dma-user_1".into(),
                ts_ms: 1_700_000_000_000,
                signature: [7u8; 32],
            },
        }));
        round_trip_up(Upstream::NewOrder(sample_new_order()));
        let mut market_order = sample_new_order();
        market_order.ord_type = OrdType::Market;
        market_order.price = Price::ZERO;
        market_order.market = None;
        market_order.symbol = "600519".into();
        market_order.tif = TimeInForce::Ioc;
        round_trip_up(Upstream::NewOrder(market_order));
        round_trip_up(Upstream::Cancel(Cancel {
            full_account: fa(),
            client_ref: 2,
            order_id: 42,
        }));
        round_trip_up(Upstream::Replace(Replace {
            full_account: fa(),
            client_ref: u32::MAX,
            order_id: 42,
            change: ReplaceChange::Qty(200),
        }));
        round_trip_up(Upstream::Replace(Replace {
            full_account: fa(),
            client_ref: 3,
            order_id: u64::MAX,
            change: ReplaceChange::Price(Price::new(108350, 5).unwrap()),
        }));
        for kind in [
            QueryKind::Orders,
            QueryKind::Order(5),
            QueryKind::RepliesSinceSeq(9),
            QueryKind::RepliesSinceUs(10),
            QueryKind::Positions,
            QueryKind::PositionsIntraday,
            QueryKind::PositionsCosts,
            QueryKind::PositionsDrawdown,
            QueryKind::AccountPnl,
            QueryKind::AccountPnlDrawdown,
            QueryKind::OrderPnls(0),
            QueryKind::OrderPnls(9002),
            QueryKind::Targets,
            QueryKind::AccountCash,
            QueryKind::RiskPlan,
            QueryKind::Tasks,
        ] {
            round_trip_up(Upstream::Query(Query {
                full_account: fa(),
                request_id: 3,
                kind,
            }));
        }
        round_trip_up(Upstream::TargetSet(sample_target_set()));
        round_trip_up(Upstream::TargetSet(sample_target_clear()));
        round_trip_up(Upstream::Heartbeat(Heartbeat { ts_ms: 123 }));
    }

    #[test]
    fn downstream_round_trips() {
        round_trip_down(Downstream::LoginResponse(LoginResponse {
            accepted: true,
            reject_code: 0,
            full_account: fa(),
            session_id: 77,
            server_time_ms: 1,
            text: "ok".into(),
        }));
        round_trip_down(Downstream::ExecReport(ExecReport {
            reply_seq: 1 << 40,
            full_account: fa(),
            fix: Bytes::from_static(b"8=FIX.4.4\x01"),
        }));
        round_trip_down(Downstream::OrderStatus(OrderStatus {
            full_account: fa(),
            order_id: 100001,
            client_order_id: "Nrcrr9idbTdz".into(),
            client_ref: 1,
            ord_status: OrdStatus::Rejected,
            reject_code: RejectCode::MarketHalted.as_u16(),
            ts_us: 5,
            text: "market halted".into(),
        }));
        round_trip_down(Downstream::OrderStatus(OrderStatus {
            full_account: fa(),
            order_id: 0,
            client_order_id: String::new(),
            client_ref: 7,
            ord_status: OrdStatus::Rejected,
            reject_code: RejectCode::InvalidQuantity.as_u16(),
            ts_us: 5,
            text: String::new(),
        }));
        round_trip_down(Downstream::QueryResponse(QueryResponse {
            request_id: 3,
            is_last: true,
            status: 0,
            body: QueryBody::Orders(vec![
                OrderSnapshot {
                    order_id: 1,
                    client_order_id: "Nrcrr9idbTdz".into(),
                    market: Market::CnA,
                    symbol: "600519".into(),
                    side: Side::Sell,
                    ord_type: OrdType::Limit,
                    tif: TimeInForce::Day,
                    price: Price::new(168800, 2).unwrap(),
                    qty: 100,
                    cum_qty: 0,
                    leaves_qty: 100,
                    ord_status: OrdStatus::New,
                    updated_us: 9,
                    avg_px: None,
                },
                OrderSnapshot {
                    order_id: 2,
                    client_order_id: "Nrcrr9idbTe4".into(),
                    market: Market::Fx,
                    symbol: "EURUSD".into(),
                    side: Side::Buy,
                    ord_type: OrdType::Limit,
                    tif: TimeInForce::Day,
                    price: Price::new(108345, 5).unwrap(),
                    qty: 100_000,
                    cum_qty: 40_000,
                    leaves_qty: 60_000,
                    ord_status: OrdStatus::PartiallyFilled,
                    updated_us: 10,
                    avg_px: Some(Price::new(108340, 5).unwrap()),
                },
            ]),
        }));
        round_trip_down(Downstream::QueryResponse(QueryResponse {
            request_id: 4,
            is_last: false,
            status: 0,
            body: QueryBody::Replies(vec![ReplyRecord {
                reply_seq: 2,
                ts_us: 3,
                fix: Bytes::from_static(b"35=8"),
            }]),
        }));
        round_trip_down(Downstream::QueryResponse(QueryResponse {
            request_id: 5,
            is_last: true,
            status: 5006,
            body: QueryBody::Empty,
        }));
        round_trip_down(Downstream::Reject(Reject::new(
            RejectCode::UnknownMarket,
            MsgType::NewOrder,
            1,
            "unknown market",
        )));
        round_trip_down(Downstream::Reject(Reject::new(
            RejectCode::InvalidField,
            MsgType::Cancel,
            0,
            "",
        )));
        round_trip_down(Downstream::Notification(Notification {
            kind: NotificationKind::MarketHalted as u16,
            market: Some(Market::CnA),
            ts_ms: 1,
            text: String::new(),
        }));
        round_trip_down(Downstream::Heartbeat(Heartbeat { ts_ms: 9 }));
    }

    #[test]
    fn order_request_layouts_match_spec() {
        let payload = Upstream::NewOrder(sample_new_order()).encode_payload().unwrap();
        assert_eq!(&payload[..11], b"A0010000001");
        assert_eq!(&payload[11..15], &1u32.to_be_bytes());
        assert_eq!(payload[15], 1);
        let payload = Upstream::Cancel(Cancel {
            full_account: fa(),
            client_ref: 9,
            order_id: 100001,
        })
        .encode_payload()
        .unwrap();
        assert_eq!(payload.len(), 11 + 4 + 8);
        assert_eq!(&payload[11..15], &9u32.to_be_bytes());
        assert_eq!(&payload[15..], &100001u64.to_be_bytes());
        let replace = Replace {
            full_account: fa(),
            client_ref: 9,
            order_id: 100001,
            change: ReplaceChange::Qty(5),
        };
        let payload = Upstream::Replace(replace).encode_payload().unwrap();
        assert_eq!(&payload[15..23], &100001u64.to_be_bytes());
        assert_eq!(&payload[23..], &[2, 0, 0, 0, 0, 0, 0, 0, 5]);
        let reject = Downstream::Reject(Reject::new(RejectCode::RateLimited, MsgType::Cancel, 9, "x"))
            .encode_payload()
            .unwrap();
        assert_eq!(reject, [0x17, 0x71, 0x11, 0, 0, 0, 9, 0, 1, b'x']);
    }

    #[test]
    fn query_codes_and_routing() {
        let kinds = [
            (QueryKind::Orders, 1, false),
            (QueryKind::Order(1), 2, false),
            (QueryKind::RepliesSinceSeq(1), 3, false),
            (QueryKind::RepliesSinceUs(1), 4, false),
            (QueryKind::Positions, 5, true),
            (QueryKind::PositionsIntraday, 5, true),
            (QueryKind::PositionsCosts, 5, true),
            (QueryKind::PositionsDrawdown, 5, true),
            (QueryKind::AccountPnl, 6, true),
            (QueryKind::AccountPnlDrawdown, 6, true),
            (QueryKind::OrderPnls(0), 7, true),
            (QueryKind::Targets, 8, true),
            (QueryKind::AccountCash, 9, true),
            (QueryKind::RiskPlan, 10, false),
            (QueryKind::Tasks, 11, false),
        ];
        for (kind, code, position) in kinds {
            assert_eq!((kind.code(), kind.is_position()), (code, position), "{kind:?}");
        }
        // The argument of kinds 5 and 6 selects the answer: 1, 2 and 3 for kind 5, 1 for kind 6;
        // any other argument is taken as 0.
        let mut payload = Upstream::Query(Query {
            full_account: fa(),
            request_id: 1,
            kind: QueryKind::Positions,
        })
        .encode_payload()
        .unwrap();
        let decoded = |payload: &[u8]| {
            let Ok(Upstream::Query(q)) = Upstream::decode(MsgType::Query.as_u8(), payload) else {
                panic!("a position query decodes");
            };
            q.kind
        };
        for (arg, kind) in [
            (0, QueryKind::Positions),
            (1, QueryKind::PositionsIntraday),
            (2, QueryKind::PositionsCosts),
            (3, QueryKind::PositionsDrawdown),
            (4, QueryKind::Positions),
            (9, QueryKind::Positions),
        ] {
            payload[23] = arg;
            assert_eq!(decoded(&payload), kind, "kind 5, argument {arg}");
        }
        payload[15] = 6;
        for (arg, kind) in [
            (0, QueryKind::AccountPnl),
            (1, QueryKind::AccountPnlDrawdown),
            (2, QueryKind::AccountPnl),
            (3, QueryKind::AccountPnl),
        ] {
            payload[23] = arg;
            assert_eq!(decoded(&payload), kind, "kind 6, argument {arg}");
        }
        // Arguments 1 to 3 are the last byte of the u64: an argument with a higher byte set is
        // taken as 0.
        payload[16] = 1;
        payload[23] = 1;
        assert_eq!(decoded(&payload), QueryKind::AccountPnl);
        payload[15] = 5;
        for arg in [1, 2, 3] {
            payload[23] = arg;
            assert_eq!(
                decoded(&payload),
                QueryKind::Positions,
                "argument {arg} with a higher byte set"
            );
        }
        payload[16] = 0;
        // Re-encoded, the two drawdown queries keep their argument.
        for (kind, code, arg) in [
            (QueryKind::PositionsDrawdown, 5u8, 3u8),
            (QueryKind::AccountPnlDrawdown, 6, 1),
        ] {
            let frame = Upstream::Query(Query {
                full_account: fa(),
                request_id: 18,
                kind,
            })
            .to_frame()
            .unwrap();
            let mut want = vec![0x00, 0x00, 0x00, 0x19, 0x13];
            want.extend_from_slice(b"A0010000001");
            want.extend_from_slice(&[0x00, 0x00, 0x00, 0x12, code, 0, 0, 0, 0, 0, 0, 0, arg]);
            assert_eq!(frame, want, "{kind:?}");
        }
        // Kind 5 with argument 2 is a 29-byte frame like the other kinds.
        let frame = Upstream::Query(Query {
            full_account: fa(),
            request_id: 17,
            kind: QueryKind::PositionsCosts,
        })
        .to_frame()
        .unwrap();
        let mut want = vec![0x00, 0x00, 0x00, 0x19, 0x13];
        want.extend_from_slice(b"A0010000001");
        want.extend_from_slice(&[0x00, 0x00, 0x00, 0x11, 0x05, 0, 0, 0, 0, 0, 0, 0, 0x02]);
        assert_eq!(frame, want);
        payload[23] = 9;
        // The argument of kinds 8, 9, 10 and 11 is reserved: anything but 0 is invalid (4005).
        for (code, kind) in [
            (8, QueryKind::Targets),
            (9, QueryKind::AccountCash),
            (10, QueryKind::RiskPlan),
            (11, QueryKind::Tasks),
        ] {
            payload[15] = code;
            payload[23] = 9;
            let err = Upstream::decode(MsgType::Query.as_u8(), &payload).unwrap_err();
            assert!(
                matches!(err, WireError::InvalidField { field: "query_arg", .. }),
                "{kind:?}: {err}"
            );
            assert_eq!(err.reject_code(), RejectCode::InvalidField);
            payload[23] = 0;
            let Ok(Upstream::Query(q)) = Upstream::decode(MsgType::Query.as_u8(), &payload) else {
                panic!("code {code} with argument 0 decodes");
            };
            assert_eq!(q.kind, kind);
        }
        payload[15] = 12;
        assert!(
            Upstream::decode(MsgType::Query.as_u8(), &payload).is_err(),
            "code 12 is unknown"
        );
    }

    /// The `TargetSet` of the specification, byte for byte in both directions.
    #[test]
    fn target_set_layout_matches_spec() {
        // Sixteen bytes per row, as in the specification's dump.
        #[rustfmt::skip]
        let want: [u8; 43] = [
            0x00, 0x00, 0x00, 0x27, 0x14, 0x41, 0x30, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x31,
            0x00, 0x00, 0x00, 0x0c, 0x02, 0x06, 0x36, 0x30, 0x30, 0x35, 0x31, 0x39, 0x01, 0x01, 0x00, 0x00,
            0x00, 0x00, 0x11, 0xe1, 0xa3, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let msg = Upstream::TargetSet(sample_target_set());
        assert_eq!(msg.to_frame().unwrap(), want);
        let (raw, used) = decode_frame(&want).unwrap().unwrap();
        assert_eq!((used, raw.msg_type), (43, 0x14));
        assert_eq!(Upstream::from_raw(&raw).unwrap(), msg);
        // Payload length is 32 + S + N.
        let clear = Upstream::TargetSet(sample_target_clear()).encode_payload().unwrap();
        assert_eq!(clear.len(), 32 + 6 + 1);
        assert_eq!(&clear[23..], &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 1, b'x']);
        // A 64-byte note in Chinese fits; the answer echoes the request_id.
        let note = "分三天建仓".repeat(4) + "abcd";
        assert_eq!(note.len(), MAX_TARGET_NOTE_LEN);
        round_trip_up(Upstream::TargetSet(TargetSet {
            note,
            ..sample_target_set()
        }));
        assert_eq!(msg.client_ref(), 12);
        assert_eq!(msg.full_account(), Some(&fa()));
        assert_eq!(MsgType::from_u8(0x14), Some(MsgType::TargetSet));
    }

    /// Kind 8 and 9 queries are 29-byte frames like the other kinds.
    #[test]
    fn target_and_cash_queries_match_spec() {
        let frame = Upstream::Query(Query {
            full_account: fa(),
            request_id: 13,
            kind: QueryKind::Targets,
        })
        .to_frame()
        .unwrap();
        let mut want = vec![0x00, 0x00, 0x00, 0x19, 0x13];
        want.extend_from_slice(b"A0010000001");
        want.extend_from_slice(&[0x00, 0x00, 0x00, 0x0d, 0x08, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(frame, want);
        let frame = Upstream::Query(Query {
            full_account: fa(),
            request_id: 14,
            kind: QueryKind::AccountCash,
        })
        .to_frame()
        .unwrap();
        want[19] = 0x0e;
        want[20] = 0x09;
        assert_eq!(frame, want);
    }

    /// A kind 10 query is a 29-byte frame like the other kinds.
    #[test]
    fn risk_plan_query_matches_spec() {
        let frame = Upstream::Query(Query {
            full_account: fa(),
            request_id: 15,
            kind: QueryKind::RiskPlan,
        })
        .to_frame()
        .unwrap();
        let mut want = vec![0x00, 0x00, 0x00, 0x19, 0x13];
        want.extend_from_slice(b"A0010000001");
        want.extend_from_slice(&[0x00, 0x00, 0x00, 0x0f, 0x0a, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(frame, want);
        assert_eq!(NotificationKind::from_u16(6), Some(NotificationKind::RiskChanged));
        assert_eq!(NotificationKind::from_u16(7), Some(NotificationKind::TaskChanged));
        assert_eq!(NotificationKind::from_u16(8), Some(NotificationKind::Announcement));
        assert_eq!(NotificationKind::from_u16(9), None);
    }

    /// A kind 11 query is a 29-byte frame like the other kinds.
    #[test]
    fn tasks_query_matches_spec() {
        let frame = Upstream::Query(Query {
            full_account: fa(),
            request_id: 16,
            kind: QueryKind::Tasks,
        })
        .to_frame()
        .unwrap();
        let mut want = vec![0x00, 0x00, 0x00, 0x19, 0x13];
        want.extend_from_slice(b"A0010000001");
        want.extend_from_slice(&[0x00, 0x00, 0x00, 0x10, 0x0b, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(frame, want);
        assert!(!QueryKind::Tasks.is_position(), "the account service answers kind 11");
        // An empty answer of kind 11 is body kind 10 with no items.
        let empty = Downstream::QueryResponse(QueryResponse {
            request_id: 16,
            is_last: true,
            status: 0,
            body: QueryBody::Tasks(vec![]),
        })
        .encode_payload()
        .unwrap();
        assert_eq!(
            empty,
            [0, 0, 0, 16, 10, 1, 0, 0, 0, 0, 0, 0, crate::position::AMOUNT_SCALE]
        );
        // Body kind 11 is positions with their rounds, 12 those positions with their drawdowns,
        // 13 account PnL with the account's drawdown; 14 is unknown.
        for (kind, body) in [
            (11, QueryBody::PositionsCosts(vec![])),
            (12, QueryBody::PositionsDrawdown(vec![])),
            (13, QueryBody::PnlDrawdown(vec![])),
        ] {
            let mut payload = empty.clone();
            payload[4] = kind;
            let Ok(Downstream::QueryResponse(r)) = Downstream::decode(MsgType::QueryResponse.as_u8(), &payload) else {
                panic!("body kind {kind} decodes");
            };
            assert_eq!(r.body, body);
            assert_eq!(
                Downstream::QueryResponse(r).encode_payload().unwrap(),
                payload,
                "body kind {kind} encodes back"
            );
        }
        let mut bad = empty.clone();
        bad[4] = 14;
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &bad).is_err());
    }

    /// A `TargetSet` payload built from raw field values, without any check.
    fn raw_target(
        request_id: u32,
        market: u8,
        symbol: &[u8],
        action: u8,
        side: u8,
        amount: u64,
        note: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.put_full_account(&fa());
        out.put_u32(request_id);
        out.put_u8(market);
        out.put_u8(symbol.len() as u8);
        out.extend_from_slice(symbol);
        out.put_u8(action);
        out.put_u8(side);
        out.put_u64(amount);
        out.put_u32(0);
        out.put_u8(note.len() as u8);
        out.extend_from_slice(note);
        out
    }

    /// Every malformed `TargetSet` fails to decode with an error that dispatch answers with 4005.
    #[test]
    fn malformed_target_sets_are_invalid_fields() {
        let ok = raw_target(12, 2, b"600519", 1, 1, 300_000_000, b"");
        assert_eq!(
            Upstream::decode(0x14, &ok).unwrap(),
            Upstream::TargetSet(sample_target_set())
        );
        assert!(
            Upstream::decode(0x14, &raw_target(12, 1, b"EURUSD", 2, 0, 0, "分".as_bytes())).is_ok(),
            "FX is a well-formed market"
        );
        let mut short = ok.clone();
        short.pop();
        let mut long = ok.clone();
        long.push(0);
        let x17 = [b'X'; 17];
        let cases: [(&str, Vec<u8>); 14] = [
            ("request_id 0", raw_target(0, 2, b"600519", 1, 1, 1, b"")),
            ("market 0", raw_target(12, 0, b"600519", 1, 1, 1, b"")),
            ("market 3", raw_target(12, 3, b"600519", 1, 1, 1, b"")),
            ("empty symbol", raw_target(12, 2, b"", 1, 1, 1, b"")),
            ("blank in symbol", raw_target(12, 2, b"600 519", 1, 1, 1, b"")),
            ("17-character symbol", raw_target(12, 2, &x17, 1, 1, 1, b"")),
            ("action 3", raw_target(12, 2, b"600519", 3, 1, 1, b"")),
            ("set with side 0", raw_target(12, 2, b"600519", 1, 0, 1, b"")),
            ("set with amount 0", raw_target(12, 2, b"600519", 1, 1, 0, b"")),
            ("clear with a side", raw_target(12, 2, b"600519", 2, 1, 0, b"")),
            ("clear with an amount", raw_target(12, 2, b"600519", 2, 0, 1, b"")),
            ("65-byte note", raw_target(12, 2, b"600519", 1, 1, 1, &[b'n'; 65])),
            ("note not UTF-8", raw_target(12, 2, b"600519", 1, 1, 1, &[0xe5, 0x88])),
            ("side 3", raw_target(12, 2, b"600519", 1, 3, 1, b"")),
        ];
        for (name, payload) in cases
            .iter()
            .chain([("one byte short", short), ("one byte too many", long)].iter())
        {
            let err = Upstream::decode(MsgType::TargetSet.as_u8(), payload).expect_err(name);
            assert_eq!(err.reject_code(), RejectCode::InvalidField, "{name}: {err}");
        }
        // The same checks refuse to encode.
        for bad in [
            TargetSet {
                request_id: 0,
                ..sample_target_set()
            },
            TargetSet {
                side: None,
                ..sample_target_set()
            },
            TargetSet {
                amount_minor: 0,
                ..sample_target_set()
            },
            TargetSet {
                side: Some(Side::Sell),
                ..sample_target_clear()
            },
            TargetSet {
                amount_minor: 1,
                ..sample_target_clear()
            },
            TargetSet {
                note: "n".repeat(MAX_TARGET_NOTE_LEN + 1),
                ..sample_target_set()
            },
            TargetSet {
                symbol: String::new(),
                ..sample_target_set()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
            assert!(Upstream::TargetSet(bad).to_frame().is_err());
        }
        assert_eq!(TargetAction::from_u8(0), None);
        for a in [TargetAction::Set, TargetAction::Clear] {
            assert_eq!(TargetAction::from_u8(a.as_u8()), Some(a));
        }
        assert_eq!(
            (TargetAction::Set.as_str(), TargetAction::Clear.as_str()),
            ("set", "clear")
        );
    }

    /// The layouts of query kinds 1–4 and of answer bodies 0 and 2, byte for byte.
    #[test]
    fn existing_query_layouts_are_unchanged() {
        let payload = Upstream::Query(Query {
            full_account: fa(),
            request_id: 3,
            kind: QueryKind::Order(42),
        })
        .encode_payload()
        .unwrap();
        let mut want = b"A0010000001".to_vec();
        want.extend_from_slice(&[0, 0, 0, 3, 2, 0, 0, 0, 0, 0, 0, 0, 42]);
        assert_eq!(payload, want);
        let empty = Downstream::QueryResponse(QueryResponse {
            request_id: 5,
            is_last: true,
            status: 5006,
            body: QueryBody::Empty,
        })
        .to_frame()
        .unwrap();
        assert_eq!(empty, [0, 0, 0, 13, 0x92, 0, 0, 0, 5, 0, 1, 0x13, 0x8E, 0, 0, 0, 0]);
        let replies = QueryResponse {
            request_id: 4,
            is_last: false,
            status: 0,
            body: QueryBody::Replies(vec![ReplyRecord {
                reply_seq: 2,
                ts_us: 3,
                fix: Bytes::from_static(b"35=8"),
            }]),
        };
        let payload = Downstream::QueryResponse(replies).encode_payload().unwrap();
        let mut want = vec![0, 0, 0, 4, 2, 0, 0, 0, 0, 0, 0, 1];
        want.extend_from_slice(&2u64.to_be_bytes());
        want.extend_from_slice(&3u64.to_be_bytes());
        want.extend_from_slice(&4u32.to_be_bytes());
        want.extend_from_slice(b"35=8");
        assert_eq!(payload, want);
    }

    /// An order snapshot is `66 + C + S` bytes and ends with its average fill price.
    #[test]
    fn order_snapshot_layout_matches_spec() {
        let filled = OrderSnapshot {
            order_id: 1001,
            client_order_id: "NYEZLtQ2koXb".into(),
            market: Market::CnA,
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(170_100, 2).unwrap(),
            qty: 200,
            cum_qty: 200,
            leaves_qty: 0,
            ord_status: OrdStatus::Filled,
            updated_us: 1,
            avg_px: Some(Price::new(170_065, 2).unwrap()),
        };
        let open = OrderSnapshot {
            cum_qty: 0,
            leaves_qty: 200,
            ord_status: OrdStatus::New,
            avg_px: None,
            ..filled.clone()
        };
        let answer = |o: &OrderSnapshot| {
            let resp = QueryResponse {
                request_id: 1,
                is_last: true,
                status: 0,
                body: QueryBody::Orders(vec![o.clone()]),
            };
            Downstream::QueryResponse(resp).encode_payload().unwrap()
        };
        let payload = answer(&filled);
        assert_eq!(payload.len(), 12 + 66 + 12 + 6);
        assert_eq!(&payload[payload.len() - 10..], &[1, 0, 0, 0, 0, 0, 2, 0x98, 0x51, 2]);
        let payload = answer(&open);
        assert_eq!(payload.len(), 12 + 66 + 12 + 6);
        assert_eq!(&payload[payload.len() - 10..], &[0u8; 10]);
        // A presence flag other than 0 or 1 is invalid.
        let mut bad = answer(&filled);
        let flag = bad.len() - 10;
        bad[flag] = 2;
        assert!(matches!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), &bad),
            Err(WireError::InvalidField { field: "avg_px", .. })
        ));
        // A snapshot without the average is truncated.
        let short = &payload[..payload.len() - 10];
        assert!(matches!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), short),
            Err(WireError::Truncated { .. })
        ));
    }

    #[test]
    fn client_ref_follows_the_message() {
        assert_eq!(Upstream::NewOrder(sample_new_order()).client_ref(), 1);
        assert_eq!(
            Upstream::Cancel(Cancel {
                full_account: fa(),
                client_ref: 4,
                order_id: 1
            })
            .client_ref(),
            4
        );
        assert_eq!(
            Upstream::Query(Query {
                full_account: fa(),
                request_id: 6,
                kind: QueryKind::Orders
            })
            .client_ref(),
            6
        );
        assert_eq!(Upstream::Heartbeat(Heartbeat { ts_ms: 1 }).client_ref(), 0);
    }

    #[test]
    fn exec_report_layout_matches_spec() {
        let er = ExecReport {
            reply_seq: 1,
            full_account: fa(),
            fix: Bytes::from_static(b"FIX"),
        };
        let payload = Downstream::ExecReport(er).encode_payload().unwrap();
        assert_eq!(&payload[..8], &1u64.to_be_bytes());
        assert_eq!(&payload[8..12], b"A001");
        assert_eq!(&payload[12..19], b"0000001");
        assert_eq!(&payload[19..], b"FIX");
    }

    #[test]
    fn new_order_validation() {
        let mut o = sample_new_order();
        o.qty = 0;
        assert!(Upstream::NewOrder(o.clone()).to_frame().is_err());
        o.qty = 1;
        o.price = Price::ZERO;
        assert!(o.validate().is_err());
        o.ord_type = OrdType::Market;
        assert!(o.validate().is_ok());
        o.client_ref = 0;
        assert!(o.validate().is_err());
        assert!(Upstream::NewOrder(o).to_frame().is_err());
    }

    #[test]
    fn cancel_and_replace_require_client_ref_and_order_id() {
        assert!(Upstream::Cancel(Cancel {
            full_account: fa(),
            client_ref: 0,
            order_id: 1
        })
        .to_frame()
        .is_err());
        assert!(Upstream::Cancel(Cancel {
            full_account: fa(),
            client_ref: 1,
            order_id: 0
        })
        .to_frame()
        .is_err());
        assert!(Upstream::Replace(Replace {
            full_account: fa(),
            client_ref: 0,
            order_id: 1,
            change: ReplaceChange::Qty(1)
        })
        .to_frame()
        .is_err());
        assert!(Upstream::Replace(Replace {
            full_account: fa(),
            client_ref: 1,
            order_id: 0,
            change: ReplaceChange::Qty(1)
        })
        .to_frame()
        .is_err());
        let mut zero_ref = Vec::new();
        zero_ref.put_full_account(&fa());
        zero_ref.put_u32(0);
        zero_ref.put_u64(7);
        assert!(matches!(
            Upstream::decode(MsgType::Cancel.as_u8(), &zero_ref),
            Err(WireError::InvalidField {
                field: "client_ref",
                ..
            })
        ));
        let mut zero_id = Vec::new();
        zero_id.put_full_account(&fa());
        zero_id.put_u32(1);
        zero_id.put_u64(0);
        assert!(matches!(
            Upstream::decode(MsgType::Cancel.as_u8(), &zero_id),
            Err(WireError::InvalidField { field: "order_id", .. })
        ));
        zero_id.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0, 5]);
        assert!(Upstream::decode(MsgType::Replace.as_u8(), &zero_id).is_err());
    }

    #[test]
    fn decode_rejects_bad_input() {
        assert!(matches!(Upstream::decode(0x55, &[]), Err(WireError::UnknownType(0x55))));
        assert!(matches!(
            Upstream::decode(MsgType::LoginResponse.as_u8(), &[]),
            Err(WireError::UnknownType(_))
        ));
        let mut payload = Upstream::Heartbeat(Heartbeat { ts_ms: 1 }).encode_payload().unwrap();
        payload.push(0);
        assert!(matches!(
            Upstream::decode(MsgType::Heartbeat.as_u8(), &payload),
            Err(WireError::TrailingBytes(1))
        ));
        let mut bad_side = Upstream::NewOrder(sample_new_order()).encode_payload().unwrap();
        // The side field is at offset 11 + 4 + 1 + 1 + 6 = 23.
        bad_side[23] = 9;
        assert!(Upstream::decode(MsgType::NewOrder.as_u8(), &bad_side).is_err());
    }

    #[test]
    fn frame_length_limits() {
        assert!(matches!(decode_frame(&[0, 0, 0, 0, 1]), Err(WireError::FrameLength(0))));
        let too_big = ((MAX_FRAME_LEN + 1) as u32).to_be_bytes();
        assert!(decode_frame(&too_big).is_err());
        assert!(decode_frame(&[0, 0, 0, 5, 1]).unwrap().is_none());
        assert!(encode_frame(1, &vec![0u8; MAX_FRAME_LEN]).is_err());
        assert!(encode_frame(1, &vec![0u8; MAX_FRAME_LEN - 1]).is_ok());
    }

    fn golden_samples() -> Vec<(&'static str, Vec<u8>)> {
        let up = |m: Upstream| m.to_frame().unwrap();
        let down = |m: Downstream| m.to_frame().unwrap();
        let mut market_order = sample_new_order();
        market_order.ord_type = OrdType::Market;
        market_order.price = Price::ZERO;
        market_order.market = None;
        market_order.symbol = "600519".into();
        market_order.tif = TimeInForce::Ioc;
        market_order.side = Side::Sell;
        vec![
            (
                "login_password",
                up(Upstream::Login(Login {
                    full_account: fa(),
                    credential: Credential::Password("pw".into()),
                })),
            ),
            (
                "login_api_key",
                up(Upstream::Login(Login {
                    full_account: fa(),
                    credential: Credential::ApiKey {
                        user_id: "dma-user_1".into(),
                        ts_ms: 1_700_000_000_000,
                        signature: [7u8; 32],
                    },
                })),
            ),
            ("new_order_limit", up(Upstream::NewOrder(sample_new_order()))),
            ("new_order_market", up(Upstream::NewOrder(market_order))),
            (
                "cancel",
                up(Upstream::Cancel(Cancel {
                    full_account: fa(),
                    client_ref: 2,
                    order_id: 42,
                })),
            ),
            (
                "replace_qty",
                up(Upstream::Replace(Replace {
                    full_account: fa(),
                    client_ref: 3,
                    order_id: 42,
                    change: ReplaceChange::Qty(200),
                })),
            ),
            (
                "replace_price",
                up(Upstream::Replace(Replace {
                    full_account: fa(),
                    client_ref: 3,
                    order_id: 42,
                    change: ReplaceChange::Price(Price::new(108350, 5).unwrap()),
                })),
            ),
            (
                "query_orders",
                up(Upstream::Query(Query {
                    full_account: fa(),
                    request_id: 3,
                    kind: QueryKind::Orders,
                })),
            ),
            (
                "query_replies_since_us",
                up(Upstream::Query(Query {
                    full_account: fa(),
                    request_id: 4,
                    kind: QueryKind::RepliesSinceUs(10),
                })),
            ),
            (
                "query_order_pnls",
                up(Upstream::Query(Query {
                    full_account: fa(),
                    request_id: 5,
                    kind: QueryKind::OrderPnls(9002),
                })),
            ),
            ("heartbeat_up", up(Upstream::Heartbeat(Heartbeat { ts_ms: 123 }))),
            (
                "login_response",
                down(Downstream::LoginResponse(LoginResponse {
                    accepted: true,
                    reject_code: 0,
                    full_account: fa(),
                    session_id: 77,
                    server_time_ms: 1,
                    text: "ok".into(),
                })),
            ),
            (
                "exec_report",
                down(Downstream::ExecReport(ExecReport {
                    reply_seq: 1 << 40,
                    full_account: fa(),
                    fix: Bytes::from_static(b"8=FIX.4.4\x01"),
                })),
            ),
            (
                "order_status",
                down(Downstream::OrderStatus(OrderStatus {
                    full_account: fa(),
                    order_id: 100001,
                    client_order_id: "Nrcrr9idbTdz".into(),
                    client_ref: 1,
                    ord_status: OrdStatus::Rejected,
                    reject_code: RejectCode::MarketHalted.as_u16(),
                    ts_us: 5,
                    text: "market halted".into(),
                })),
            ),
            (
                "query_response_orders",
                down(Downstream::QueryResponse(QueryResponse {
                    request_id: 3,
                    is_last: true,
                    status: 0,
                    body: QueryBody::Orders(vec![OrderSnapshot {
                        order_id: 1,
                        client_order_id: "Nrcrr9idbTdz".into(),
                        market: Market::CnA,
                        symbol: "600519".into(),
                        side: Side::Sell,
                        ord_type: OrdType::Limit,
                        tif: TimeInForce::Day,
                        price: Price::new(168800, 2).unwrap(),
                        qty: 100,
                        cum_qty: 0,
                        leaves_qty: 100,
                        ord_status: OrdStatus::New,
                        updated_us: 9,
                        avg_px: None,
                    }]),
                })),
            ),
            (
                "reject",
                down(Downstream::Reject(Reject::new(
                    RejectCode::UnknownMarket,
                    MsgType::NewOrder,
                    1,
                    "unknown market",
                ))),
            ),
            (
                "notification",
                down(Downstream::Notification(Notification {
                    kind: NotificationKind::MarketHalted as u16,
                    market: Some(Market::CnA),
                    ts_ms: 1,
                    text: "halt".into(),
                })),
            ),
            ("heartbeat_down", down(Downstream::Heartbeat(Heartbeat { ts_ms: 9 }))),
        ]
    }

    /// Every message type that existed before the market-data family, byte for byte: the
    /// market-data messages share the frame and the enums but leave these layouts untouched.
    /// An order snapshot ends with its average fill price (`opt_price`), so the orders answer
    /// is the only one whose bytes carry that field.
    #[test]
    fn existing_message_layouts_are_unchanged() {
        let golden = [
            ("login_password", "000000110101413030313030303030303100027077"),
            (
                "login_api_key",
                "00000040010241303031303030303030310a646d612d757365725f310000018bcfe568000707070707070707070707070707070707070707070707070707070707070707",
            ),
            ("new_order_limit", "0000002c104130303130303030303031000000010106455552555344010200000000000001a7390500000000000186a0"),
            ("new_order_market", "0000002c10413030313030303030303100000001000636303035313902010300000000000000000000000000000186a0"),
            ("cancel", "0000001811413030313030303030303100000002000000000000002a"),
            ("replace_qty", "0000002112413030313030303030303100000003000000000000002a0200000000000000c8"),
            ("replace_price", "0000002212413030313030303030303100000003000000000000002a01000000000001a73e05"),
            ("query_orders", "0000001913413030313030303030303100000003010000000000000000"),
            ("query_replies_since_us", "000000191341303031303030303030310000000404000000000000000a"),
            ("query_order_pnls", "000000191341303031303030303030310000000507000000000000232a"),
            ("heartbeat_up", "000000097f000000000000007b"),
            ("login_response", "00000023810100004130303130303030303031000000000000004d000000000000000100026f6b"),
            ("exec_report", "0000001e9000000100000000004130303130303030303031383d4649582e342e3401"),
            (
                "order_status",
                "0000003f91413030313030303030303100000000000186a10c4e726372723969646254647a000000013813910000000000000005000d6d61726b65742068616c746564",
            ),
            (
                "query_response_orders",
                concat!(
                    "00000061",
                    "9200000003010100000000000100000000000000010c4e726372723969646254647a0206363030353139020200000000000002936002000000000000006400000000000000000000000000000064300000000000000009",
                    // avg_px: absent, ten zero bytes
                    "00000000000000000000"
                ),
            ),
            ("reject", "0000001893138a1000000001000e756e6b6e6f776e206d61726b6574"),
            ("notification", "00000012940002020000000000000001000468616c74"),
            ("heartbeat_down", "000000097f0000000000000009"),
        ];
        let samples = golden_samples();
        assert_eq!(samples.len(), golden.len());
        for ((name, frame), (want_name, want)) in samples.into_iter().zip(golden) {
            assert_eq!(name, want_name);
            assert_eq!(hex::encode(&frame), want, "{name}");
            let (raw, used) = decode_frame(&frame).unwrap().unwrap();
            assert_eq!(used, frame.len(), "{name}");
            let typed = if raw.msg_type < 0x80 || raw.msg_type == MsgType::Heartbeat.as_u8() {
                Upstream::from_raw(&raw).map(|m| m.to_frame().unwrap())
            } else {
                Downstream::from_raw(&raw).map(|m| m.to_frame().unwrap())
            };
            assert_eq!(typed.unwrap(), frame, "{name} decodes and re-encodes to the same bytes");
        }
    }

    fn target_golden_samples() -> Vec<(&'static str, Vec<u8>)> {
        use crate::position::{Amount, Ccy, TargetSource};
        let up = |m: Upstream| m.to_frame().unwrap();
        let row = TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: 20261106,
            side: Some(Side::Buy),
            amount: Amount::from_units(3_000_000),
            rev: 1,
            set_us: 1_793_930_112_000_000,
            set_session_id: 7_340_032_000_001,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: 20261106,
            day_buy_qty: 1000,
            day_buy_amt: Amount::from_units(1_705_000),
            day_sell_qty: 200,
            day_sell_amt: Amount::from_units(342_400),
            note: String::new(),
        };
        let answer = QueryResponse {
            request_id: 12,
            is_last: true,
            status: 0,
            body: QueryBody::Targets(vec![row]),
        };
        vec![
            ("target_set", up(Upstream::TargetSet(sample_target_set()))),
            (
                "target_clear",
                up(Upstream::TargetSet(TargetSet {
                    note: "分三天建仓".into(),
                    ..sample_target_clear()
                })),
            ),
            (
                "query_targets",
                up(Upstream::Query(Query {
                    full_account: fa(),
                    request_id: 13,
                    kind: QueryKind::Targets,
                })),
            ),
            (
                "query_account_cash",
                up(Upstream::Query(Query {
                    full_account: fa(),
                    request_id: 14,
                    kind: QueryKind::AccountCash,
                })),
            ),
            (
                "query_response_target",
                Downstream::QueryResponse(answer).to_frame().unwrap(),
            ),
        ]
    }

    /// The target change, the target and cash queries, and a one-row target answer, byte for
    /// byte.
    #[test]
    fn target_message_layouts_are_pinned() {
        let golden = [
            ("target_set", "000000271441303031303030303030310000000c020636303035313901010000000011e1a3000000000000"),
            ("target_clear", "000000361441303031303030303030310000000d020636303035313902000000000000000000000000040fe58886e4b889e5a4a9e5bbbae4bb93"),
            ("query_targets", "000000191341303031303030303030310000000d080000000000000000"),
            ("query_account_cash", "000000191341303031303030303030310000000e090000000000000000"),
            (
                "query_response_target",
                concat!(
                    // request 12, body kind 6, last, status 0, one row, amount scale 10
                    "00000089920000000c06010000000000010a",
                    // A-shares 600519 CNY 20261106, buy 3,000,000
                    "0206363030353139434e59013528f2010000000000000000006a94d74f430000",
                    // rev 1, set_us, session, client, no previous target
                    "0000000100065f91e713e000000006acfc0000010100",
                    "00000000000000000000000000000000",
                    // legs of 20261106: bought 1,000 for 1,705,000, sold 200 for 342,400
                    "013528f200000000000003e80000000000000000003c92e2796ba000",
                    "00000000000000c80000000000000000000c2a1c1fb60000",
                    // no note
                    "00"
                ),
            ),
        ];
        let samples = target_golden_samples();
        assert_eq!(samples.len(), golden.len());
        for ((name, frame), (want_name, want)) in samples.into_iter().zip(golden) {
            assert_eq!(name, want_name);
            assert_eq!(hex::encode(&frame), want, "{name}");
            let (raw, used) = decode_frame(&frame).unwrap().unwrap();
            assert_eq!(used, frame.len(), "{name}");
            let typed = if raw.msg_type < 0x80 {
                Upstream::from_raw(&raw).map(|m| m.to_frame().unwrap())
            } else {
                Downstream::from_raw(&raw).map(|m| m.to_frame().unwrap())
            };
            assert_eq!(typed.unwrap(), frame, "{name} decodes and re-encodes to the same bytes");
        }
    }

    fn px(m: i64, s: u8) -> Price {
        Price::new(m, s).unwrap()
    }

    fn sample_market_data() -> MarketData {
        MarketData {
            market: Market::CnA,
            symbol: "600519".into(),
            trading_day: 20261102,
            period_s: 300,
            bar_end_us: 1_793_584_200_000_000,
            open: px(169_900, 2),
            high: px(170_150, 2),
            low: px(169_600, 2),
            close: px(169_720, 2),
            volume: 300,
            is_final: true,
            prev_close: Some(px(170_000, 2)),
            fresh_until_us: 1_793_584_530_000_000,
            state: MarketState::Open.as_u8(),
        }
    }

    fn sample_bar(end: i64) -> BarItem {
        BarItem {
            bar_end_us: end,
            open: px(169_900, 2),
            high: px(170_150, 2),
            low: px(169_600, 2),
            close: px(169_720, 2),
            volume: 2_669_300,
            is_final: true,
        }
    }

    #[test]
    fn market_data_messages_round_trip() {
        let items = vec![
            MarketItem::new(Market::CnA, "600519"),
            MarketItem::new(Market::CnA, "000001"),
        ];
        round_trip_up(Upstream::MarketSubscribe(MarketSubscribe {
            full_account: fa(),
            request_id: 1,
            replace: false,
            items: items.clone(),
        }));
        round_trip_up(Upstream::MarketSubscribe(MarketSubscribe {
            full_account: fa(),
            request_id: 2,
            replace: true,
            items: vec![],
        }));
        round_trip_up(Upstream::MarketUnsubscribe(MarketUnsubscribe {
            full_account: fa(),
            request_id: 3,
            all: false,
            items: items.clone(),
        }));
        round_trip_up(Upstream::MarketUnsubscribe(MarketUnsubscribe {
            full_account: fa(),
            request_id: 4,
            all: true,
            items: vec![],
        }));
        let bars = BarsRequest {
            full_account: fa(),
            request_id: 5,
            market: Market::CnA,
            symbol: "600519".into(),
            period_s: 300,
            from_us: 1_793_583_000_000_000,
            to_us: 1_793_602_800_000_000,
            cursor_us: 0,
            limit: 500,
            include_forming: true,
        };
        round_trip_up(Upstream::BarsRequest(bars.clone()));
        let q = bars.to_query(77);
        assert_eq!(
            (q.request_id, q.market, q.period_s, q.limit, q.include_forming),
            (77, 2, 300, 500, true)
        );
        assert_eq!(q.check(), Ok(()));
        round_trip_down(Downstream::SubscribeResponse(SubscribeResponse {
            request_id: 1,
            status: 0,
            active: items.clone(),
            rejected: vec![RejectedItem {
                item: MarketItem::new(Market::Fx, "EURUSD"),
                reason: MarketRejectReason::MarketNotSupported.as_u8(),
            }],
        }));
        round_trip_down(Downstream::MarketData(sample_market_data()));
        round_trip_down(Downstream::MarketData(MarketData {
            prev_close: None,
            is_final: false,
            state: 0,
            ..sample_market_data()
        }));
        round_trip_down(Downstream::BarsResponse(BarsResponse {
            request_id: 5,
            result: BarsResult::Ok.as_u8(),
            bars: vec![sample_bar(1_793_583_300_000_000), sample_bar(1_793_583_600_000_000)],
            next_cursor_us: 1_793_583_600_000_000,
            has_more: true,
        }));
        round_trip_down(Downstream::BarsResponse(BarsResponse {
            request_id: 6,
            result: BarsResult::Unavailable.as_u8(),
            bars: vec![],
            next_cursor_us: 0,
            has_more: false,
        }));
        round_trip_down(Downstream::MarketNotice(MarketNotice {
            market: Some(Market::CnA),
            kind: MarketNoticeKind::MarketState.as_u8(),
            state: MarketState::Break.as_u8(),
            symbol: String::new(),
            until_us: 1_793_595_930_000_000,
            text: "lunch break".into(),
        }));
        round_trip_down(Downstream::MarketNotice(MarketNotice {
            market: None,
            kind: MarketNoticeKind::ServiceShutdown.as_u8(),
            state: 0,
            symbol: String::new(),
            until_us: 0,
            text: String::new(),
        }));
        round_trip_down(Downstream::MarketNotice(MarketNotice {
            market: Some(Market::CnA),
            kind: MarketNoticeKind::SymbolUnknown.as_u8(),
            state: 0,
            symbol: "699999".into(),
            until_us: 0,
            text: String::new(),
        }));
        // Correlation numbers follow the request_id; the account is the session's.
        assert_eq!(Upstream::BarsRequest(bars.clone()).client_ref(), 5);
        assert_eq!(Upstream::BarsRequest(bars).full_account(), Some(&fa()));
    }

    #[test]
    fn market_data_layouts_match_spec() {
        let sub = Upstream::MarketSubscribe(MarketSubscribe {
            full_account: fa(),
            request_id: 9,
            replace: true,
            items: vec![MarketItem::new(Market::CnA, "600519")],
        });
        let frame = sub.to_frame().unwrap();
        assert_eq!(frame[4], 0x20);
        let mut want = b"A0010000001".to_vec();
        want.extend_from_slice(&[0, 0, 0, 9, 1, 0, 1, 2, 6]);
        want.extend_from_slice(b"600519");
        assert_eq!(&frame[5..], want.as_slice());
        let bars = BarsRequest {
            full_account: fa(),
            request_id: 1,
            market: Market::CnA,
            symbol: "600519".into(),
            period_s: 300,
            from_us: 1,
            to_us: 2,
            cursor_us: 3,
            limit: 500,
            include_forming: false,
        };
        let payload = Upstream::BarsRequest(bars).encode_payload().unwrap();
        assert_eq!(payload.len(), 11 + 4 + 1 + 7 + 4 + 8 + 8 + 8 + 2 + 1);
        assert_eq!(&payload[23..27], &300u32.to_be_bytes());
        assert_eq!(&payload[51..53], &500u16.to_be_bytes());
        // MarketData: 6-character symbol, previous close present.
        let payload = Downstream::MarketData(sample_market_data()).encode_payload().unwrap();
        assert_eq!(payload.len(), 1 + 7 + 4 + 2 + 8 + 4 * 9 + 8 + 1 + 1 + 9 + 8 + 1);
        assert_eq!(payload[0], 2);
        assert_eq!(*payload.last().unwrap(), 1, "state open");
        // A bar is 53 bytes, as the data service budgets it.
        let mut one = Vec::new();
        sample_bar(1).encode(&mut one);
        assert_eq!(one.len(), crate::data_query::BAR_WIRE_LEN);
        // Downstream codes are upstream + 0x80, except the instrument page: 0xA3 is the notice.
        for (up, down) in [
            (MsgType::MarketSubscribe, MsgType::SubscribeResponse),
            (MsgType::BarsRequest, MsgType::BarsResponse),
        ] {
            assert_eq!(up.as_u8() + 0x80, down.as_u8());
        }
        assert_eq!(
            (
                MsgType::InstrumentsRequest.as_u8(),
                MsgType::InstrumentsResponse.as_u8()
            ),
            (0x23, 0xA4)
        );
        assert_eq!(
            (MsgType::FillsRequest.as_u8(), MsgType::FillsResponse.as_u8()),
            (0x24, 0xA5)
        );
        for v in 0x20..=0x2F {
            assert!(is_market_request(v));
        }
        for v in [0x01, 0x10, 0x13, 0x7F, 0x30, 0xA0] {
            assert!(!is_market_request(v));
        }
    }

    #[test]
    fn market_data_limits_and_rules() {
        let item = MarketItem::new(Market::CnA, "600519");
        // At most 50 items per request.
        let ok = MarketSubscribe {
            full_account: fa(),
            request_id: 1,
            replace: false,
            items: vec![item.clone(); MAX_MARKET_ITEMS],
        };
        assert!(Upstream::MarketSubscribe(ok.clone()).to_frame().is_ok());
        let over = MarketSubscribe {
            items: vec![item.clone(); MAX_MARKET_ITEMS + 1],
            ..ok.clone()
        };
        assert!(Upstream::MarketSubscribe(over.clone()).to_frame().is_err());
        let mut raw = Vec::new();
        raw.put_full_account(&fa());
        raw.put_u32(1);
        raw.put_u8(0);
        put_market_items(&mut raw, &over.items).unwrap();
        assert!(matches!(
            Upstream::decode(0x20, &raw),
            Err(WireError::TooLong { field: "items", .. })
        ));
        // request_id 0, undefined flags, an unsubscribe of all with items, unknown or auto market.
        assert!(Upstream::MarketSubscribe(MarketSubscribe {
            request_id: 0,
            ..ok.clone()
        })
        .to_frame()
        .is_err());
        let mut flags = Upstream::MarketSubscribe(ok.clone()).encode_payload().unwrap();
        flags[15] = 0x02;
        assert!(matches!(
            Upstream::decode(0x20, &flags),
            Err(WireError::InvalidField { field: "flags", .. })
        ));
        assert!(Upstream::MarketUnsubscribe(MarketUnsubscribe {
            full_account: fa(),
            request_id: 1,
            all: true,
            items: vec![item.clone()]
        })
        .to_frame()
        .is_err());
        let mut market = Upstream::MarketSubscribe(MarketSubscribe {
            items: vec![item.clone()],
            ..ok
        })
        .encode_payload()
        .unwrap();
        market[18] = 0;
        assert!(
            Upstream::decode(0x20, &market).is_err(),
            "market 0 (auto) is not allowed on market data"
        );
        market[18] = 9;
        assert!(Upstream::decode(0x20, &market).is_err());
        // A full page of 1,000 bars fits in one frame.
        let page = BarsResponse {
            request_id: 1,
            result: 0,
            bars: (0..1_000).map(|i| sample_bar(i * 300_000_000)).collect(),
            next_cursor_us: 1,
            has_more: true,
        };
        let frame = Downstream::BarsResponse(page).to_frame().unwrap();
        assert!(frame.len() <= MAX_FRAME_LEN + 4);
        // Unknown codes decode and stay raw; typed views return None.
        let notice = MarketNotice {
            market: Some(Market::CnA),
            kind: 99,
            state: 77,
            symbol: String::new(),
            until_us: 0,
            text: String::new(),
        };
        let back = Downstream::from_raw(
            &decode_frame(&Downstream::MarketNotice(notice.clone()).to_frame().unwrap())
                .unwrap()
                .unwrap()
                .0,
        )
        .unwrap();
        assert_eq!(back, Downstream::MarketNotice(notice.clone()));
        assert_eq!(notice.notice_kind(), None);
        let data = MarketData {
            state: 42,
            ..sample_market_data()
        };
        assert_eq!(data.market_state(), None);
        assert_eq!(sample_market_data().market_state(), Some(MarketState::Open));
        let resp = BarsResponse {
            request_id: 1,
            result: 9,
            bars: vec![],
            next_cursor_us: 0,
            has_more: false,
        };
        assert_eq!(resp.bars_result(), None);
        for r in [
            MarketRejectReason::UnknownSymbol,
            MarketRejectReason::ConnectionLimit,
            MarketRejectReason::MarketNotSupported,
            MarketRejectReason::NotSubscribed,
        ] {
            assert_eq!(MarketRejectReason::from_u8(r.as_u8()), Some(r));
        }
        for k in [
            MarketNoticeKind::MarketState,
            MarketNoticeKind::SourceDegraded,
            MarketNoticeKind::SourceRecovered,
            MarketNoticeKind::SymbolUnknown,
            MarketNoticeKind::ServiceShutdown,
            MarketNoticeKind::InstrumentsUpdated,
        ] {
            assert_eq!(MarketNoticeKind::from_u8(k.as_u8()), Some(k));
        }
        assert_eq!(
            (
                MarketNoticeKind::InstrumentsUpdated.as_u8(),
                MarketNoticeKind::from_u8(7)
            ),
            (6, None)
        );
        for st in [
            MarketState::Open,
            MarketState::Break,
            MarketState::Closed,
            MarketState::NonTrading,
            MarketState::SourceDegraded,
        ] {
            assert_eq!(MarketState::from_u8(st.as_u8()), Some(st));
        }
        assert_eq!(MarketState::from_u8(0), None);
        // A market-data request is not a downstream message and the reverse.
        assert!(matches!(
            Downstream::decode(0x20, &[]),
            Err(WireError::UnknownType(0x20))
        ));
        assert!(matches!(Upstream::decode(0xA1, &[]), Err(WireError::UnknownType(0xA1))));
    }

    #[test]
    fn tokio_codecs_split_partial_input() {
        let mut client = ClientCodec;
        let mut server = ServerCodec;
        let up = Upstream::NewOrder(sample_new_order());
        let mut buf = BytesMut::new();
        client.encode(&up, &mut buf).unwrap();
        let full = buf.clone();
        let mut partial = BytesMut::from(&full[..10]);
        assert!(server.decode(&mut partial).unwrap().is_none());
        partial.extend_from_slice(&full[10..]);
        assert_eq!(server.decode(&mut partial).unwrap(), Some(up));
        assert!(partial.is_empty());

        let down = Downstream::Heartbeat(Heartbeat { ts_ms: 5 });
        let mut buf = BytesMut::new();
        server.encode(&down, &mut buf).unwrap();
        let mut raw = FrameCodec;
        let frame = raw.decode(&mut buf.clone()).unwrap().unwrap();
        assert_eq!(frame.msg_type, MsgType::Heartbeat.as_u8());
        assert_eq!(client.decode(&mut buf).unwrap(), Some(down));
    }

    fn sample_fills_request() -> FillsRequest {
        FillsRequest {
            full_account: fa(),
            request_id: 31,
            market: Market::CnA,
            symbol: "600519".into(),
            from_us: 1_793_583_000_000_000,
            to_us: 1_793_669_400_000_000,
            cursor: String::new(),
            limit: 500,
        }
    }

    #[test]
    fn fill_pages_round_trip_and_carry_the_data_services_rows() {
        let req = sample_fills_request();
        round_trip_up(Upstream::FillsRequest(req.clone()));
        round_trip_up(Upstream::FillsRequest(FillsRequest {
            cursor: "1793584020000000:F202611020000000007".into(),
            ..req.clone()
        }));
        let up = Upstream::FillsRequest(req.clone());
        assert_eq!(
            (up.full_account(), up.client_ref(), up.msg_type().as_u8()),
            (Some(&fa()), 31, 0x24)
        );
        // Field rules: request_id, symbol and cursor; the rest is answered with a result.
        for bad in [
            FillsRequest {
                request_id: 0,
                ..req.clone()
            },
            FillsRequest {
                cursor: "1|2".into(),
                ..req.clone()
            },
            FillsRequest {
                cursor: "1".repeat(MAX_FILL_CURSOR_LEN + 1),
                ..req.clone()
            },
            FillsRequest {
                symbol: String::new(),
                ..req.clone()
            },
        ] {
            assert!(Upstream::FillsRequest(bad).to_frame().is_err());
        }
        let q = req.to_query(77, 4_096);
        assert_eq!(
            (
                q.request_id,
                q.full_account,
                q.symbol.as_str(),
                q.from_us,
                q.to_us,
                q.limit,
                q.max_bytes
            ),
            (77, fa(), "600519", req.from_us, req.to_us, 500, 4_096)
        );

        // The data service's rows: prices at two decimals at least.
        let row = |id: &str, side: u8, px: &str| FillRecord {
            exec_id: id.into(),
            order_id: 9,
            side,
            trade_class: 0,
            qty: 300,
            px: px.into(),
            transact_us: 1_793_584_020_000_000,
        };
        // ExecIDs as the engines write them: 19 characters, longer than a symbol.
        let page = FillsPage {
            request_id: 77,
            result: FillsResult::Ok,
            rows: vec![
                row("A202611120000000015", 1, "1455.0000000000"),
                row("F202611120000000016", 2, "10.1250000000"),
            ],
            next_cursor: "1793584020000000:F202611120000000016".into(),
            has_more: true,
            detail: String::new(),
        };
        let resp = FillsResponse::from_page(&req, &page).unwrap();
        assert_eq!(
            (
                resp.request_id,
                resp.fills_result(),
                resp.symbol.as_str(),
                resp.next_cursor.as_str(),
                resp.has_more
            ),
            (
                31,
                Some(FillsResult::Ok),
                "600519",
                "1793584020000000:F202611120000000016",
                true
            )
        );
        let got: Vec<_> = resp
            .items
            .iter()
            .map(|i| (i.exec_id.as_str(), i.side, i.price))
            .collect();
        assert_eq!(
            got,
            [
                ("A202611120000000015", Side::Buy, Price::new(145_500, 2).unwrap()),
                ("F202611120000000016", Side::Sell, Price::new(10_125, 3).unwrap())
            ]
        );
        round_trip_down(Downstream::FillsResponse(resp));
        round_trip_up(Upstream::FillsRequest(FillsRequest {
            cursor: "1793584020000000:F202611120000000016".into(),
            ..req.clone()
        }));
        // A row the wire cannot carry, and an answer other than ok.
        let bad = FillsPage {
            rows: vec![row("F1", 3, "1.00")],
            ..page.clone()
        };
        assert!(FillsResponse::from_page(&req, &bad).is_err());
        let unavailable = FillsPage::empty(77, FillsResult::Unavailable, "", "database down");
        let resp = FillsResponse::from_page(&req, &unavailable).unwrap();
        assert_eq!(
            (resp.items.len(), resp.has_more, resp.fills_result()),
            (0, false, Some(FillsResult::Unavailable))
        );
        round_trip_down(Downstream::FillsResponse(FillsResponse::empty(
            &req,
            FillsResult::RateLimited,
        )));
    }
}
