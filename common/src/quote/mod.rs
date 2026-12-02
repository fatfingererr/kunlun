//! Quote contracts: the K18 query between a quote client (kunlun-position) and the quote service,
//! the rule that turns a quote into a mark price, and the subscription contracts shared by every
//! subscriber of the quote service.
//!
//! | Module | Contents |
//! |---|---|
//! | this module | `0x14` [`QuoteRequest`] / [`QuoteResponse`] / [`QuoteSnapshot`], [`mark_price_of`] |
//! | [`sub`] | `0x15` subscription control ([`sub::QuoteControl`], [`sub::QuoteControlAck`]) and `0x16` pushed market events ([`sub::QuoteEventBatch`], [`sub::MarketEvent`], [`sub::Notice`]) |
//! | [`cna`] | A-share bars: [`cna::CnaBar`], [`cna::CnaBarUpdate`], the source-independent bar checks |
//! | [`client`] | [`client::SubscriptionClient`]: the subscriber side shared by order (K19), position (K18), the gateway (K22) and account (K30) |
//! | [`admin`] | `0x1A` read-only admin queries from kunlun-system (K31): [`admin::QuoteAdminQuery`], [`admin::QuoteAdminAnswer`], [`admin::CalendarStatus`], [`admin::FetchStatus`] |
//!
//! # Wire format of the query
//!
//! The client sends a request with `send_request` on a `RedundantChannel` (label `position_quote`,
//! cumulative acknowledgments); the quote service answers it through `commit_with_reply` with
//! status `0x00` and the response as the reply bytes:
//!
//! ```text
//! request  = [0x14 PayloadKind::QuoteQuery][UTF-8 JSON of one QuoteRequest]
//! response = UTF-8 JSON of one QuoteResponse            (reply bytes, no kind byte)
//! ```
//!
//! ```json
//! { "request_id": 42, "client": "position",
//!   "symbols": [ { "market": 2, "symbol": "600519" }, { "market": 1, "symbol": "EURUSD" } ] }
//! ```
//!
//! ```json
//! { "request_id": 42,
//!   "quotes":  [ { "market": 2, "symbol": "600519", "trading_day": 20261030,
//!                  "last": "1710.00", "prev_close": "1700.00", "close": "1710.00",
//!                  "ts_us": 1793343600000000, "status": "normal",
//!                  "fresh_until_us": 1793583300000000, "bar_end_us": 1793343600000000,
//!                  "period_s": 300, "bar_final": true } ],
//!   "unknown": [ { "market": 1, "symbol": "EURUSD" } ] }
//! ```
//!
//! | Type | Field | Required | Meaning |
//! |---|---|---|---|
//! | [`QuoteRequest`] | `request_id` | yes | Chosen by the client; echoed in the response |
//! | | `client` | yes | Name of the client, 1 to [`MAX_CLIENT_CHARS`] characters (`position`) |
//! | | `symbols` | yes | At most [`MAX_QUOTE_SYMBOLS`] [`QuoteSymbol`]s; may be empty |
//! | | `calendar` | no | `true` asks for the A-share trading calendar as well (written only when `true`) |
//! | [`QuoteSymbol`] | `market` | yes | 1 FX, 2 A-shares |
//! | | `symbol` | yes | 1 to [`MAX_SYMBOL_CHARS`] characters |
//! | [`QuoteResponse`] | `request_id` | yes | The request's `request_id` |
//! | | `quotes` | no | One [`QuoteSnapshot`] per known symbol |
//! | | `unknown` | no | The requested symbols the service does not know |
//! | | `not_subscribed` | no | Known symbols that nobody subscribes to and that have no data at all (a query never subscribes) |
//! | | `calendar` | no | The A-share trading calendar ([`crate::market::trading_calendar::CalendarSnapshot`]) when asked for and the service keeps one; a service that does not know the field never sends it, so its absence means "not available" |
//! | [`QuoteSnapshot`] | `market`, `symbol` | yes | The symbol |
//! | | `trading_day` | yes | Trading day (`YYYYMMDD`) the quote belongs to |
//! | | `last`, `bid`, `ask` | no | Latest trade, best bid, best ask |
//! | | `prev_close` | no | Close of the previous trading day (the reference price) |
//! | | `close` | no | Official close of `trading_day`, once the market has closed |
//! | | `ts_us` | yes | Time of the quote at its source (UTC unix microseconds) |
//! | | `status` | yes | [`QuoteStatus`]: `normal`, `halted`, `no_trade`, `stale`, `unknown` |
//! | | `fresh_until_us` | no | Time (UTC unix microseconds) until which the service vouches for the price; a polling source derives it from its schedule |
//! | | `bar_end_us` | no | End time (UTC unix microseconds) of the bar `last` comes from |
//! | | `period_s` | no | Period of that bar in seconds (A-shares: 300) |
//! | | `bar_final` | no | Whether that bar is complete (`false` while it is still forming) |
//!
//! - Prices are positive decimal strings (`"1710.00"`, `"1.08345"`), never JSON numbers, so they
//!   keep their exact digits; at most 18 decimal places.
//! - Unknown fields are ignored and optional fields may be omitted, so either side may add
//!   optional fields without breaking the other. A status this version does not know reads as
//!   `unknown`.
//! - A request or response that breaks the message rules fails as a whole ([`DecodeError`]); a
//!   snapshot that breaks its own rules ([`QuoteSnapshot::validate`]) is dropped by the receiver
//!   alone, and so is a `calendar` that fails
//!   [`crate::market::trading_calendar::CalendarSnapshot::validate`].
//! - Freshness ([`QuoteSnapshot::is_fresh`]): never while `stale`; with `fresh_until_us`, until
//!   that time; without it, within the client's own staleness window since it received the quote.
//!
//! # Mark price of a quote
//!
//! [`mark_price_of`] is the one rule every consumer applies:
//!
//! | Order | Price | Mark source |
//! |---|---|---|
//! | 1 | `last` | `quote` |
//! | 2 | `(bid + ask) / 2`, when both sides are present | `quote` |
//! | 3 | `bid` or `ask`, when only one side is present (for example at a price limit) | `quote` |
//! | 4 | `prev_close` | `prev_close` |
//! | — | none | — |
//!
//! The price keeps every digit it was given and has at least the instrument's price scale; the
//! midpoint is exact (one more decimal place when the two sides differ by an odd number of units).
//! The status does not enter the rule; a client decides what a `stale` quote is worth.

pub mod admin;
pub mod client;
pub mod cna;
pub mod sub;

use serde::{Deserialize, Serialize};

use crate::market::trading_calendar::CalendarSnapshot;
use crate::market::{Market, Price, MAX_SCALE};
use crate::payload_kind::PayloadKind;
use crate::position::{MarkKind, SymbolKey};

/// Most symbols in one request, quotes in one response, and unknown symbols in one response.
pub const MAX_QUOTE_SYMBOLS: usize = 500;
/// Maximum length (characters) of a client name.
pub const MAX_CLIENT_CHARS: usize = 32;
/// Maximum length (characters) of a symbol.
pub const MAX_SYMBOL_CHARS: usize = 16;

/// One symbol of a market.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct QuoteSymbol {
    /// Market code: 1 FX, 2 A-shares.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
}

impl QuoteSymbol {
    /// The symbol of `key`.
    pub fn of(key: &SymbolKey) -> Self {
        Self {
            market: key.market.as_u8(),
            symbol: key.symbol.to_string(),
        }
    }

    /// The symbol as a [`SymbolKey`]; `None` for an unknown market code.
    pub fn key(&self) -> Option<SymbolKey> {
        Market::from_u8(self.market).map(|m| SymbolKey::new(m, &self.symbol))
    }

    /// Check the market code and the symbol.
    pub fn validate(&self) -> Result<(), String> {
        check_market(self.market)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)
    }
}

/// A request for the latest quotes of some symbols.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteRequest {
    /// Chosen by the client and echoed in the response.
    pub request_id: u64,
    /// Name of the client.
    pub client: String,
    /// Symbols, at most [`MAX_QUOTE_SYMBOLS`].
    pub symbols: Vec<QuoteSymbol>,
    /// Whether the response should carry the A-share trading calendar.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub calendar: bool,
}

impl QuoteRequest {
    /// Envelope payload: `[0x14][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(64 + self.symbols.len() * 32);
        out.push(PayloadKind::QuoteQuery.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the message rules.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let (&kind, body) = payload.split_first().ok_or(DecodeError::Empty)?;
        if kind != PayloadKind::QuoteQuery.as_u8() {
            return Err(DecodeError::Kind(kind));
        }
        let req: Self = serde_json::from_slice(body).map_err(|e| DecodeError::Json(e.to_string()))?;
        req.validate().map_err(DecodeError::Invalid)?;
        Ok(req)
    }

    /// Check the message rules: the client name, the number of symbols, and every symbol.
    pub fn validate(&self) -> Result<(), String> {
        check_text("client", &self.client, MAX_CLIENT_CHARS)?;
        check_count("symbols", self.symbols.len())?;
        self.symbols.iter().try_for_each(QuoteSymbol::validate)
    }
}

/// Trading status of a quote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteStatus {
    /// Trading normally.
    #[default]
    Normal,
    /// Trading is halted; the prices are the last ones before the halt.
    Halted,
    /// No trade yet on the trading day.
    NoTrade,
    /// The service's own data for the symbol is out of date.
    Stale,
    /// Status not known (also every status name this version does not know).
    #[serde(other)]
    Unknown,
}

impl QuoteStatus {
    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            QuoteStatus::Normal => "normal",
            QuoteStatus::Halted => "halted",
            QuoteStatus::NoTrade => "no_trade",
            QuoteStatus::Stale => "stale",
            QuoteStatus::Unknown => "unknown",
        }
    }
}

/// The latest quote of one symbol.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteSnapshot {
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Trading day the quote belongs to (`YYYYMMDD`).
    pub trading_day: u32,
    /// Latest trade price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// Best bid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid: Option<String>,
    /// Best ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    /// Close of the previous trading day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_close: Option<String>,
    /// Official close of `trading_day`, once the market has closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<String>,
    /// Time of the quote at its source (UTC unix microseconds).
    pub ts_us: i64,
    /// Trading status.
    pub status: QuoteStatus,
    /// Time (UTC unix microseconds) until which the service vouches for the price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_until_us: Option<i64>,
    /// End time (UTC unix microseconds) of the bar `last` comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar_end_us: Option<i64>,
    /// Period of that bar in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_s: Option<u32>,
    /// Whether that bar is complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar_final: Option<bool>,
}

impl QuoteSnapshot {
    /// The symbol of the quote.
    pub fn symbol(&self) -> QuoteSymbol {
        QuoteSymbol {
            market: self.market,
            symbol: self.symbol.clone(),
        }
    }

    /// Check the snapshot rules: market code, symbol, trading day, non-negative times, a positive
    /// bar period, and every price present a positive decimal.
    pub fn validate(&self) -> Result<(), String> {
        check_market(self.market)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        check_day("trading_day", self.trading_day)?;
        if self.ts_us < 0 {
            return Err(format!("ts_us {} must not be negative", self.ts_us));
        }
        for (field, v) in [("fresh_until_us", self.fresh_until_us), ("bar_end_us", self.bar_end_us)] {
            if let Some(t) = v.filter(|t| *t < 0) {
                return Err(format!("{field} {t} must not be negative"));
            }
        }
        if self.period_s == Some(0) {
            return Err("period_s must be greater than zero".into());
        }
        for (field, v) in [
            ("last", &self.last),
            ("bid", &self.bid),
            ("ask", &self.ask),
            ("prev_close", &self.prev_close),
            ("close", &self.close),
        ] {
            if let Some(s) = v {
                if quote_price(s).is_none() {
                    return Err(format!("{field} {s:?} is not a positive decimal price"));
                }
            }
        }
        Ok(())
    }

    /// `prev_close` as a price, when present and valid.
    pub fn prev_close_price(&self) -> Option<Price> {
        self.prev_close.as_deref().and_then(quote_price)
    }

    /// `close` as a price, when present and valid.
    pub fn close_price(&self) -> Option<Price> {
        self.close.as_deref().and_then(quote_price)
    }

    /// Whether the quote counts as fresh at `now_us`: never while `stale`; with `fresh_until_us`,
    /// until that time; without it, while `now_us - received_us <= stale_ms` milliseconds.
    pub fn is_fresh(&self, now_us: i64, received_us: i64, stale_ms: u64) -> bool {
        if self.status == QuoteStatus::Stale {
            return false;
        }
        match self.fresh_until_us {
            Some(until) => now_us <= until,
            None => {
                let window = i64::try_from(stale_ms.saturating_mul(1_000)).unwrap_or(i64::MAX);
                now_us.saturating_sub(received_us) <= window
            }
        }
    }
}

/// The answer to one [`QuoteRequest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteResponse {
    /// The request's `request_id`.
    pub request_id: u64,
    /// One snapshot per known symbol.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<QuoteSnapshot>,
    /// Requested symbols the service does not know.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<QuoteSymbol>,
    /// Requested symbols the service knows but that nobody subscribes to and that have no data;
    /// a query never starts a subscription.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_subscribed: Vec<QuoteSymbol>,
    /// The A-share trading calendar, when the request asked for it and the service keeps one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarSnapshot>,
}

impl QuoteResponse {
    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes and check the message rules (snapshots are checked one by one with
    /// [`QuoteSnapshot::validate`]).
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.is_empty() {
            return Err(DecodeError::Empty);
        }
        let resp: Self = serde_json::from_slice(bytes).map_err(|e| DecodeError::Json(e.to_string()))?;
        resp.validate().map_err(DecodeError::Invalid)?;
        Ok(resp)
    }

    /// Check the message rules: the number of quotes, of unknown and of unsubscribed symbols.
    pub fn validate(&self) -> Result<(), String> {
        check_count("quotes", self.quotes.len())?;
        check_count("unknown", self.unknown.len())?;
        check_count("not_subscribed", self.not_subscribed.len())
    }
}

/// Why a payload is not a usable request or response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// No bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte of a request is not `PayloadKind::QuoteQuery`.
    #[error("payload kind {0:#04x} is not QuoteQuery (0x14)")]
    Kind(u8),
    /// The body is not the expected JSON, for example a missing required field.
    #[error("payload is not a quote message: {0}")]
    Json(String),
    /// The message decoded but breaks a message rule.
    #[error("invalid quote message: {0}")]
    Invalid(String),
}

impl DecodeError {
    /// Reason code for logs and counters.
    pub const fn reason(&self) -> &'static str {
        match self {
            DecodeError::Empty => "empty_payload",
            DecodeError::Kind(_) => "unsupported_payload_kind",
            DecodeError::Json(_) => "bad_json",
            DecodeError::Invalid(_) => "invalid_quote_message",
        }
    }
}

/// A quote price: a positive decimal string with at most 18 decimal places.
pub fn quote_price(s: &str) -> Option<Price> {
    s.parse::<Price>().ok().filter(Price::is_positive)
}

/// `p` with at least `scale` decimal places (exact); `p` itself when it already has more or
/// cannot be widened.
fn at_least(p: Price, scale: u8) -> Price {
    if p.scale >= scale {
        p
    } else {
        p.rescale(scale).unwrap_or(p)
    }
}

/// Exact midpoint of `a` and `b` with at least `scale` decimal places.
fn midpoint(a: Price, b: Price, scale: u8) -> Option<Price> {
    let s = scale.max(a.scale).max(b.scale);
    let (a, b) = (a.rescale(s)?, b.rescale(s)?);
    let sum = i128::from(a.mantissa) + i128::from(b.mantissa);
    if sum % 2 == 0 {
        Price::new(i64::try_from(sum / 2).ok()?, s)
    } else if s < MAX_SCALE {
        Price::new(i64::try_from(sum * 5).ok()?, s + 1)
    } else {
        None
    }
}

/// Mark price of a quote and its source (see the module documentation): `last`, else the
/// midpoint of `bid` and `ask`, else the one side present, else `prev_close`; `None` when the
/// quote has none of them. Prices that are not positive decimals count as absent.
pub fn mark_price_of(q: &QuoteSnapshot, price_scale: u8) -> Option<(Price, MarkKind)> {
    let px = |v: &Option<String>| v.as_deref().and_then(quote_price);
    if let Some(last) = px(&q.last) {
        return Some((at_least(last, price_scale), MarkKind::Quote));
    }
    match (px(&q.bid), px(&q.ask)) {
        (Some(bid), Some(ask)) => {
            if let Some(mid) = midpoint(bid, ask, price_scale) {
                return Some((mid, MarkKind::Quote));
            }
        }
        (Some(one), None) | (None, Some(one)) => {
            return Some((at_least(one, price_scale), MarkKind::Quote));
        }
        (None, None) => {}
    }
    px(&q.prev_close).map(|p| (at_least(p, price_scale), MarkKind::PrevClose))
}

// ========== Field rules ==========

pub(crate) fn check_text(field: &str, value: &str, max: usize) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    let chars = value.chars().count();
    if chars > max {
        return Err(format!("{field} has {chars} characters; at most {max} are allowed"));
    }
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("{field} contains a control or space character"));
    }
    Ok(())
}

pub(crate) fn check_market(v: u8) -> Result<(), String> {
    Market::from_u8(v)
        .map(|_| ())
        .ok_or_else(|| format!("market {v} is not a known market code (1 FX, 2 A-shares)"))
}

pub(crate) fn check_day(field: &str, v: u32) -> Result<(), String> {
    let (y, m, d) = (v / 10_000, (v / 100) % 100, v % 100);
    if (1970..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) {
        Ok(())
    } else {
        Err(format!("{field} {v} is not a YYYYMMDD date"))
    }
}

pub(crate) fn check_count(field: &str, n: usize) -> Result<(), String> {
    if n <= MAX_QUOTE_SYMBOLS {
        Ok(())
    } else {
        Err(format!(
            "{field} has {n} entries; at most {MAX_QUOTE_SYMBOLS} are allowed"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn snap(last: Option<&str>, bid: Option<&str>, ask: Option<&str>, prev: Option<&str>) -> QuoteSnapshot {
        QuoteSnapshot {
            market: 2,
            symbol: "600519".into(),
            trading_day: 20261030,
            last: last.map(String::from),
            bid: bid.map(String::from),
            ask: ask.map(String::from),
            prev_close: prev.map(String::from),
            close: None,
            ts_us: 1_793_334_000_400_000,
            status: QuoteStatus::Normal,
            ..QuoteSnapshot::default()
        }
    }

    #[test]
    fn mark_price_follows_last_mid_one_side_prev_close() {
        let q = snap(Some("1710"), Some("1709.99"), Some("1710.01"), Some("1700.00"));
        assert_eq!(
            mark_price_of(&q, 2),
            Some((px("1710.00"), MarkKind::Quote)),
            "last first, widened to the price scale"
        );
        assert_eq!(mark_price_of(&q, 2).unwrap().0.to_string(), "1710.00");
        let q = snap(None, Some("1709.99"), Some("1710.01"), Some("1700.00"));
        assert_eq!(
            mark_price_of(&q, 2),
            Some((px("1710.00"), MarkKind::Quote)),
            "midpoint of both sides"
        );
        // An odd difference keeps the exact half unit.
        let q = snap(None, Some("1.08345"), Some("1.08346"), None);
        let (mid, kind) = mark_price_of(&q, 5).unwrap();
        assert_eq!((mid.to_string().as_str(), kind), ("1.083455", MarkKind::Quote));
        // Sides of different scales.
        let q = snap(None, Some("151.2"), Some("151.237"), None);
        assert_eq!(mark_price_of(&q, 3).unwrap().0.to_string(), "151.2185");
        let q = snap(None, Some("1709.99"), None, Some("1700.00"));
        assert_eq!(
            mark_price_of(&q, 2),
            Some((px("1709.99"), MarkKind::Quote)),
            "bid alone"
        );
        let q = snap(None, None, Some("1710.01"), None);
        assert_eq!(
            mark_price_of(&q, 2),
            Some((px("1710.01"), MarkKind::Quote)),
            "ask alone"
        );
        let q = snap(None, None, None, Some("1700"));
        assert_eq!(
            mark_price_of(&q, 2),
            Some((px("1700.00"), MarkKind::PrevClose)),
            "only the previous close"
        );
        assert_eq!(mark_price_of(&snap(None, None, None, None), 2), None);
        // Prices that are not positive decimals count as absent.
        let q = snap(Some("0"), Some("-1"), Some("x"), Some("1700"));
        assert_eq!(mark_price_of(&q, 2), Some((px("1700.00"), MarkKind::PrevClose)));
        let q = snap(Some("1e3"), Some("1709.99"), None, None);
        assert_eq!(mark_price_of(&q, 2), Some((px("1709.99"), MarkKind::Quote)));
        // More digits than the price scale are kept.
        let q = snap(Some("1710.005"), None, None, None);
        assert_eq!(mark_price_of(&q, 2).unwrap().0.to_string(), "1710.005");
        // The status does not enter the rule.
        let q = QuoteSnapshot {
            status: QuoteStatus::Halted,
            ..snap(Some("1710"), None, None, None)
        };
        assert_eq!(mark_price_of(&q, 2).unwrap().1, MarkKind::Quote);
    }

    #[test]
    fn midpoint_edges() {
        assert_eq!(midpoint(px("1"), px("2"), 0), Some(px("1.5")));
        assert_eq!(
            midpoint(Price::new(1, 18).unwrap(), Price::new(2, 18).unwrap(), 0),
            None,
            "no room for the half unit"
        );
        assert_eq!(
            midpoint(Price::new(i64::MAX, 0).unwrap(), Price::new(i64::MAX, 0).unwrap(), 0),
            Some(Price::new(i64::MAX, 0).unwrap())
        );
        assert_eq!(at_least(px("1.5"), 3).to_string(), "1.500");
        assert_eq!(at_least(px("1.5"), 0).to_string(), "1.5");
    }

    #[test]
    fn request_round_trips_with_its_kind_byte() {
        let req = QuoteRequest {
            request_id: 42,
            client: "position".into(),
            symbols: vec![
                QuoteSymbol::of(&SymbolKey::new(Market::CnA, "600519")),
                QuoteSymbol {
                    market: 1,
                    symbol: "EURUSD".into(),
                },
            ],
            calendar: false,
        };
        let bytes = req.encode().unwrap();
        assert_eq!(bytes[0], 0x14);
        assert_eq!(&bytes[1..], br#"{"request_id":42,"client":"position","symbols":[{"market":2,"symbol":"600519"},{"market":1,"symbol":"EURUSD"}]}"#);
        assert_eq!(QuoteRequest::decode(&bytes).unwrap(), req);
        assert_eq!(req.symbols[0].key(), Some(SymbolKey::new(Market::CnA, "600519")));
        assert_eq!(
            QuoteSymbol {
                market: 9,
                symbol: "X".into()
            }
            .key(),
            None
        );
        // Unknown fields are ignored.
        let extra = b"\x14{\"request_id\":1,\"client\":\"position\",\"symbols\":[],\"priority\":3}";
        assert_eq!(QuoteRequest::decode(extra).unwrap().request_id, 1);
        assert_eq!(QuoteRequest::decode(&[]).unwrap_err(), DecodeError::Empty);
        assert_eq!(QuoteRequest::decode(b"\x13{}").unwrap_err(), DecodeError::Kind(0x13));
        assert_eq!(
            QuoteRequest::decode(b"\x14{\"request_id\":1}").unwrap_err().reason(),
            "bad_json"
        );
        let invalid = [
            r#"{"request_id":1,"client":"","symbols":[]}"#,
            r#"{"request_id":1,"client":"position","symbols":[{"market":3,"symbol":"X"}]}"#,
            r#"{"request_id":1,"client":"position","symbols":[{"market":1,"symbol":""}]}"#,
            r#"{"request_id":1,"client":"position","symbols":[{"market":1,"symbol":"EUR USD"}]}"#,
            r#"{"request_id":1,"client":"position","symbols":[{"market":1,"symbol":"ABCDEFGHIJKLMNOPQ"}]}"#,
        ];
        for text in invalid {
            let mut p = vec![0x14];
            p.extend_from_slice(text.as_bytes());
            assert_eq!(
                QuoteRequest::decode(&p).unwrap_err().reason(),
                "invalid_quote_message",
                "{text}"
            );
        }
        let many = QuoteRequest {
            symbols: vec![
                QuoteSymbol {
                    market: 1,
                    symbol: "EURUSD".into()
                };
                MAX_QUOTE_SYMBOLS + 1
            ],
            ..req
        };
        assert!(QuoteRequest::decode(&many.encode().unwrap()).is_err());
    }

    #[test]
    fn response_round_trips_and_checks_snapshots_one_by_one() {
        let resp = QuoteResponse {
            request_id: 42,
            quotes: vec![QuoteSnapshot {
                close: Some("1712.00".into()),
                ..snap(Some("1710.00"), Some("1709.99"), Some("1710.01"), Some("1700.00"))
            }],
            unknown: vec![QuoteSymbol {
                market: 1,
                symbol: "EURUSD".into(),
            }],
            not_subscribed: Vec::new(),
            calendar: None,
        };
        let bytes = resp.encode().unwrap();
        assert_eq!(bytes[0], b'{', "reply bytes carry no kind byte");
        assert_eq!(QuoteResponse::decode(&bytes).unwrap(), resp);
        let q = &resp.quotes[0];
        q.validate().unwrap();
        assert_eq!(
            (q.prev_close_price(), q.close_price()),
            (Some(px("1700.00")), Some(px("1712.00")))
        );
        assert_eq!(
            q.symbol(),
            QuoteSymbol {
                market: 2,
                symbol: "600519".into()
            }
        );
        // Optional fields and empty lists may be omitted; unknown fields and statuses are accepted.
        let text = br#"{"request_id":7,"quotes":[{"market":1,"symbol":"EURUSD","trading_day":20261030,"ts_us":5,"status":"auction","venue":"x"}]}"#;
        let r = QuoteResponse::decode(text).unwrap();
        assert_eq!(
            (r.quotes[0].status, r.quotes[0].last.clone(), r.unknown.len()),
            (QuoteStatus::Unknown, None, 0)
        );
        assert_eq!(
            QuoteResponse::decode(br#"{"request_id":7}"#).unwrap(),
            QuoteResponse {
                request_id: 7,
                ..QuoteResponse::default()
            }
        );
        let statuses = ["normal", "halted", "no_trade", "stale", "unknown"];
        for s in statuses {
            let text = format!(
                r#"{{"request_id":1,"quotes":[{{"market":1,"symbol":"EURUSD","trading_day":20261030,"ts_us":5,"status":"{s}"}}]}}"#
            );
            assert_eq!(
                QuoteResponse::decode(text.as_bytes()).unwrap().quotes[0]
                    .status
                    .as_str(),
                s
            );
        }
        // A snapshot without its status or time fails the whole response.
        assert_eq!(
            QuoteResponse::decode(
                br#"{"request_id":1,"quotes":[{"market":1,"symbol":"EURUSD","trading_day":20261030}]}"#
            )
            .unwrap_err()
            .reason(),
            "bad_json"
        );
        assert_eq!(QuoteResponse::decode(b"").unwrap_err(), DecodeError::Empty);
        let many = QuoteResponse {
            unknown: vec![
                QuoteSymbol {
                    market: 1,
                    symbol: "EURUSD".into()
                };
                MAX_QUOTE_SYMBOLS + 1
            ],
            ..QuoteResponse::default()
        };
        assert_eq!(
            QuoteResponse::decode(&many.encode().unwrap()).unwrap_err().reason(),
            "invalid_quote_message"
        );
        // Snapshot rules.
        let bad = [
            QuoteSnapshot {
                market: 0,
                ..snap(Some("1"), None, None, None)
            },
            QuoteSnapshot {
                symbol: String::new(),
                ..snap(Some("1"), None, None, None)
            },
            QuoteSnapshot {
                trading_day: 2026103,
                ..snap(Some("1"), None, None, None)
            },
            QuoteSnapshot {
                ts_us: -1,
                ..snap(Some("1"), None, None, None)
            },
            snap(Some("0"), None, None, None),
            snap(None, Some("1.2.3"), None, None),
            snap(None, None, Some("-5"), None),
            snap(None, None, None, Some("")),
            QuoteSnapshot {
                close: Some("1e2".into()),
                ..snap(None, None, None, None)
            },
        ];
        for q in bad {
            assert!(q.validate().is_err(), "{q:?}");
        }
    }

    #[test]
    fn snapshot_bar_fields_are_optional_and_backward_compatible() {
        // A snapshot written by a service that knows nothing of the bar fields still decodes.
        let old = br#"{"request_id":1,"quotes":[{"market":2,"symbol":"600519","trading_day":20261102,"last":"1710.00","ts_us":5,"status":"normal"}]}"#;
        let r = QuoteResponse::decode(old).unwrap();
        let q = &r.quotes[0];
        assert_eq!(
            (q.fresh_until_us, q.bar_end_us, q.period_s, q.bar_final),
            (None, None, None, None)
        );
        assert!(r.not_subscribed.is_empty());
        // Absent fields are not written, so an older reader sees exactly the fields it knows.
        let bytes = r.encode().unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("fresh_until_us"));
        assert!(!String::from_utf8_lossy(&bytes).contains("not_subscribed"));
        // With the bar fields.
        let q = QuoteSnapshot {
            fresh_until_us: Some(1_793_334_630_000_000),
            bar_end_us: Some(1_793_334_000_000_000),
            period_s: Some(300),
            bar_final: Some(false),
            ..snap(Some("1710.00"), None, None, Some("1700.00"))
        };
        q.validate().unwrap();
        let resp = QuoteResponse {
            request_id: 2,
            quotes: vec![q.clone()],
            unknown: vec![],
            not_subscribed: vec![QuoteSymbol {
                market: 2,
                symbol: "000001".into(),
            }],
            calendar: None,
        };
        let text = String::from_utf8(resp.encode().unwrap()).unwrap();
        assert!(
            text.contains(
                r#""fresh_until_us":1793334630000000,"bar_end_us":1793334000000000,"period_s":300,"bar_final":false"#
            ),
            "{text}"
        );
        assert!(
            text.contains(r#""not_subscribed":[{"market":2,"symbol":"000001"}]"#),
            "{text}"
        );
        assert_eq!(QuoteResponse::decode(text.as_bytes()).unwrap(), resp);
        // Rules of the bar fields.
        for bad in [
            QuoteSnapshot {
                fresh_until_us: Some(-1),
                ..q.clone()
            },
            QuoteSnapshot {
                bar_end_us: Some(-1),
                ..q.clone()
            },
            QuoteSnapshot {
                period_s: Some(0),
                ..q.clone()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        let many = QuoteResponse {
            not_subscribed: vec![
                QuoteSymbol {
                    market: 2,
                    symbol: "600519".into()
                };
                MAX_QUOTE_SYMBOLS + 1
            ],
            ..QuoteResponse::default()
        };
        assert_eq!(
            QuoteResponse::decode(&many.encode().unwrap()).unwrap_err().reason(),
            "invalid_quote_message"
        );
    }

    #[test]
    fn the_calendar_is_asked_for_and_answered_optionally() {
        use crate::market::trading_calendar::sha256_of;
        use chrono::NaiveDate;
        // Asking for the calendar alone, with no symbol, is a valid request.
        let req = QuoteRequest {
            request_id: 5,
            client: "position".into(),
            symbols: vec![],
            calendar: true,
        };
        let bytes = req.encode().unwrap();
        assert_eq!(
            &bytes[1..],
            br#"{"request_id":5,"client":"position","symbols":[],"calendar":true}"#
        );
        assert_eq!(QuoteRequest::decode(&bytes).unwrap(), req);
        let plain = QuoteRequest {
            calendar: false,
            ..req.clone()
        };
        assert_eq!(
            &plain.encode().unwrap()[1..],
            br#"{"request_id":5,"client":"position","symbols":[]}"#,
            "false is not written"
        );
        assert!(
            !QuoteRequest::decode(b"\x14{\"request_id\":5,\"client\":\"position\",\"symbols\":[]}")
                .unwrap()
                .calendar
        );
        // The response carries the snapshot when there is one.
        let holidays = vec![NaiveDate::from_ymd_opt(2026, 10, 7).unwrap()];
        let snapshot = CalendarSnapshot {
            market: "cna".into(),
            version: 2,
            sha256: sha256_of(&holidays, &[]),
            years: vec![2026],
            holidays,
            provisional: vec![],
            overrides: vec![],
            as_of_us: 1,
        };
        let resp = QuoteResponse {
            request_id: 5,
            calendar: Some(snapshot),
            ..QuoteResponse::default()
        };
        let text = String::from_utf8(resp.encode().unwrap()).unwrap();
        assert!(
            text.starts_with(r#"{"request_id":5,"calendar":{"market":"cna","version":2,"#),
            "{text}"
        );
        assert_eq!(QuoteResponse::decode(text.as_bytes()).unwrap(), resp);
        // An older service answers without it.
        assert_eq!(QuoteResponse::decode(br#"{"request_id":5}"#).unwrap().calendar, None);
        assert!(!String::from_utf8(
            QuoteResponse {
                request_id: 5,
                ..QuoteResponse::default()
            }
            .encode()
            .unwrap()
        )
        .unwrap()
        .contains("calendar"));
    }

    #[test]
    fn freshness_prefers_the_service_deadline() {
        let base = snap(Some("1710.00"), None, None, None);
        // Without a deadline: the client's own window since it received the quote.
        assert!(base.is_fresh(1_000_000 + 30_000_000, 1_000_000, 30_000));
        assert!(!base.is_fresh(1_000_000 + 30_000_001, 1_000_000, 30_000));
        // With a deadline: the service's word, however old the receipt.
        let q = QuoteSnapshot {
            fresh_until_us: Some(5_000_000_000),
            ..base.clone()
        };
        assert!(q.is_fresh(5_000_000_000, 0, 1));
        assert!(!q.is_fresh(5_000_000_001, 5_000_000_000, 30_000));
        // A stale quote is never fresh.
        let stale = QuoteSnapshot {
            status: QuoteStatus::Stale,
            ..q
        };
        assert!(!stale.is_fresh(0, 0, 30_000));
    }
}
