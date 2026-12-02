//! Bar pages (`0x22 BarsRequest` → `0xA2 BarsResponse`) and the market-time helpers they need.
//!
//! The gateway answers one page per request; the client asks for the next page with the page's
//! `next_cursor_us` while `has_more` is set, and stops asking to cancel ([`crate::Client::bars`]
//! for one page, [`crate::Client::bars_all`] to read a whole range). Times on the wire are UTC
//! microseconds on whole minutes; [`market_local_to_utc`], [`utc_to_market_local`],
//! [`parse_market_time`] and [`format_market_time`] convert from and to the market's own time
//! (`Asia/Shanghai` for A-shares).
//!
//! A range holds the bars lying wholly inside it: 09:30–10:00 Shanghai gives the bars ending
//! 09:35 … 10:00. Only 5-minute bars (300 s) exist, and only complete ones unless
//! [`BarsRequest::with_forming`] asks for the bar still forming too.
//!
//! Every way of not getting bars is a [`BarsResult`] in [`BarsPage::result`]; a request the
//! gateway rejected instead (for example 4004 from a gateway without bar pages, 2205 before the
//! login answer) ends at once with `unavailable` and the reject code in
//! [`BarsPage::reject_code`].

use chrono::{NaiveDateTime, TimeZone};
use kunlun_common::data_query::BarsResult;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::quote::cna::CNA_BAR_PERIOD_S;
use kunlun_common::wire::client::{BarItem, BarsResponse};

/// Pages [`crate::Client::bars_all`] reads at most when the caller gives no limit of its own
/// (about 100,000 bars with full pages).
pub const DEFAULT_MAX_BAR_PAGES: usize = 200;

/// Times [`crate::Client::bars_all`] asks for the same page again after a `rate_limited` answer.
pub const BARS_RATE_RETRIES: u32 = 20;

/// Wait before asking for a page again after a `rate_limited` answer.
pub const BARS_RATE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// One page of bars to ask for: a symbol, a period, a range and where to continue in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsRequest {
    /// Market (A-shares)
    pub market: Market,
    /// Symbol, for example `600519`
    pub symbol: String,
    /// Bar period in seconds (300)
    pub period_s: u32,
    /// Start of the range (UTC unix microseconds, whole minute)
    pub from_us: i64,
    /// End of the range (UTC unix microseconds, whole minute)
    pub to_us: i64,
    /// Bars ending after this time only (exclusive); 0 from the start of the range
    pub cursor_us: i64,
    /// Bars per page; 0 lets the gateway choose
    pub limit: u16,
    /// Also the last bar while it is still forming
    pub include_forming: bool,
}

impl BarsRequest {
    /// The 5-minute A-share bars of `symbol` lying wholly inside `[from_us, to_us]` (UTC
    /// microseconds on whole minutes), from the start of the range, complete bars only.
    pub fn cna_5m(symbol: impl Into<String>, from_us: i64, to_us: i64) -> Self {
        Self {
            market: Market::CnA,
            symbol: symbol.into(),
            period_s: CNA_BAR_PERIOD_S,
            from_us,
            to_us,
            cursor_us: 0,
            limit: 0,
            include_forming: false,
        }
    }

    /// Like [`BarsRequest::cna_5m`] with the range in Shanghai time, e.g. `"2026-11-02 09:30"`
    /// ([`parse_market_time`]).
    pub fn cna_5m_local(symbol: impl Into<String>, from: &str, to: &str) -> Result<Self, String> {
        Ok(Self::cna_5m(
            symbol,
            parse_market_time(Market::CnA, from)?,
            parse_market_time(Market::CnA, to)?,
        ))
    }

    /// Sets the bar period in seconds (only 300 exists; others are answered `unsupported_period`).
    pub fn with_period(mut self, period_s: u32) -> Self {
        self.period_s = period_s;
        self
    }

    /// Sets the bars per page (0: the gateway's default; larger values are capped).
    pub fn with_limit(mut self, limit: u16) -> Self {
        self.limit = limit;
        self
    }

    /// Continues after `cursor_us` (a page's `next_cursor_us`).
    pub fn with_cursor(mut self, cursor_us: i64) -> Self {
        self.cursor_us = cursor_us;
        self
    }

    /// Also asks for the last bar while it is still forming.
    pub fn with_forming(mut self, include_forming: bool) -> Self {
        self.include_forming = include_forming;
        self
    }
}

/// One page of bars: the answer to one [`BarsRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsPage {
    /// The request's ID
    pub request_id: u32,
    /// [`BarsResult`] code (0 ok); `unavailable` (4) when the request was rejected
    pub result: u8,
    /// Code of the Reject that ended the request, 0 when it was answered
    pub reject_code: u16,
    /// Bars in ascending `bar_end_us`; prices as `Price`s, volume in shares
    pub bars: Vec<BarItem>,
    /// Cursor of the next page: the end of this page's last bar (the request's cursor when empty)
    pub next_cursor_us: i64,
    /// Whether more bars follow in the range
    pub has_more: bool,
}

impl BarsPage {
    pub(crate) fn from_response(r: BarsResponse) -> Self {
        Self {
            request_id: r.request_id,
            result: r.result,
            reject_code: 0,
            bars: r.bars,
            next_cursor_us: r.next_cursor_us,
            has_more: r.has_more,
        }
    }

    pub(crate) fn rejected(request_id: u32, code: u16, cursor_us: i64) -> Self {
        Self {
            request_id,
            result: BarsResult::Unavailable.as_u8(),
            reject_code: code,
            bars: Vec::new(),
            next_cursor_us: cursor_us,
            has_more: false,
        }
    }

    /// Typed form of `result`; `None` for a code this version does not know.
    pub fn bars_result(&self) -> Option<BarsResult> {
        BarsResult::from_u8(self.result)
    }

    /// Whether the page was answered with `ok` (bars, or none in the range).
    pub fn is_ok(&self) -> bool {
        self.result == BarsResult::Ok.as_u8() && self.reject_code == 0
    }
}

/// Why [`crate::Client::bars_all`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarsEnd {
    /// The range was read to its end (`has_more` = 0)
    Complete,
    /// A page was not `ok` (see [`BarsCollection::result`] and [`BarsCollection::reject_code`])
    Failed,
    /// The cancel flag was set
    Cancelled,
    /// `max_pages` pages were read and more follow
    PageLimit,
}

/// Every bar of a range, read page by page by [`crate::Client::bars_all`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsCollection {
    /// The bars of every `ok` page, in ascending `bar_end_us`
    pub bars: Vec<BarItem>,
    /// Pages received (`rate_limited` answers that were asked again not counted)
    pub pages: usize,
    /// Why the reading stopped
    pub end: BarsEnd,
    /// Result code of the last page (0 unless the reading failed)
    pub result: u8,
    /// Reject code of the last page, 0 when none
    pub reject_code: u16,
    /// Where to continue when the reading did not complete
    pub next_cursor_us: i64,
}

impl BarsCollection {
    pub(crate) fn new(cursor_us: i64) -> Self {
        Self {
            bars: Vec::new(),
            pages: 0,
            end: BarsEnd::Complete,
            result: BarsResult::Ok.as_u8(),
            reject_code: 0,
            next_cursor_us: cursor_us,
        }
    }

    /// Typed form of `result`.
    pub fn bars_result(&self) -> Option<BarsResult> {
        BarsResult::from_u8(self.result)
    }
}

fn market_tz(market: Market) -> chrono_tz::Tz {
    MarketParams::default_for(market).tz().unwrap_or(chrono_tz::UTC)
}

/// UTC microseconds of the local time `local` in `market`'s time zone (`Asia/Shanghai` for
/// A-shares); `None` for a local time that does not exist there (a daylight-saving gap). A local
/// time that occurs twice is read as the first.
pub fn market_local_to_utc(market: Market, local: NaiveDateTime) -> Option<i64> {
    market_tz(market)
        .from_local_datetime(&local)
        .earliest()
        .map(|t| t.timestamp_micros())
}

/// The local time in `market`'s time zone of `utc_us` (UTC microseconds); `None` out of range.
pub fn utc_to_market_local(market: Market, utc_us: i64) -> Option<NaiveDateTime> {
    chrono::DateTime::from_timestamp_micros(utc_us).map(|t| t.with_timezone(&market_tz(market)).naive_local())
}

/// UTC microseconds of a local time of `market` written `YYYY-MM-DD HH:MM` (also with `T` instead
/// of the space, or with `:00` seconds). Bar ranges are whole minutes, so other seconds are an
/// error.
pub fn parse_market_time(market: Market, text: &str) -> Result<i64, String> {
    let t = text.trim();
    let local = [
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(t, f).ok())
    .ok_or_else(|| format!("invalid time {text:?}; expected YYYY-MM-DD HH:MM"))?;
    if chrono::Timelike::second(&local) != 0 {
        return Err(format!("invalid time {text:?}; bar ranges are whole minutes"));
    }
    market_local_to_utc(market, local).ok_or_else(|| format!("{text:?} does not exist in the market's time zone"))
}

/// `utc_us` as `YYYY-MM-DD HH:MM` local time of `market` (`-` when out of range).
pub fn format_market_time(market: Market, utc_us: i64) -> String {
    utc_to_market_local(market, utc_us).map_or_else(|| "-".to_string(), |t| t.format("%Y-%m-%d %H:%M").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-02 09:30 Shanghai = 01:30 UTC.
    const OPEN: i64 = 1_793_583_000_000_000;

    #[test]
    fn shanghai_time_converts_both_ways() {
        let local = NaiveDateTime::parse_from_str("2026-11-02 09:30", "%Y-%m-%d %H:%M").unwrap();
        assert_eq!(market_local_to_utc(Market::CnA, local), Some(OPEN));
        assert_eq!(utc_to_market_local(Market::CnA, OPEN), Some(local));
        for text in ["2026-11-02 09:30", "2026-11-02T09:30", " 2026-11-02 09:30:00 "] {
            assert_eq!(parse_market_time(Market::CnA, text), Ok(OPEN), "{text}");
        }
        assert!(parse_market_time(Market::CnA, "2026-11-02 09:30:15")
            .unwrap_err()
            .contains("whole minutes"));
        assert!(parse_market_time(Market::CnA, "09:30")
            .unwrap_err()
            .contains("YYYY-MM-DD HH:MM"));
        assert_eq!(format_market_time(Market::CnA, OPEN + 300_000_000), "2026-11-02 09:35");
        assert_eq!(format_market_time(Market::CnA, i64::MAX), "-");
        // FX keeps New York time with daylight saving: a spring-forward gap has no UTC time.
        let gap = NaiveDateTime::parse_from_str("2026-03-08 02:30", "%Y-%m-%d %H:%M").unwrap();
        assert_eq!(market_local_to_utc(Market::Fx, gap), None);
        let req = BarsRequest::cna_5m_local("600519", "2026-11-02 09:30", "2026-11-02 10:00").unwrap();
        assert_eq!(
            (req.from_us, req.to_us, req.period_s, req.market),
            (OPEN, OPEN + 1_800_000_000, 300, Market::CnA)
        );
        let req = req
            .with_limit(30)
            .with_cursor(OPEN + 300_000_000)
            .with_forming(true)
            .with_period(60);
        assert_eq!(
            (req.limit, req.cursor_us, req.include_forming, req.period_s),
            (30, OPEN + 300_000_000, true, 60)
        );
    }

    #[test]
    fn rejected_requests_are_unavailable_pages() {
        let p = BarsPage::rejected(7, 4004, 99);
        assert_eq!(
            (
                p.request_id,
                p.bars_result(),
                p.reject_code,
                p.next_cursor_us,
                p.has_more
            ),
            (7, Some(BarsResult::Unavailable), 4004, 99, false)
        );
        assert!(!p.is_ok());
        let ok = BarsPage::from_response(BarsResponse {
            request_id: 8,
            result: 0,
            bars: vec![],
            next_cursor_us: 5,
            has_more: true,
        });
        assert!(ok.is_ok());
        assert_eq!(BarsCollection::new(3).next_cursor_us, 3);
    }
}
