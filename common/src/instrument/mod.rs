//! The daily instrument master (商品档) of the A-share market: one snapshot per trading day of
//! the reference data of every listed share — code, exchange, board, short name, trading
//! status, flags, base price and price limits, order sizes, listing date, share counts and
//! industry.
//!
//! kunlun-quote builds it every trading day (Shanghai time) before the open and stores it in its
//! database (`quote_instrument_day`, `quote_cna_instrument`); kunlun-data reads it for the
//! gateway (client message `0x23`/`0xA4`) and for kunlun-system (`instrument.days`,
//! `instrument.list`). The static `instruments.toml` stays the trading configuration of
//! account, position and quote; this master is reference data and blocks no order.
//!
//! | Module | Contents |
//! |---|---|
//! | this module | Codes ([`Board`], [`InstrumentExchange`], [`InstrumentStatus`], [`LimitSource`], [`DayStatus`], [`InstrumentPhase`]), the row ([`InstrumentRow`]), the day's header ([`InstrumentDay`]), the head of a published version ([`InstrumentsHead`]) and the rows' digest ([`rows_digest`]) |
//! | [`flags`] | [`Flags`] and the flags of a short name ([`flags_from_name`]) |
//! | [`rules`] | Boards by code prefix ([`board_of`]), order sizes, price limits ([`limits_m`], [`LimitCfg`]), the ex-rights reference price ([`reference_price_m`]), the trading day of a listing ([`listing_day_index`]) |
//! | [`label`] | The text `名称 (代码)` ([`instrument_label`]) |
//! | [`wire`] | One row on the client wire ([`wire::InstrumentItem`]) |
//! | [`gb2312`] | Whether a name stays inside the characters the trading App's font has |
//!
//! # Versions
//!
//! Each trading day has one header per market: `pending` from the market's day start, `ready`
//! once a version is published, `failed` when the day's fetch gave up, `non_trading` on a day the
//! market does not trade. A published version has a revision `rev` (1, 2, …) and a phase:
//! `preopen` (published before the open, limits possibly computed), `confirmed` (the source's
//! values after the opening auction started), `manual` (an operator's fetch). The rows of a day
//! are always those of its newest revision; a reader reads the header first and then pages the
//! rows of that revision, and a revision that changed between two pages answers `changed`.
//!
//! # Codes
//!
//! | Field | Codes |
//! |---|---|
//! | `exchange` | 1 SSE, 2 SZSE, 3 BSE |
//! | `board` | 1 `sse_main`, 2 `star`, 3 `szse_main`, 4 `chinext`, 5 `bse` |
//! | `status` | 1 normal, 2 suspended, 3 pending (issued, not listed yet) |
//! | `limit_source` | 1 computed by kunlun, 2 the source's values |
//! | day `status` | 1 `pending`, 2 `ready`, 3 `failed`, 4 `non_trading` |
//! | `phase` | 0 none, 1 `preopen`, 2 `confirmed`, 3 `manual` |
//!
//! Prices are mantissas with the scale of the master (`px_scale`, 2 for shares); an absent limit
//! means no limit that day. Days are `YYYYMMDD` in Shanghai time, times UTC microseconds.

pub mod flags;
pub mod gb2312;
pub mod label;
pub mod rules;
pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

pub use flags::{flags_from_name, Flags};
pub use label::instrument_label;
pub use rules::{board_of, limits_m, listing_day_index, order_sizes, reference_price_m, round_half_up_div, LimitCfg};

use crate::market::{Exchange, Market};
use crate::wire::client::{MarketNotice, MarketNoticeKind};

/// Market code of the A-share instrument master.
pub const INSTRUMENT_MARKET: u8 = 2;
/// Price scale of A-share shares.
pub const CNA_PX_SCALE: u8 = 2;
/// Most characters of a short name.
pub const MAX_NAME_CHARS: usize = 32;
/// Most characters of an industry.
pub const MAX_INDUSTRY_CHARS: usize = 32;
/// Prefix of a [`rows_digest`].
pub const DIGEST_PREFIX: &str = "sha256:";

/// A board of the A-share market.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Board {
    /// Shanghai main board (600, 601, 603, 605).
    SseMain = 1,
    /// STAR market (688, 689).
    Star = 2,
    /// Shenzhen main board (000, 001, 002, 003).
    SzseMain = 3,
    /// ChiNext (300, 301, 302).
    Chinext = 4,
    /// Beijing Stock Exchange (920).
    Bse = 5,
}

impl Board {
    /// Every board, in code order.
    pub const ALL: [Board; 5] = [Board::SseMain, Board::Star, Board::SzseMain, Board::Chinext, Board::Bse];
    /// The boards kunlun collects unless configured otherwise: every board kunlun trades (BSE
    /// is not one).
    pub const DEFAULT: [Board; 4] = [Board::SseMain, Board::Star, Board::SzseMain, Board::Chinext];

    /// Code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Board of a code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Board::SseMain,
            2 => Board::Star,
            3 => Board::SzseMain,
            4 => Board::Chinext,
            5 => Board::Bse,
            _ => {
                return None;
            }
        })
    }

    /// Name in configuration and JSON: `sse_main`, `star`, `szse_main`, `chinext`, `bse`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Board::SseMain => "sse_main",
            Board::Star => "star",
            Board::SzseMain => "szse_main",
            Board::Chinext => "chinext",
            Board::Bse => "bse",
        }
    }

    /// Board of a name.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.as_str() == s)
    }

    /// Exchange the board belongs to.
    pub const fn exchange(self) -> InstrumentExchange {
        match self {
            Board::SseMain | Board::Star => InstrumentExchange::Sse,
            Board::SzseMain | Board::Chinext => InstrumentExchange::Szse,
            Board::Bse => InstrumentExchange::Bse,
        }
    }
}

impl fmt::Display for Board {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Board {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Board {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Board::parse(&s).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown board {s:?}; expected sse_main, star, szse_main, chinext or bse"
            ))
        })
    }
}

/// The exchange an instrument is listed on (BSE included, which kunlun does not trade).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum InstrumentExchange {
    /// Shanghai Stock Exchange.
    Sse = 1,
    /// Shenzhen Stock Exchange.
    Szse = 2,
    /// Beijing Stock Exchange.
    Bse = 3,
}

impl InstrumentExchange {
    /// Code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Exchange of a code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => InstrumentExchange::Sse,
            2 => InstrumentExchange::Szse,
            3 => InstrumentExchange::Bse,
            _ => {
                return None;
            }
        })
    }

    /// Name: `sse`, `szse`, `bse`.
    pub const fn as_str(self) -> &'static str {
        match self {
            InstrumentExchange::Sse => "sse",
            InstrumentExchange::Szse => "szse",
            InstrumentExchange::Bse => "bse",
        }
    }

    /// The trading exchange of kunlun; `None` for BSE, where kunlun does not trade.
    pub const fn exchange(self) -> Option<Exchange> {
        match self {
            InstrumentExchange::Sse => Some(Exchange::Sse),
            InstrumentExchange::Szse => Some(Exchange::Szse),
            InstrumentExchange::Bse => None,
        }
    }
}

macro_rules! code_enum {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident = $code:literal, $text:literal;)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum $name {
            $($(#[$vdoc])* $variant = $code,)*
        }

        impl $name {
            /// Every value, in code order.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// Code.
            pub const fn as_u8(self) -> u8 {
                self as u8
            }

            /// Value of a code; `None` for a code this version does not know.
            pub const fn from_u8(v: u8) -> Option<Self> {
                match v {
                    $($code => Some($name::$variant),)*
                    _ => None,
                }
            }

            /// Name in JSON, logs and metrics.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)*
                }
            }

            /// Value of a name.
            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                $name::parse(&s).ok_or_else(|| serde::de::Error::custom(format!(concat!("unknown ", stringify!($name), " {:?}"), s)))
            }
        }
    };
}

code_enum! {
    /// Trading status of an instrument on one day.
    InstrumentStatus {
        /// Listed and trading (risk-warning shares and new listings included).
        Normal = 1, "normal";
        /// Suspended for the day.
        Suspended = 2, "suspended";
        /// Issued but not listed yet (shown, not tradable).
        Pending = 3, "pending";
    }
}

code_enum! {
    /// Where the price limits of a row come from.
    LimitSource {
        /// Computed by kunlun from the base price and the board's rule.
        Computed = 1, "computed";
        /// The source's own values.
        Source = 2, "source";
    }
}

code_enum! {
    /// State of one trading day of the instrument master.
    DayStatus {
        /// The day started; no version is published yet (or it is being fetched).
        Pending = 1, "pending";
        /// A version is published.
        Ready = 2, "ready";
        /// The day's fetch gave up without a version.
        Failed = 3, "failed";
        /// The market does not trade that day; the latest ready day stays valid.
        NonTrading = 4, "non_trading";
    }
}

code_enum! {
    /// How a published version came about.
    InstrumentPhase {
        /// Before the open; price limits may be computed by kunlun.
        Preopen = 1, "preopen";
        /// The source's values after the opening auction started.
        Confirmed = 2, "confirmed";
        /// An operator's fetch.
        Manual = 3, "manual";
    }
}

/// One instrument of one day, as kunlun-data answers it (prices are mantissas of the page's
/// `px_scale`; absent limits mean no limit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentRow {
    /// Six-digit code.
    pub symbol: String,
    /// [`InstrumentExchange`] code.
    pub exchange: u8,
    /// [`Board`] code.
    pub board: u8,
    /// Exchange short name, as the source gives it.
    pub name: String,
    /// [`InstrumentStatus`] code.
    pub status: u8,
    /// [`Flags`].
    #[serde(default)]
    pub flags: Flags,
    /// Base price of the day (the previous close; the reference price on an ex-date).
    #[serde(default)]
    pub prev_close_m: Option<i64>,
    /// Upper price limit.
    #[serde(default)]
    pub limit_up_m: Option<i64>,
    /// Lower price limit.
    #[serde(default)]
    pub limit_down_m: Option<i64>,
    /// [`LimitSource`] code.
    pub limit_source: u8,
    /// Limit percentage; absent without limits.
    #[serde(default)]
    pub limit_pct: Option<u8>,
    /// Smallest order in shares.
    pub min_qty: u32,
    /// Step above the smallest order in shares.
    pub qty_step: u32,
    /// Listing date (`YYYYMMDD`).
    #[serde(default)]
    pub list_date: Option<u32>,
    /// Total shares.
    #[serde(default)]
    pub total_shares: Option<i64>,
    /// Shares in free float.
    #[serde(default)]
    pub float_shares: Option<i64>,
    /// Industry (the source's classification; `有色金属·工业金属` when it has two levels).
    #[serde(default)]
    pub industry: Option<String>,
}

impl InstrumentRow {
    /// Typed `exchange`.
    pub fn exchange(&self) -> Option<InstrumentExchange> {
        InstrumentExchange::from_u8(self.exchange)
    }

    /// Typed `board`.
    pub fn board(&self) -> Option<Board> {
        Board::from_u8(self.board)
    }

    /// Typed `status`.
    pub fn status(&self) -> Option<InstrumentStatus> {
        InstrumentStatus::from_u8(self.status)
    }

    /// Typed `limit_source`.
    pub fn limit_source(&self) -> Option<LimitSource> {
        LimitSource::from_u8(self.limit_source)
    }

    /// The text `名称 (代码)` ([`instrument_label`]).
    pub fn label(&self) -> String {
        instrument_label(&self.symbol, Some(&self.name))
    }
}

/// The header of one trading day of the instrument master, as kunlun-data answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentDay {
    /// Trading day (`YYYYMMDD`, Shanghai).
    pub trading_day: u32,
    /// State of the day.
    pub status: DayStatus,
    /// Revision of the published rows; 0 while none.
    pub rev: u32,
    /// Phase of the published revision; absent while none.
    #[serde(default)]
    pub phase: Option<InstrumentPhase>,
    /// Rows of the published revision.
    pub rows: u32,
    /// Rows per board name.
    #[serde(default)]
    pub board_counts: BTreeMap<String, u32>,
    /// [`rows_digest`] of the published rows.
    #[serde(default)]
    pub digest: Option<String>,
    /// Source of the published rows (`eastmoney`, `sina`, `file`).
    #[serde(default)]
    pub source: Option<String>,
    /// Rows whose limits kunlun computed.
    #[serde(default)]
    pub limit_computed: u32,
    /// Differences the last confirmation found against the version it replaced.
    #[serde(default)]
    pub mismatch: u32,
    /// Rows whose name has a character outside GB2312.
    #[serde(default)]
    pub name_outside_gb2312: u32,
    /// Fetch attempts of the day.
    #[serde(default)]
    pub attempts: u32,
    /// Error of the last failed attempt.
    #[serde(default)]
    pub last_error: Option<String>,
    /// Start of the latest attempt (UTC microseconds).
    #[serde(default)]
    pub started_us: Option<i64>,
    /// Publication of the current revision (UTC microseconds).
    #[serde(default)]
    pub published_us: Option<i64>,
    /// Last change of the header (UTC microseconds).
    #[serde(default)]
    pub updated_us: i64,
}

/// The head of a published version: what kunlun-quote pushes in `MarketEvent::Instruments` and
/// the gateway turns into the market notice `InstrumentsUpdated` (6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentsHead {
    /// Market code (2 A-shares).
    pub market: u8,
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Revision.
    pub rev: u32,
    /// Phase.
    pub phase: InstrumentPhase,
    /// Rows.
    pub rows: u32,
    /// Publication (UTC microseconds).
    pub published_us: i64,
    /// Rows whose limits kunlun computed.
    #[serde(default)]
    pub limit_computed: u32,
    /// Differences found by a confirmation.
    #[serde(default)]
    pub mismatch: u32,
}

impl InstrumentsHead {
    /// Text of the market notice: `instruments day=20261112 rev=2 phase=confirmed rows=5310`.
    pub fn notice_text(&self) -> String {
        format!(
            "instruments day={} rev={} phase={} rows={}",
            self.trading_day, self.rev, self.phase, self.rows
        )
    }

    /// The market notice `InstrumentsUpdated` of this version (about the market, no symbol,
    /// `until_us` the publication time).
    pub fn market_notice(&self) -> MarketNotice {
        MarketNotice {
            market: Market::from_u8(self.market),
            kind: MarketNoticeKind::InstrumentsUpdated.as_u8(),
            state: 0,
            symbol: String::new(),
            until_us: self.published_us,
            text: self.notice_text(),
        }
    }

    /// The head a market notice `InstrumentsUpdated` carries; `None` for another kind or a text
    /// that is not [`InstrumentsHead::notice_text`].
    pub fn from_notice(n: &MarketNotice) -> Option<Self> {
        if n.notice_kind() != Some(MarketNoticeKind::InstrumentsUpdated) {
            return None;
        }
        let mut words = n.text.split_whitespace();
        if words.next() != Some("instruments") {
            return None;
        }
        let fields: BTreeMap<&str, &str> = words.filter_map(|w| w.split_once('=')).collect();
        Some(Self {
            market: Market::encode_selector(n.market),
            trading_day: fields.get("day")?.parse().ok()?,
            rev: fields.get("rev")?.parse().ok()?,
            phase: InstrumentPhase::parse(fields.get("phase")?)?,
            rows: fields.get("rows")?.parse().ok()?,
            published_us: n.until_us,
            limit_computed: 0,
            mismatch: 0,
        })
    }
}

#[derive(Serialize)]
struct DigestRow<'a> {
    symbol: &'a str,
    exchange: u8,
    board: u8,
    name: &'a str,
    status: u8,
    flags: u16,
    prev_close_m: Option<i64>,
    limit_up_m: Option<i64>,
    limit_down_m: Option<i64>,
    limit_source: u8,
    limit_pct: Option<u8>,
    min_qty: u32,
    qty_step: u32,
    list_date: Option<u32>,
}

/// Digest of the rows of a version: the SHA-256 of one JSON line per row in ascending code order
/// (the fields the client wire carries, in [`InstrumentRow`]'s order), as `sha256:` and 64
/// lowercase hex digits. Equal content gives an equal digest whatever the revision.
pub fn rows_digest(rows: &[InstrumentRow]) -> String {
    let mut sorted: Vec<&InstrumentRow> = rows.iter().collect();
    sorted.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    let mut hasher = Sha256::new();
    for r in sorted {
        let line = DigestRow {
            symbol: &r.symbol,
            exchange: r.exchange,
            board: r.board,
            name: &r.name,
            status: r.status,
            flags: r.flags.bits(),
            prev_close_m: r.prev_close_m,
            limit_up_m: r.limit_up_m,
            limit_down_m: r.limit_down_m,
            limit_source: r.limit_source,
            limit_pct: r.limit_pct,
            min_qty: r.min_qty,
            qty_step: r.qty_step,
            list_date: r.list_date,
        };
        hasher.update(serde_json::to_vec(&line).unwrap_or_default());
        hasher.update(b"\n");
    }
    format!("{DIGEST_PREFIX}{}", hex::encode(hasher.finalize()))
}

/// `YYYYMMDD` of a date.
pub fn day_number(d: chrono::NaiveDate) -> u32 {
    use chrono::Datelike;
    u32::try_from(d.year()).unwrap_or(0) * 10_000 + d.month() * 100 + d.day()
}

/// The date of `YYYYMMDD`; `None` for a number that is not a date of the years 1000–9999.
pub fn day_of_number(v: u32) -> Option<chrono::NaiveDate> {
    let (y, m, d) = (v / 10_000, (v / 100) % 100, v % 100);
    if !(1000..=9999).contains(&y) {
        return None;
    }
    chrono::NaiveDate::from_ymd_opt(i32::try_from(y).ok()?, m, d)
}
