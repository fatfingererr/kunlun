//! K31: read-only admin queries from kunlun-system to kunlun-quote for the manager-app.
//!
//! ```text
//! request = [0x1A PayloadKind::QuoteAdminQuery][UTF-8 JSON of one QuoteAdminQuery]   (send_request)
//! answer  = UTF-8 JSON of one QuoteAdminAnswer                         (reply bytes of commit_with_reply)
//! ```
//!
//! The link goes to the quote service's listener (the one of K18, K19, K22 and K30),
//! RedundantChannel label `quote_admin`, cumulative ack. A quote service that does not know
//! `0x1A` answers with the envelope status `STATUS_ERR`.
//!
//! ```json
//! { "request_id": 41, "client": "system", "kind": "calendar_status", "market": "cna" }
//! ```
//!
//! | `kind` | Field of the answer |
//! |---|---|
//! | `calendar_status` ([`KIND_CALENDAR_STATUS`]) | `result`: [`CalendarStatus`] of the market's trading calendar |
//! | `fetch_status` ([`KIND_FETCH_STATUS`]) | `fetch`: [`FetchStatus`] of the market's bar fetching |
//!
//! `kind` is read as text, so a kind this version does not know still decodes and is answered
//! with the error `unknown_kind`. An answer carries exactly one of `result`, `fetch` and `error`:
//! `{"request_id":41,"result":{…}}`, `{"request_id":42,"fetch":{…}}` or
//! `{"request_id":43,"error":{"code":"unknown_kind","text":"…"}}`. A reader that knows only
//! `result` and `error` ignores `fetch`, so it reads a fetch status as an answer without result
//! or error.
//!
//! | `error.code` | Meaning |
//! |---|---|
//! | `unknown_kind` ([`ERROR_UNKNOWN_KIND`]) | The service does not know `kind` |
//! | `not_allowed` ([`ERROR_NOT_ALLOWED`]) | `client` may not query the service |
//! | `disabled` ([`ERROR_DISABLED`]) | Admin queries or the trading calendar are turned off |
//! | `invalid` ([`ERROR_INVALID`]) | The query cannot be read, breaks a message rule, or names a market the kind does not serve |
//!
//! Queries change nothing and never start a crawl. Unknown fields are ignored on both sides.
//!
//! # Calendar status
//!
//! ```json
//! { "market": "cna", "as_of_us": 1796311800000000, "enabled": true,
//!   "calendar_version": 3, "sha256": "sha256:…", "version_applied_us": 1795081800000000,
//!   "years": [
//!     { "year": 2026, "state": "applied", "revision": 2, "source": "sse", "decided_by": "auto",
//!       "applied_us": 1795081800000000, "holiday_count": 19, "cross_check": "szse_match", "replaced_source": "file" },
//!     { "year": 2027, "state": "missing", "provisional": ["2027-01-01"] } ],
//!   "pending": [],
//!   "last_run": { "trigger": "startup", "started_us": 1795081500000000, "finished_us": 1795081530000000,
//!                 "outcome": "ok", "requests": 15, "detail": "" },
//!   "next_run_us": 1796823000000000, "retry": null,
//!   "alerts": [], "overrides": [], "upcoming_holidays": ["2027-01-01"] }
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `calendar_version`, `sha256`, `version_applied_us` | Version and content hash of the effective calendar, and when that version took effect |
//! | `years[].state` | [`YearState`]: `applied` (an applied version exists), `waiting_szse` (the SSE notice is parsed; the SZSE calendar is not published yet and the schedule retries by itself), `pending_admin` (a version waits for an administrator), `missing` (no SSE notice yet; `provisional` lists the provisional closures). An applied year with a version waiting for a decision stays `applied`; the waiting version is listed in `pending` |
//! | `years[].cross_check` | `szse_match`, `szse_mismatch`, `szse_unpublished`, `szse_unavailable`, `skipped` |
//! | `pending[]` | Versions waiting for an administrator: the reason, the cross-check, and the dates `added` and `removed` compared with the applied version (all dates for a new year) |
//! | `last_run` | The latest crawl: `trigger` (`monthly`, `december_daily`, `startup`, `manual`, `retry`), start and end, `outcome` (`ok`, `unchanged`, `failed`, `layout_changed`, `parse_failed`), number of requests, `detail` |
//! | `next_run_us`, `retry` | Next scheduled crawl; `{attempt, next_us}` while backing off after a failure |
//! | `alerts[]` | Alerts in force: `{event, level, since_us, detail}` with the event names of the calendar alerts (for example `calendar.next_year.missing`) and `level` `info`, `warn` or `error` |
//! | `overrides[]` | Emergency changes in force ([`OverrideView`]) |
//! | `upcoming_holidays` | The next weekday closures from today on (emergency changes and provisional days included) |
//!
//! Literals other than `state` are kept as text so that a newer service can add values without
//! breaking an older reader. Dates are `YYYY-MM-DD` strings; times are UTC unix microseconds.
//!
//! # Fetch status
//!
//! How the service fetches the bars of a market (A-shares, the only one): the schedule settings,
//! the capacity and load, the running and the finished rounds, the day's counts, the sources and
//! every symbol with why it is fetched. The service builds it from memory only; the same JSON is
//! served on its loopback `GET /admin/fetch`.
//!
//! ```json
//! { "market": "cna", "as_of_us": 1793586300000000, "trading_day": 20261102, "state": "open",
//!   "settings": { "cycle_s": 300, "bar_period_s": 300, "settle_s": 30, "min_interval_ms": 1000, "jitter_pct": 20,
//!                 "reserve_pct": 10, "overflow": "stretch", "max_symbols": 0, "request_timeout_ms": 5000, "history_bars": 1536 },
//!   "capacity": { "budget_ms": 270000, "symbols": 270, "active": 123, "effective_cycle_s": 300, "first_queue": 0, "history_pending": 2 },
//!   "round": { "kind": "regular", "at": "10:05:30", "started_us": 1793585130000000, "done": 40, "total": 123,
//!              "spacing_ms": 2195, "effective_cycle_s": 300, "need_ms": 41200, "late_ms": 0 },
//!   "next_round": { "kind": "regular", "at": "10:10:30", "at_us": 1793585430000000 },
//!   "rounds": [ { "trading_day": 20261102, "kind": "regular", "at": "10:00:30", "started_us": 1793584830000000,
//!                 "ended_us": 1793585096000000, "symbols": 123, "spacing_ms": 2195, "effective_cycle_s": 300,
//!                 "need_ms": 140500, "max_late_ms": 800, "ok": 122, "unknown": 0, "empty": 0, "anomaly": 1,
//!                 "skipped": 0, "fallback": 1, "first": 0, "overrun_skipped": 0, "end": "done" } ],
//!   "today": { "since_us": 1793577600000000, "requests": 4321, "overruns": 0, "stretched_s": 0, "max_active": 125,
//!              "capacity_high_us": null, "fallback": { "primary_failed": 10, "primary_paused": 0 } },
//!   "sources": [ { "name": "eastmoney", "role": "primary", "rank": 0, "serving": true,
//!                  "breaker": { "state": "closed", "until_us": null, "consecutive": 0, "backoff_s": 30, "trips": 0, "last_reason": null },
//!                  "clock_skew_ms": 812,
//!                  "today": { "ok": 4300, "unknown": 0, "empty": 3, "anomaly": 10, "blocked": 0, "trips": 0,
//!                             "latency_ms": { "p50": 200, "p95": 1000, "max": 5012,
//!                                             "buckets": [[100, 900], [200, 2800], [500, 400], [1000, 150], [2000, 40], [5000, 20], [10000, 3], [null, 0]] } } } ],
//!   "symbols": [ { "symbol": "600519", "exchange": "sse", "active": true, "tier": 1, "subscribers": ["gateway", "order-cna"],
//!                  "watchlist": false, "lingering_until_us": null, "unknown": false, "empty_streak": 0, "history": "done",
//!                  "last_fetch_us": 1793585130000000, "last_success_us": 1793585130190000, "last_outcome": "ok", "last_source": "eastmoney",
//!                  "next_fetch_us": 1793585430000000, "next_fetch_estimated": true,
//!                  "newest_bar_us": 1793585400000000, "fresh_until_us": 1793585760000000,
//!                  "today": { "fetches": 25, "ok": 25, "failed": 0, "avg_ms": 210, "max_ms": 900 },
//!                  "recent": [ { "t_us": 1793585130000000, "job": "round", "source": "eastmoney", "outcome": "ok",
//!                                "ms": 190, "late_ms": 0, "bar_lag_s": 30 } ] } ],
//!   "revise": { "enabled": true, "source": "sse", "at": "15:20", "day": 20261030, "state": "idle",
//!               "symbols": 120, "served": 64, "changed": 410, "relabeled": 2662, "inserted": 0, "failed": 0,
//!               "attempts": 1, "finished_us": 1793344892000000 } }
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `trading_day`, `state` | Local date (`YYYYMMDD`) and market state (`open`, `break`, `closed`, `non_trading`) |
//! | `settings` | The schedule settings: `cycle_s` (`C`), `min_interval_ms` (`m`), `reserve_pct` (`r`), `overflow`, `history_bars` (the history window, 0 without history fetches) |
//! | `capacity` | `budget_ms` = `C x (1 - r)`, the time of a round for regular fetches; `symbols` = `budget_ms / m`, what one cycle fetches without stretching; `active`, `effective_cycle_s`, symbols waiting for their first fetch, symbols whose history fetch is still to come |
//! | `round` | The running round: kind (`regular`, `break_sweep`, `close_sweep`), scheduled start `at` (local), actual start, slots `done` of `total`, spacing, effective cycle, the time its requests needed so far (`need_ms`) and the largest delay of a slot so far (`late_ms`); `null` between rounds |
//! | `next_round` | The round after the running one: today's next, else the first round of the next trading day; `null` when none is known |
//! | `rounds` | Finished rounds of the current and the previous trading day, oldest first: `need_ms` is the time their requests needed (each `max(m, duration)`; divided by `budget_ms` it is the round's time use), `max_late_ms` the largest delay of a slot behind its schedule, the answers by outcome, `fallback` requests the fallback took and `first` fetches made while it ran, `overrun_skipped` regular boundaries it ran past, `end` (`done`, `deadline`, `sweep_due`, `holiday`, `calendar`, `day_end`) |
//! | `today` | Since `since_us` (the later of the day's start and the service's start): requests to the sources, overrun boundaries, seconds the rounds were stretched beyond `cycle_s`, the most active symbols, when the capacity warning was logged, requests a fallback took because the primary failed or was paused (each request once, however many fallbacks it reached) |
//! | `sources` | The chain of sources in rank order: the primary (`role` `primary`, `rank` 0), then the fallbacks (`role` `fallback`, `rank` 1, 2, ...); whether it takes requests now (`serving`), its breaker (`state` `closed`, `open`, `half_open`; `trips` since the start), the clock skew, and today's requests by outcome with breaker openings and durations (`p50`, `p95` from the buckets, `max`; `buckets` as `[upper bound in ms, requests]`, the last bound `null`) |
//! | `symbols` | Every symbol active since the start, by symbol: tier in the round order (1 first; `null` when inactive), subscribers, watchlist, linger end, source state, history state (`off`, `unchecked`, `due`, `running`, `done`), last fetch, next fetch (`next_fetch_estimated` when it is a projection beyond the running round; `null` for an inactive symbol and an unknown one not in the next round), newest bar, freshness, today's requests (`failed` = `anomaly` and `blocked`), and the newest fetches oldest first (`job` `first`, `round`, `sweep`, `history`; `late_ms` of a slot; `bar_lag_s` of an answer with bars). Beyond [`MAX_FETCH_SYMBOLS`] the service keeps the active symbols first, then the most recently fetched |
//! | `revise` | The after-close revision by the exchange source ([`FetchRevise`]): whether it runs, its source and local start time `at`, the trading day of the counts (`day`, `null` before its first run), `state` (`off`, `idle` until today's run starts, `running`, `waiting` for a retry, `done`, `failed` when given up; `done` and `failed` belong to today), the symbols with bars of the day and those the source serves, the bars `changed`, `relabeled` and `inserted`, the symbols still failing, the attempts, and when the day's run finished. `null` from a service without it |
//!
//! Times are UTC unix microseconds; `at` is local `HH:MM:SS`. Text values (`state`, `kind`,
//! `end`, `role`, `outcome`, `job`, `history`, `overflow`) are strings, so a newer service may
//! add values. Absent values are `null`, never left out; a missing field reads as its default.
//! Durations are by the service's clock.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::{check_text, DecodeError, MAX_CLIENT_CHARS};
use crate::market::trading_calendar::{ymd, OverrideView, CALENDAR_MARKET};
use crate::market::Market;
use crate::payload_kind::PayloadKind;

/// Kind of the trading calendar status query.
pub const KIND_CALENDAR_STATUS: &str = "calendar_status";
/// Kind of the fetch status query.
pub const KIND_FETCH_STATUS: &str = "fetch_status";
/// Error code: the service does not know the query's `kind`.
pub const ERROR_UNKNOWN_KIND: &str = "unknown_kind";
/// Error code: the query's `client` may not query the service.
pub const ERROR_NOT_ALLOWED: &str = "not_allowed";
/// Error code: admin queries or the trading calendar are turned off.
pub const ERROR_DISABLED: &str = "disabled";
/// Error code: the query cannot be read or breaks a message rule.
pub const ERROR_INVALID: &str = "invalid";

/// Maximum length (characters) of a query kind.
pub const MAX_KIND_CHARS: usize = 32;
/// Maximum length (characters) of a query's market.
pub const MAX_MARKET_CHARS: usize = 8;
/// Maximum length (characters) of an error code.
pub const MAX_ERROR_CODE_CHARS: usize = 32;
/// Most years in a [`CalendarStatus`].
pub const MAX_STATUS_YEARS: usize = 16;
/// Most pending versions in a [`CalendarStatus`].
pub const MAX_STATUS_PENDING: usize = 16;
/// Most alerts in a [`CalendarStatus`].
pub const MAX_STATUS_ALERTS: usize = 16;
/// Most emergency changes in a [`CalendarStatus`].
pub const MAX_STATUS_OVERRIDES: usize = 64;
/// Most upcoming holidays in a [`CalendarStatus`].
pub const MAX_UPCOMING_HOLIDAYS: usize = 10;
/// Most dates in one date list of a year or a pending version.
pub const MAX_STATUS_DATES: usize = 366;
/// Most finished rounds in a [`FetchStatus`].
pub const MAX_FETCH_ROUNDS: usize = 128;
/// Most sources in a [`FetchStatus`].
pub const MAX_FETCH_SOURCES: usize = 4;
/// Most duration buckets of a source in a [`FetchStatus`].
pub const MAX_FETCH_LATENCY_BUCKETS: usize = 8;
/// Most symbols in a [`FetchStatus`].
pub const MAX_FETCH_SYMBOLS: usize = 4_096;
/// Most newest fetches of one symbol in a [`FetchStatus`].
pub const MAX_FETCH_RECENT: usize = 10;

/// A read-only admin query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteAdminQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Name of the sender (`system`); checked against the service's list of admin clients.
    pub client: String,
    /// What is asked ([`KIND_CALENDAR_STATUS`], [`KIND_FETCH_STATUS`]); kept as text.
    pub kind: String,
    /// Market the query is about (`cna`).
    pub market: String,
}

impl QuoteAdminQuery {
    /// The trading calendar status query of `client`.
    pub fn calendar_status(request_id: u64, client: impl Into<String>) -> Self {
        Self {
            request_id,
            client: client.into(),
            kind: KIND_CALENDAR_STATUS.into(),
            market: CALENDAR_MARKET.into(),
        }
    }

    /// The fetch status query of `client` for `market`.
    pub fn fetch_status(request_id: u64, client: impl Into<String>, market: Market) -> Self {
        Self {
            request_id,
            client: client.into(),
            kind: KIND_FETCH_STATUS.into(),
            market: market.as_str().into(),
        }
    }

    /// Envelope payload: `[0x1A][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(96);
        out.push(PayloadKind::QuoteAdminQuery.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the message rules.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let (&first, body) = payload.split_first().ok_or(DecodeError::Empty)?;
        if first != PayloadKind::QuoteAdminQuery.as_u8() {
            return Err(DecodeError::Kind(first));
        }
        let q: Self = serde_json::from_slice(body).map_err(|e| DecodeError::Json(e.to_string()))?;
        q.validate().map_err(DecodeError::Invalid)?;
        Ok(q)
    }

    /// Check the message rules: `client`, `kind` and `market` are non-empty text without spaces
    /// or control characters. Whether the service knows `kind` and `market` is its answer, not a
    /// message rule.
    pub fn validate(&self) -> Result<(), String> {
        check_text("client", &self.client, MAX_CLIENT_CHARS)?;
        check_text("kind", &self.kind, MAX_KIND_CHARS)?;
        check_text("market", &self.market, MAX_MARKET_CHARS)
    }
}

/// Why the service did not answer a query with a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteAdminError {
    /// [`ERROR_UNKNOWN_KIND`], [`ERROR_NOT_ALLOWED`], [`ERROR_DISABLED`] or [`ERROR_INVALID`]; a
    /// reader treats a code it does not know like any other error.
    pub code: String,
    /// Description.
    #[serde(default)]
    pub text: String,
}

/// The answer to one [`QuoteAdminQuery`] (reply bytes, no kind byte): exactly one of `result`,
/// `fetch` and `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteAdminAnswer {
    /// The query's `request_id`.
    pub request_id: u64,
    /// The result of a `calendar_status` query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<CalendarStatus>,
    /// The result of a `fetch_status` query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch: Option<FetchStatus>,
    /// Why there is no result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<QuoteAdminError>,
}

impl QuoteAdminAnswer {
    /// An answer carrying the calendar `status`.
    pub fn ok(request_id: u64, status: CalendarStatus) -> Self {
        Self {
            request_id,
            result: Some(status),
            fetch: None,
            error: None,
        }
    }

    /// An answer carrying the fetch `status`.
    pub fn fetched(request_id: u64, status: FetchStatus) -> Self {
        Self {
            request_id,
            result: None,
            fetch: Some(status),
            error: None,
        }
    }

    /// An answer carrying the error `code` (one of the `ERROR_*` constants) and its description.
    pub fn failed(request_id: u64, code: &str, text: impl Into<String>) -> Self {
        Self {
            request_id,
            result: None,
            fetch: None,
            error: Some(QuoteAdminError {
                code: code.into(),
                text: text.into(),
            }),
        }
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes and check the message rules.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.is_empty() {
            return Err(DecodeError::Empty);
        }
        let a: Self = serde_json::from_slice(bytes).map_err(|e| DecodeError::Json(e.to_string()))?;
        a.validate().map_err(DecodeError::Invalid)?;
        Ok(a)
    }

    /// Check the message rules: exactly one of `result`, `fetch` and `error`, the limits of the
    /// result, and a non-empty error code.
    pub fn validate(&self) -> Result<(), String> {
        match (&self.result, &self.fetch, &self.error) {
            (Some(status), None, None) => status.validate(),
            (None, Some(status), None) => status.validate(),
            (None, None, Some(e)) => check_text("error.code", &e.code, MAX_ERROR_CODE_CHARS),
            (None, None, None) => Err("an answer carries a result or an error".into()),
            _ => Err("an answer carries one result or an error, not more".into()),
        }
    }
}

/// State of one year of the trading calendar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YearState {
    /// An applied version exists.
    Applied,
    /// The SSE notice is parsed; the SZSE calendar is not published yet (retried by the schedule).
    WaitingSzse,
    /// A version waits for an administrator's decision.
    PendingAdmin,
    /// No SSE notice yet.
    Missing,
    /// A state this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

impl YearState {
    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            YearState::Applied => "applied",
            YearState::WaitingSzse => "waiting_szse",
            YearState::PendingAdmin => "pending_admin",
            YearState::Missing => "missing",
            YearState::Unknown => "unknown",
        }
    }
}

/// One year of the trading calendar; the fields of the applied version are absent without one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct YearStatus {
    /// The year.
    pub year: i32,
    /// State.
    pub state: YearState,
    /// Revision of the applied version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    /// Source of the applied version: `sse`, `import`, `file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Who applied it: `auto` or the administrator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// When it was applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_us: Option<i64>,
    /// Weekday closures of the applied version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holiday_count: Option<u32>,
    /// SZSE cross-check of the applied version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_check: Option<String>,
    /// Title of the SSE notice it was parsed from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_title: Option<String>,
    /// Date the SSE notice was published.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "ymd::option")]
    pub notice_date: Option<NaiveDate>,
    /// Source of the version this one replaced with the same dates (for example `file`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_source: Option<String>,
    /// Provisional closures of a year without an applied version.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "ymd::vec")]
    pub provisional: Vec<NaiveDate>,
}

/// A version waiting for an administrator.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRevision {
    /// The year.
    pub year: i32,
    /// Revision of the waiting version.
    pub revision: u32,
    /// When it was recorded.
    pub created_us: i64,
    /// Why it waits (for example `szse_mismatch`).
    pub reason: String,
    /// Its SZSE cross-check.
    #[serde(default)]
    pub cross_check: String,
    /// Dates it adds to the applied version (every date for a new year).
    #[serde(default, with = "ymd::vec")]
    pub added: Vec<NaiveDate>,
    /// Dates it removes from the applied version.
    #[serde(default, with = "ymd::vec")]
    pub removed: Vec<NaiveDate>,
    /// Page it was parsed from; empty for an import.
    #[serde(default)]
    pub source_url: String,
    /// Title of that page.
    #[serde(default)]
    pub notice_title: String,
}

/// The latest crawl.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInfo {
    /// What started it: `monthly`, `december_daily`, `startup`, `manual`, `retry`.
    pub trigger: String,
    /// Start.
    pub started_us: i64,
    /// End.
    pub finished_us: i64,
    /// Outcome: `ok`, `unchanged`, `failed`, `layout_changed`, `parse_failed`.
    pub outcome: String,
    /// HTTP requests made.
    #[serde(default)]
    pub requests: u32,
    /// Description.
    #[serde(default)]
    pub detail: String,
}

/// The backoff after a failed crawl.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryInfo {
    /// Number of the next attempt.
    pub attempt: u32,
    /// When it runs.
    pub next_us: i64,
}

/// An alert in force.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertView {
    /// Event name (for example `calendar.next_year.missing`).
    pub event: String,
    /// `info`, `warn` or `error`.
    pub level: String,
    /// Since when it is in force.
    pub since_us: i64,
    /// Description.
    #[serde(default)]
    pub detail: String,
}

/// State of the trading calendar of one market (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarStatus {
    /// Market (`cna`).
    pub market: String,
    /// When the status was read.
    pub as_of_us: i64,
    /// Whether the service keeps the trading calendar.
    #[serde(default)]
    pub enabled: bool,
    /// Version of the effective calendar.
    #[serde(default)]
    pub calendar_version: u64,
    /// Content hash of the effective calendar.
    #[serde(default)]
    pub sha256: String,
    /// When that version took effect.
    #[serde(default)]
    pub version_applied_us: i64,
    /// One entry per year, ascending.
    #[serde(default)]
    pub years: Vec<YearStatus>,
    /// Versions waiting for an administrator.
    #[serde(default)]
    pub pending: Vec<PendingRevision>,
    /// The latest crawl; `null` before the first one.
    #[serde(default)]
    pub last_run: Option<RunInfo>,
    /// Next scheduled crawl; `null` when none is scheduled.
    #[serde(default)]
    pub next_run_us: Option<i64>,
    /// The backoff after a failed crawl; `null` when not backing off.
    #[serde(default)]
    pub retry: Option<RetryInfo>,
    /// Alerts in force.
    #[serde(default)]
    pub alerts: Vec<AlertView>,
    /// Emergency changes in force.
    #[serde(default)]
    pub overrides: Vec<OverrideView>,
    /// The next weekday closures from today on.
    #[serde(default, with = "ymd::vec")]
    pub upcoming_holidays: Vec<NaiveDate>,
}

impl CalendarStatus {
    /// Check the limits: at most [`MAX_STATUS_YEARS`] years, [`MAX_STATUS_PENDING`] pending
    /// versions, [`MAX_STATUS_ALERTS`] alerts, [`MAX_STATUS_OVERRIDES`] emergency changes,
    /// [`MAX_UPCOMING_HOLIDAYS`] upcoming holidays, and [`MAX_STATUS_DATES`] dates in each list of
    /// a year or a pending version.
    pub fn validate(&self) -> Result<(), String> {
        for (field, len, max) in [
            ("years", self.years.len(), MAX_STATUS_YEARS),
            ("pending", self.pending.len(), MAX_STATUS_PENDING),
            ("alerts", self.alerts.len(), MAX_STATUS_ALERTS),
            ("overrides", self.overrides.len(), MAX_STATUS_OVERRIDES),
            ("upcoming_holidays", self.upcoming_holidays.len(), MAX_UPCOMING_HOLIDAYS),
        ] {
            check_len(field, len, max)?;
        }
        for y in &self.years {
            check_len("years[].provisional", y.provisional.len(), MAX_STATUS_DATES)?;
        }
        for p in &self.pending {
            check_len("pending[].added", p.added.len(), MAX_STATUS_DATES)?;
            check_len("pending[].removed", p.removed.len(), MAX_STATUS_DATES)?;
        }
        Ok(())
    }
}

/// The fetch status of one market (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchStatus {
    /// Market (`cna`).
    pub market: String,
    /// When the status was read.
    pub as_of_us: i64,
    /// Local date (`YYYYMMDD`).
    pub trading_day: u32,
    /// Market state: `open`, `break`, `closed`, `non_trading`, `unknown`.
    pub state: String,
    /// Schedule settings.
    pub settings: FetchSettings,
    /// Capacity and load now.
    pub capacity: FetchCapacity,
    /// The running round; `null` between rounds.
    pub round: Option<FetchRunning>,
    /// The round after the running one; `null` when none is known.
    pub next_round: Option<FetchNextRound>,
    /// Finished rounds of the current and the previous trading day, oldest first.
    pub rounds: Vec<FetchRound>,
    /// Counts of the day.
    pub today: FetchToday,
    /// The primary source, then the fallback.
    pub sources: Vec<FetchSource>,
    /// Every symbol active since the start, by symbol.
    pub symbols: Vec<FetchSymbol>,
    /// The after-close revision; `null` from a service without it.
    pub revise: Option<FetchRevise>,
}

impl FetchStatus {
    /// Check the limits: at most [`MAX_FETCH_ROUNDS`] rounds, [`MAX_FETCH_SOURCES`] sources with
    /// [`MAX_FETCH_LATENCY_BUCKETS`] duration buckets each, [`MAX_FETCH_SYMBOLS`] symbols, and
    /// [`MAX_FETCH_RECENT`] newest fetches of each symbol.
    pub fn validate(&self) -> Result<(), String> {
        for (field, len, max) in [
            ("rounds", self.rounds.len(), MAX_FETCH_ROUNDS),
            ("sources", self.sources.len(), MAX_FETCH_SOURCES),
            ("symbols", self.symbols.len(), MAX_FETCH_SYMBOLS),
        ] {
            check_len(field, len, max)?;
        }
        for s in &self.sources {
            check_len(
                "sources[].today.latency_ms.buckets",
                s.today.latency_ms.buckets.len(),
                MAX_FETCH_LATENCY_BUCKETS,
            )?;
        }
        for s in &self.symbols {
            check_len("symbols[].recent", s.recent.len(), MAX_FETCH_RECENT)?;
        }
        Ok(())
    }
}

/// Schedule settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchSettings {
    /// Fetch cycle `C` (seconds).
    pub cycle_s: u32,
    /// Bar period (seconds).
    pub bar_period_s: u32,
    /// Rounds start this long after a cycle boundary (seconds).
    pub settle_s: u32,
    /// Least time between two requests `m` (milliseconds).
    pub min_interval_ms: u64,
    /// Jitter of a slot, in percent of the spacing.
    pub jitter_pct: u8,
    /// Share of a round kept for first fetches and retries `r` (percent).
    pub reserve_pct: u8,
    /// `stretch` or `reject`.
    pub overflow: String,
    /// Most active symbols; 0 = no limit besides `overflow`.
    pub max_symbols: u32,
    /// Timeout of one request (milliseconds).
    pub request_timeout_ms: u64,
    /// Bars of the history window; 0 without history fetches.
    pub history_bars: u32,
}

/// Capacity and load now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchCapacity {
    /// Time of a round for regular fetches: `C x (1 - r)` (milliseconds).
    pub budget_ms: u64,
    /// Symbols one cycle fetches without stretching: `budget_ms / m`.
    pub symbols: u32,
    /// Active symbols.
    pub active: u32,
    /// Effective cycle (seconds).
    pub effective_cycle_s: u32,
    /// Symbols waiting for their first fetch.
    pub first_queue: u32,
    /// Active symbols whose history fetch is still to come.
    pub history_pending: u32,
}

/// The running round.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchRunning {
    /// `regular`, `break_sweep` or `close_sweep`.
    pub kind: String,
    /// Scheduled start (local `HH:MM:SS`).
    pub at: String,
    /// Actual start.
    pub started_us: i64,
    /// Slots handed out.
    pub done: u32,
    /// Slots of the round.
    pub total: u32,
    /// Spacing of the slots (milliseconds).
    pub spacing_ms: u64,
    /// Effective cycle the round was planned with (seconds).
    pub effective_cycle_s: u32,
    /// Time its requests needed so far (milliseconds).
    pub need_ms: u64,
    /// Largest delay of a slot behind its schedule so far (milliseconds).
    pub late_ms: u64,
}

/// The round after the running one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchNextRound {
    /// `regular`, `break_sweep` or `close_sweep`.
    pub kind: String,
    /// Scheduled start (local `HH:MM:SS`).
    pub at: String,
    /// Scheduled start.
    pub at_us: i64,
}

/// A finished round.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchRound {
    /// Trading day of the round (`YYYYMMDD`).
    pub trading_day: u32,
    /// `regular`, `break_sweep` or `close_sweep`.
    pub kind: String,
    /// Scheduled start (local `HH:MM:SS`).
    pub at: String,
    /// Actual start.
    pub started_us: i64,
    /// End.
    pub ended_us: i64,
    /// Symbols of the round.
    pub symbols: u32,
    /// Spacing of the slots (milliseconds).
    pub spacing_ms: u64,
    /// Effective cycle the round was planned with (seconds).
    pub effective_cycle_s: u32,
    /// Time the requests made while it ran needed (milliseconds).
    pub need_ms: u64,
    /// Largest delay of a slot behind its schedule (milliseconds).
    pub max_late_ms: u64,
    /// Answers with bars.
    pub ok: u32,
    /// Unknown-symbol answers.
    pub unknown: u32,
    /// Answers without bars.
    pub empty: u32,
    /// Anomalies (a lagging answer included).
    pub anomaly: u32,
    /// Symbols left out (inactive, or unknown and waiting).
    pub skipped: u32,
    /// Requests the fallback took while it ran.
    pub fallback: u32,
    /// First fetches made while it ran.
    pub first: u32,
    /// Regular boundaries it ran past.
    pub overrun_skipped: u32,
    /// Why it ended: `done`, `deadline`, `sweep_due`, `holiday`, `calendar`, `day_end`.
    pub end: String,
}

/// Counts of the day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchToday {
    /// Since when the counts run: the later of the day's start and the service's start.
    pub since_us: i64,
    /// Requests to the sources (both sources, history requests included).
    pub requests: u64,
    /// Regular boundaries skipped because a round still ran.
    pub overruns: u64,
    /// Seconds the regular rounds were stretched beyond `cycle_s`, summed.
    pub stretched_s: u64,
    /// Most active symbols.
    pub max_active: u32,
    /// When the capacity warning (`fetch.capacity_high`) was logged; `null` when not today.
    pub capacity_high_us: Option<i64>,
    /// Requests the fallback took.
    pub fallback: FetchFallback,
}

/// Requests the fallback took, by reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchFallback {
    /// The primary's answer failed.
    pub primary_failed: u64,
    /// The primary's breaker was open.
    pub primary_paused: u64,
}

/// One source of the chain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchSource {
    /// Source name (`tencent`, `eastmoney`, `sina`, `file`, `scripted`).
    pub name: String,
    /// `primary` or `fallback`.
    pub role: String,
    /// Rank in the chain: 0 the primary, then the fallbacks in the order requests go on to them
    /// (0 when absent).
    pub rank: u8,
    /// Whether the source takes the requests now (the first of the chain whose breaker lets a
    /// request).
    pub serving: bool,
    /// Its breaker.
    pub breaker: FetchBreaker,
    /// Local minus source clock (milliseconds), from its last answer with a clock.
    pub clock_skew_ms: Option<i64>,
    /// Its requests of the day.
    pub today: FetchSourceDay,
}

/// A source's breaker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchBreaker {
    /// `closed`, `open` or `half_open`.
    pub state: String,
    /// End of the pause while open.
    pub until_us: Option<i64>,
    /// Consecutive anomalies.
    pub consecutive: u32,
    /// Length of the next or current pause (seconds).
    pub backoff_s: u32,
    /// Times it opened since the start.
    pub trips: u64,
    /// Why it last opened.
    pub last_reason: Option<String>,
}

/// A source's requests of the day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchSourceDay {
    /// Answers with bars.
    pub ok: u64,
    /// Unknown-symbol answers.
    pub unknown: u64,
    /// Answers without bars.
    pub empty: u64,
    /// Anomalies.
    pub anomaly: u64,
    /// Blocking statuses.
    pub blocked: u64,
    /// Times its breaker opened.
    pub trips: u64,
    /// Durations.
    pub latency_ms: FetchLatency,
}

/// Durations of requests (milliseconds).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchLatency {
    /// Median, from the buckets; `null` without requests.
    pub p50: Option<u64>,
    /// 95th percentile, from the buckets; `null` without requests.
    pub p95: Option<u64>,
    /// Longest; `null` without requests.
    pub max: Option<u64>,
    /// `[upper bound, requests]` per bucket; the last bound is `null` (no bound).
    pub buckets: Vec<(Option<u64>, u64)>,
}

/// One symbol.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchSymbol {
    /// Symbol.
    pub symbol: String,
    /// Exchange (`sse`, `szse`).
    pub exchange: String,
    /// Whether it is fetched.
    pub active: bool,
    /// Tier in the round order (1 first); `null` when inactive.
    pub tier: Option<u8>,
    /// Its subscribers.
    pub subscribers: Vec<String>,
    /// Whether it is on the watchlist.
    pub watchlist: bool,
    /// End of its linger time while it has no subscriber.
    pub lingering_until_us: Option<i64>,
    /// Whether the source reported it unknown.
    pub unknown: bool,
    /// Consecutive answers without bars.
    pub empty_streak: u32,
    /// History fetch: `off`, `unchecked`, `due`, `running`, `done`.
    pub history: String,
    /// Start of the last fetch.
    pub last_fetch_us: Option<i64>,
    /// End of the last fetch the source answered properly.
    pub last_success_us: Option<i64>,
    /// Outcome of the last fetch (`-` before the first).
    pub last_outcome: String,
    /// Source of the last fetch (`-` before the first).
    pub last_source: String,
    /// Next fetch.
    pub next_fetch_us: Option<i64>,
    /// Whether `next_fetch_us` is a projection beyond the running round.
    pub next_fetch_estimated: bool,
    /// End of the newest bar.
    pub newest_bar_us: Option<i64>,
    /// Freshness deadline of its price.
    pub fresh_until_us: Option<i64>,
    /// Its requests of the day.
    pub today: FetchSymbolDay,
    /// Its newest fetches, oldest first.
    pub recent: Vec<FetchRecent>,
}

/// A symbol's requests of the day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchSymbolDay {
    /// Requests.
    pub fetches: u64,
    /// Answers with bars.
    pub ok: u64,
    /// Anomalies and blocking statuses.
    pub failed: u64,
    /// Average duration (milliseconds); `null` without requests.
    pub avg_ms: Option<u64>,
    /// Longest duration (milliseconds).
    pub max_ms: u64,
}

/// The after-close revision of the day's bars by the exchange source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchRevise {
    /// Whether it runs.
    pub enabled: bool,
    /// The exchange source (`sse`).
    pub source: String,
    /// Local start time on trading days (`HH:MM`).
    pub at: String,
    /// Trading day of the counts (`YYYYMMDD`); `null` before its first run.
    pub day: Option<u32>,
    /// `off`, `idle`, `running`, `waiting`, `done` or `failed`.
    pub state: String,
    /// Symbols with bars of the day.
    pub symbols: u32,
    /// Those the source serves.
    pub served: u32,
    /// Bars revised with other values.
    pub changed: u64,
    /// Bars relabeled with the same values.
    pub relabeled: u64,
    /// Bars inserted.
    pub inserted: u64,
    /// Symbols whose last request failed.
    pub failed: u32,
    /// Attempts of the day.
    pub attempts: u32,
    /// When the day's run finished (done or given up).
    pub finished_us: Option<i64>,
}

/// One request of a symbol.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchRecent {
    /// Start of the request.
    pub t_us: i64,
    /// `first`, `round`, `sweep` or `history`.
    pub job: String,
    /// Source that answered.
    pub source: String,
    /// `ok`, `unknown`, `empty`, `anomaly` or `blocked`.
    pub outcome: String,
    /// Duration (milliseconds).
    pub ms: u64,
    /// Start of a slot's request minus the slot's scheduled time (milliseconds); `null` for other jobs.
    pub late_ms: Option<u64>,
    /// Time of an answer with bars minus the end of the newest complete bar (seconds); `null` otherwise.
    pub bar_lag_s: Option<i64>,
}

fn check_len(field: &str, len: usize, max: usize) -> Result<(), String> {
    if len <= max {
        Ok(())
    } else {
        Err(format!("{field} has {len} entries; at most {max} are allowed"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    /// The status example of the K31 specification, verbatim.
    const EXAMPLE: &str = r#"{
      "market": "cna", "as_of_us": 1796311800000000, "enabled": true,
      "calendar_version": 3, "sha256": "sha256:…", "version_applied_us": 1795081800000000,
      "years": [
        { "year": 2025, "state": "applied", "revision": 1, "source": "sse", "decided_by": "auto",
          "applied_us": 1795081800000000, "holiday_count": 19, "cross_check": "szse_match",
          "notice_title": "关于上海证券交易所2025年部分节假日休市安排的通知", "notice_date": "2024-12-23" },
        { "year": 2026, "state": "applied", "revision": 2, "source": "sse", "decided_by": "auto",
          "applied_us": 1795081800000000, "holiday_count": 19, "cross_check": "szse_match", "replaced_source": "file" },
        { "year": 2027, "state": "missing", "provisional": ["2027-01-01"] }
      ],
      "pending": [],
      "last_run": { "trigger": "startup", "started_us": 1795081500000000, "finished_us": 1795081530000000,
                    "outcome": "ok", "requests": 15, "detail": "" },
      "next_run_us": 1796823000000000, "retry": null,
      "alerts": [],
      "overrides": [],
      "upcoming_holidays": ["2027-01-01"]
    }"#;

    fn busy_status() -> CalendarStatus {
        CalendarStatus {
            market: "cna".into(),
            as_of_us: 1_798_000_000_000_000,
            enabled: true,
            calendar_version: 4,
            sha256: "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
            version_applied_us: 1_797_900_000_000_000,
            years: vec![YearStatus {
                year: 2027,
                state: YearState::PendingAdmin,
                provisional: vec![d(2027, 1, 1)],
                ..YearStatus::default()
            }],
            pending: vec![PendingRevision {
                year: 2027,
                revision: 1,
                created_us: 1_797_800_000_000_000,
                reason: "szse_mismatch".into(),
                cross_check: "szse_mismatch".into(),
                added: vec![d(2027, 1, 1), d(2027, 2, 8)],
                removed: vec![],
                source_url: "https://example.invalid/disclosure/announcement/general/c/c_20261222_1.shtml".into(),
                notice_title: "关于上海证券交易所2027年部分节假日休市安排的通知".into(),
            }],
            last_run: Some(RunInfo {
                trigger: "retry".into(),
                started_us: 1,
                finished_us: 2,
                outcome: "failed".into(),
                requests: 3,
                detail: "http 503".into(),
            }),
            next_run_us: None,
            retry: Some(RetryInfo {
                attempt: 2,
                next_us: 1_797_800_240_000_000,
            }),
            alerts: vec![AlertView {
                event: "calendar.mismatch".into(),
                level: "warn".into(),
                since_us: 5,
                detail: "2027".into(),
            }],
            overrides: vec![OverrideView {
                id: 7,
                date: d(2027, 7, 21),
                closed: true,
                reason: "typhoon".into(),
                actor: "admin".into(),
                created_us: 7,
            }],
            upcoming_holidays: vec![d(2027, 1, 1)],
        }
    }

    /// The fetch status example of the K31 specification, verbatim.
    const FETCH_EXAMPLE: &str = r#"{
      "market": "cna", "as_of_us": 1793586300000000, "trading_day": 20261102, "state": "open",
      "settings": { "cycle_s": 300, "bar_period_s": 300, "settle_s": 30, "min_interval_ms": 1000, "jitter_pct": 20,
                    "reserve_pct": 10, "overflow": "stretch", "max_symbols": 0, "request_timeout_ms": 5000, "history_bars": 1536 },
      "capacity": { "budget_ms": 270000, "symbols": 270, "active": 123, "effective_cycle_s": 300, "first_queue": 0, "history_pending": 2 },
      "round": { "kind": "regular", "at": "10:05:30", "started_us": 1793585130000000, "done": 40, "total": 123,
                 "spacing_ms": 2195, "effective_cycle_s": 300, "need_ms": 41200, "late_ms": 0 },
      "next_round": { "kind": "regular", "at": "10:10:30", "at_us": 1793585430000000 },
      "rounds": [ { "trading_day": 20261102, "kind": "regular", "at": "10:00:30", "started_us": 1793584830000000,
                    "ended_us": 1793585096000000, "symbols": 123, "spacing_ms": 2195, "effective_cycle_s": 300,
                    "need_ms": 140500, "max_late_ms": 800, "ok": 122, "unknown": 0, "empty": 0, "anomaly": 1,
                    "skipped": 0, "fallback": 1, "first": 0, "overrun_skipped": 0, "end": "done" } ],
      "today": { "since_us": 1793577600000000, "requests": 4321, "overruns": 0, "stretched_s": 0, "max_active": 125,
                 "capacity_high_us": null, "fallback": { "primary_failed": 10, "primary_paused": 0 } },
      "sources": [ { "name": "eastmoney", "role": "primary", "rank": 0, "serving": true,
                     "breaker": { "state": "closed", "until_us": null, "consecutive": 0, "backoff_s": 30, "trips": 0, "last_reason": null },
                     "clock_skew_ms": 812,
                     "today": { "ok": 4300, "unknown": 0, "empty": 3, "anomaly": 10, "blocked": 0, "trips": 0,
                                "latency_ms": { "p50": 200, "p95": 1000, "max": 5012,
                                                "buckets": [[100, 900], [200, 2800], [500, 400], [1000, 150], [2000, 40], [5000, 20], [10000, 3], [null, 0]] } } } ],
      "symbols": [ { "symbol": "600519", "exchange": "sse", "active": true, "tier": 1, "subscribers": ["gateway", "order-cna"],
                     "watchlist": false, "lingering_until_us": null, "unknown": false, "empty_streak": 0, "history": "done",
                     "last_fetch_us": 1793585130000000, "last_success_us": 1793585130190000, "last_outcome": "ok", "last_source": "eastmoney",
                     "next_fetch_us": 1793585430000000, "next_fetch_estimated": true,
                     "newest_bar_us": 1793585400000000, "fresh_until_us": 1793585760000000,
                     "today": { "fetches": 25, "ok": 25, "failed": 0, "avg_ms": 210, "max_ms": 900 },
                     "recent": [ { "t_us": 1793585130000000, "job": "round", "source": "eastmoney", "outcome": "ok",
                                   "ms": 190, "late_ms": 0, "bar_lag_s": 30 } ] } ],
      "revise": { "enabled": true, "source": "sse", "at": "15:20", "day": 20261030, "state": "idle",
                  "symbols": 120, "served": 64, "changed": 410, "relabeled": 2662, "inserted": 0, "failed": 0,
                  "attempts": 1, "finished_us": 1793344892000000 }
    }"#;

    /// A fetch status at its limits: the most rounds, a chain of three sources with every bucket,
    /// symbols with full rings of newest fetches.
    fn busy_fetch() -> FetchStatus {
        let source = |name: &str, rank: u8| FetchSource {
            name: name.into(),
            role: if rank == 0 { "primary" } else { "fallback" }.into(),
            rank,
            serving: rank == 0,
            breaker: FetchBreaker {
                state: "closed".into(),
                backoff_s: 30,
                ..FetchBreaker::default()
            },
            clock_skew_ms: Some(-12),
            today: FetchSourceDay {
                ok: 90,
                anomaly: 10,
                latency_ms: FetchLatency {
                    p50: Some(100),
                    p95: Some(3_000),
                    max: Some(3_000),
                    buckets: [
                        Some(100),
                        Some(200),
                        Some(500),
                        Some(1_000),
                        Some(2_000),
                        Some(5_000),
                        Some(10_000),
                        None,
                    ]
                    .into_iter()
                    .zip([90, 0, 0, 0, 0, 10, 0, 0])
                    .collect(),
                },
                ..FetchSourceDay::default()
            },
        };
        let recent = FetchRecent {
            t_us: 7,
            job: "round".into(),
            source: "eastmoney".into(),
            outcome: "ok".into(),
            ms: 190,
            late_ms: Some(0),
            bar_lag_s: Some(30),
        };
        let symbol = |code: &str, active: bool| FetchSymbol {
            symbol: code.into(),
            exchange: "sse".into(),
            active,
            tier: active.then_some(2),
            subscribers: if active { vec!["position".into()] } else { vec![] },
            history: "done".into(),
            last_fetch_us: Some(5),
            last_outcome: "ok".into(),
            last_source: "eastmoney".into(),
            today: FetchSymbolDay {
                fetches: 10,
                ok: 10,
                failed: 0,
                avg_ms: Some(190),
                max_ms: 300,
            },
            recent: vec![recent.clone(); MAX_FETCH_RECENT],
            ..FetchSymbol::default()
        };
        FetchStatus {
            market: "cna".into(),
            as_of_us: 1_793_586_300_000_000,
            trading_day: 20261102,
            state: "open".into(),
            settings: FetchSettings {
                cycle_s: 300,
                bar_period_s: 300,
                min_interval_ms: 1_000,
                overflow: "stretch".into(),
                ..FetchSettings::default()
            },
            capacity: FetchCapacity {
                budget_ms: 270_000,
                symbols: 270,
                active: 2,
                effective_cycle_s: 300,
                ..FetchCapacity::default()
            },
            round: None,
            next_round: Some(FetchNextRound {
                kind: "regular".into(),
                at: "10:10:30".into(),
                at_us: 5,
            }),
            rounds: vec![
                FetchRound {
                    trading_day: 20261102,
                    kind: "regular".into(),
                    at: "10:00:30".into(),
                    end: "done".into(),
                    ..FetchRound::default()
                };
                MAX_FETCH_ROUNDS
            ],
            today: FetchToday {
                since_us: 1,
                requests: 100,
                capacity_high_us: Some(9),
                fallback: FetchFallback {
                    primary_failed: 3,
                    primary_paused: 1,
                },
                ..FetchToday::default()
            },
            sources: vec![source("tencent", 0), source("eastmoney", 1), source("sina", 2)],
            symbols: vec![symbol("000001", true), symbol("600519", true), symbol("688981", false)],
            revise: Some(FetchRevise {
                enabled: true,
                source: "sse".into(),
                at: "15:20".into(),
                day: Some(20261102),
                state: "waiting".into(),
                symbols: 3,
                served: 2,
                changed: 12,
                relabeled: 36,
                failed: 1,
                attempts: 2,
                ..FetchRevise::default()
            }),
        }
    }

    #[test]
    fn queries_round_trip_with_their_kind_byte() {
        let q = QuoteAdminQuery::calendar_status(41, "system");
        let bytes = q.encode().unwrap();
        assert_eq!(bytes[0], 0x1A);
        assert_eq!(
            &bytes[1..],
            br#"{"request_id":41,"client":"system","kind":"calendar_status","market":"cna"}"#
        );
        assert_eq!(QuoteAdminQuery::decode(&bytes).unwrap(), q);
        let f = QuoteAdminQuery::fetch_status(42, "system", Market::CnA);
        let bytes = f.encode().unwrap();
        assert_eq!(
            &bytes[1..],
            br#"{"request_id":42,"client":"system","kind":"fetch_status","market":"cna"}"#
        );
        assert_eq!(QuoteAdminQuery::decode(&bytes).unwrap(), f);
        assert_eq!(QuoteAdminQuery::fetch_status(1, "system", Market::Fx).market, "fx");
        // A kind this version does not know still decodes; unknown fields are ignored.
        let newer = QuoteAdminQuery::decode(b"\x1a{\"request_id\":2,\"client\":\"system\",\"kind\":\"calendar_history\",\"market\":\"cna\",\"since\":1}").unwrap();
        assert_eq!((newer.request_id, newer.kind.as_str()), (2, "calendar_history"));
        assert_eq!(QuoteAdminQuery::decode(&[]).unwrap_err(), DecodeError::Empty);
        assert_eq!(QuoteAdminQuery::decode(b"\x14{}").unwrap_err(), DecodeError::Kind(0x14));
        assert_eq!(
            QuoteAdminQuery::decode(b"\x1a{\"request_id\":1,\"client\":\"system\"}")
                .unwrap_err()
                .reason(),
            "bad_json"
        );
        let invalid = [
            r#"{"request_id":1,"client":"","kind":"calendar_status","market":"cna"}"#,
            r#"{"request_id":1,"client":"sys tem","kind":"calendar_status","market":"cna"}"#,
            r#"{"request_id":1,"client":"system","kind":"","market":"cna"}"#,
            r#"{"request_id":1,"client":"system","kind":"calendar_status","market":""}"#,
            r#"{"request_id":1,"client":"system","kind":"calendar_status","market":"cna-and-more"}"#,
        ];
        for text in invalid {
            let mut p = vec![0x1A];
            p.extend_from_slice(text.as_bytes());
            assert_eq!(
                QuoteAdminQuery::decode(&p).unwrap_err().reason(),
                "invalid_quote_message",
                "{text}"
            );
        }
    }

    #[test]
    fn answers_carry_a_result_or_an_error() {
        let ok = QuoteAdminAnswer::ok(41, busy_status());
        let bytes = ok.encode().unwrap();
        assert_eq!(bytes[0], b'{', "reply bytes carry no kind byte");
        assert_eq!(QuoteAdminAnswer::decode(&bytes).unwrap(), ok);
        let failed = QuoteAdminAnswer::failed(41, ERROR_UNKNOWN_KIND, "kind \"calendar_history\" is not known");
        let text = String::from_utf8(failed.encode().unwrap()).unwrap();
        assert_eq!(
            text,
            r#"{"request_id":41,"error":{"code":"unknown_kind","text":"kind \"calendar_history\" is not known"}}"#
        );
        assert_eq!(QuoteAdminAnswer::decode(text.as_bytes()).unwrap(), failed);
        for code in [ERROR_UNKNOWN_KIND, ERROR_NOT_ALLOWED, ERROR_DISABLED, ERROR_INVALID] {
            QuoteAdminAnswer::failed(1, code, "").validate().unwrap();
        }
        // An error code this version does not know is still an error answer.
        let other = QuoteAdminAnswer::decode(br#"{"request_id":1,"error":{"code":"busy"}}"#).unwrap();
        assert_eq!(
            other.error.map(|e| (e.code, e.text)),
            Some(("busy".to_string(), String::new()))
        );
        // Both or neither break the rules.
        let both = QuoteAdminAnswer {
            error: failed.error.clone(),
            ..ok.clone()
        };
        assert!(both.validate().is_err());
        assert_eq!(
            QuoteAdminAnswer::decode(&both.encode().unwrap()).unwrap_err().reason(),
            "invalid_quote_message"
        );
        assert_eq!(
            QuoteAdminAnswer::decode(br#"{"request_id":1}"#).unwrap_err().reason(),
            "invalid_quote_message"
        );
        assert_eq!(
            QuoteAdminAnswer::decode(br#"{"request_id":1,"error":{"code":""}}"#)
                .unwrap_err()
                .reason(),
            "invalid_quote_message"
        );
        assert_eq!(QuoteAdminAnswer::decode(b"").unwrap_err(), DecodeError::Empty);
        assert_eq!(QuoteAdminAnswer::decode(b"{").unwrap_err().reason(), "bad_json");
    }

    #[test]
    fn answers_carry_exactly_one_of_result_fetch_and_error() {
        // A fetch status travels in `fetch`, alone.
        let fetched = QuoteAdminAnswer::fetched(42, busy_fetch());
        let bytes = fetched.encode().unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        let mut keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["fetch", "request_id"]);
        assert_eq!(QuoteAdminAnswer::decode(&bytes).unwrap(), fetched);
        // A calendar answer without `fetch` decodes as before.
        let calendar =
            br#"{"request_id":41,"result":{"market":"cna","as_of_us":1,"enabled":true,"calendar_version":3}}"#;
        let old = QuoteAdminAnswer::decode(calendar).unwrap();
        assert_eq!(
            (old.result.map(|r| r.calendar_version), old.fetch, old.error),
            (Some(3), None, None)
        );
        let text = String::from_utf8(QuoteAdminAnswer::ok(41, busy_status()).encode().unwrap()).unwrap();
        assert!(!text.contains("\"fetch\""), "{text}");
        // Two of the three, or all three, break the rules.
        let error = Some(QuoteAdminError {
            code: ERROR_UNKNOWN_KIND.into(),
            text: String::new(),
        });
        let pairs = [
            QuoteAdminAnswer {
                result: Some(busy_status()),
                ..fetched.clone()
            },
            QuoteAdminAnswer {
                error: error.clone(),
                ..fetched.clone()
            },
            QuoteAdminAnswer {
                request_id: 42,
                result: Some(busy_status()),
                fetch: Some(busy_fetch()),
                error,
            },
        ];
        for (i, a) in pairs.iter().enumerate() {
            assert!(a.validate().is_err(), "case {i} passed");
            assert_eq!(
                QuoteAdminAnswer::decode(&a.encode().unwrap()).unwrap_err().reason(),
                "invalid_quote_message",
                "case {i}"
            );
        }
        // A fetch status with fields this version does not know still decodes.
        let newer = QuoteAdminAnswer::decode(br#"{"request_id":9,"fetch":{"market":"cna","quota":{"gateway":300},"symbols":[{"symbol":"000001","reasons":["held"]}]}}"#).unwrap();
        let f = newer.fetch.unwrap();
        assert_eq!(
            (
                f.market.as_str(),
                f.symbols[0].symbol.as_str(),
                f.symbols[0].tier,
                f.rounds.len()
            ),
            ("cna", "000001", None, 0)
        );
    }

    #[test]
    fn fetch_status_matches_the_specification_example() {
        let status: FetchStatus = serde_json::from_str(FETCH_EXAMPLE).unwrap();
        status.validate().unwrap();
        assert_eq!(
            (
                status.trading_day,
                status.state.as_str(),
                status.capacity.budget_ms,
                status.settings.overflow.as_str()
            ),
            (20261102, "open", 270_000, "stretch")
        );
        assert_eq!(
            status.round.as_ref().map(|r| (r.done, r.total, r.need_ms)),
            Some((40, 123, 41_200))
        );
        assert_eq!(status.rounds[0].need_ms, 140_500);
        let src = &status.sources[0];
        assert_eq!(
            (
                src.breaker.until_us,
                src.clock_skew_ms,
                src.today.latency_ms.buckets.len(),
                src.rank
            ),
            (None, Some(812), MAX_FETCH_LATENCY_BUCKETS, 0)
        );
        assert_eq!(src.today.latency_ms.buckets[7], (None, 0));
        let sym = &status.symbols[0];
        assert_eq!(
            (
                sym.tier,
                sym.subscribers.len(),
                sym.lingering_until_us,
                sym.recent[0].bar_lag_s
            ),
            (Some(1), 2, None, Some(30))
        );
        let rv = status.revise.as_ref().unwrap();
        assert_eq!(
            (
                rv.enabled,
                rv.source.as_str(),
                rv.at.as_str(),
                rv.day,
                rv.state.as_str()
            ),
            (true, "sse", "15:20", Some(20261030), "idle")
        );
        assert_eq!(
            (
                rv.symbols,
                rv.served,
                rv.changed,
                rv.relabeled,
                rv.inserted,
                rv.failed,
                rv.attempts
            ),
            (120, 64, 410, 2662, 0, 0, 1)
        );
        // Written back, it is the example again: absent values are `null`, never left out.
        let back: Value = serde_json::to_value(&status).unwrap();
        assert_eq!(back, serde_json::from_str::<Value>(FETCH_EXAMPLE).unwrap());
        let empty: Value = serde_json::to_value(FetchStatus::default()).unwrap();
        assert_eq!(
            (
                empty["round"].clone(),
                empty["next_round"].clone(),
                empty["today"]["capacity_high_us"].clone(),
                empty["revise"].clone()
            ),
            (Value::Null, Value::Null, Value::Null, Value::Null)
        );
        // A status without `revise` (a service without the revision) reads as `None`; a revision
        // without its counts reads them as zero.
        let mut older: Value = serde_json::from_str(FETCH_EXAMPLE).unwrap();
        older.as_object_mut().unwrap().remove("revise");
        assert_eq!(serde_json::from_value::<FetchStatus>(older).unwrap().revise, None);
        let partial: FetchRevise = serde_json::from_str(r#"{"enabled":false,"state":"off","plan":"x"}"#).unwrap();
        assert_eq!(
            (
                partial.state.as_str(),
                partial.day,
                partial.changed,
                partial.finished_us
            ),
            ("off", None, 0, None)
        );
        // A busy status round-trips.
        let busy = busy_fetch();
        busy.validate().unwrap();
        let text = serde_json::to_string(&busy).unwrap();
        assert!(
            text.contains(r#""buckets":[[100,90],[200,0],[500,0],[1000,0],[2000,0],[5000,10],[10000,0],[null,0]]"#),
            "{text}"
        );
        assert!(
            text.contains(r#""name":"sina","role":"fallback","rank":2,"serving":false"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<FetchStatus>(&text).unwrap(), busy);
        // A source without `rank` reads as rank 0.
        let older: FetchSource = serde_json::from_str(r#"{"name":"sina","role":"fallback","serving":false}"#).unwrap();
        assert_eq!(
            (older.name.as_str(), older.role.as_str(), older.rank),
            ("sina", "fallback", 0)
        );
    }

    #[test]
    fn fetch_status_limits() {
        let base = busy_fetch();
        let mut at_limits = base.clone();
        at_limits.sources = vec![base.sources[0].clone(); MAX_FETCH_SOURCES];
        at_limits.symbols = vec![base.symbols[0].clone(); MAX_FETCH_SYMBOLS];
        at_limits.validate().unwrap();
        let mut many_buckets = base.clone();
        many_buckets.sources[1].today.latency_ms.buckets.push((None, 0));
        let mut long_ring = base.clone();
        long_ring.symbols[2].recent.push(FetchRecent::default());
        let over = [
            FetchStatus {
                rounds: vec![base.rounds[0].clone(); MAX_FETCH_ROUNDS + 1],
                ..base.clone()
            },
            FetchStatus {
                sources: vec![base.sources[0].clone(); MAX_FETCH_SOURCES + 1],
                ..base.clone()
            },
            FetchStatus {
                symbols: vec![base.symbols[0].clone(); MAX_FETCH_SYMBOLS + 1],
                ..base.clone()
            },
            many_buckets,
            long_ring,
        ];
        for (i, s) in over.into_iter().enumerate() {
            assert!(s.validate().is_err(), "case {i} passed");
            let answer = QuoteAdminAnswer::fetched(1, s);
            assert_eq!(
                QuoteAdminAnswer::decode(&answer.encode().unwrap())
                    .unwrap_err()
                    .reason(),
                "invalid_quote_message",
                "case {i}"
            );
        }
    }

    #[test]
    fn calendar_status_matches_the_specification_example() {
        let status: CalendarStatus = serde_json::from_str(EXAMPLE).unwrap();
        status.validate().unwrap();
        assert_eq!(
            (status.calendar_version, status.enabled, status.years.len()),
            (3, true, 3)
        );
        let y2025 = &status.years[0];
        assert_eq!(
            (y2025.state, y2025.revision, y2025.holiday_count, y2025.notice_date),
            (YearState::Applied, Some(1), Some(19), Some(d(2024, 12, 23)))
        );
        assert_eq!(y2025.source.as_deref(), Some("sse"));
        assert_eq!(status.years[1].replaced_source.as_deref(), Some("file"));
        let y2027 = &status.years[2];
        assert_eq!(
            (y2027.state, y2027.revision, y2027.provisional.clone()),
            (YearState::Missing, None, vec![d(2027, 1, 1)])
        );
        assert_eq!(
            status.last_run.as_ref().map(|r| (r.trigger.as_str(), r.requests)),
            Some(("startup", 15))
        );
        assert_eq!((status.next_run_us, status.retry), (Some(1_796_823_000_000_000), None));
        assert_eq!(status.upcoming_holidays, vec![d(2027, 1, 1)]);
        // Written back, it is the example again (fields absent from a year stay absent).
        let back: Value = serde_json::to_value(&status).unwrap();
        assert_eq!(back, serde_json::from_str::<Value>(EXAMPLE).unwrap());
        // A filled status round-trips too.
        let busy = busy_status();
        busy.validate().unwrap();
        let text = serde_json::to_string(&busy).unwrap();
        assert!(
            text.contains(r#""retry":{"attempt":2,"next_us":1797800240000000}"#),
            "{text}"
        );
        assert!(text.contains(r#""next_run_us":null"#), "{text}");
        assert!(
            text.contains(r#""added":["2027-01-01","2027-02-08"],"removed":[]"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CalendarStatus>(&text).unwrap(), busy);
    }

    #[test]
    fn unknown_states_and_fields_are_tolerated() {
        let text = r#"{"market":"cna","as_of_us":1,"years":[{"year":2028,"state":"archived","weekdays":250}],"source_health":{"sse":"ok"}}"#;
        let status: CalendarStatus = serde_json::from_str(text).unwrap();
        assert_eq!(status.years[0].state, YearState::Unknown);
        assert!(!status.enabled && status.pending.is_empty() && status.last_run.is_none());
        for s in [
            YearState::Applied,
            YearState::WaitingSzse,
            YearState::PendingAdmin,
            YearState::Missing,
        ] {
            assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{}\"", s.as_str()));
        }
        assert!(serde_json::from_str::<CalendarStatus>(
            r#"{"market":"cna","as_of_us":1,"upcoming_holidays":["2027/01/01"]}"#
        )
        .is_err());
    }

    #[test]
    fn calendar_status_limits() {
        let base = busy_status();
        let year = YearStatus {
            year: 2027,
            state: YearState::Missing,
            ..YearStatus::default()
        };
        let mut at_limits = base.clone();
        at_limits.years = vec![year.clone(); MAX_STATUS_YEARS];
        at_limits.pending = vec![base.pending[0].clone(); MAX_STATUS_PENDING];
        at_limits.alerts = vec![base.alerts[0].clone(); MAX_STATUS_ALERTS];
        at_limits.overrides = vec![base.overrides[0].clone(); MAX_STATUS_OVERRIDES];
        at_limits.upcoming_holidays = vec![d(2027, 1, 1); MAX_UPCOMING_HOLIDAYS];
        at_limits.validate().unwrap();
        let mut too_many_dates = base.clone();
        too_many_dates.pending[0].added = vec![d(2027, 1, 1); MAX_STATUS_DATES + 1];
        let over = [
            CalendarStatus {
                years: vec![year.clone(); MAX_STATUS_YEARS + 1],
                ..base.clone()
            },
            CalendarStatus {
                pending: vec![base.pending[0].clone(); MAX_STATUS_PENDING + 1],
                ..base.clone()
            },
            CalendarStatus {
                alerts: vec![base.alerts[0].clone(); MAX_STATUS_ALERTS + 1],
                ..base.clone()
            },
            CalendarStatus {
                overrides: vec![base.overrides[0].clone(); MAX_STATUS_OVERRIDES + 1],
                ..base.clone()
            },
            CalendarStatus {
                upcoming_holidays: vec![d(2027, 1, 1); MAX_UPCOMING_HOLIDAYS + 1],
                ..base.clone()
            },
            CalendarStatus {
                years: vec![YearStatus {
                    provisional: vec![d(2027, 1, 1); MAX_STATUS_DATES + 1],
                    ..year
                }],
                ..base.clone()
            },
            too_many_dates,
        ];
        for (i, s) in over.into_iter().enumerate() {
            assert!(s.validate().is_err(), "case {i} passed");
            let answer = QuoteAdminAnswer::ok(1, s);
            assert_eq!(
                QuoteAdminAnswer::decode(&answer.encode().unwrap())
                    .unwrap_err()
                    .reason(),
                "invalid_quote_message",
                "case {i}"
            );
        }
    }
}
