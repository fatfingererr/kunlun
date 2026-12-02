//! Rows of the quote store and the writes the writer task takes.
//!
//! | Row | Table | Key | Newer when |
//! |---|---|---|---|
//! | [`SubRow`] | `quote_subscription` | subscriber, market, symbol | `updated_us` is greater |
//! | [`Tombstone`] | `quote_subscription_tombstone` (buffer only) | subscriber, market, symbol | `removed_us` is greater |
//! | [`SubscriberRow`] | `quote_subscriber` | subscriber | `updated_us` is greater |
//! | [`BarRow`] | `quote_cna_bar` | symbol, period, bar end | `rev` is greater |
//! | [`FetchLogRow`] | `quote_fetch_log` | `id` (assigned by the database) | rows are only added |
//! | [`CalendarFetchRow`] | `quote_calendar_fetch` | fetched_us, kind | rows are only added |
//! | [`CalendarRevisionRow`] | `quote_calendar_revision` | market, year, revision, status | rows are only added |
//! | [`CalendarOverrideRow`] | `quote_calendar_override` | id, action | rows are only added |
//!
//! Prices travel as the decimal strings of [`CnaBar`] and are stored as mantissas with one scale
//! per row ([`encode_prices`], [`decode_price`]). Calendar dates are stored as `YYYYMMDD`
//! numbers ([`day_number`]) or JSON arrays of `YYYY-MM-DD` strings ([`encode_dates`]); text
//! columns of the calendar tables are clipped to their column length when written
//! ([`clip_chars`]).

use chrono::{Datelike, NaiveDate};
use kunlun_common::market::trading_calendar::validate::Diff;
use kunlun_common::market::trading_calendar::ymd;
use kunlun_common::market::{format_scaled, parse_scaled};
use kunlun_common::quote::cna::CnaBar;
use kunlun_common::quote::QuoteSymbol;
use serde::Serialize;
use tokio::sync::oneshot;

/// Largest price scale stored (the decimal places of a price string).
pub const MAX_PX_SCALE: u8 = 8;
/// Longest `detail` kept in a fetch-log row (bytes).
pub const MAX_DETAIL_BYTES: usize = 512;
/// Longest URL and `detail` of a calendar row (characters).
pub const MAX_CALENDAR_URL_CHARS: usize = 512;
/// Longest notice title and reason of a calendar row (characters).
pub const MAX_CALENDAR_TEXT_CHARS: usize = 256;
/// Longest actor (`decided_by`, `actor`) of a calendar row (characters).
pub const MAX_CALENDAR_ACTOR_CHARS: usize = 64;

/// One subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubRow {
    /// Subscriber name.
    pub subscriber: String,
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// When it was created (UTC unix microseconds).
    pub created_us: i64,
    /// When the row was written.
    pub updated_us: i64,
}

impl SubRow {
    /// The subscribed symbol.
    pub fn symbol(&self) -> QuoteSymbol {
        QuoteSymbol {
            market: self.market,
            symbol: self.symbol.clone(),
        }
    }
}

/// A subscription removed while the primary was unreachable (kept in the buffer until replayed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    /// Subscriber name.
    pub subscriber: String,
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// When it was removed.
    pub removed_us: i64,
}

/// One subscriber's last session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriberRow {
    /// Subscriber name.
    pub subscriber: String,
    /// Instance of the connected session; `None` while offline.
    pub instance: Option<u64>,
    /// When a session was last seen.
    pub last_seen_us: i64,
    /// When its last `sync` arrived.
    pub last_sync_us: i64,
    /// When the row was written.
    pub updated_us: i64,
}

/// One A-share bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarRow {
    /// Symbol.
    pub symbol: String,
    /// Bar period (seconds).
    pub period_s: u32,
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// The bar with its revision.
    pub bar: CnaBar,
    /// Source name.
    pub source: String,
    /// When the bar was first seen (kept by the stored row once it exists).
    pub first_seen_us: i64,
    /// When this revision was written.
    pub updated_us: i64,
}

/// One request to a data source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchLogRow {
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Source name.
    pub source: String,
    /// When the request started.
    pub started_us: i64,
    /// Duration (milliseconds).
    pub elapsed_ms: u32,
    /// HTTP status; 0 without an HTTP answer.
    pub http_status: u16,
    /// Outcome: `ok`, `unknown`, `empty`, `anomaly`, `blocked`.
    pub outcome: String,
    /// Bars in the answer.
    pub bars_returned: u32,
    /// New bars.
    pub bars_new: u32,
    /// Changed bars.
    pub bars_changed: u32,
    /// Anomaly description.
    pub detail: Option<String>,
}

/// One request of the trading calendar to an exchange site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CalendarFetchRow {
    /// When the request started (UTC unix microseconds).
    pub fetched_us: i64,
    /// What was asked: `sse_list`, `sse_notice`, `szse_month`.
    pub kind: String,
    /// The URL.
    pub url: String,
    /// HTTP status; 0 without an answer.
    pub http_status: u16,
    /// Size of the body.
    pub bytes: u64,
    /// `sha256:<hex>` of the body; empty without one.
    pub content_sha256: String,
    /// `ok`, `unchanged`, `parse_failed`, `http_error`, `timeout`.
    pub outcome: String,
    /// Description.
    pub detail: String,
}

/// One status of one version of a year of the trading calendar. A change of status is a new row
/// of the same `(market, year, revision)`; the row with the latest `decided_us` is the status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarRevisionRow {
    /// Market literal (`cna`).
    pub market: String,
    /// The year.
    pub year: i32,
    /// Version number within the year, from 1.
    pub revision: u32,
    /// `pending`, `applied`, `rejected`, `superseded`.
    pub status: String,
    /// `sse`, `import`, `file`.
    pub source: String,
    /// Page the version was parsed from; empty otherwise.
    pub source_url: String,
    /// Title of that page.
    pub notice_title: String,
    /// Publication date of the notice (`YYYYMMDD`); 0 without one.
    pub notice_date: u32,
    /// `sha256:<hex>` of the content the version was read from.
    pub content_sha256: String,
    /// Weekday holidays of the year, ascending.
    pub holidays: Vec<NaiveDate>,
    /// Weekend closures the notice names (kept for the record).
    pub weekend_closures: Vec<NaiveDate>,
    /// SZSE cross-check: `szse_match`, `szse_mismatch`, `szse_unpublished`, `szse_unavailable`, `skipped`.
    pub cross_check: String,
    /// Dates added to and removed from the version applied when this one was recorded.
    pub diff: Diff,
    /// Source of the version a source upgrade replaced; empty otherwise.
    pub replaced_source: String,
    /// Why the version has this status.
    pub reason: String,
    /// `auto` or the administrator; empty while pending.
    pub decided_by: String,
    /// Calendar version this row produced; 0 when it changed nothing.
    pub calendar_version: u64,
    /// When the version was first recorded.
    pub created_us: i64,
    /// When this status was decided.
    pub decided_us: i64,
}

/// One emergency change of the trading calendar (`create`), or its revocation (`revoke`, same id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarOverrideRow {
    /// Identifier: the creation time of the change (UTC unix microseconds).
    pub id: i64,
    /// `create` or `revoke`.
    pub action: String,
    /// Market literal (`cna`).
    pub market: String,
    /// The day.
    pub day: NaiveDate,
    /// `true` closes the day, `false` reopens a holiday.
    pub closed: bool,
    /// Why.
    pub reason: String,
    /// Who.
    pub actor: String,
    /// Calendar version this row produced; 0 when it changed nothing.
    pub calendar_version: u64,
    /// When this row was written.
    pub at_us: i64,
}

/// One write for the writer task.
#[derive(Debug)]
pub enum WriteOp {
    /// Subscriptions of one subscriber that were added (`upsert`) or removed (`remove`) at
    /// `at_us`.
    Subscriptions {
        /// Subscriber name.
        subscriber: String,
        /// Added or renewed subscriptions.
        upsert: Vec<SubRow>,
        /// Removed symbols.
        remove: Vec<QuoteSymbol>,
        /// Time of the change.
        at_us: i64,
    },
    /// A subscriber's session state.
    Subscriber(SubscriberRow),
    /// New or changed bars.
    Bars(Vec<BarRow>),
    /// One source request.
    FetchLog(FetchLogRow),
    /// One request of the trading calendar to an exchange site.
    CalendarFetch(CalendarFetchRow),
    /// One status of a version of the trading calendar.
    CalendarRevision(Box<CalendarRevisionRow>),
    /// One emergency change of the trading calendar, or its revocation.
    CalendarOverride(CalendarOverrideRow),
    /// Delete fetch-log rows started before `fetch_log_before_us` and, when set, bars that ended
    /// before `bars_before_us`.
    Purge {
        /// Fetch-log cutoff.
        fetch_log_before_us: i64,
        /// Bar cutoff.
        bars_before_us: Option<i64>,
    },
    /// Answered once every earlier write is done.
    Flush(oneshot::Sender<()>),
}

impl WriteOp {
    /// Kind name for counters and logs.
    pub fn kind(&self) -> &'static str {
        match self {
            WriteOp::Subscriptions { .. } => "subscriptions",
            WriteOp::Subscriber(_) => "subscriber",
            WriteOp::Bars(_) => "bars",
            WriteOp::FetchLog(_) => "fetch_log",
            WriteOp::CalendarFetch(_) | WriteOp::CalendarRevision(_) | WriteOp::CalendarOverride(_) => "calendar",
            WriteOp::Purge { .. } => "purge",
            WriteOp::Flush(_) => "flush",
        }
    }
}

/// The four prices of `bar` as mantissas with one shared scale (the largest of the four).
pub fn encode_prices(bar: &CnaBar) -> Result<([i64; 4], u8), String> {
    let parsed = [&bar.open, &bar.high, &bar.low, &bar.close].map(|s| parse_scaled(s));
    let mut out = [(0_i64, 0_u8); 4];
    for (i, p) in parsed.into_iter().enumerate() {
        out[i] = p.map_err(|e| {
            format!(
                "price {:?} of the bar ending {}: {e}",
                [&bar.open, &bar.high, &bar.low, &bar.close][i],
                bar.bar_end_us
            )
        })?;
    }
    let scale = out.iter().map(|(_, s)| *s).max().unwrap_or(0);
    if scale > MAX_PX_SCALE {
        return Err(format!(
            "price scale {scale} of the bar ending {} exceeds {MAX_PX_SCALE}",
            bar.bar_end_us
        ));
    }
    let mut m = [0_i64; 4];
    for (i, (mantissa, s)) in out.into_iter().enumerate() {
        let factor = 10_i64.pow(u32::from(scale - s));
        m[i] = mantissa
            .checked_mul(factor)
            .ok_or_else(|| format!("price of the bar ending {} is out of range", bar.bar_end_us))?;
    }
    Ok((m, scale))
}

/// The decimal string of a stored mantissa.
pub fn decode_price(mantissa: i64, scale: u8) -> String {
    format_scaled(mantissa, scale)
}

/// `detail` shortened to [`MAX_DETAIL_BYTES`] on a character boundary.
pub fn clip_detail(s: &str) -> String {
    if s.len() <= MAX_DETAIL_BYTES {
        return s.to_string();
    }
    let mut end = MAX_DETAIL_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// `s` shortened to `max` characters (the length of a `VARCHAR(max)` column).
pub fn clip_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((end, _)) => s[..end].to_string(),
        None => s.to_string(),
    }
}

/// `YYYYMMDD` of `d`.
pub fn day_number(d: NaiveDate) -> u32 {
    u32::try_from(d.year()).unwrap_or(0) * 10_000 + d.month() * 100 + d.day()
}

/// The date of a `YYYYMMDD` number; `None` for 0 or a date that does not exist.
pub fn day_of_number(n: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(i32::try_from(n / 10_000).ok()?, (n / 100) % 100, n % 100)
}

/// A JSON array of `YYYY-MM-DD` strings.
pub fn encode_dates(dates: &[NaiveDate]) -> String {
    let text: Vec<String> = dates.iter().map(|d| d.format(ymd::FORMAT).to_string()).collect();
    serde_json::to_string(&text).unwrap_or_else(|_| "[]".into())
}

/// The dates of a JSON array of `YYYY-MM-DD` strings.
pub fn decode_dates(text: &str) -> Result<Vec<NaiveDate>, String> {
    let items: Vec<String> = serde_json::from_str(text).map_err(|e| format!("date list {text:?}: {e}"))?;
    items.iter().map(|s| ymd::parse(s)).collect()
}

/// The JSON object `{"added": [...], "removed": [...]}` of `diff`.
pub fn encode_diff(diff: &Diff) -> String {
    serde_json::to_string(diff).unwrap_or_else(|_| r#"{"added":[],"removed":[]}"#.into())
}

/// The [`Diff`] of a stored JSON object.
pub fn decode_diff(text: &str) -> Result<Diff, String> {
    serde_json::from_str(text).map_err(|e| format!("diff {text:?}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(o: &str, h: &str, l: &str, c: &str) -> CnaBar {
        CnaBar {
            bar_end_us: 1,
            open: o.into(),
            high: h.into(),
            low: l.into(),
            close: c.into(),
            volume: 1,
            is_final: true,
            rev: 1,
        }
    }

    #[test]
    fn prices_share_the_largest_scale() {
        assert_eq!(
            encode_prices(&bar("10.05", "10.20", "9.90", "10.00")).unwrap(),
            ([1005, 1020, 990, 1000], 2)
        );
        assert_eq!(
            encode_prices(&bar("10.123", "10.20", "9.9", "10")).unwrap(),
            ([10123, 10200, 9900, 10000], 3)
        );
        assert_eq!(decode_price(1005, 2), "10.05");
        assert_eq!(decode_price(10000, 3), "10.000");
        assert!(encode_prices(&bar("x", "1", "1", "1")).is_err());
        assert!(encode_prices(&bar("1.123456789", "1", "1", "1")).is_err());
    }

    #[test]
    fn details_are_clipped_on_a_character_boundary() {
        assert_eq!(clip_detail("short"), "short");
        let long = "é".repeat(400);
        let clipped = clip_detail(&long);
        assert!(clipped.len() <= MAX_DETAIL_BYTES && clipped.chars().all(|c| c == 'é'));
        assert_eq!(clip_chars("休市安排的通知", 4), "休市安排");
        assert_eq!(clip_chars("short", 256), "short");
    }

    #[test]
    fn calendar_dates_and_diffs_round_trip() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        assert_eq!(day_number(d(2026, 10, 7)), 20261007);
        assert_eq!(day_of_number(20261007), Some(d(2026, 10, 7)));
        assert_eq!(day_of_number(0), None);
        assert_eq!(day_of_number(20260231), None);
        let dates = vec![d(2026, 1, 1), d(2026, 10, 7)];
        assert_eq!(encode_dates(&dates), r#"["2026-01-01","2026-10-07"]"#);
        assert_eq!(decode_dates(&encode_dates(&dates)).unwrap(), dates);
        assert_eq!(decode_dates("[]").unwrap(), vec![]);
        assert!(decode_dates(r#"["2026/01/01"]"#).is_err());
        assert!(decode_dates("{").is_err());
        let diff = Diff {
            added: vec![d(2027, 1, 1)],
            removed: vec![],
        };
        assert_eq!(encode_diff(&diff), r#"{"added":["2027-01-01"],"removed":[]}"#);
        assert_eq!(decode_diff(&encode_diff(&diff)).unwrap(), diff);
        assert!(decode_diff("[]").is_err());
    }
}
