//! A-share data sources: the [`CnaBarSource`] interface, the outcome of one fetch, and the
//! normalization every source's bars go through.
//!
//! | Source | Use |
//! |---|---|
//! | `tencent::TencentKline` | Tencent's K-line endpoint over HTTPS, one symbol per request: 5-minute bars that match the exchange's, at most 800 per symbol |
//! | `eastmoney::EastmoneyKline` | Eastmoney's K-line endpoint over HTTPS, one symbol per request: the exchange's own 5-minute bars |
//! | `sina::SinaKline` | Sina's K-line endpoint over HTTPS, one symbol per request: bars built from periodic snapshots (the least accurate) |
//! | [`sse::SseMink`] | The Shanghai Stock Exchange's own 5-minute bars over plain HTTP, Shanghai-listed symbols only: the after-close authority, never in the chain |
//! | [`file::FileBars`] | `{bars_dir}/{symbol}.json`, JSON arrays of bar strings ([`sina::classify`]; development, compose, end-to-end tests) |
//! | [`scripted::ScriptedBars`] | Outcomes queued or computed by a test, with every request recorded |
//!
//! The three vendor adapters (`tencent`, `eastmoney`, `sina`) are compiled only with the cargo
//! feature `cn-vendor-sources` ([`crate::config::VENDOR_FEATURE`]); the [`sina`] module keeps the
//! JSON bar format the `file` source reads and the HTTP helpers every HTTP source shares in
//! every build.
//!
//! A source answers one [`BarFetch`] with a [`FetchOutcome`]: bars in its own price strings
//! with their end time, "unknown symbol", "no bars", or an anomaly the circuit breaker counts.
//! Every source reports volume in **shares** (fund units for ETFs); a source counting in lots of
//! 100 multiplies before it builds a [`RawBar`]. A source that serves a limited number of bars
//! per symbol says so ([`CnaBarSource::max_bars`]); a history request never asks it for more. A
//! source that serves the symbols of one exchange only says so as well
//! ([`CnaBarSource::serves`]); whoever chooses symbols for it asks it for no other one.
//!
//! [`normalize`] turns a raw bar into the contract's [`CnaBar`] the same way for every source:
//!
//! 1. Prices: the source's decimal strings are brought to the instrument's price scale; a price
//!    that would lose digits keeps its own scale and is flagged (`scale_mismatch`).
//! 2. Checks: positive prices with `low <= min(open, close) <= max(open, close) <= high`, and the
//!    end on a bar boundary inside a fetch window (09:35 ... 11:30, 13:05 ... 15:00). A bar that
//!    fails is dropped alone.
//! 3. Completion: `final = server_now >= bar_end + final_settle_s`, where `server_now` is the
//!    source's own clock (the HTTP `Date` header) when it gave one, else the local clock
//!    ([`clock_now`]); the source's clock wins because a local clock may run ahead.
//!
//! Neither the adapters nor [`normalize`] need the running service: a command builds an adapter
//! from `[markets.cna.source]` and the rules from `[markets.cna]` ([`BarRules::of`]).

#[cfg(feature = "cn-vendor-sources")]
pub mod eastmoney;
pub mod file;
pub mod scripted;
pub mod sina;
pub mod sse;
#[cfg(feature = "cn-vendor-sources")]
pub mod tencent;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use kunlun_common::market::{Exchange, MarketParams, Price};
use kunlun_common::quote::cna::{BarPrices, CnaBar};

use super::schedule::{fetch_windows, is_bar_end, FetchWindow};
use crate::config::CnaConfig;

/// Local and source clocks further apart than this (milliseconds) are logged and counted.
pub const CLOCK_SKEW_WARN_MS: i64 = 5_000;

/// One request for the newest bars of a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarFetch {
    /// kunlun symbol (6 digits).
    pub symbol: String,
    /// Exchange of the symbol (decides the source's code prefix).
    pub exchange: Exchange,
    /// Bar period in seconds.
    pub period_s: u32,
    /// Number of newest bars to ask for.
    pub datalen: u32,
    /// Longest time (milliseconds) the request may take.
    pub timeout_ms: u64,
}

/// One bar as a source gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBar {
    /// End of the bar (UTC unix microseconds).
    pub bar_end_us: i64,
    /// Opening price, as the source wrote it.
    pub open: String,
    /// Highest price.
    pub high: String,
    /// Lowest price.
    pub low: String,
    /// Closing price.
    pub close: String,
    /// Traded quantity in shares.
    pub volume: u64,
}

/// Why a fetch counts as a source anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnomalyKind {
    /// An HTTP status other than 200 that is not a blocking status.
    Status(u16),
    /// A body that is neither the expected JSON nor `null`.
    Body,
    /// No answer within the request timeout.
    Timeout,
    /// The connection failed or broke.
    Connect,
    /// A status that suggests the source is blocking this client (403, 429, 456): opens the
    /// breaker at once.
    Blocked(u16),
    /// During a session of a day known to trade, the newest bar lags the schedule by more than
    /// `lag_tolerance_bars` (a source serving stale data).
    Lag,
}

impl AnomalyKind {
    /// Name for logs, counters and the fetch log.
    pub const fn as_str(self) -> &'static str {
        match self {
            AnomalyKind::Status(_) => "status",
            AnomalyKind::Body => "body",
            AnomalyKind::Timeout => "timeout",
            AnomalyKind::Connect => "connect",
            AnomalyKind::Blocked(_) => "blocked",
            AnomalyKind::Lag => "lag",
        }
    }

    /// Whether the request itself failed (transport, HTTP status, blocking, unreadable answer):
    /// such a request goes on to the next source of the chain whose breaker lets it. A lagging
    /// answer is a proper answer with stale data.
    pub const fn is_request_failure(self) -> bool {
        !matches!(self, AnomalyKind::Lag)
    }
}

/// Outcome of one fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    /// Bars, oldest first.
    Bars {
        /// The bars.
        bars: Vec<RawBar>,
        /// HTTP status (200), or 0 for a source without HTTP.
        http_status: u16,
        /// Duration of the request.
        elapsed_ms: u32,
        /// The source's clock at the answer (UTC unix microseconds), when it gave one.
        server_now_us: Option<i64>,
    },
    /// The source does not know the symbol.
    Unknown {
        /// HTTP status.
        http_status: u16,
    },
    /// The source answered without bars.
    Empty {
        /// HTTP status.
        http_status: u16,
    },
    /// The fetch failed in a way the circuit breaker counts.
    Anomaly {
        /// Kind.
        kind: AnomalyKind,
        /// HTTP status, or 0 when there was none.
        http_status: u16,
        /// Description for logs.
        detail: String,
    },
}

impl FetchOutcome {
    /// Outcome name of the fetch log: `ok`, `unknown`, `empty`, `anomaly` or `blocked`.
    pub fn label(&self) -> &'static str {
        match self {
            FetchOutcome::Bars { .. } => "ok",
            FetchOutcome::Unknown { .. } => "unknown",
            FetchOutcome::Empty { .. } => "empty",
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Blocked(_),
                ..
            } => "blocked",
            FetchOutcome::Anomaly { .. } => "anomaly",
        }
    }
}

/// A source of A-share bars.
#[async_trait]
pub trait CnaBarSource: Send + Sync {
    /// Source name (`tencent`, `eastmoney`, `sina`, `sse`, `file`, `scripted`, the name of its
    /// kind); bars and fetch-log rows carry it, and the per-kind settings apply by it.
    fn name(&self) -> &'static str;
    /// Most bars the source serves for one symbol (a larger request is answered with these);
    /// `None` when there is no known limit.
    fn max_bars(&self) -> Option<u32> {
        None
    }
    /// Whether the source serves the symbols of `exchange` (every exchange unless it says
    /// otherwise); a symbol it does not serve is never asked for.
    fn serves(&self, _exchange: Exchange) -> bool {
        true
    }
    /// Fetch the newest bars of one symbol.
    async fn fetch(&self, req: &BarFetch) -> FetchOutcome;
}

/// What [`normalize`] needs to know about the market and the instrument.
#[derive(Debug, Clone)]
pub struct BarRules {
    /// Bar period in seconds.
    pub period_s: u32,
    /// Price scale of the instrument.
    pub price_scale: u8,
    /// Seconds after its end at which a bar counts as complete.
    pub final_settle_s: u32,
    /// Fetch windows of a trading day.
    pub windows: Vec<FetchWindow>,
    /// Market parameters (time zone and rollover).
    pub params: MarketParams,
    /// Parsed time zone of `params`.
    pub tz: Tz,
}

impl BarRules {
    /// The rules of the market `cna` for an instrument of `price_scale`.
    pub fn of(cna: &CnaConfig, price_scale: u8) -> Result<Self, String> {
        let params = cna.market_params();
        let tz = params.tz()?;
        Ok(Self {
            period_s: cna.schedule.bar_period_s,
            price_scale,
            final_settle_s: cna.schedule.final_settle_s,
            windows: fetch_windows(&cna.sessions),
            params,
            tz,
        })
    }
}

/// A bar ready for the bar state: revision 0 until the state numbers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Normalized {
    /// The bar.
    pub bar: CnaBar,
    /// Trading day of the bar (`YYYYMMDD`).
    pub trading_day: u32,
    /// Whether a price kept more decimals than the instrument's scale.
    pub scale_mismatch: bool,
}

/// Why a raw bar was dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BarReject {
    /// A price is not a positive decimal.
    Price(String),
    /// The prices are inconsistent.
    Ohlc(String),
    /// The end is not a bar boundary inside a fetch window.
    Time(String),
}

impl BarReject {
    /// Reason name for counters.
    pub const fn reason(&self) -> &'static str {
        match self {
            BarReject::Price(_) => "price",
            BarReject::Ohlc(_) => "ohlc",
            BarReject::Time(_) => "time",
        }
    }
}

/// A source price at the instrument's `scale`: exact when the digits allow it, else at its own
/// scale with `true` (scale mismatch).
pub fn normalize_price(s: &str, scale: u8) -> Result<(Price, bool), String> {
    let p: Price = s
        .trim()
        .parse()
        .map_err(|e| format!("price {s:?} is not a decimal: {e}"))?;
    if !p.is_positive() {
        return Err(format!("price {s:?} is not positive"));
    }
    match p.normalized().rescale(scale) {
        Some(q) => Ok((q, false)),
        None => Ok((p.normalized(), true)),
    }
}

/// Whether a bar ending at `bar_end_us` is complete at the source's time `server_now_us`.
pub fn is_final(server_now_us: i64, bar_end_us: i64, final_settle_s: u32) -> bool {
    server_now_us >= bar_end_us.saturating_add(i64::from(final_settle_s) * 1_000_000)
}

/// The time completion is judged by: the source's clock when it gave one, else the local clock;
/// with the skew (local minus source, milliseconds) when both are known.
pub fn clock_now(server_now_us: Option<i64>, local_now_us: i64) -> (i64, Option<i64>) {
    match server_now_us {
        Some(s) => (s, Some((local_now_us - s) / 1_000)),
        None => (local_now_us, None),
    }
}

/// Normalize one raw bar (see the module documentation); `now_us` is the time from
/// [`clock_now`].
pub fn normalize(raw: &RawBar, rules: &BarRules, now_us: i64) -> Result<Normalized, BarReject> {
    let mut mismatch = false;
    let mut px = |s: &str| -> Result<Price, BarReject> {
        let (p, m) = normalize_price(s, rules.price_scale).map_err(BarReject::Price)?;
        mismatch |= m;
        Ok(p)
    };
    let prices = BarPrices {
        open: px(&raw.open)?,
        high: px(&raw.high)?,
        low: px(&raw.low)?,
        close: px(&raw.close)?,
    };
    prices.check().map_err(BarReject::Ohlc)?;
    let utc = DateTime::<Utc>::from_timestamp_micros(raw.bar_end_us)
        .ok_or_else(|| BarReject::Time(format!("bar end {} is out of range", raw.bar_end_us)))?;
    let local = utc.with_timezone(&rules.tz).naive_local();
    if raw.bar_end_us % 1_000_000 != 0 || !is_bar_end(&rules.windows, rules.period_s, local.time()) {
        return Err(BarReject::Time(format!(
            "bar end {local} is not a bar boundary inside a session"
        )));
    }
    let day = rules.params.trading_date_at_local(local);
    let trading_day = day
        .format("%Y%m%d")
        .to_string()
        .parse::<u32>()
        .map_err(|e| BarReject::Time(e.to_string()))?;
    let bar = CnaBar {
        bar_end_us: raw.bar_end_us,
        open: prices.open.to_string(),
        high: prices.high.to_string(),
        low: prices.low.to_string(),
        close: prices.close.to_string(),
        volume: raw.volume,
        is_final: is_final(now_us, raw.bar_end_us, rules.final_settle_s),
        rev: 0,
    };
    Ok(Normalized {
        bar,
        trading_day,
        scale_mismatch: mismatch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markets::cna::schedule::fetch_windows;

    /// 2026-11-02 09:40 Shanghai.
    const B0940: i64 = 1_793_583_600_000_000;

    pub(crate) fn rules() -> BarRules {
        let params = MarketParams::cna_default();
        BarRules {
            period_s: 300,
            price_scale: 2,
            final_settle_s: 30,
            windows: fetch_windows(&params.sessions),
            tz: params.tz().unwrap(),
            params,
        }
    }

    fn raw(end: i64, o: &str, h: &str, l: &str, c: &str) -> RawBar {
        RawBar {
            bar_end_us: end,
            open: o.into(),
            high: h.into(),
            low: l.into(),
            close: c.into(),
            volume: 4_839_000,
        }
    }

    #[test]
    fn prices_come_to_the_instrument_scale() {
        assert_eq!(
            normalize_price("1700.000", 2),
            Ok((Price::new(170_000, 2).unwrap(), false))
        );
        assert_eq!(normalize_price("9.98", 2), Ok((Price::new(998, 2).unwrap(), false)));
        assert_eq!(normalize_price("10", 2), Ok((Price::new(1_000, 2).unwrap(), false)));
        assert_eq!(
            normalize_price("4.083", 2),
            Ok((Price::new(4_083, 3).unwrap(), true)),
            "an ETF price keeps its third digit"
        );
        assert!(normalize_price("0.000", 2).is_err());
        assert!(normalize_price("-1.000", 2).is_err());
        assert!(normalize_price("abc", 2).is_err());
    }

    #[test]
    fn completion_follows_the_source_clock() {
        // 09:40 bar: complete from 09:40:30 on the source's clock.
        assert!(!is_final(B0940 + 29_999_999, B0940, 30));
        assert!(is_final(B0940 + 30_000_000, B0940, 30));
        // The local clock ran about 50 s ahead of the source in the recorded answers.
        let server = B0940 + 42_000_000;
        assert_eq!(clock_now(Some(server), server + 49_000_000), (server, Some(49_000)));
        assert_eq!(clock_now(None, server), (server, None));
    }

    #[test]
    fn normalization_checks_prices_and_times() {
        let r = rules();
        let n = normalize(
            &raw(B0940, "10.040", "10.090", "10.030", "10.080"),
            &r,
            B0940 + 42_000_000,
        )
        .unwrap();
        assert_eq!(
            (
                n.bar.open.as_str(),
                n.bar.high.as_str(),
                n.bar.low.as_str(),
                n.bar.close.as_str()
            ),
            ("10.04", "10.09", "10.03", "10.08")
        );
        assert_eq!(
            (n.bar.volume, n.bar.is_final, n.bar.rev, n.trading_day, n.scale_mismatch),
            (4_839_000, true, 0, 20261102, false)
        );
        let forming = normalize(
            &raw(B0940, "10.040", "10.090", "10.040", "10.080"),
            &r,
            B0940 - 200_000_000,
        )
        .unwrap();
        assert!(!forming.bar.is_final);
        let bad = [
            (raw(B0940, "10.040", "10.000", "10.030", "10.080"), "ohlc"),
            (raw(B0940, "x", "10.090", "10.030", "10.080"), "price"),
            (raw(B0940 + 60_000_000, "10.040", "10.090", "10.030", "10.080"), "time"),
            (
                raw(B0940 + 9_000_000_000, "10.040", "10.090", "10.030", "10.080"),
                "time",
            ),
            (raw(B0940 + 1, "10.040", "10.090", "10.030", "10.080"), "time"),
        ];
        for (b, reason) in bad {
            assert_eq!(normalize(&b, &r, B0940).unwrap_err().reason(), reason, "{b:?}");
        }
        assert!(
            normalize(&raw(B0940, "4.083", "4.090", "4.080", "4.085"), &r, B0940)
                .unwrap()
                .scale_mismatch
        );
    }

    #[test]
    fn outcome_labels() {
        assert_eq!(
            FetchOutcome::Bars {
                bars: vec![],
                http_status: 200,
                elapsed_ms: 1,
                server_now_us: None
            }
            .label(),
            "ok"
        );
        assert_eq!(FetchOutcome::Unknown { http_status: 200 }.label(), "unknown");
        assert_eq!(FetchOutcome::Empty { http_status: 200 }.label(), "empty");
        assert_eq!(
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Blocked(456),
                http_status: 456,
                detail: String::new()
            }
            .label(),
            "blocked"
        );
        assert_eq!(
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Timeout,
                http_status: 0,
                detail: String::new()
            }
            .label(),
            "anomaly"
        );
        assert_eq!(AnomalyKind::Status(503).as_str(), "status");
        for k in [
            AnomalyKind::Status(503),
            AnomalyKind::Body,
            AnomalyKind::Timeout,
            AnomalyKind::Connect,
            AnomalyKind::Blocked(456),
        ] {
            assert!(k.is_request_failure(), "{k:?}");
        }
        assert!(!AnomalyKind::Lag.is_request_failure());
    }
}
