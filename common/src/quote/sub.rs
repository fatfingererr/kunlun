//! Subscription control (`0x15`) and pushed market events (`0x16`) of the quote service.
//!
//! Subscribers (kunlun-order `order-cna` on K19, kunlun-position `position` on K18,
//! kunlun-gateway `gateway` on K22, kunlun-account `account` on K30) are clients of the quote
//! service. Control is request/response; market data is server push on the same channel.
//!
//! ```text
//! control request = [0x15 PayloadKind::QuoteControl][UTF-8 JSON of one QuoteControl]   (send_request)
//! control answer  = UTF-8 JSON of one QuoteControlAck                (reply bytes of commit_with_reply)
//! push            = [0x16 PayloadKind::QuoteEvent][UTF-8 JSON of one QuoteEventBatch]  (SessionPushHandle::push)
//! ```
//!
//! # Subscriptions last until they are removed
//!
//! A subscription is keyed by `(subscriber, market, symbol)` and lasts until it is removed; a
//! disconnect is not a removal. The `subscriber` name must be on the service's allowlist;
//! `instance` (random per subscriber start) only identifies the session.
//!
//! | [`ControlOp`] | Meaning | Answer |
//! |---|---|---|
//! | `sync` | `items` is the subscriber's **complete** set: everything in it is subscribed, everything outside it is unsubscribed (listed in `removed`) | `active`, `removed`, `snapshots`, `catch_up` |
//! | `add` | Subscribe `items` (already subscribed ones are ignored) | `active`, `snapshots` and `catch_up` of the added symbols |
//! | `remove` | Unsubscribe `items` (unknown ones are ignored) | `active` |
//! | `list` | Read only; `items` is empty | `active` |
//!
//! A subscriber computes the `sync` set from its own durable state, so a removal it never sent
//! (for example because it crashed) is applied at its next `sync`.
//!
//! # Features
//!
//! A control request may declare `features`: optional kinds of data the session wants besides
//! the bars of its symbols (at most [`MAX_FEATURES`] names). The declaration of the latest
//! request counts; a service ignores names it does not know, and a request without the field
//! declares none.
//!
//! | Feature | Answer | Push |
//! |---|---|---|
//! | [`FEATURE_CALENDAR`] (`calendar`) | `calendar`: the current A-share trading calendar ([`CalendarSnapshot`]) | a `calendar` event whenever the effective calendar changes |
//! | [`FEATURE_INSTRUMENTS`] (`instruments`) | — | an `instruments` event whenever a version of the A-share instrument master is published |
//!
//! The trading calendar is declared by the services that check trading days against it
//! (kunlun-order on K19, kunlun-account on K30, which subscribes to no symbol). A session that did
//! not declare it never gets the snapshot in an answer nor a `calendar` event. The instrument
//! master is declared by the gateway (K22), which tells its logged-in clients of each new version.
//!
//! # Push sequence and catch-up
//!
//! - Every push batch of a session carries `server_epoch` (raised at every start of the quote
//!   service) and `push_seq` (consecutive per session). The answer of every control request
//!   carries the session's `next_push_seq`: the number the next batch will get.
//! - A subscriber that sees a gap, a new epoch, or reconnects sends `sync`; each item's
//!   `since_us` asks for the bars ending after it (exclusive), so the answer's `catch_up` fills
//!   the gap. Without `since_us` only the newest bar is sent (the current value).
//! - A catch-up that hit the service's limit has `truncated` set; the subscriber sends another
//!   `sync` from the last bar it received.
//! - Pushes are best effort (no acknowledgment, no resend); catch-up makes them complete.
//!
//! # Events
//!
//! [`MarketEvent`] is tagged by `"market"`:
//!
//! | Tag | Carries | Sent to |
//! |---|---|---|
//! | `"cna"` | a [`super::cna::CnaBarUpdate`] | sessions subscribed to the symbol |
//! | `"notice"` | a [`Notice`] | sessions subscribed to the symbol, or every session when the notice is about no symbol |
//! | `"calendar"` | a [`CalendarSnapshot`] under `"calendar"` (its own `"market"` field stays inside) | sessions that declared [`FEATURE_CALENDAR`] |
//! | `"instruments"` | an [`InstrumentsHead`] under `"head"` (the published version of the instrument master) | sessions that declared [`FEATURE_INSTRUMENTS`] |
//!
//! A tag this version does not know reads as [`MarketEvent::Unknown`] and is skipped, so a
//! market can be added without breaking older subscribers. [`Notice`] is tagged by `"kind"` the
//! same way.
//!
//! ```json
//! { "server_epoch": 3, "push_seq": 17, "events": [
//!     { "market": "cna", "symbol": "600519", "period_s": 300, "trading_day": 20261102, "bars": [], "fetched_us": 0, "source": "sina", "fresh_until_us": 0 },
//!     { "market": "notice", "notice": { "kind": "session_closed", "market": 2, "trading_day": 20261102 } },
//!     { "market": "calendar", "calendar": { "market": "cna", "version": 4, "sha256": "sha256:…", "years": [2025, 2026, 2027], "holidays": ["…"], "provisional": [], "overrides": [], "as_of_us": 1797400000000000 } } ] }
//! ```
//!
//! Order guarantee: the batches of one session leave the service in `push_seq` order, and
//! `session_closed` of a day follows that day's last bars.
//!
//! # Refusals
//!
//! A refused request is answered with `error` set and nothing changed; a refused item is listed
//! in `rejected`. Both carry a code of the error catalog ([`QuoteRefusal`]).

use serde::{Deserialize, Serialize};

use super::cna::CnaBarUpdate;
use super::{check_count, check_market, check_text, DecodeError, QuoteSnapshot, QuoteSymbol, MAX_SYMBOL_CHARS};
use crate::instrument::InstrumentsHead;
use crate::market::trading_calendar::CalendarSnapshot;
use crate::payload_kind::PayloadKind;

/// Maximum length (characters) of a subscriber name.
pub const MAX_SUBSCRIBER_CHARS: usize = 32;
/// Feature name of the A-share trading calendar.
pub const FEATURE_CALENDAR: &str = "calendar";
/// Feature name of the publications of the A-share instrument master.
pub const FEATURE_INSTRUMENTS: &str = "instruments";
/// Most feature names in one control request.
pub const MAX_FEATURES: usize = 8;
/// Maximum length (characters) of a feature name.
pub const MAX_FEATURE_CHARS: usize = 32;

/// Operation of a [`QuoteControl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOp {
    /// Replace the subscriber's set with `items`; everything outside it is unsubscribed.
    Sync,
    /// Subscribe `items`.
    Add,
    /// Unsubscribe `items`.
    Remove,
    /// Report the subscriber's set without changing it.
    List,
}

impl ControlOp {
    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            ControlOp::Sync => "sync",
            ControlOp::Add => "add",
            ControlOp::Remove => "remove",
            ControlOp::List => "list",
        }
    }
}

/// One symbol of a control request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubItem {
    /// Market code: 1 FX, 2 A-shares.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Catch-up start (UTC unix microseconds, exclusive): bars ending after it are sent in the
    /// answer; `None` sends only the newest bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_us: Option<i64>,
}

impl SubItem {
    /// Item for `symbol` with an optional catch-up start.
    pub fn new(symbol: &QuoteSymbol, since_us: Option<i64>) -> Self {
        Self {
            market: symbol.market,
            symbol: symbol.symbol.clone(),
            since_us,
        }
    }

    /// The symbol of the item.
    pub fn symbol(&self) -> QuoteSymbol {
        QuoteSymbol {
            market: self.market,
            symbol: self.symbol.clone(),
        }
    }

    /// Check the market code, the symbol and a non-negative `since_us`.
    pub fn validate(&self) -> Result<(), String> {
        check_market(self.market)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        match self.since_us {
            Some(t) if t < 0 => Err(format!("since_us {t} must not be negative")),
            _ => Ok(()),
        }
    }
}

/// A subscription control request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteControl {
    /// Chosen by the subscriber and echoed in the answer.
    pub request_id: u64,
    /// Subscriber name; must be on the service's allowlist (`order-cna`, `position`, `gateway`).
    pub subscriber: String,
    /// Random number drawn at every subscriber start; identifies the session only.
    pub instance: u64,
    /// Operation.
    pub op: ControlOp,
    /// Symbols, at most [`super::MAX_QUOTE_SYMBOLS`]; empty for `list`.
    #[serde(default)]
    pub items: Vec<SubItem>,
    /// Optional data the session wants (see "Features"), at most [`MAX_FEATURES`] names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

impl QuoteControl {
    /// Whether the request declares `feature`.
    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// Envelope payload: `[0x15][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(96 + self.items.len() * 48);
        out.push(PayloadKind::QuoteControl.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the message rules.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let body = split_kind(payload, PayloadKind::QuoteControl)?;
        let req: Self = serde_json::from_slice(body).map_err(|e| DecodeError::Json(e.to_string()))?;
        req.validate().map_err(DecodeError::Invalid)?;
        Ok(req)
    }

    /// Check the message rules: the subscriber name, the number of items, every item, no items
    /// for `list`, and the number and names of the features.
    pub fn validate(&self) -> Result<(), String> {
        check_text("subscriber", &self.subscriber, MAX_SUBSCRIBER_CHARS)?;
        check_count("items", self.items.len())?;
        if self.op == ControlOp::List && !self.items.is_empty() {
            return Err("a list request carries no items".into());
        }
        if self.features.len() > MAX_FEATURES {
            return Err(format!(
                "features has {} entries; at most {MAX_FEATURES} are allowed",
                self.features.len()
            ));
        }
        self.features
            .iter()
            .try_for_each(|f| check_text("feature", f, MAX_FEATURE_CHARS))?;
        self.items.iter().try_for_each(SubItem::validate)
    }
}

/// Why the quote service refused a request or an item; the code is an error catalog code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteRefusal {
    /// The subscriber name is not on the allowlist (E2207).
    SubscriberNotAllowed,
    /// The control message is malformed or breaks a message rule (E4006).
    InvalidControl,
    /// The market is not served by the quote service (E4007).
    MarketNotServed,
    /// The subscriber already has its maximum number of symbols (E6006).
    SubscriberLimit,
    /// The market's fetch schedule has no room for more symbols (E6007).
    FetchCapacity,
}

impl QuoteRefusal {
    /// Every refusal.
    pub const ALL: [QuoteRefusal; 5] = [
        QuoteRefusal::SubscriberNotAllowed,
        QuoteRefusal::InvalidControl,
        QuoteRefusal::MarketNotServed,
        QuoteRefusal::SubscriberLimit,
        QuoteRefusal::FetchCapacity,
    ];

    /// Error catalog code.
    pub const fn code(self) -> u32 {
        match self {
            QuoteRefusal::SubscriberNotAllowed => 2207,
            QuoteRefusal::InvalidControl => 4006,
            QuoteRefusal::MarketNotServed => 4007,
            QuoteRefusal::SubscriberLimit => 6006,
            QuoteRefusal::FetchCapacity => 6007,
        }
    }

    /// The refusal of a catalog code; `None` for a code this version does not know.
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.code() == code)
    }
}

/// A refused item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Error catalog code ([`QuoteRefusal::code`]).
    pub code: u32,
}

impl Rejected {
    /// Refused item of `symbol`.
    pub fn new(symbol: &QuoteSymbol, refusal: QuoteRefusal) -> Self {
        Self {
            market: symbol.market,
            symbol: symbol.symbol.clone(),
            code: refusal.code(),
        }
    }

    /// The symbol of the item.
    pub fn symbol(&self) -> QuoteSymbol {
        QuoteSymbol {
            market: self.market,
            symbol: self.symbol.clone(),
        }
    }
}

/// A refused request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlFailure {
    /// Error catalog code ([`QuoteRefusal::code`]).
    pub code: u32,
    /// Description.
    #[serde(default)]
    pub text: String,
}

impl ControlFailure {
    /// Failure of `refusal` with a description.
    pub fn new(refusal: QuoteRefusal, text: impl Into<String>) -> Self {
        Self {
            code: refusal.code(),
            text: text.into(),
        }
    }
}

/// Trading state of a market as the quote service sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketPhase {
    /// Inside a trading session.
    Open,
    /// Between two sessions of the day (A-shares: the lunch break).
    Break,
    /// Before the first or after the last session of a trading day.
    Closed,
    /// Not a trading day.
    NonTrading,
    /// A state this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Fetch schedule of one market, as reported in every control answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketSchedule {
    /// Market code.
    pub market: u8,
    /// Effective fetch cycle in seconds (stretched when the market has more symbols than one cycle
    /// can fetch).
    pub cycle_s: u32,
    /// Bar period in seconds.
    pub bar_period_s: u32,
    /// Current trading state.
    #[serde(default)]
    pub state: MarketPhase,
    /// Time until which prices of the market stay fresh when nothing changes (UTC unix
    /// microseconds).
    #[serde(default)]
    pub fresh_until_us: i64,
    /// Latest trading day whose close was announced with [`Notice::SessionClosed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_closed_day: Option<u32>,
}

/// The answer to one [`QuoteControl`] (reply bytes, no kind byte).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteControlAck {
    /// The request's `request_id`.
    pub request_id: u64,
    /// Raised at every start of the quote service; a change means the subscriber must `sync`.
    pub server_epoch: u64,
    /// `push_seq` the session's next push batch will carry.
    pub next_push_seq: u64,
    /// Set when the whole request was refused (nothing changed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ControlFailure>,
    /// The subscriber's complete set after the request (authoritative).
    #[serde(default)]
    pub active: Vec<QuoteSymbol>,
    /// `sync` only: symbols unsubscribed because they were outside the set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<QuoteSymbol>,
    /// Current value of every requested symbol that has data.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<QuoteSnapshot>,
    /// Requested symbols the service does not know.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<QuoteSymbol>,
    /// Refused items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Rejected>,
    /// Events after each item's `since_us`, in time order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub catch_up: Vec<MarketEvent>,
    /// Whether `catch_up` stopped at the service's limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Schedule of every market the service serves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<MarketSchedule>,
    /// The current A-share trading calendar, for a session that declared [`FEATURE_CALENDAR`]
    /// while the service keeps one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarSnapshot>,
}

impl QuoteControlAck {
    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.is_empty() {
            return Err(DecodeError::Empty);
        }
        serde_json::from_slice(bytes).map_err(|e| DecodeError::Json(e.to_string()))
    }

    /// The refusal of the whole request, typed; `None` when accepted or for an unknown code.
    pub fn refusal(&self) -> Option<QuoteRefusal> {
        self.error.as_ref().and_then(|e| QuoteRefusal::from_code(e.code))
    }
}

/// A batch of market events pushed to one subscriber session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteEventBatch {
    /// Start counter of the quote service.
    pub server_epoch: u64,
    /// Consecutive number of the batch in its session.
    pub push_seq: u64,
    /// Events in order.
    pub events: Vec<MarketEvent>,
}

impl QuoteEventBatch {
    /// Push payload: `[0x16][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(256);
        out.push(PayloadKind::QuoteEvent.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode a push payload.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let body = split_kind(payload, PayloadKind::QuoteEvent)?;
        serde_json::from_slice(body).map_err(|e| DecodeError::Json(e.to_string()))
    }
}

/// One market event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "market", rename_all = "snake_case")]
pub enum MarketEvent {
    /// New or changed A-share bars of one symbol.
    Cna(CnaBarUpdate),
    /// A notice about a market, a symbol, or the service.
    Notice {
        /// The notice.
        notice: Notice,
    },
    /// The A-share trading calendar changed; only for sessions that declared
    /// [`FEATURE_CALENDAR`].
    Calendar {
        /// The new effective calendar.
        calendar: CalendarSnapshot,
    },
    /// A version of the A-share instrument master was published; only for sessions that
    /// declared [`FEATURE_INSTRUMENTS`].
    Instruments {
        /// The published version.
        head: InstrumentsHead,
    },
    /// An event of a market this version does not know; skipped.
    #[serde(other)]
    Unknown,
}

impl MarketEvent {
    /// Event carrying `notice`.
    pub fn notice(notice: Notice) -> Self {
        MarketEvent::Notice { notice }
    }

    /// Event carrying the trading calendar `calendar`.
    pub fn calendar(calendar: CalendarSnapshot) -> Self {
        MarketEvent::Calendar { calendar }
    }

    /// Event carrying the published version `head` of the instrument master.
    pub fn instruments(head: InstrumentsHead) -> Self {
        MarketEvent::Instruments { head }
    }

    /// The symbol the event is about, when it is about one.
    pub fn symbol(&self) -> Option<QuoteSymbol> {
        match self {
            MarketEvent::Cna(u) => Some(QuoteSymbol {
                market: super::cna::CNA_MARKET,
                symbol: u.symbol.clone(),
            }),
            MarketEvent::Notice {
                notice: Notice::SymbolUnknown { market, symbol },
            } => Some(QuoteSymbol {
                market: *market,
                symbol: symbol.clone(),
            }),
            _ => None,
        }
    }
}

/// A notice from the quote service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Notice {
    /// The close sweep of `trading_day` finished: the day's last bars were pushed before this.
    SessionClosed {
        /// Market code.
        market: u8,
        /// Trading day (`YYYYMMDD`).
        trading_day: u32,
    },
    /// The market changed state; prices of the market stay fresh until `fresh_until_us`.
    MarketState {
        /// Market code.
        market: u8,
        /// New state.
        state: MarketPhase,
        /// New freshness deadline of the market's prices (UTC unix microseconds).
        fresh_until_us: i64,
    },
    /// `trading_day` is not a trading day (holiday file or detection).
    NonTradingDay {
        /// Market code.
        market: u8,
        /// Trading day (`YYYYMMDD`).
        trading_day: u32,
    },
    /// The market's data source is failing; no fetch until `until_us` and freshness is not
    /// extended meanwhile.
    SourceDegraded {
        /// Market code.
        market: u8,
        /// Why (for logs).
        reason: String,
        /// Earliest next attempt (UTC unix microseconds).
        until_us: i64,
    },
    /// The market's data source works again.
    SourceRecovered {
        /// Market code.
        market: u8,
    },
    /// The quote service is stopping as planned.
    ShuttingDown,
    /// The data source does not know `symbol`.
    SymbolUnknown {
        /// Market code.
        market: u8,
        /// Symbol.
        symbol: String,
    },
    /// A notice this version does not know; skipped.
    #[serde(other)]
    Unknown,
}

fn split_kind(payload: &[u8], kind: PayloadKind) -> Result<&[u8], DecodeError> {
    let (&first, body) = payload.split_first().ok_or(DecodeError::Empty)?;
    if first != kind.as_u8() {
        return Err(DecodeError::Kind(first));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error_catalog::lookup;
    use crate::market::trading_calendar::sha256_of;
    use crate::quote::cna::CnaBar;
    use crate::quote::MAX_QUOTE_SYMBOLS;
    use chrono::NaiveDate;

    fn sym(s: &str) -> QuoteSymbol {
        QuoteSymbol {
            market: 2,
            symbol: s.into(),
        }
    }

    fn update(symbol: &str) -> CnaBarUpdate {
        CnaBarUpdate {
            symbol: symbol.into(),
            period_s: 300,
            trading_day: 20261102,
            bars: vec![CnaBar {
                bar_end_us: 1_793_584_200_000_000,
                open: "1699.00".into(),
                high: "1701.50".into(),
                low: "1696.00".into(),
                close: "1697.20".into(),
                volume: 300,
                is_final: true,
                rev: 1,
            }],
            fetched_us: 1_793_584_231_000_000,
            source: "sina".into(),
            fresh_until_us: 1_793_584_530_000_000,
        }
    }

    #[test]
    fn control_round_trips_with_its_kind_byte() {
        let req = QuoteControl {
            request_id: 7,
            subscriber: "order-cna".into(),
            instance: 42,
            op: ControlOp::Sync,
            items: vec![
                SubItem::new(&sym("600519"), Some(1_793_583_900_000_000)),
                SubItem::new(&sym("000001"), None),
            ],
            features: vec![],
        };
        let bytes = req.encode().unwrap();
        assert_eq!(bytes[0], 0x15);
        assert_eq!(
            &bytes[1..],
            br#"{"request_id":7,"subscriber":"order-cna","instance":42,"op":"sync","items":[{"market":2,"symbol":"600519","since_us":1793583900000000},{"market":2,"symbol":"000001"}]}"#
        );
        assert_eq!(QuoteControl::decode(&bytes).unwrap(), req);
        assert_eq!(req.items[0].symbol(), sym("600519"));
        // Items may be omitted for list; unknown fields are ignored.
        let list = QuoteControl::decode(
            b"\x15{\"request_id\":1,\"subscriber\":\"gateway\",\"instance\":1,\"op\":\"list\",\"x\":1}",
        )
        .unwrap();
        assert_eq!((list.op, list.items.len()), (ControlOp::List, 0));
        assert_eq!(QuoteControl::decode(&[]).unwrap_err(), DecodeError::Empty);
        assert_eq!(QuoteControl::decode(b"\x14{}").unwrap_err(), DecodeError::Kind(0x14));
        assert_eq!(
            QuoteControl::decode(b"\x15{\"request_id\":1,\"subscriber\":\"x\",\"instance\":1,\"op\":\"lease\"}")
                .unwrap_err()
                .reason(),
            "bad_json"
        );
        let invalid = [
            r#"{"request_id":1,"subscriber":"","instance":1,"op":"add"}"#,
            r#"{"request_id":1,"subscriber":"a b","instance":1,"op":"add"}"#,
            r#"{"request_id":1,"subscriber":"gateway","instance":1,"op":"list","items":[{"market":2,"symbol":"600519"}]}"#,
            r#"{"request_id":1,"subscriber":"gateway","instance":1,"op":"add","items":[{"market":3,"symbol":"600519"}]}"#,
            r#"{"request_id":1,"subscriber":"gateway","instance":1,"op":"add","items":[{"market":2,"symbol":"600519","since_us":-1}]}"#,
        ];
        for text in invalid {
            let mut p = vec![0x15];
            p.extend_from_slice(text.as_bytes());
            assert_eq!(
                QuoteControl::decode(&p).unwrap_err().reason(),
                "invalid_quote_message",
                "{text}"
            );
        }
        let many = QuoteControl {
            items: vec![SubItem::new(&sym("600519"), None); MAX_QUOTE_SYMBOLS + 1],
            ..req
        };
        assert!(QuoteControl::decode(&many.encode().unwrap()).is_err());
        for op in [ControlOp::Sync, ControlOp::Add, ControlOp::Remove, ControlOp::List] {
            assert_eq!(serde_json::to_string(&op).unwrap(), format!("\"{}\"", op.as_str()));
        }
    }

    #[test]
    fn ack_round_trips_and_tolerates_new_fields() {
        let ack = QuoteControlAck {
            request_id: 7,
            server_epoch: 3,
            next_push_seq: 18,
            error: None,
            active: vec![sym("600519")],
            removed: vec![sym("000002")],
            snapshots: vec![update("600519").to_snapshot(Some("1700.00".into())).unwrap()],
            unknown: vec![sym("699999")],
            rejected: vec![Rejected::new(&sym("000001"), QuoteRefusal::SubscriberLimit)],
            catch_up: vec![MarketEvent::Cna(update("600519"))],
            truncated: true,
            schedules: vec![MarketSchedule {
                market: 2,
                cycle_s: 300,
                bar_period_s: 300,
                state: MarketPhase::Open,
                fresh_until_us: 1,
                session_closed_day: Some(20261030),
            }],
            calendar: None,
        };
        let bytes = ack.encode().unwrap();
        assert_eq!(bytes[0], b'{', "reply bytes carry no kind byte");
        assert_eq!(QuoteControlAck::decode(&bytes).unwrap(), ack);
        assert_eq!(ack.rejected[0].code, 6006);
        assert_eq!(ack.rejected[0].symbol(), sym("000001"));
        // A minimal answer, with fields and a state this version does not know.
        let min = QuoteControlAck::decode(br#"{"request_id":1,"server_epoch":1,"next_push_seq":1,"lease_ms":5,"schedules":[{"market":2,"cycle_s":600,"bar_period_s":300,"state":"auction"}]}"#).unwrap();
        assert_eq!(
            (min.active.len(), min.truncated, min.schedules[0].state),
            (0, false, MarketPhase::Unknown)
        );
        // A refused request.
        let refused = QuoteControlAck {
            error: Some(ControlFailure::new(
                QuoteRefusal::SubscriberNotAllowed,
                "subscriber \"ordre\" is not allowed",
            )),
            ..QuoteControlAck::default()
        };
        let back = QuoteControlAck::decode(&refused.encode().unwrap()).unwrap();
        assert_eq!(back.refusal(), Some(QuoteRefusal::SubscriberNotAllowed));
        assert_eq!(QuoteControlAck::decode(b"").unwrap_err(), DecodeError::Empty);
    }

    #[test]
    fn events_are_tagged_and_unknown_tags_are_skipped() {
        let batch = QuoteEventBatch {
            server_epoch: 3,
            push_seq: 17,
            events: vec![
                MarketEvent::Cna(update("600519")),
                MarketEvent::notice(Notice::SessionClosed {
                    market: 2,
                    trading_day: 20261102,
                }),
                MarketEvent::notice(Notice::MarketState {
                    market: 2,
                    state: MarketPhase::Break,
                    fresh_until_us: 9,
                }),
                MarketEvent::notice(Notice::NonTradingDay {
                    market: 2,
                    trading_day: 20261001,
                }),
                MarketEvent::notice(Notice::SourceDegraded {
                    market: 2,
                    reason: "http 456".into(),
                    until_us: 5,
                }),
                MarketEvent::notice(Notice::SourceRecovered { market: 2 }),
                MarketEvent::notice(Notice::ShuttingDown),
                MarketEvent::notice(Notice::SymbolUnknown {
                    market: 2,
                    symbol: "699999".into(),
                }),
            ],
        };
        let bytes = batch.encode().unwrap();
        assert_eq!(bytes[0], 0x16);
        let text = std::str::from_utf8(&bytes[1..]).unwrap();
        assert!(text.contains(r#"{"market":"cna","symbol":"600519","#), "{text}");
        assert!(
            text.contains(
                r#"{"market":"notice","notice":{"kind":"session_closed","market":2,"trading_day":20261102}}"#
            ),
            "{text}"
        );
        assert!(
            text.contains(r#"{"market":"notice","notice":{"kind":"shutting_down"}}"#),
            "{text}"
        );
        assert_eq!(QuoteEventBatch::decode(&bytes).unwrap(), batch);
        assert_eq!(batch.events[0].symbol(), Some(sym("600519")));
        assert_eq!(batch.events[7].symbol(), Some(sym("699999")));
        assert_eq!(batch.events[1].symbol(), None);
        // A market and a notice kind this version does not know.
        let newer = br#"{"server_epoch":3,"push_seq":18,"events":[{"market":"fx","symbol":"EURUSD","bid":"1.1"},{"market":"notice","notice":{"kind":"maintenance","at":5}}]}"#;
        let mut p = vec![0x16];
        p.extend_from_slice(newer);
        let b = QuoteEventBatch::decode(&p).unwrap();
        assert_eq!(
            b.events,
            vec![MarketEvent::Unknown, MarketEvent::notice(Notice::Unknown)]
        );
        assert_eq!(QuoteEventBatch::decode(b"\x15{}").unwrap_err(), DecodeError::Kind(0x15));
    }

    fn calendar() -> CalendarSnapshot {
        let holidays = vec![NaiveDate::from_ymd_opt(2026, 10, 7).unwrap()];
        let provisional = vec![NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()];
        CalendarSnapshot {
            market: "cna".into(),
            version: 3,
            sha256: sha256_of(&holidays, &provisional),
            years: vec![2026],
            holidays,
            provisional,
            overrides: vec![],
            as_of_us: 1_793_930_112_000_000,
        }
    }

    #[test]
    fn control_features_round_trip_and_are_checked() {
        let req = QuoteControl {
            request_id: 8,
            subscriber: "account".into(),
            instance: 42,
            op: ControlOp::Sync,
            items: vec![],
            features: vec![FEATURE_CALENDAR.into()],
        };
        let bytes = req.encode().unwrap();
        assert_eq!(
            &bytes[1..],
            br#"{"request_id":8,"subscriber":"account","instance":42,"op":"sync","items":[],"features":["calendar"]}"#
        );
        let back = QuoteControl::decode(&bytes).unwrap();
        assert_eq!(back, req);
        assert!(back.has_feature(FEATURE_CALENDAR));
        assert!(!back.has_feature("depth"));
        // A request of an older subscriber declares nothing; unknown names are kept for the service to ignore.
        let old =
            QuoteControl::decode(b"\x15{\"request_id\":1,\"subscriber\":\"gateway\",\"instance\":1,\"op\":\"sync\"}")
                .unwrap();
        assert!(old.features.is_empty() && !old.has_feature(FEATURE_CALENDAR));
        let newer = QuoteControl::decode(b"\x15{\"request_id\":1,\"subscriber\":\"gateway\",\"instance\":1,\"op\":\"sync\",\"features\":[\"calendar\",\"depth\"]}").unwrap();
        assert_eq!(newer.features, vec!["calendar".to_string(), "depth".to_string()]);
        let too_many = QuoteControl {
            features: vec![FEATURE_CALENDAR.into(); MAX_FEATURES + 1],
            ..req.clone()
        };
        let at_most = QuoteControl {
            features: vec![FEATURE_CALENDAR.into(); MAX_FEATURES],
            ..req.clone()
        };
        assert!(QuoteControl::decode(&at_most.encode().unwrap()).is_ok());
        for bad in [
            too_many,
            QuoteControl {
                features: vec!["cal endar".into()],
                ..req.clone()
            },
            QuoteControl {
                features: vec![String::new()],
                ..req.clone()
            },
            QuoteControl {
                features: vec!["f".repeat(MAX_FEATURE_CHARS + 1)],
                ..req.clone()
            },
        ] {
            assert_eq!(
                QuoteControl::decode(&bad.encode().unwrap()).unwrap_err().reason(),
                "invalid_quote_message",
                "{:?}",
                bad.features
            );
        }
    }

    #[test]
    fn ack_carries_the_calendar_only_when_present() {
        let ack = QuoteControlAck {
            request_id: 7,
            server_epoch: 3,
            next_push_seq: 1,
            calendar: Some(calendar()),
            ..QuoteControlAck::default()
        };
        let text = String::from_utf8(ack.encode().unwrap()).unwrap();
        assert!(text.contains(r#""calendar":{"market":"cna","version":3,"#), "{text}");
        assert_eq!(QuoteControlAck::decode(text.as_bytes()).unwrap(), ack);
        // Without a calendar the field is not written, and an answer of an older service reads as none.
        let plain = QuoteControlAck { calendar: None, ..ack };
        assert!(!String::from_utf8(plain.encode().unwrap()).unwrap().contains("calendar"));
        let old =
            QuoteControlAck::decode(br#"{"request_id":7,"server_epoch":3,"next_push_seq":1,"active":[]}"#).unwrap();
        assert_eq!(old.calendar, None);
    }

    #[test]
    fn calendar_events_wrap_the_snapshot() {
        let event = MarketEvent::calendar(calendar());
        let text = serde_json::to_string(&event).unwrap();
        assert!(
            text.starts_with(r#"{"market":"calendar","calendar":{"market":"cna","version":3,"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<MarketEvent>(&text).unwrap(), event);
        assert_eq!(event.symbol(), None);
        let batch = QuoteEventBatch {
            server_epoch: 3,
            push_seq: 9,
            events: vec![MarketEvent::Cna(update("600519")), event.clone()],
        };
        assert_eq!(QuoteEventBatch::decode(&batch.encode().unwrap()).unwrap(), batch);
        // A calendar event with a body this version cannot read fails the batch like any other bad event.
        assert!(serde_json::from_str::<MarketEvent>(r#"{"market":"calendar","calendar":{"market":"cna"}}"#).is_err());
    }

    #[test]
    fn instrument_events_carry_the_head() {
        let head = InstrumentsHead {
            market: 2,
            trading_day: 20261112,
            rev: 2,
            phase: crate::instrument::InstrumentPhase::Confirmed,
            rows: 5310,
            published_us: 1_794_446_400_000_000,
            limit_computed: 0,
            mismatch: 3,
        };
        let event = MarketEvent::instruments(head.clone());
        let text = serde_json::to_string(&event).unwrap();
        assert_eq!(
            text,
            r#"{"market":"instruments","head":{"market":2,"trading_day":20261112,"rev":2,"phase":"confirmed","rows":5310,"published_us":1794446400000000,"limit_computed":0,"mismatch":3}}"#
        );
        assert_eq!(serde_json::from_str::<MarketEvent>(&text).unwrap(), event);
        assert_eq!(event.symbol(), None);
        // Fields of a newer head are ignored; an older reader skips the event as an unknown market.
        let newer = r#"{"market":"instruments","head":{"market":2,"trading_day":20261112,"rev":3,"phase":"manual","rows":1,"published_us":5,"source":"file"}}"#;
        let MarketEvent::Instruments { head: h } = serde_json::from_str::<MarketEvent>(newer).unwrap() else {
            panic!("not an instruments event")
        };
        assert_eq!(
            (h.rev, h.phase, h.limit_computed),
            (3, crate::instrument::InstrumentPhase::Manual, 0)
        );
        let req = QuoteControl {
            request_id: 1,
            subscriber: "gateway".into(),
            instance: 1,
            op: ControlOp::Sync,
            items: vec![],
            features: vec![FEATURE_INSTRUMENTS.into()],
        };
        assert!(QuoteControl::decode(&req.encode().unwrap())
            .unwrap()
            .has_feature("instruments"));
    }

    #[test]
    fn refusals_are_catalogued() {
        for r in QuoteRefusal::ALL {
            let entry = lookup(r.code()).unwrap_or_else(|| panic!("{r:?} not catalogued"));
            assert_eq!(entry.error_name, format!("QuoteRefusal::{r:?}"));
            assert_eq!(QuoteRefusal::from_code(r.code()), Some(r));
        }
        assert_eq!(QuoteRefusal::from_code(4242), None);
    }
}
