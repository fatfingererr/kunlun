//! Queries to kunlun-data (K23 from the gateway and kunlun-position; the K12 query path of the data
//! listener).
//!
//! ```text
//! request = [0x11 PayloadKind::DataQuery][UTF-8 JSON of one DataQuery]   (send_request)
//! answer  = UTF-8 JSON of the kind's result                  (reply bytes of commit_with_reply)
//! ```
//!
//! [`DataQuery`] is tagged by `"kind"`:
//!
//! | `kind` | Sender | Query | Answer |
//! |---|---|---|---|
//! | `cna_bars` | gateway, kunlun-position (K23) | One page of A-share bars of one symbol ([`BarsQuery`]) | [`BarsPage`] |
//! | `cna_instrument_days`, `cna_instruments` | gateway (K23), kunlun-system (K12) | The days and the rows of the A-share instrument master ([`instrument`]) | [`instrument::InstrumentDays`], [`instrument::InstrumentsPage`] |
//! | `cna_fills` | gateway (K23) | One page of the A-share fills of one account in one symbol ([`fills`]) | [`fills::FillsPage`] |
//! | `position_fund_days` | kunlun-system (K12, `system_store` channel) | One page of the ended days of one fund, or of one account of it (`full_account`), in one market and currency, completed where a day has no day summary ([`position`]) | [`position::FundDaysPage`] |
//! | `system_state`, `system_ledger_events`, `system_ledger_txn`, `system_audit`, `system_publications`, `system_publication`, `system_digest`, `system_risk_events`, `system_risk_baseline`, `system_task_revisions`, `system_task_evals` | kunlun-system (K12, `system_store` channel) | Reads of the system store ([`system`]) | The kind's answer in [`system`] |
//!
//! ```json
//! { "kind": "cna_bars", "request_id": 9, "market": 2, "symbol": "600519", "period_s": 300,
//!   "from_us": 1793583000000000, "to_us": 1793595600000000, "cursor_us": 0, "limit": 500 }
//! ```
//!
//! # Bar pages
//!
//! | Rule | Meaning |
//! |---|---|
//! | Range | Bars lying wholly inside `[from_us, to_us]`: `bar_end - period >= from_us` and `bar_end <= to_us`; both ends are UTC microseconds on whole minutes |
//! | Cursor | Keyset paging driven by the client: a page holds bars with `bar_end > cursor_us` (exclusive); `0` starts at the beginning; the next page starts from the page's `next_cursor_us`, the end of its last bar |
//! | Size | `limit` bars (0 = [`BARS_DEFAULT_LIMIT`], at most [`BARS_MAX_LIMIT`]) and at most [`BARS_MAX_PAGE_BYTES`] of client wire bars ([`BAR_WIRE_LEN`] each) |
//! | More | The server reads `limit + 1` rows; the extra row sets `has_more` |
//! | Forming bar | Only complete bars unless `include_forming` |
//! | Period | Only 300 s (5-minute) bars; any other period is [`BarsResult::UnsupportedPeriod`] |
//!
//! A query ends with `has_more = false` (no waiting for a timeout); an empty page with
//! [`BarsResult::Ok`] means the range simply has no bars (holiday, lunch break, before the open).
//!
//! [`BarsResult`] tells why there are no bars; the same codes travel on the client wire
//! (`BarsResponse.result`).

pub mod fills;
pub mod instrument;
pub mod position;
pub mod system;

use serde::{Deserialize, Serialize};

use crate::payload_kind::PayloadKind;
use crate::quote::cna::{period_us, CnaBar, CNA_BAR_PERIOD_S, CNA_MARKET};
use crate::quote::{check_text, MAX_SYMBOL_CHARS};

/// Bars per page when the query leaves `limit` at 0.
pub const BARS_DEFAULT_LIMIT: u16 = 500;
/// Most bars per page.
pub const BARS_MAX_LIMIT: u16 = 1_000;
/// Byte budget of the bars of one client page.
pub const BARS_MAX_PAGE_BYTES: usize = 48 * 1024;
/// Bytes of one bar on the client wire: `bar_end_us`, four prices, `volume`, `final`.
pub const BAR_WIRE_LEN: usize = 8 + 4 * 9 + 8 + 1;
/// One minute in microseconds; range ends must be multiples of it.
pub const MINUTE_US: i64 = 60_000_000;

/// A query to kunlun-data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataQuery {
    /// One page of A-share bars.
    CnaBars(BarsQuery),
    /// The days of the A-share instrument master.
    CnaInstrumentDays(instrument::InstrumentDaysQuery),
    /// One page of the rows of one day of the A-share instrument master.
    CnaInstruments(instrument::InstrumentsQuery),
    /// One page of the A-share fills of one account in one symbol.
    CnaFills(fills::FillsQuery),
    /// One page of the ended days of one fund.
    PositionFundDays(position::FundDaysQuery),
    /// One page of one table of the system store.
    SystemState(system::SystemStateQuery),
    /// Ledger events within a fund scope.
    SystemLedgerEvents(system::LedgerEventsQuery),
    /// One ledger transaction with all its rows.
    SystemLedgerTxn(system::LedgerTxnQuery),
    /// Audit rows within a fund scope.
    SystemAudit(system::AuditQuery),
    /// Directory publications without payloads.
    SystemPublications(system::PublicationsQuery),
    /// One directory publication with stored pushes.
    SystemPublication(system::PublicationQuery),
    /// Totals for the business reconciliation.
    SystemDigest(system::DigestQuery),
    /// Risk setting events within a fund scope.
    SystemRiskEvents(system::RiskEventsQuery),
    /// The risk baseline rows of one day.
    SystemRiskBaseline(system::RiskBaselineQuery),
    /// Task revisions within a fund scope.
    SystemTaskRevisions(system::TaskRevisionsQuery),
    /// Daily task judgements within a fund scope.
    SystemTaskEvals(system::TaskEvalsQuery),
}

impl DataQuery {
    /// Envelope payload: `[0x11][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(256);
        out.push(PayloadKind::DataQuery.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload; a system query that breaks a message rule is
    /// [`DataQueryError::Invalid`] (the rules of a bar query are answered with a [`BarsResult`],
    /// those of an instrument query with an [`instrument::InstrumentsResult`], those of a fill or
    /// fund days query with its page's `result`).
    pub fn decode(payload: &[u8]) -> Result<Self, DataQueryError> {
        let (&first, body) = payload.split_first().ok_or(DataQueryError::Empty)?;
        if first != PayloadKind::DataQuery.as_u8() {
            return Err(DataQueryError::Kind(first));
        }
        let query: Self = serde_json::from_slice(body).map_err(|e| DataQueryError::Json(e.to_string()))?;
        query.validate().map_err(DataQueryError::Invalid)?;
        Ok(query)
    }

    /// Checks the message rules of a system query.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            DataQuery::CnaBars(_)
            | DataQuery::CnaInstrumentDays(_)
            | DataQuery::CnaInstruments(_)
            | DataQuery::CnaFills(_)
            | DataQuery::PositionFundDays(_) => Ok(()),
            DataQuery::SystemState(q) => q.validate(),
            DataQuery::SystemLedgerEvents(q) => q.validate(),
            DataQuery::SystemLedgerTxn(q) => q.validate(),
            DataQuery::SystemAudit(q) => q.validate(),
            DataQuery::SystemPublications(q) => q.validate(),
            DataQuery::SystemPublication(_) | DataQuery::SystemDigest(_) => Ok(()),
            DataQuery::SystemRiskEvents(q) => q.validate(),
            DataQuery::SystemRiskBaseline(q) => q.validate(),
            DataQuery::SystemTaskRevisions(q) => q.validate(),
            DataQuery::SystemTaskEvals(q) => q.validate(),
        }
    }

    /// `request_id` of the query.
    pub fn request_id(&self) -> u64 {
        match self {
            DataQuery::CnaBars(q) => q.request_id,
            DataQuery::CnaInstrumentDays(q) => q.request_id,
            DataQuery::CnaInstruments(q) => q.request_id,
            DataQuery::CnaFills(q) => q.request_id,
            DataQuery::PositionFundDays(q) => q.request_id,
            DataQuery::SystemState(q) => q.request_id,
            DataQuery::SystemLedgerEvents(q) => q.request_id,
            DataQuery::SystemLedgerTxn(q) => q.request_id,
            DataQuery::SystemAudit(q) => q.request_id,
            DataQuery::SystemPublications(q) => q.request_id,
            DataQuery::SystemPublication(q) => q.request_id,
            DataQuery::SystemDigest(q) => q.request_id,
            DataQuery::SystemRiskEvents(q) => q.request_id,
            DataQuery::SystemRiskBaseline(q) => q.request_id,
            DataQuery::SystemTaskRevisions(q) => q.request_id,
            DataQuery::SystemTaskEvals(q) => q.request_id,
        }
    }

    /// The `kind` of the query, as on the wire.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            DataQuery::CnaBars(_) => "cna_bars",
            DataQuery::CnaInstrumentDays(_) => "cna_instrument_days",
            DataQuery::CnaInstruments(_) => "cna_instruments",
            DataQuery::CnaFills(_) => "cna_fills",
            DataQuery::PositionFundDays(_) => "position_fund_days",
            DataQuery::SystemState(_) => "system_state",
            DataQuery::SystemLedgerEvents(_) => "system_ledger_events",
            DataQuery::SystemLedgerTxn(_) => "system_ledger_txn",
            DataQuery::SystemAudit(_) => "system_audit",
            DataQuery::SystemPublications(_) => "system_publications",
            DataQuery::SystemPublication(_) => "system_publication",
            DataQuery::SystemDigest(_) => "system_digest",
            DataQuery::SystemRiskEvents(_) => "system_risk_events",
            DataQuery::SystemRiskBaseline(_) => "system_risk_baseline",
            DataQuery::SystemTaskRevisions(_) => "system_task_revisions",
            DataQuery::SystemTaskEvals(_) => "system_task_evals",
        }
    }

    /// Whether the query reads the system store (sent by kunlun-system only); the bar and
    /// instrument queries read kunlun-quote's database instead, the fill and fund days queries
    /// kunlun-data's own.
    pub const fn is_system(&self) -> bool {
        !matches!(
            self,
            DataQuery::CnaBars(_)
                | DataQuery::CnaInstrumentDays(_)
                | DataQuery::CnaInstruments(_)
                | DataQuery::CnaFills(_)
                | DataQuery::PositionFundDays(_)
        )
    }
}

/// Why a payload is not a usable data query or answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DataQueryError {
    /// No bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte is not `PayloadKind::DataQuery`.
    #[error("payload kind {0:#04x} is not DataQuery (0x11)")]
    Kind(u8),
    /// The body is not the expected JSON (also an unknown query kind).
    #[error("payload is not a data query message: {0}")]
    Json(String),
    /// The message decoded but breaks a message rule.
    #[error("invalid data query message: {0}")]
    Invalid(String),
}

/// One page of bars of one symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarsQuery {
    /// Chosen by the sender and echoed in the page.
    pub request_id: u64,
    /// Market code (2 A-shares).
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Bar period in seconds.
    pub period_s: u32,
    /// Start of the range (UTC unix microseconds, whole minute).
    pub from_us: i64,
    /// End of the range (UTC unix microseconds, whole minute).
    pub to_us: i64,
    /// Bars ending after this time only (exclusive); 0 starts at `from_us`.
    #[serde(default)]
    pub cursor_us: i64,
    /// Bars per page; 0 means [`BARS_DEFAULT_LIMIT`].
    #[serde(default)]
    pub limit: u16,
    /// Also return the last bar while it is still forming.
    #[serde(default)]
    pub include_forming: bool,
}

impl BarsQuery {
    /// Check the query: a known market and a well-formed symbol ([`BarsResult::UnknownSymbol`]),
    /// a 300 s period ([`BarsResult::UnsupportedPeriod`]), and a range on whole minutes with
    /// `from_us <= to_us` and the cursor 0 or inside the range ([`BarsResult::InvalidRange`]).
    pub fn check(&self) -> Result<(), BarsResult> {
        if self.market != CNA_MARKET || check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS).is_err() {
            return Err(BarsResult::UnknownSymbol);
        }
        if self.period_s != CNA_BAR_PERIOD_S {
            return Err(BarsResult::UnsupportedPeriod);
        }
        let aligned = |t: i64| t >= 0 && t % MINUTE_US == 0;
        if !aligned(self.from_us) || !aligned(self.to_us) || self.from_us > self.to_us {
            return Err(BarsResult::InvalidRange);
        }
        if self.cursor_us != 0 && !(self.from_us..=self.to_us).contains(&self.cursor_us) {
            return Err(BarsResult::InvalidRange);
        }
        Ok(())
    }

    /// Bars of this page: `limit` (0 = default) capped by `max` and [`BARS_MAX_LIMIT`].
    pub fn effective_limit(&self, max: u16) -> u16 {
        let want = if self.limit == 0 {
            BARS_DEFAULT_LIMIT
        } else {
            self.limit
        };
        want.min(max.max(1)).min(BARS_MAX_LIMIT)
    }

    /// Whether a bar ending at `bar_end_us` belongs to this page: wholly inside the range and
    /// after the cursor.
    pub fn wants(&self, bar_end_us: i64) -> bool {
        bar_end_us - period_us(self.period_s) >= self.from_us && bar_end_us <= self.to_us && bar_end_us > self.cursor_us
    }
}

/// Outcome of a bar query; the same codes travel on the client wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum BarsResult {
    /// Bars found, or the range has none (`bars` empty, `has_more` false).
    Ok = 0,
    /// The symbol is malformed or never had a bar.
    UnknownSymbol = 1,
    /// The period does not exist.
    UnsupportedPeriod = 2,
    /// `from` after `to`, an end not on a whole minute, or the cursor outside the range.
    InvalidRange = 3,
    /// No readable bar store (not configured, database down, schema too old) or no link to it.
    Unavailable = 4,
    /// Too many queries of the session at once or per second.
    RateLimited = 5,
}

impl BarsResult {
    /// Every result, in code order.
    pub const ALL: [BarsResult; 6] = [
        BarsResult::Ok,
        BarsResult::UnknownSymbol,
        BarsResult::UnsupportedPeriod,
        BarsResult::InvalidRange,
        BarsResult::Unavailable,
        BarsResult::RateLimited,
    ];

    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Name used in JSON, logs and metrics (`ok`, `unknown_symbol`, ...).
    pub const fn as_str(self) -> &'static str {
        match self {
            BarsResult::Ok => "ok",
            BarsResult::UnknownSymbol => "unknown_symbol",
            BarsResult::UnsupportedPeriod => "unsupported_period",
            BarsResult::InvalidRange => "invalid_range",
            BarsResult::Unavailable => "unavailable",
            BarsResult::RateLimited => "rate_limited",
        }
    }

    /// Result of a wire code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => BarsResult::Ok,
            1 => BarsResult::UnknownSymbol,
            2 => BarsResult::UnsupportedPeriod,
            3 => BarsResult::InvalidRange,
            4 => BarsResult::Unavailable,
            5 => BarsResult::RateLimited,
            _ => {
                return None;
            }
        })
    }
}

/// The answer to a [`BarsQuery`] (reply bytes, no kind byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: BarsResult,
    /// Bars in ascending `bar_end_us`.
    #[serde(default)]
    pub bars: Vec<CnaBar>,
    /// Cursor of the next page: the end of the last bar of this one (the query's cursor when empty).
    #[serde(default)]
    pub next_cursor_us: i64,
    /// Whether more bars follow in the range.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl BarsPage {
    /// A page without bars.
    pub fn empty(request_id: u64, result: BarsResult, cursor_us: i64, detail: impl Into<String>) -> Self {
        Self {
            request_id,
            result,
            bars: Vec::new(),
            next_cursor_us: cursor_us,
            has_more: false,
            detail: detail.into(),
        }
    }

    /// A page built from `rows`: bars of the query in ascending `bar_end_us`, read with
    /// `limit + 1` rows. At most `limit` bars and [`BARS_MAX_PAGE_BYTES`] of wire bars are kept;
    /// any row left over sets `has_more`.
    pub fn from_rows(query: &BarsQuery, mut rows: Vec<CnaBar>, limit: u16) -> Self {
        let take = usize::from(limit.max(1)).min(BARS_MAX_PAGE_BYTES / BAR_WIRE_LEN);
        let has_more = rows.len() > take;
        rows.truncate(take);
        let next_cursor_us = rows.last().map_or(query.cursor_us, |b| b.bar_end_us);
        Self {
            request_id: query.request_id,
            result: BarsResult::Ok,
            bars: rows,
            next_cursor_us,
            has_more,
            detail: String::new(),
        }
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes and check that the bars ascend.
    pub fn decode(bytes: &[u8]) -> Result<Self, DataQueryError> {
        if bytes.is_empty() {
            return Err(DataQueryError::Empty);
        }
        let page: Self = serde_json::from_slice(bytes).map_err(|e| DataQueryError::Json(e.to_string()))?;
        if page.bars.len() > usize::from(BARS_MAX_LIMIT) {
            return Err(DataQueryError::Invalid(format!(
                "{} bars; at most {BARS_MAX_LIMIT} are allowed",
                page.bars.len()
            )));
        }
        if page.bars.windows(2).any(|w| w[0].bar_end_us >= w[1].bar_end_us) {
            return Err(DataQueryError::Invalid(
                "bars are not in ascending bar_end_us order".into(),
            ));
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-02 09:30 and 15:00 Shanghai (01:30 and 07:00 UTC).
    const OPEN: i64 = 1_793_583_000_000_000;
    const CLOSE: i64 = 1_793_602_800_000_000;
    const P: i64 = 300_000_000;

    fn query() -> BarsQuery {
        BarsQuery {
            request_id: 9,
            market: 2,
            symbol: "600519".into(),
            period_s: 300,
            from_us: OPEN,
            to_us: OPEN + 30 * MINUTE_US,
            cursor_us: 0,
            limit: 0,
            include_forming: false,
        }
    }

    fn bar(end: i64) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: "1.00".into(),
            high: "1.00".into(),
            low: "1.00".into(),
            close: "1.00".into(),
            volume: 1,
            is_final: true,
            rev: 1,
        }
    }

    #[test]
    fn query_round_trips_with_its_kind_byte() {
        let q = DataQuery::CnaBars(query());
        let bytes = q.encode().unwrap();
        assert_eq!(bytes[0], 0x11);
        assert_eq!(
            &bytes[1..],
            br#"{"kind":"cna_bars","request_id":9,"market":2,"symbol":"600519","period_s":300,"from_us":1793583000000000,"to_us":1793584800000000,"cursor_us":0,"limit":0,"include_forming":false}"#
        );
        assert_eq!(DataQuery::decode(&bytes).unwrap(), q);
        assert_eq!((q.request_id(), q.kind_name(), q.is_system()), (9, "cna_bars", false));
        // Optional fields may be omitted.
        let min =
            br#"{"kind":"cna_bars","request_id":1,"market":2,"symbol":"600519","period_s":300,"from_us":0,"to_us":0}"#;
        let mut p = vec![0x11];
        p.extend_from_slice(min);
        let DataQuery::CnaBars(m) = DataQuery::decode(&p).unwrap() else {
            panic!("not a bar query")
        };
        assert_eq!((m.cursor_us, m.limit, m.include_forming), (0, 0, false));
        assert_eq!(DataQuery::decode(&[]).unwrap_err(), DataQueryError::Empty);
        assert_eq!(DataQuery::decode(b"\x10{}").unwrap_err(), DataQueryError::Kind(0x10));
        assert!(matches!(
            DataQuery::decode(b"\x11{\"kind\":\"fx_ticks\"}"),
            Err(DataQueryError::Json(_))
        ));
    }

    #[test]
    fn range_rules() {
        assert_eq!(query().check(), Ok(()));
        let cases = [
            (BarsQuery { market: 1, ..query() }, BarsResult::UnknownSymbol),
            (
                BarsQuery {
                    symbol: String::new(),
                    ..query()
                },
                BarsResult::UnknownSymbol,
            ),
            (
                BarsQuery {
                    period_s: 60,
                    ..query()
                },
                BarsResult::UnsupportedPeriod,
            ),
            (
                BarsQuery {
                    from_us: OPEN + 1,
                    ..query()
                },
                BarsResult::InvalidRange,
            ),
            (
                BarsQuery {
                    to_us: OPEN + 30 * MINUTE_US + 1_000_000,
                    ..query()
                },
                BarsResult::InvalidRange,
            ),
            (
                BarsQuery {
                    from_us: OPEN + MINUTE_US,
                    to_us: OPEN,
                    ..query()
                },
                BarsResult::InvalidRange,
            ),
            (
                BarsQuery {
                    cursor_us: OPEN - P,
                    ..query()
                },
                BarsResult::InvalidRange,
            ),
            (
                BarsQuery {
                    cursor_us: CLOSE,
                    ..query()
                },
                BarsResult::InvalidRange,
            ),
        ];
        for (q, want) in cases {
            assert_eq!(q.check(), Err(want), "{q:?}");
        }
        assert_eq!(
            BarsQuery {
                from_us: OPEN,
                to_us: OPEN,
                ..query()
            }
            .check(),
            Ok(()),
            "an empty range is valid"
        );
        // 09:30-10:00 holds the bars ending 09:35 ... 10:00: six bars wholly inside.
        let q = query();
        let ends: Vec<i64> = (0..10).map(|i| OPEN + i * P).filter(|e| q.wants(*e)).collect();
        assert_eq!(ends, (1..=6).map(|i| OPEN + i * P).collect::<Vec<_>>());
        // After a cursor, exclusive.
        let q = BarsQuery {
            cursor_us: OPEN + 2 * P,
            ..query()
        };
        assert!(!q.wants(OPEN + 2 * P) && q.wants(OPEN + 3 * P));
    }

    #[test]
    fn limits_and_pages() {
        assert_eq!(query().effective_limit(1_000), 500);
        assert_eq!(
            BarsQuery {
                limit: 2_000,
                ..query()
            }
            .effective_limit(5_000),
            1_000
        );
        assert_eq!(BarsQuery { limit: 800, ..query() }.effective_limit(600), 600);
        assert_eq!(BarsQuery { limit: 7, ..query() }.effective_limit(0), 1);
        // limit + 1 rows: the extra row sets has_more and the cursor is the last bar kept.
        let q = BarsQuery { limit: 2, ..query() };
        let rows = vec![bar(OPEN + P), bar(OPEN + 2 * P), bar(OPEN + 3 * P)];
        let page = BarsPage::from_rows(&q, rows, q.effective_limit(1_000));
        assert_eq!(
            (page.bars.len(), page.has_more, page.next_cursor_us),
            (2, true, OPEN + 2 * P)
        );
        let last = BarsPage::from_rows(
            &BarsQuery {
                cursor_us: OPEN + 2 * P,
                ..q.clone()
            },
            vec![bar(OPEN + 3 * P)],
            2,
        );
        assert_eq!(
            (last.bars.len(), last.has_more, last.next_cursor_us),
            (1, false, OPEN + 3 * P)
        );
        let none = BarsPage::from_rows(
            &BarsQuery {
                cursor_us: OPEN + 3 * P,
                ..q
            },
            vec![],
            2,
        );
        assert_eq!(
            (none.result, none.has_more, none.next_cursor_us),
            (BarsResult::Ok, false, OPEN + 3 * P)
        );
        // The byte budget keeps a page inside one client frame.
        let many: Vec<CnaBar> = (1..=1_001).map(|i| bar(OPEN + i * P)).collect();
        let page = BarsPage::from_rows(&query(), many, 1_000);
        assert_eq!(page.bars.len(), BARS_MAX_PAGE_BYTES / BAR_WIRE_LEN);
        assert!(page.has_more);
        assert_eq!(BAR_WIRE_LEN, 53);
    }

    #[test]
    fn page_json_and_results() {
        let page = BarsPage::from_rows(&query(), vec![bar(OPEN + P)], 500);
        let bytes = page.encode().unwrap();
        assert_eq!(BarsPage::decode(&bytes).unwrap(), page);
        let down = BarsPage::empty(9, BarsResult::Unavailable, 0, "bar store not configured");
        let text = String::from_utf8(down.encode().unwrap()).unwrap();
        assert_eq!(
            text,
            r#"{"request_id":9,"result":"unavailable","bars":[],"next_cursor_us":0,"has_more":false,"detail":"bar store not configured"}"#
        );
        assert_eq!(BarsPage::decode(text.as_bytes()).unwrap(), down);
        let unordered = BarsPage {
            bars: vec![bar(OPEN + 2 * P), bar(OPEN + P)],
            ..page
        };
        assert!(matches!(
            BarsPage::decode(&unordered.encode().unwrap()),
            Err(DataQueryError::Invalid(_))
        ));
        assert_eq!(BarsPage::decode(b"").unwrap_err(), DataQueryError::Empty);
        for r in BarsResult::ALL {
            assert_eq!(BarsResult::from_u8(r.as_u8()), Some(r));
            assert_eq!(
                serde_json::to_value(r).unwrap(),
                r.as_str(),
                "the name is the JSON name"
            );
        }
        assert_eq!(BarsResult::from_u8(6), None);
        assert_eq!((BarsResult::Ok.as_u8(), BarsResult::RateLimited.as_u8()), (0, 5));
    }
}
