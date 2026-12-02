//! A-share bars (market 2): the bar contract of the quote service, independent of the data source.
//!
//! The quote service polls an A-share data source for 5-minute bars and pushes every new or
//! changed bar to its subscribers as one [`CnaBarUpdate`] per symbol and fetch (inside a
//! [`super::sub::MarketEvent::Cna`]).
//!
//! ```json
//! { "market": "cna", "symbol": "600519", "period_s": 300, "trading_day": 20261102,
//!   "bars": [ { "bar_end_us": 1793583300000000, "open": "1699.00", "high": "1701.50",
//!               "low": "1696.00", "close": "1697.20", "volume": 300, "final": true, "rev": 1 } ],
//!   "fetched_us": 1793583331000000, "source": "sina", "fresh_until_us": 1793583630000000 }
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `bar_end_us` | End of the bar (UTC unix microseconds); the bar covers `(bar_end - period, bar_end]` |
//! | `open`, `high`, `low`, `close` | Positive decimal strings at the instrument's price scale |
//! | `volume` | Traded quantity in **shares** (fund units for ETFs) over every price of the bar; a source that counts in lots of 100 is multiplied by 100 before it reaches this contract |
//! | `final` | `true` once the bar is complete; a forming bar is pushed with `false` and again, with a higher `rev`, as it changes and completes |
//! | `rev` | Revision of the bar's content, from 1, raised by one on every change (a bar corrected after it was final also gets a new revision) |
//!
//! A subscriber processes bars idempotently by `(symbol, bar_end_us, rev)`: a revision not newer
//! than one already seen is ignored.
//!
//! Bar checks shared by every source ([`CnaBar::validate`]): positive prices with
//! `low <= min(open, close) <= max(open, close) <= high`, `rev >= 1`, and `bar_end_us` on the bar
//! period's grid. Which grid points are inside the trading sessions is the producer's concern
//! (it knows the session table).

use serde::{Deserialize, Serialize};

use super::{check_day, check_text, quote_price, QuoteSnapshot, QuoteStatus, MAX_SYMBOL_CHARS};
use crate::market::Price;

/// Market code of A-shares on the quote contracts.
pub const CNA_MARKET: u8 = 2;
/// Period (seconds) of the bars the quote service serves for A-shares.
pub const CNA_BAR_PERIOD_S: u32 = 300;
/// Maximum length (characters) of a source name.
pub const MAX_SOURCE_CHARS: usize = 16;

/// One A-share bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CnaBar {
    /// End of the bar (UTC unix microseconds).
    pub bar_end_us: i64,
    /// Opening price.
    pub open: String,
    /// Highest price.
    pub high: String,
    /// Lowest price.
    pub low: String,
    /// Closing (latest, while forming) price.
    pub close: String,
    /// Traded quantity in shares (fund units for ETFs).
    pub volume: u64,
    /// Whether the bar is complete.
    #[serde(rename = "final")]
    pub is_final: bool,
    /// Revision of the bar's content, from 1.
    pub rev: u32,
}

/// The four prices of a bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarPrices {
    /// Opening price.
    pub open: Price,
    /// Highest price.
    pub high: Price,
    /// Lowest price.
    pub low: Price,
    /// Closing price.
    pub close: Price,
}

impl BarPrices {
    /// Check `low <= min(open, close) <= max(open, close) <= high` with every price positive.
    pub fn check(&self) -> Result<(), String> {
        for (field, p) in [
            ("open", self.open),
            ("high", self.high),
            ("low", self.low),
            ("close", self.close),
        ] {
            if !p.is_positive() {
                return Err(format!("{field} {p} is not positive"));
            }
        }
        let (lo, hi) = if self.open.cmp_value(&self.close).is_le() {
            (self.open, self.close)
        } else {
            (self.close, self.open)
        };
        if self.low.cmp_value(&lo).is_gt() || hi.cmp_value(&self.high).is_gt() {
            return Err(format!(
                "prices are inconsistent: low {} open {} close {} high {} (need low <= open, close <= high)",
                self.low, self.open, self.close, self.high
            ));
        }
        Ok(())
    }
}

impl CnaBar {
    /// The four prices; `Err` names the first one that is not a positive decimal.
    pub fn prices(&self) -> Result<BarPrices, String> {
        let px = |field: &str, s: &str| {
            quote_price(s).ok_or_else(|| format!("{field} {s:?} is not a positive decimal price"))
        };
        Ok(BarPrices {
            open: px("open", &self.open)?,
            high: px("high", &self.high)?,
            low: px("low", &self.low)?,
            close: px("close", &self.close)?,
        })
    }

    /// Start of the bar for a period of `period_s` seconds.
    pub fn bar_start_us(&self, period_s: u32) -> i64 {
        self.bar_end_us.saturating_sub(period_us(period_s))
    }

    /// Check the bar rules for a period of `period_s` seconds: prices, `rev >= 1`, and the end on
    /// the period's grid.
    pub fn validate(&self, period_s: u32) -> Result<(), String> {
        self.prices()?.check()?;
        if self.rev == 0 {
            return Err("rev must be at least 1".into());
        }
        if !on_grid(self.bar_end_us, period_s) {
            return Err(format!(
                "bar_end_us {} is not on the {period_s} s grid",
                self.bar_end_us
            ));
        }
        Ok(())
    }
}

/// New or changed bars of one symbol from one fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CnaBarUpdate {
    /// kunlun symbol (6 digits, without any source prefix).
    pub symbol: String,
    /// Bar period in seconds.
    pub period_s: u32,
    /// Trading day (`YYYYMMDD`) of the newest bar.
    pub trading_day: u32,
    /// Bars in ascending `bar_end_us`.
    pub bars: Vec<CnaBar>,
    /// When the source answered (UTC unix microseconds).
    pub fetched_us: i64,
    /// Data source name (`sina`, `file`, `scripted`).
    pub source: String,
    /// Time until which the service vouches for the symbol's price (see
    /// [`QuoteSnapshot::fresh_until_us`]).
    pub fresh_until_us: i64,
}

impl CnaBarUpdate {
    /// Check the update rules: symbol, period, trading day, source name, non-negative times,
    /// and bars valid and strictly ascending.
    pub fn validate(&self) -> Result<(), String> {
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        if self.period_s == 0 {
            return Err("period_s must be greater than zero".into());
        }
        check_day("trading_day", self.trading_day)?;
        check_text("source", &self.source, MAX_SOURCE_CHARS)?;
        if self.fetched_us < 0 || self.fresh_until_us < 0 {
            return Err("fetched_us and fresh_until_us must not be negative".into());
        }
        let mut last = i64::MIN;
        for b in &self.bars {
            b.validate(self.period_s)
                .map_err(|e| format!("bar {}: {e}", b.bar_end_us))?;
            if b.bar_end_us <= last {
                return Err(format!(
                    "bars are not in ascending bar_end_us order at {}",
                    b.bar_end_us
                ));
            }
            last = b.bar_end_us;
        }
        Ok(())
    }

    /// The newest bar.
    pub fn latest(&self) -> Option<&CnaBar> {
        self.bars.last()
    }

    /// The quote of the newest bar in the shape of a `0x14` snapshot: `last` and `ts_us` from the
    /// bar, the bar fields, `fresh_until_us`, status `normal`. `prev_close` is the caller's;
    /// `close` stays empty (the caller sets it for the final bar of the trading day, which its
    /// session table identifies).
    pub fn to_snapshot(&self, prev_close: Option<String>) -> Option<QuoteSnapshot> {
        let bar = self.latest()?;
        Some(QuoteSnapshot {
            market: CNA_MARKET,
            symbol: self.symbol.clone(),
            trading_day: self.trading_day,
            last: Some(bar.close.clone()),
            prev_close,
            ts_us: bar.bar_end_us,
            status: QuoteStatus::Normal,
            fresh_until_us: Some(self.fresh_until_us),
            bar_end_us: Some(bar.bar_end_us),
            period_s: Some(self.period_s),
            bar_final: Some(bar.is_final),
            ..QuoteSnapshot::default()
        })
    }
}

/// A period in microseconds.
pub const fn period_us(period_s: u32) -> i64 {
    (period_s as i64) * 1_000_000
}

/// Whether `t_us` lies on the grid of `period_s`-second bars (UTC; the Shanghai offset is a whole
/// number of hours, so the local grid is the same).
pub fn on_grid(t_us: i64, period_s: u32) -> bool {
    period_s > 0 && t_us.rem_euclid(period_us(period_s)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-02 09:50:00 Shanghai = 01:50:00 UTC.
    const B2_END: i64 = 1_793_584_200_000_000;

    fn bar(end: i64, o: &str, h: &str, l: &str, c: &str, volume: u64) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: o.into(),
            high: h.into(),
            low: l.into(),
            close: c.into(),
            volume,
            is_final: true,
            rev: 1,
        }
    }

    #[test]
    fn grid_and_period() {
        assert!(on_grid(B2_END, 300));
        assert!(!on_grid(B2_END + 1, 300));
        assert!(!on_grid(B2_END, 0));
        assert_eq!(period_us(300), 300_000_000);
        assert_eq!(
            bar(B2_END, "1", "1", "1", "1", 0).bar_start_us(300),
            B2_END - 300_000_000
        );
    }

    #[test]
    fn bar_checks() {
        let b = bar(B2_END, "1699.00", "1701.50", "1696.00", "1697.20", 300);
        b.validate(300).unwrap();
        let p = b.prices().unwrap();
        assert_eq!(p.low.to_string(), "1696.00");
        let bad = [
            bar(B2_END, "1699.00", "1698.00", "1696.00", "1697.20", 1),
            bar(B2_END, "1699.00", "1701.50", "1697.50", "1697.20", 1),
            bar(B2_END, "0", "1701.50", "1696.00", "1697.20", 1),
            bar(B2_END, "x", "1701.50", "1696.00", "1697.20", 1),
            bar(B2_END + 60_000_000, "1699.00", "1701.50", "1696.00", "1697.20", 1),
            CnaBar { rev: 0, ..b.clone() },
        ];
        for x in bad {
            assert!(x.validate(300).is_err(), "{x:?}");
        }
        // Prices of different scales compare by value.
        bar(B2_END, "9.98", "10.050", "9.930", "10.05", 9_549_390)
            .validate(300)
            .unwrap();
    }

    #[test]
    fn update_json_and_rules() {
        let u = CnaBarUpdate {
            symbol: "600519".into(),
            period_s: 300,
            trading_day: 20261102,
            bars: vec![
                bar(B2_END - 300_000_000, "1702.00", "1705.00", "1698.50", "1699.00", 900),
                CnaBar {
                    is_final: false,
                    rev: 2,
                    ..bar(B2_END, "1699.00", "1701.50", "1696.00", "1697.20", 300)
                },
            ],
            fetched_us: B2_END + 31_000_000,
            source: "sina".into(),
            fresh_until_us: B2_END + 330_000_000,
        };
        u.validate().unwrap();
        let text = serde_json::to_string(&u).unwrap();
        assert!(text.contains(r#""volume":300,"final":false,"rev":2"#), "{text}");
        assert_eq!(serde_json::from_str::<CnaBarUpdate>(&text).unwrap(), u);
        let snap = u.to_snapshot(Some("1700.00".into())).unwrap();
        snap.validate().unwrap();
        assert_eq!(
            (
                snap.last.as_deref(),
                snap.ts_us,
                snap.bar_end_us,
                snap.period_s,
                snap.bar_final,
                snap.fresh_until_us,
                snap.close.as_deref()
            ),
            (
                Some("1697.20"),
                B2_END,
                Some(B2_END),
                Some(300),
                Some(false),
                Some(B2_END + 330_000_000),
                None
            )
        );
        let mut unordered = u.clone();
        unordered.bars.reverse();
        assert!(unordered.validate().is_err());
        assert!(CnaBarUpdate {
            source: String::new(),
            ..u.clone()
        }
        .validate()
        .is_err());
        assert!(CnaBarUpdate {
            period_s: 0,
            ..u.clone()
        }
        .validate()
        .is_err());
        assert!(CnaBarUpdate { bars: vec![], ..u }.to_snapshot(None).is_none());
    }
}
