//! Market model: market, exchange, decimal price, market parameters, trading calendar,
//! and symbol-shape classification.
//!
//! kunlun supports two markets:
//!
//! | Market | [`Market`] | FIX 49 | Exchange |
//! |---|---|---|---|
//! | FX | `Fx` | `KUNLUN-FX` | — |
//! | A-shares | `CnA` | `KUNLUN-CNA` | [`Exchange::Sse`] (`XSHG`), [`Exchange::Szse`] (`XSHE`) |
//!
//! The market is a `u8` on the client frame: `0` auto-detect, `1` FX, `2` A-shares. On
//! auto-detect, order decides from the override table, the symbol master, and the result of
//! [`classify_symbol`]; if it cannot be determined the order is rejected rather than
//! falling back to either market.
//!
//! Timezone, day-rollover time, price precision, quantity units, and trading sessions all
//! live in [`MarketParams`] and come from the config file; no timezone is hard-coded in
//! the program.
//!
//! [`trading_calendar`] holds the A-share calendar snapshot served by kunlun-quote, the parsers
//! of the SSE and SZSE holiday sources it is built from, the checks that decide whether a
//! parsed year is applied, and the cache its consumers keep; [`SwappableCalendar`] is the
//! holiday calendar a service replaces at run time when a new snapshot arrives.

pub mod calendar;
pub mod params;
pub mod price;
pub mod symbol;
pub mod trading_calendar;

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[cfg(feature = "timezone")]
pub use calendar::ScheduledSession;
pub use calendar::{
    AlwaysOpen, AlwaysOpenSession, HolidayCalendar, SessionPhase, SwappableCalendar, TradingCalendar, TradingSession,
};
pub use params::{MarketParams, SessionKind, SessionWindow};
pub use price::{format_scaled, parse_scaled, DecimalError, Price, MAX_SCALE};
pub use symbol::{classify_symbol, is_iso4217, SymbolShape};

/// Market.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Market {
    /// Foreign exchange
    Fx,
    /// A-shares (Shanghai and Shenzhen exchanges)
    CnA,
}

impl Market {
    /// All markets.
    pub const ALL: [Market; 2] = [Market::Fx, Market::CnA];

    /// Wire value: 1 FX, 2 A-shares (0 is reserved for "auto-detect").
    pub const fn as_u8(self) -> u8 {
        match self {
            Market::Fx => 1,
            Market::CnA => 2,
        }
    }

    /// Reconstruct from a wire value; 0 and unknown values return `None`.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Market::Fx),
            2 => Some(Market::CnA),
            _ => None,
        }
    }

    /// Decode the market field of a client frame: `0` means auto-detect (`Ok(None)`),
    /// unknown values are an error.
    pub fn decode_selector(v: u8) -> Result<Option<Market>, u8> {
        match v {
            0 => Ok(None),
            other => Market::from_u8(other).map(Some).ok_or(other),
        }
    }

    /// Encode the market field of a client frame: `None` becomes 0.
    pub fn encode_selector(m: Option<Market>) -> u8 {
        m.map_or(0, Market::as_u8)
    }

    /// Config-file literal: `fx`, `cna`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Market::Fx => "fx",
            Market::CnA => "cna",
        }
    }

    /// Parse a config-file literal (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fx" => Some(Market::Fx),
            "cna" => Some(Market::CnA),
            _ => None,
        }
    }

    /// Value of the reporting dialect's Tag 49.
    pub const fn fix_sender_comp_id(self) -> &'static str {
        match self {
            Market::Fx => "KUNLUN-FX",
            Market::CnA => "KUNLUN-CNA",
        }
    }

    /// Reconstruct the market from Tag 49.
    pub fn from_fix_sender_comp_id(s: &str) -> Option<Self> {
        match s {
            "KUNLUN-FX" => Some(Market::Fx),
            "KUNLUN-CNA" => Some(Market::CnA),
            _ => None,
        }
    }

    /// Prefix character of the ExecID (Tag 17): `F` for FX, `A` for A-shares.
    pub const fn exec_id_prefix(self) -> char {
        match self {
            Market::Fx => 'F',
            Market::CnA => 'A',
        }
    }
}

impl fmt::Display for Market {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Market {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Market::parse(s).ok_or_else(|| format!("unknown market: {s:?} (valid values: fx, cna)"))
    }
}

impl Serialize for Market {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Market {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// A-share exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Exchange {
    /// Shanghai Stock Exchange
    Sse,
    /// Shenzhen Stock Exchange
    Szse,
}

impl Exchange {
    /// MIC of the reporting dialect's Tag 207: `XSHG` for SSE, `XSHE` for SZSE.
    pub const fn mic(self) -> &'static str {
        match self {
            Exchange::Sse => "XSHG",
            Exchange::Szse => "XSHE",
        }
    }

    /// Reconstruct from a MIC.
    pub fn from_mic(s: &str) -> Option<Self> {
        match s {
            "XSHG" => Some(Exchange::Sse),
            "XSHE" => Some(Exchange::Szse),
            _ => None,
        }
    }

    /// Config-file literal: `sse`, `szse`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Exchange::Sse => "sse",
            Exchange::Szse => "szse",
        }
    }

    /// Parse a config-file literal or a MIC (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sse" | "xshg" => Some(Exchange::Sse),
            "szse" | "xshe" => Some(Exchange::Szse),
            _ => None,
        }
    }

    /// Owning market (both exchanges currently belong to A-shares).
    pub const fn market(self) -> Market {
        Market::CnA
    }

    /// Determine the exchange from the prefix of a 6-digit symbol; returns `None` for
    /// non-A-share symbols.
    pub fn from_symbol(symbol: &str) -> Option<Self> {
        match classify_symbol(symbol) {
            SymbolShape::CnA(ex) => Some(ex),
            _ => None,
        }
    }
}

impl fmt::Display for Exchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Exchange {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Exchange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Exchange::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown exchange: {s:?} (valid values: sse, szse)")))
    }
}

/// The actual execution venue of an order: the market plus (for A-shares) the exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Venue {
    /// Market
    pub market: Market,
    /// Exchange; `None` for FX
    pub exchange: Option<Exchange>,
}

impl Venue {
    /// FX.
    pub const FX: Venue = Venue {
        market: Market::Fx,
        exchange: None,
    };

    /// A-shares with a specific exchange.
    pub const fn cna(exchange: Exchange) -> Venue {
        Venue {
            market: Market::CnA,
            exchange: Some(exchange),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn market_wire_and_text_forms() {
        for m in Market::ALL {
            assert_eq!(Market::from_u8(m.as_u8()), Some(m));
            assert_eq!(Market::parse(m.as_str()), Some(m));
            assert_eq!(Market::from_fix_sender_comp_id(m.fix_sender_comp_id()), Some(m));
        }
        assert_eq!(Market::decode_selector(0), Ok(None));
        assert_eq!(Market::decode_selector(2), Ok(Some(Market::CnA)));
        assert_eq!(Market::decode_selector(9), Err(9));
        assert_eq!(Market::encode_selector(None), 0);
        assert_eq!(Market::parse("FX"), Some(Market::Fx));
        assert_eq!(Market::Fx.fix_sender_comp_id(), "KUNLUN-FX");
        assert_eq!(Market::CnA.exec_id_prefix(), 'A');
    }

    #[test]
    fn market_serde_uses_lowercase_literal() {
        assert_eq!(serde_json::to_string(&Market::CnA).unwrap(), "\"cna\"");
        assert_eq!(serde_json::from_str::<Market>("\"fx\"").unwrap(), Market::Fx);
        assert!(serde_json::from_str::<Market>("\"equity\"").is_err());
    }

    #[test]
    fn exchange_mic_mapping() {
        assert_eq!(Exchange::Sse.mic(), "XSHG");
        assert_eq!(Exchange::Szse.mic(), "XSHE");
        assert_eq!(Exchange::from_mic("XSHE"), Some(Exchange::Szse));
        assert_eq!(Exchange::parse("XSHG"), Some(Exchange::Sse));
        assert_eq!(Exchange::from_symbol("600519"), Some(Exchange::Sse));
        assert_eq!(Exchange::from_symbol("000001"), Some(Exchange::Szse));
        assert_eq!(Exchange::from_symbol("EURUSD"), None);
        assert_eq!(serde_json::to_string(&Exchange::Szse).unwrap(), "\"szse\"");
    }
}
