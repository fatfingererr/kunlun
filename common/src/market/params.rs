//! Parameters for each market: timezone, day-rollover time, price precision, trading units,
//! trading sessions, and replace (amend) support.
//!
//! All parameters come from the config file (e.g. `[markets.fx]`, `[markets.cna]`);
//! [`MarketParams::fx_default`] and [`MarketParams::cna_default`] are only the defaults used
//! when fields are absent.
//!
//! ```toml
//! [markets.fx]
//! market = "fx"
//! timezone = "America/New_York"
//! day_cutoff = "17:00"
//! price_scale = 5
//! quote_ccy_scales = { JPY = 3 }
//!
//! [markets.cna]
//! market = "cna"
//! timezone = "Asia/Shanghai"
//! day_cutoff = "00:00"
//! price_scale = 2
//! buy_lot_size = 100
//! replace_supported = false
//! sessions = [
//!   { start = "09:15", end = "09:25", kind = "opening_auction" },
//!   { start = "09:30", end = "11:30", kind = "continuous" },
//!   { start = "13:00", end = "14:57", kind = "continuous" },
//!   { start = "14:57", end = "15:00", kind = "closing_auction" },
//! ]
//! ```

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::calendar::SessionPhase;
use super::symbol::classify_symbol;
use super::Market;

/// Kind of a trading session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Opening auction
    OpeningAuction,
    /// Continuous trading
    Continuous,
    /// Closing auction
    ClosingAuction,
}

impl SessionKind {
    /// Corresponding session phase.
    pub const fn phase(self) -> SessionPhase {
        match self {
            SessionKind::OpeningAuction => SessionPhase::OpeningAuction,
            SessionKind::Continuous => SessionPhase::Continuous,
            SessionKind::ClosingAuction => SessionPhase::ClosingAuction,
        }
    }
}

/// Trading session window (market local time, `[start, end)`, never crosses midnight).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionWindow {
    /// Start time (inclusive)
    #[serde(with = "hhmm")]
    pub start: NaiveTime,
    /// End time (exclusive)
    #[serde(with = "hhmm")]
    pub end: NaiveTime,
    /// Session kind
    pub kind: SessionKind,
}

impl SessionWindow {
    /// Whether the given local time falls inside this window.
    pub fn contains(&self, t: NaiveTime) -> bool {
        self.start <= t && t < self.end
    }
}

/// Market parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketParams {
    /// Market
    pub market: Market,
    /// IANA timezone name, e.g. `America/New_York`, `Asia/Shanghai`
    pub timezone: String,
    /// Day-rollover time (local time). `00:00` means the calendar day; any other value means
    /// the next trading day starts at that time
    #[serde(with = "hhmm")]
    pub day_cutoff: NaiveTime,
    /// Default number of price decimal places
    pub price_scale: u8,
    /// Per-quote-currency price precision override (used by FX, e.g. `JPY = 3`)
    #[serde(default)]
    pub quote_ccy_scales: BTreeMap<String, u8>,
    /// Per-symbol price precision override (takes precedence over the quote currency)
    #[serde(default)]
    pub symbol_scales: BTreeMap<String, u8>,
    /// Buy order quantity must be a multiple of this value
    #[serde(default = "one")]
    pub buy_lot_size: u64,
    /// Sell order quantity must be a multiple of this value
    #[serde(default = "one")]
    pub sell_lot_size: u64,
    /// Per-order quantity cap; `None` means no check
    #[serde(default)]
    pub max_order_qty: Option<u64>,
    /// ISO weekdays on which the market trades (1 = Monday ... 7 = Sunday)
    #[serde(default = "weekdays_mon_fri")]
    pub trading_weekdays: Vec<u8>,
    /// Trading session windows; an empty list means continuous trading all day on trading days
    #[serde(default)]
    pub sessions: Vec<SessionWindow>,
    /// Whether order replacement (amend) is supported
    #[serde(default = "yes")]
    pub replace_supported: bool,
}

fn one() -> u64 {
    1
}

fn yes() -> bool {
    true
}

fn weekdays_mon_fri() -> Vec<u8> {
    vec![1, 2, 3, 4, 5]
}

impl MarketParams {
    /// FX defaults: New York 17:00 rollover, 5 decimal places (3 for JPY quotes),
    /// continuous trading all day Monday through Friday.
    pub fn fx_default() -> Self {
        let mut quote_ccy_scales = BTreeMap::new();
        quote_ccy_scales.insert("JPY".to_string(), 3);
        Self {
            market: Market::Fx,
            timezone: "America/New_York".to_string(),
            day_cutoff: NaiveTime::from_hms_opt(17, 0, 0).unwrap_or(NaiveTime::MIN),
            price_scale: 5,
            quote_ccy_scales,
            symbol_scales: BTreeMap::new(),
            buy_lot_size: 1,
            sell_lot_size: 1,
            max_order_qty: None,
            trading_weekdays: weekdays_mon_fri(),
            sessions: Vec::new(),
            replace_supported: true,
        }
    }

    /// A-share defaults: calendar day, 2 decimal places, buy orders in lots of 100 shares,
    /// no replace support; sessions are opening auction, morning/afternoon continuous
    /// trading, and closing auction.
    pub fn cna_default() -> Self {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN);
        Self {
            market: Market::CnA,
            timezone: "Asia/Shanghai".to_string(),
            day_cutoff: NaiveTime::MIN,
            price_scale: 2,
            quote_ccy_scales: BTreeMap::new(),
            symbol_scales: BTreeMap::new(),
            buy_lot_size: 100,
            sell_lot_size: 1,
            max_order_qty: None,
            trading_weekdays: weekdays_mon_fri(),
            sessions: vec![
                SessionWindow {
                    start: t(9, 15),
                    end: t(9, 25),
                    kind: SessionKind::OpeningAuction,
                },
                SessionWindow {
                    start: t(9, 30),
                    end: t(11, 30),
                    kind: SessionKind::Continuous,
                },
                SessionWindow {
                    start: t(13, 0),
                    end: t(14, 57),
                    kind: SessionKind::Continuous,
                },
                SessionWindow {
                    start: t(14, 57),
                    end: t(15, 0),
                    kind: SessionKind::ClosingAuction,
                },
            ],
            replace_supported: false,
        }
    }

    /// Default parameters for the given market.
    pub fn default_for(market: Market) -> Self {
        match market {
            Market::Fx => Self::fx_default(),
            Market::CnA => Self::cna_default(),
        }
    }

    /// Price precision for a symbol: per-symbol override -> quote-currency override (FX) ->
    /// market default.
    pub fn price_scale_for(&self, symbol: &str) -> u8 {
        if let Some(s) = self.symbol_scales.get(symbol) {
            return *s;
        }
        if let Some(quote) = classify_symbol(symbol).quote_currency() {
            if let Some(s) = self.quote_ccy_scales.get(quote) {
                return *s;
            }
        }
        self.price_scale
    }

    /// Whether the quantity complies with the trading units.
    pub fn qty_allowed(&self, side: crate::order_types::Side, qty: u64) -> bool {
        if qty == 0 {
            return false;
        }
        if let Some(max) = self.max_order_qty {
            if qty > max {
                return false;
            }
        }
        let lot = match side {
            crate::order_types::Side::Buy => self.buy_lot_size,
            crate::order_types::Side::Sell => self.sell_lot_size,
        };
        lot <= 1 || qty.is_multiple_of(lot)
    }

    /// Compute the trading date from a local time (pure function; does not consult the
    /// timezone database).
    pub fn trading_date_at_local(&self, local: NaiveDateTime) -> NaiveDate {
        if self.day_cutoff == NaiveTime::MIN || local.time() < self.day_cutoff {
            local.date()
        } else {
            local.date().succ_opt().unwrap_or(local.date())
        }
    }

    /// Whether the date falls on a trading weekday.
    pub fn is_trading_weekday(&self, date: NaiveDate) -> bool {
        let iso = date.weekday().number_from_monday() as u8;
        self.trading_weekdays.contains(&iso)
    }

    /// Determine the session phase from a local time (considers only the weekday and the
    /// session table, not holidays; holidays are handled by [`super::TradingCalendar`]).
    pub fn session_phase_at_local(&self, local: NaiveDateTime) -> SessionPhase {
        if !self.is_trading_weekday(self.trading_date_at_local(local)) {
            return SessionPhase::Closed;
        }
        if self.sessions.is_empty() {
            return SessionPhase::Continuous;
        }
        self.sessions
            .iter()
            .find(|w| w.contains(local.time()))
            .map_or(SessionPhase::Closed, |w| w.kind.phase())
    }

    /// Parses the configured time zone.
    #[cfg(feature = "timezone")]
    pub fn tz(&self) -> Result<chrono_tz::Tz, String> {
        self.timezone
            .parse::<chrono_tz::Tz>()
            .map_err(|e| format!("cannot parse time zone {:?}: {e}", self.timezone))
    }

    /// Local time corresponding to a UTC instant.
    #[cfg(feature = "timezone")]
    pub fn local_time(&self, now: chrono::DateTime<chrono::Utc>) -> Result<NaiveDateTime, String> {
        Ok(now.with_timezone(&self.tz()?).naive_local())
    }

    /// Trading date corresponding to a UTC instant.
    #[cfg(feature = "timezone")]
    pub fn trading_date(&self, now: chrono::DateTime<chrono::Utc>) -> Result<NaiveDate, String> {
        Ok(self.trading_date_at_local(self.local_time(now)?))
    }

    /// Trading session status at a UTC instant, excluding holidays.
    #[cfg(feature = "timezone")]
    pub fn session_phase(&self, now: chrono::DateTime<chrono::Utc>) -> Result<SessionPhase, String> {
        Ok(self.session_phase_at_local(self.local_time(now)?))
    }

    /// Validates configuration consistency.
    pub fn validate(&self) -> Result<(), String> {
        if self.price_scale > super::MAX_SCALE {
            return Err(format!(
                "price_scale {} exceeds the maximum {}",
                self.price_scale,
                super::MAX_SCALE
            ));
        }
        if self.buy_lot_size == 0 || self.sell_lot_size == 0 {
            return Err("trading lot size must be greater than zero".to_string());
        }
        if let Some(bad) = self.trading_weekdays.iter().find(|d| !(1..=7).contains(*d)) {
            return Err(format!("trading_weekdays contains invalid weekday {bad}"));
        }
        if let Some(w) = self.sessions.iter().find(|w| w.start >= w.end) {
            return Err(format!("session {}-{} must start before it ends", w.start, w.end));
        }
        #[cfg(feature = "timezone")]
        self.tz()?;
        Ok(())
    }
}

/// Serde conversion between `HH:MM` or `HH:MM:SS` strings and `NaiveTime`.
pub mod hhmm {
    use super::*;

    /// Serializes as `HH:MM:SS`.
    pub fn serialize<S: Serializer>(t: &NaiveTime, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&t.format("%H:%M:%S"))
    }

    /// Deserializes `HH:MM` or `HH:MM:SS`.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveTime, D::Error> {
        let s = String::deserialize(d)?;
        parse(&s).map_err(serde::de::Error::custom)
    }

    /// Parses `HH:MM` or `HH:MM:SS`.
    pub fn parse(s: &str) -> Result<NaiveTime, String> {
        let s = s.trim();
        NaiveTime::parse_from_str(s, "%H:%M:%S")
            .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M"))
            .map_err(|e| format!("invalid time {s:?} (expected HH:MM or HH:MM:SS): {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_types::Side;

    fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    #[test]
    fn fx_rolls_over_at_cutoff() {
        let p = MarketParams::fx_default();
        // 2026-01-05 is a Monday.
        assert_eq!(
            p.trading_date_at_local(dt(2026, 1, 5, 16, 59)),
            NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()
        );
        assert_eq!(
            p.trading_date_at_local(dt(2026, 1, 5, 17, 0)),
            NaiveDate::from_ymd_opt(2026, 1, 6).unwrap()
        );
        // After Friday 17:00 the derived trading date is Saturday (closed);
        // after Sunday 17:00 it is Monday (open).
        assert_eq!(p.session_phase_at_local(dt(2026, 1, 9, 18, 0)), SessionPhase::Closed);
        assert_eq!(
            p.session_phase_at_local(dt(2026, 1, 11, 18, 0)),
            SessionPhase::Continuous
        );
    }

    #[test]
    fn cna_sessions() {
        let p = MarketParams::cna_default();
        assert_eq!(
            p.trading_date_at_local(dt(2026, 1, 5, 23, 59)),
            NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()
        );
        assert_eq!(
            p.session_phase_at_local(dt(2026, 1, 5, 9, 20)),
            SessionPhase::OpeningAuction
        );
        assert_eq!(p.session_phase_at_local(dt(2026, 1, 5, 9, 27)), SessionPhase::Closed);
        assert_eq!(
            p.session_phase_at_local(dt(2026, 1, 5, 10, 0)),
            SessionPhase::Continuous
        );
        assert_eq!(p.session_phase_at_local(dt(2026, 1, 5, 12, 0)), SessionPhase::Closed);
        assert_eq!(
            p.session_phase_at_local(dt(2026, 1, 5, 14, 58)),
            SessionPhase::ClosingAuction
        );
        assert_eq!(p.session_phase_at_local(dt(2026, 1, 5, 15, 0)), SessionPhase::Closed);
        assert_eq!(p.session_phase_at_local(dt(2026, 1, 10, 10, 0)), SessionPhase::Closed);
    }

    #[test]
    fn price_scale_overrides() {
        let mut p = MarketParams::fx_default();
        assert_eq!(p.price_scale_for("EURUSD"), 5);
        assert_eq!(p.price_scale_for("USDJPY"), 3);
        p.symbol_scales.insert("XAUUSD".into(), 2);
        assert_eq!(p.price_scale_for("XAUUSD"), 2);
        assert_eq!(MarketParams::cna_default().price_scale_for("600519"), 2);
    }

    #[test]
    fn lot_rules() {
        let p = MarketParams::cna_default();
        assert!(p.qty_allowed(Side::Buy, 100));
        assert!(!p.qty_allowed(Side::Buy, 150));
        assert!(p.qty_allowed(Side::Sell, 150));
        assert!(!p.qty_allowed(Side::Sell, 0));
        let mut fx = MarketParams::fx_default();
        fx.max_order_qty = Some(1_000_000);
        assert!(fx.qty_allowed(Side::Buy, 1_000_000));
        assert!(!fx.qty_allowed(Side::Buy, 1_000_001));
    }

    #[test]
    fn toml_round_trip_and_validation() {
        let text = r#"
            market = "cna"
            timezone = "Asia/Shanghai"
            day_cutoff = "00:00"
            price_scale = 2
            buy_lot_size = 100
            replace_supported = false
            sessions = [ { start = "09:30", end = "11:30", kind = "continuous" } ]
        "#;
        let p: MarketParams = toml::from_str(text).unwrap();
        assert_eq!(p.market, Market::CnA);
        assert_eq!(p.sessions.len(), 1);
        assert_eq!(p.trading_weekdays, vec![1, 2, 3, 4, 5]);
        assert!(p.validate().is_ok());
        let back: MarketParams = toml::from_str(&toml::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);

        let mut bad = p.clone();
        bad.sessions[0].end = bad.sessions[0].start;
        assert!(bad.validate().is_err());
        assert!(hhmm::parse("25:00").is_err());
    }

    #[cfg(feature = "timezone")]
    #[test]
    fn timezone_conversion() {
        use chrono::TimeZone;
        let p = MarketParams::cna_default();
        // 01:30 UTC is 09:30 in Shanghai.
        let now = chrono::Utc.with_ymd_and_hms(2026, 1, 5, 1, 30, 0).unwrap();
        assert_eq!(p.session_phase(now).unwrap(), SessionPhase::Continuous);
        assert_eq!(
            p.trading_date(now).unwrap(),
            NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()
        );
        let mut bad = p.clone();
        bad.timezone = "Nowhere/City".into();
        assert!(bad.validate().is_err());
    }
}
