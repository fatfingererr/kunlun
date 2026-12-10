//! Instrument master queries: the `cna_instrument_days` and `cna_instruments` kinds of
//! [`super::DataQuery`], with which the gateway (K23, for client message `0x23`) and
//! kunlun-system (K12, for `instrument.days` and `instrument.list`) read the A-share instrument
//! master kunlun-quote keeps in its database ([`crate::instrument`]).
//!
//! | `kind` | Query | Answer |
//! |---|---|---|
//! | `cna_instrument_days` | [`InstrumentDaysQuery`] | [`InstrumentDays`]: the newest day's state (`latest_day`, `latest_status`) and the stored days, newest first |
//! | `cna_instruments` | [`InstrumentsQuery`]: a day (0 = the newest ready one), the revision the reader holds (0 = any), cursor, limit, byte budget | [`InstrumentsPage`]: the rows of the day's current revision in ascending code order |
//!
//! ```json
//! { "kind": "cna_instrument_days", "request_id": 7 }
//! { "request_id": 7, "result": "ok", "latest_day": 20261112, "latest_status": "ready",
//!   "days": [ { "trading_day": 20261112, "status": "ready", "rev": 2, "phase": "confirmed", "rows": 5310,
//!               "board_counts": { "sse_main": 1700, "star": 600, "szse_main": 1500, "chinext": 1510 },
//!               "digest": "sha256:…", "source": "eastmoney", "limit_computed": 0, "mismatch": 3,
//!               "name_outside_gb2312": 0, "attempts": 1, "last_error": null,
//!               "started_us": 1794441600000000, "published_us": 1794446400000000, "updated_us": 1794446400000000 } ] }
//!
//! { "kind": "cna_instruments", "request_id": 8, "trading_day": 0, "rev": 0, "cursor": "", "limit": 1000, "max_bytes": 49152 }
//! { "request_id": 8, "result": "ok", "trading_day": 20261112, "rev": 2, "phase": "confirmed", "total": 5310,
//!   "px_scale": 2, "published_us": 1794446400000000, "latest_day": 20261112, "latest_status": "ready",
//!   "rows": [ { "symbol": "000001", "exchange": 2, "board": 3, "name": "平安银行", "status": 1, "flags": 0,
//!               "prev_close_m": 1171, "limit_up_m": 1288, "limit_down_m": 1054, "limit_source": 2,
//!               "limit_pct": 10, "min_qty": 100, "qty_step": 100, "list_date": 19910403,
//!               "total_shares": 19405918198, "float_shares": 19405684991, "industry": "银行·股份制银行" } ],
//!   "next_cursor": "000001", "has_more": true }
//! ```
//!
//! # Days
//!
//! `latest_day` and `latest_status` are the header with the largest trading day: kunlun-quote
//! writes the header of a new day at the market's day start (`pending` or `non_trading`), so a
//! reader that knows today's date (Shanghai) tells "today is ready", "still fetching",
//! "given up" and "no trading today" apart without knowing the time zone of the data service.
//! A store without any header answers `latest_day` 0 and no `latest_status`.
//!
//! # Pages
//!
//! The data service reads the header of the asked day first (`trading_day` 0: the newest day
//! with `status` ready) and then the rows of its revision: keyset paging by code after `cursor`
//! (exclusive; empty for the first page), `limit` rows (0 = [`INSTRUMENTS_DEFAULT_LIMIT`], at most
//! the service's maximum and [`INSTRUMENTS_MAX_LIMIT`]) and, with `max_bytes` set, no more client
//! wire bytes than that ([`InstrumentRow::wire_len`]); one row more than the page holds sets
//! `has_more`, and `next_cursor` is the last code of the page.
//!
//! | `result` | Meaning |
//! |---|---|
//! | `ok` | The page (empty for a day without rows) |
//! | `unavailable` | The data service has no readable instrument store (not configured, database down, schema too old) or no link to it; `detail` says why |
//! | `not_found` | No ready day: the asked day is not stored or not ready, or none is ready yet |
//! | `changed` | `rev` is set and the day's current revision is another one: start again from the first page |
//! | `invalid` | A malformed cursor or day |
//! | `rate_limited` | The gateway refused the page (too many per second); never sent by the data service |
//!
//! The same codes travel on the client wire (`InstrumentsResponse.result`).

use serde::{Deserialize, Serialize};

use crate::instrument::{day_of_number, DayStatus, InstrumentDay, InstrumentPhase, InstrumentRow, CNA_PX_SCALE};
use crate::wire::codec::validate_symbol;

use super::DataQueryError;

/// Rows per page when the query leaves `limit` at 0.
pub const INSTRUMENTS_DEFAULT_LIMIT: u32 = 1_000;
/// Most rows per page.
pub const INSTRUMENTS_MAX_LIMIT: u32 = 2_000;
/// Byte budget of the rows of one client page (`0xA4`), which the gateway sends as `max_bytes`.
pub const INSTRUMENTS_MAX_PAGE_BYTES: u32 = 48 * 1024;

/// Outcome of an instrument query; the same codes travel on the client wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum InstrumentsResult {
    /// The answer (a page may be empty).
    Ok = 0,
    /// No readable instrument store, or no link to it.
    Unavailable = 1,
    /// No ready day matches.
    NotFound = 2,
    /// The day's revision is not the one asked for.
    Changed = 3,
    /// A malformed cursor or day.
    Invalid = 4,
    /// Too many pages of the session per second.
    RateLimited = 5,
}

impl InstrumentsResult {
    /// Every result, in code order.
    pub const ALL: [InstrumentsResult; 6] = [
        InstrumentsResult::Ok,
        InstrumentsResult::Unavailable,
        InstrumentsResult::NotFound,
        InstrumentsResult::Changed,
        InstrumentsResult::Invalid,
        InstrumentsResult::RateLimited,
    ];

    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Name used in JSON, logs and metrics.
    pub const fn as_str(self) -> &'static str {
        match self {
            InstrumentsResult::Ok => "ok",
            InstrumentsResult::Unavailable => "unavailable",
            InstrumentsResult::NotFound => "not_found",
            InstrumentsResult::Changed => "changed",
            InstrumentsResult::Invalid => "invalid",
            InstrumentsResult::RateLimited => "rate_limited",
        }
    }

    /// Result of a wire code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => InstrumentsResult::Ok,
            1 => InstrumentsResult::Unavailable,
            2 => InstrumentsResult::NotFound,
            3 => InstrumentsResult::Changed,
            4 => InstrumentsResult::Invalid,
            5 => InstrumentsResult::RateLimited,
            _ => {
                return None;
            }
        })
    }
}

/// The days of the instrument master.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentDaysQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
}

/// The answer to an [`InstrumentDaysQuery`] (reply bytes, no kind byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentDays {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome (`ok` or `unavailable`).
    pub result: InstrumentsResult,
    /// The largest stored trading day; 0 when none.
    #[serde(default)]
    pub latest_day: u32,
    /// The state of `latest_day`.
    #[serde(default)]
    pub latest_status: Option<DayStatus>,
    /// Stored days, newest first.
    #[serde(default)]
    pub days: Vec<InstrumentDay>,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl InstrumentDays {
    /// The answer of `days` (newest first).
    pub fn ok(request_id: u64, days: Vec<InstrumentDay>) -> Self {
        let latest = days.iter().max_by_key(|d| d.trading_day);
        Self {
            request_id,
            result: InstrumentsResult::Ok,
            latest_day: latest.map_or(0, |d| d.trading_day),
            latest_status: latest.map(|d| d.status),
            days,
            detail: String::new(),
        }
    }

    /// An answer without days.
    pub fn empty(request_id: u64, result: InstrumentsResult, detail: impl Into<String>) -> Self {
        Self {
            request_id,
            result,
            latest_day: 0,
            latest_status: None,
            days: Vec::new(),
            detail: detail.into(),
        }
    }

    /// The newest day with `status` ready.
    pub fn latest_ready(&self) -> Option<&InstrumentDay> {
        self.days
            .iter()
            .filter(|d| d.status == DayStatus::Ready)
            .max_by_key(|d| d.trading_day)
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DataQueryError> {
        if bytes.is_empty() {
            return Err(DataQueryError::Empty);
        }
        serde_json::from_slice(bytes).map_err(|e| DataQueryError::Json(e.to_string()))
    }
}

/// One page of the rows of one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentsQuery {
    /// Chosen by the sender and echoed in the page.
    pub request_id: u64,
    /// Trading day (`YYYYMMDD`); 0 for the newest ready day.
    #[serde(default)]
    pub trading_day: u32,
    /// The revision the reader pages; 0 for any (the first page).
    #[serde(default)]
    pub rev: u32,
    /// Rows after this code (exclusive); empty for the first page.
    #[serde(default)]
    pub cursor: String,
    /// Rows per page; 0 means [`INSTRUMENTS_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u32,
    /// Client wire bytes of the page's rows at most; 0 for no byte budget.
    #[serde(default)]
    pub max_bytes: u32,
}

impl InstrumentsQuery {
    /// Check the query: an empty or well-formed cursor and a day that is 0 or a date
    /// ([`InstrumentsResult::Invalid`] otherwise).
    pub fn check(&self) -> Result<(), InstrumentsResult> {
        if !self.cursor.is_empty() && validate_symbol(&self.cursor).is_err() {
            return Err(InstrumentsResult::Invalid);
        }
        if self.trading_day != 0 && day_of_number(self.trading_day).is_none() {
            return Err(InstrumentsResult::Invalid);
        }
        Ok(())
    }

    /// Rows of this page: `limit` (0 = default) capped by `max` and [`INSTRUMENTS_MAX_LIMIT`].
    pub fn effective_limit(&self, max: u32) -> u32 {
        let want = if self.limit == 0 {
            INSTRUMENTS_DEFAULT_LIMIT
        } else {
            self.limit
        };
        want.min(max.max(1)).min(INSTRUMENTS_MAX_LIMIT)
    }
}

/// The answer to an [`InstrumentsQuery`] (reply bytes, no kind byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: InstrumentsResult,
    /// Trading day of the rows; 0 when none.
    #[serde(default)]
    pub trading_day: u32,
    /// Current revision of the day; with `changed` the revision the reader must start over with.
    #[serde(default)]
    pub rev: u32,
    /// Phase of the revision.
    #[serde(default)]
    pub phase: Option<InstrumentPhase>,
    /// Rows of the revision.
    #[serde(default)]
    pub total: u32,
    /// Price scale of the rows.
    #[serde(default)]
    pub px_scale: u8,
    /// Publication of the revision (UTC microseconds); 0 when none.
    #[serde(default)]
    pub published_us: i64,
    /// The largest stored trading day; 0 when none.
    #[serde(default)]
    pub latest_day: u32,
    /// The state of `latest_day`.
    #[serde(default)]
    pub latest_status: Option<DayStatus>,
    /// Rows in ascending code order.
    #[serde(default)]
    pub rows: Vec<InstrumentRow>,
    /// Cursor of the next page: the last code of this one (the query's cursor when empty).
    #[serde(default)]
    pub next_cursor: String,
    /// Whether more rows follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// What a page says about the day besides its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageHead {
    /// Trading day.
    pub trading_day: u32,
    /// Current revision.
    pub rev: u32,
    /// Phase of the revision.
    pub phase: Option<InstrumentPhase>,
    /// Rows of the revision.
    pub total: u32,
    /// Publication of the revision.
    pub published_us: i64,
    /// The largest stored trading day.
    pub latest_day: u32,
    /// The state of `latest_day`.
    pub latest_status: Option<DayStatus>,
}

impl PageHead {
    /// The head of the ready `day` with the newest stored day `latest`.
    pub fn of(day: &InstrumentDay, latest: Option<&InstrumentDay>) -> Self {
        Self {
            trading_day: day.trading_day,
            rev: day.rev,
            phase: day.phase,
            total: day.rows,
            published_us: day.published_us.unwrap_or(0),
            latest_day: latest.map_or(day.trading_day, |l| l.trading_day),
            latest_status: latest.map_or(Some(day.status), |l| Some(l.status)),
        }
    }
}

impl InstrumentsPage {
    /// A page without rows; `head` fills the day's fields when known (with `changed`, the
    /// current revision).
    pub fn empty(
        request_id: u64,
        result: InstrumentsResult,
        head: Option<&PageHead>,
        cursor: &str,
        detail: impl Into<String>,
    ) -> Self {
        let mut page = Self {
            request_id,
            result,
            trading_day: 0,
            rev: 0,
            phase: None,
            total: 0,
            px_scale: CNA_PX_SCALE,
            published_us: 0,
            latest_day: 0,
            latest_status: None,
            rows: Vec::new(),
            next_cursor: cursor.to_string(),
            has_more: false,
            detail: detail.into(),
        };
        if let Some(h) = head {
            page.set_head(h);
        }
        page
    }

    fn set_head(&mut self, h: &PageHead) {
        self.trading_day = h.trading_day;
        self.rev = h.rev;
        self.phase = h.phase;
        self.total = h.total;
        self.published_us = h.published_us;
        self.latest_day = h.latest_day;
        self.latest_status = h.latest_status;
    }

    /// A page built from `rows`: rows of the revision after the query's cursor in ascending code
    /// order, read with `limit + 1` rows. At most `limit` rows and, with `max_bytes` set, that
    /// many client wire bytes are kept (at least one row); any row left over sets `has_more`.
    pub fn from_rows(query: &InstrumentsQuery, head: &PageHead, mut rows: Vec<InstrumentRow>, limit: u32) -> Self {
        let mut take = usize::try_from(limit.max(1)).unwrap_or(usize::MAX).min(rows.len());
        if query.max_bytes > 0 {
            let budget = usize::try_from(query.max_bytes).unwrap_or(usize::MAX);
            let mut used = 0usize;
            let mut n = 0usize;
            for r in rows.iter().take(take) {
                used += r.wire_len();
                if n > 0 && used > budget {
                    break;
                }
                n += 1;
            }
            take = n;
        }
        let has_more = rows.len() > take;
        rows.truncate(take);
        let next_cursor = rows.last().map_or_else(|| query.cursor.clone(), |r| r.symbol.clone());
        let mut page = Self::empty(query.request_id, InstrumentsResult::Ok, Some(head), &next_cursor, "");
        page.rows = rows;
        page.has_more = has_more;
        page
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes and check that the rows ascend by code.
    pub fn decode(bytes: &[u8]) -> Result<Self, DataQueryError> {
        if bytes.is_empty() {
            return Err(DataQueryError::Empty);
        }
        let page: Self = serde_json::from_slice(bytes).map_err(|e| DataQueryError::Json(e.to_string()))?;
        if page.rows.len() > INSTRUMENTS_MAX_LIMIT as usize {
            return Err(DataQueryError::Invalid(format!(
                "{} rows; at most {INSTRUMENTS_MAX_LIMIT} are allowed",
                page.rows.len()
            )));
        }
        if page.rows.windows(2).any(|w| w[0].symbol >= w[1].symbol) {
            return Err(DataQueryError::Invalid("rows are not in ascending code order".into()));
        }
        Ok(page)
    }
}
