//! Fill history: the `cna_fills` kind of [`super::DataQuery`], with which the gateway (K23, for
//! client message `0x24`) reads the A-share fills of the session's account in one symbol from the
//! `position_fill` table kunlun-data keeps for kunlun-position.
//!
//! ```json
//! { "kind": "cna_fills", "request_id": 12, "full_account": "A0010000001", "symbol": "600519",
//!   "from_us": 1793583000000000, "to_us": 1793669400000000, "cursor": "", "limit": 1000, "max_bytes": 49152 }
//! { "request_id": 12, "result": "ok",
//!   "rows": [ { "exec_id": "F202611020000000007", "order_id": 9, "side": 1, "trade_class": 0,
//!               "qty": 300, "px": "1455.0000000000", "transact_us": 1793584020000000 } ],
//!   "next_cursor": "1793584020000000:F202611020000000007", "has_more": false }
//! ```
//!
//! # Pages
//!
//! | Rule | Meaning |
//! |---|---|
//! | Account | Only the fills of `full_account`; the gateway sets it to the account the connection logged in as |
//! | Range | Fills with `from_us <= transact_us < to_us` (UTC microseconds, `0 <= from_us < to_us`) |
//! | Order | Ascending `(transact_us, exec_id)` |
//! | Cursor | Keyset paging driven by the client: a page holds the fills after `cursor` (exclusive; empty for the first page), which is `"{transact_us}:{exec_id}"` of the last fill of the page before ([`fill_cursor`]) |
//! | Size | `limit` fills (0 = [`FILLS_DEFAULT_LIMIT`], at most [`FILLS_MAX_LIMIT`]) and, with `max_bytes` set, no more client wire bytes than that ([`FillRecord::wire_len`]) |
//! | More | One fill more than the page holds sets `has_more`; `next_cursor` is that of the page's last fill |
//!
//! A page ends with `has_more = false`; an empty page with `ok` means the range has no fills of
//! the account in the symbol. `px` is the fill price as a decimal string (the column's ten
//! decimal places), `side` 1 buy and 2 sell, `trade_class` 0 cash, 1 margin buy, 2 short sale.
//!
//! | `result` | Meaning |
//! |---|---|
//! | `ok` | The page (may be empty) |
//! | `unavailable` | The data service cannot read the fills (database down, over the time limit, too many queries waiting) or the gateway has no link to it; `detail` says why |
//! | `invalid` | A symbol that is not an A-share code, an account that is not one, a malformed range or cursor |
//! | `rate_limited` | The gateway refused the page (too many per second or open at once); never sent by the data service |
//!
//! The same codes travel on the client wire (`FillsResponse.result`).

use serde::{Deserialize, Serialize};

use crate::account_id::FullAccount;
use crate::quote::{check_text, MAX_SYMBOL_CHARS};

use super::DataQueryError;

/// Fills per page when the query leaves `limit` at 0.
pub const FILLS_DEFAULT_LIMIT: u32 = 1_000;
/// Most fills per page.
pub const FILLS_MAX_LIMIT: u32 = 2_000;
/// Byte budget of the fills of one client page (`0xA5`), which the gateway sends as `max_bytes`.
pub const FILLS_MAX_PAGE_BYTES: u32 = 48 * 1024;
/// Longest ExecID (tag 17) a fill may carry, as the `position_fill` column holds it.
pub const MAX_EXEC_ID_LEN: usize = 64;
/// Longest cursor: the time, a colon and the longest ExecID.
pub const MAX_FILL_CURSOR_LEN: usize = 20 + 1 + MAX_EXEC_ID_LEN;

/// Outcome of a fill query; the same codes travel on the client wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum FillsResult {
    /// The answer (a page may be empty).
    Ok = 0,
    /// The fills cannot be read, or there is no link to the data service.
    Unavailable = 1,
    /// A malformed symbol, account, range or cursor.
    Invalid = 2,
    /// Too many pages of the session per second or open at once.
    RateLimited = 3,
}

impl FillsResult {
    /// Every result, in code order.
    pub const ALL: [FillsResult; 4] = [
        FillsResult::Ok,
        FillsResult::Unavailable,
        FillsResult::Invalid,
        FillsResult::RateLimited,
    ];

    /// Wire code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Name used in JSON, logs and metrics.
    pub const fn as_str(self) -> &'static str {
        match self {
            FillsResult::Ok => "ok",
            FillsResult::Unavailable => "unavailable",
            FillsResult::Invalid => "invalid",
            FillsResult::RateLimited => "rate_limited",
        }
    }

    /// Result of a wire code; `None` for a code this version does not know.
    pub const fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => FillsResult::Ok,
            1 => FillsResult::Unavailable,
            2 => FillsResult::Invalid,
            3 => FillsResult::RateLimited,
            _ => {
                return None;
            }
        })
    }
}

/// The cursor after the fill at `transact_us` with ExecID `exec_id`.
pub fn fill_cursor(transact_us: i64, exec_id: &str) -> String {
    format!("{transact_us}:{exec_id}")
}

/// The time and ExecID of a cursor; `None` for one that is not `"{transact_us}:{exec_id}"` with
/// a time of at least 0 and a well-formed ExecID.
pub fn parse_fill_cursor(cursor: &str) -> Option<(i64, &str)> {
    let (time, exec_id) = cursor.split_once(':')?;
    let time: i64 = time.parse().ok().filter(|t| *t >= 0)?;
    exec_id_ok(exec_id).then_some((time, exec_id))
}

/// Whether `exec_id` is a usable ExecID: 1 to [`MAX_EXEC_ID_LEN`] printable ASCII characters
/// without `=` or `|` (`F202611020000000007` and the like, 19 characters; longer than a symbol).
pub fn exec_id_ok(exec_id: &str) -> bool {
    (1..=MAX_EXEC_ID_LEN).contains(&exec_id.len())
        && exec_id.bytes().all(|b| b.is_ascii_graphic() && b != b'=' && b != b'|')
}

/// One page of the fills of one account in one A-share symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillsQuery {
    /// Chosen by the sender and echoed in the page.
    pub request_id: u64,
    /// The account whose fills are read.
    pub full_account: FullAccount,
    /// A-share code.
    pub symbol: String,
    /// Start of the range (UTC microseconds, inclusive).
    pub from_us: i64,
    /// End of the range (UTC microseconds, exclusive).
    pub to_us: i64,
    /// Fills after this one (exclusive, [`fill_cursor`]); empty for the first page.
    #[serde(default)]
    pub cursor: String,
    /// Fills per page; 0 lets the data service choose.
    #[serde(default)]
    pub limit: u32,
    /// Byte budget of the page's client wire fills; 0 for none.
    #[serde(default)]
    pub max_bytes: u32,
}

impl FillsQuery {
    /// The query's rules: an A-share code, `0 <= from_us < to_us`, and an empty or well-formed
    /// cursor inside the range; `invalid` otherwise.
    pub fn check(&self) -> Result<(), FillsResult> {
        let code = check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS).is_ok()
            && self.symbol.len() == 6
            && self.symbol.bytes().all(|b| b.is_ascii_digit());
        if !code || self.from_us < 0 || self.from_us >= self.to_us {
            return Err(FillsResult::Invalid);
        }
        if !self.cursor.is_empty() {
            match parse_fill_cursor(&self.cursor) {
                Some((t, _)) if (self.from_us..self.to_us).contains(&t) => {}
                _ => {
                    return Err(FillsResult::Invalid);
                }
            }
        }
        Ok(())
    }

    /// Fills of this page: `limit` (0 = default) capped by `max` and [`FILLS_MAX_LIMIT`].
    pub fn effective_limit(&self, max: u32) -> u32 {
        let want = if self.limit == 0 {
            FILLS_DEFAULT_LIMIT
        } else {
            self.limit
        };
        want.min(max.max(1)).min(FILLS_MAX_LIMIT)
    }
}

/// One fill of a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillRecord {
    /// Tag 17.
    pub exec_id: String,
    /// Tag 37.
    pub order_id: u64,
    /// 1 buy, 2 sell.
    pub side: u8,
    /// 0 cash, 1 margin buy, 2 short sale.
    pub trade_class: u8,
    /// Shares filled.
    pub qty: u64,
    /// Fill price, a decimal string.
    pub px: String,
    /// Tag 60 (UTC microseconds).
    pub transact_us: i64,
}

impl FillRecord {
    /// Bytes of the fill on the client wire (`0xA5`): the ExecID with its length, the order ID,
    /// side, trade class, quantity, price and time.
    pub fn wire_len(&self) -> usize {
        1 + self.exec_id.len() + 8 + 1 + 1 + 8 + 9 + 8
    }

    /// The cursor after this fill.
    pub fn cursor(&self) -> String {
        fill_cursor(self.transact_us, &self.exec_id)
    }
}

/// The answer to a [`FillsQuery`] (reply bytes, no kind byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillsPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: FillsResult,
    /// Fills in ascending `(transact_us, exec_id)` order.
    #[serde(default)]
    pub rows: Vec<FillRecord>,
    /// Cursor of the next page: that of the last fill, or the query's own without fills.
    #[serde(default)]
    pub next_cursor: String,
    /// Whether more fills follow.
    #[serde(default)]
    pub has_more: bool,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl FillsPage {
    /// The page of `rows` read for `q` with at most `limit` of them kept: the store reads
    /// `limit + 1` rows, and one more than the page holds (by count or by `q.max_bytes`) sets
    /// `has_more`. A page keeps at least one fill.
    pub fn from_rows(q: &FillsQuery, mut rows: Vec<FillRecord>, limit: u32) -> Self {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX).max(1);
        let mut has_more = rows.len() > limit;
        rows.truncate(limit);
        if q.max_bytes > 0 {
            let budget = q.max_bytes as usize;
            let (mut used, mut keep) = (0usize, 0usize);
            for r in &rows {
                used += r.wire_len();
                if keep > 0 && used > budget {
                    break;
                }
                keep += 1;
            }
            if keep < rows.len() {
                rows.truncate(keep);
                has_more = true;
            }
        }
        let next_cursor = rows.last().map_or_else(|| q.cursor.clone(), FillRecord::cursor);
        Self {
            request_id: q.request_id,
            result: FillsResult::Ok,
            rows,
            next_cursor,
            has_more,
            detail: String::new(),
        }
    }

    /// A page without fills.
    pub fn empty(request_id: u64, result: FillsResult, cursor: &str, detail: impl Into<String>) -> Self {
        Self {
            request_id,
            result,
            rows: Vec::new(),
            next_cursor: cursor.to_string(),
            has_more: false,
            detail: detail.into(),
        }
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes; a page with more than [`FILLS_MAX_LIMIT`] fills or out of order is
    /// [`DataQueryError::Invalid`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DataQueryError> {
        if bytes.is_empty() {
            return Err(DataQueryError::Empty);
        }
        let page: Self = serde_json::from_slice(bytes).map_err(|e| DataQueryError::Json(e.to_string()))?;
        if page.rows.len() > FILLS_MAX_LIMIT as usize {
            return Err(DataQueryError::Invalid(format!(
                "{} fills; at most {FILLS_MAX_LIMIT} are allowed",
                page.rows.len()
            )));
        }
        if page
            .rows
            .windows(2)
            .any(|w| (w[0].transact_us, w[0].exec_id.as_str()) >= (w[1].transact_us, w[1].exec_id.as_str()))
        {
            return Err(DataQueryError::Invalid(
                "fills are not in ascending (transact_us, exec_id) order".into(),
            ));
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_query::DataQuery;

    fn query() -> FillsQuery {
        FillsQuery {
            request_id: 12,
            full_account: "A0010000001".parse().unwrap(),
            symbol: "600519".into(),
            from_us: 1_000,
            to_us: 2_000,
            cursor: String::new(),
            limit: 0,
            max_bytes: 0,
        }
    }

    fn fill(t: i64, id: &str) -> FillRecord {
        FillRecord {
            exec_id: id.into(),
            order_id: 9,
            side: 1,
            trade_class: 0,
            qty: 300,
            px: "1455.0000000000".into(),
            transact_us: t,
        }
    }

    #[test]
    fn the_query_travels_as_json_with_its_kind() {
        let q = DataQuery::CnaFills(query());
        let payload = q.encode().unwrap();
        let json = std::str::from_utf8(&payload[1..]).unwrap();
        assert!(
            json.starts_with(r#"{"kind":"cna_fills","request_id":12,"full_account":"A0010000001","symbol":"600519""#),
            "{json}"
        );
        assert_eq!(DataQuery::decode(&payload).unwrap(), q);
        assert_eq!((q.kind_name(), q.request_id(), q.is_system()), ("cna_fills", 12, false));
    }

    #[test]
    fn the_rules_of_a_query() {
        assert_eq!(query().check(), Ok(()));
        for (what, q) in [
            (
                "not an A-share code",
                FillsQuery {
                    symbol: "EURUSD".into(),
                    ..query()
                },
            ),
            (
                "a short code",
                FillsQuery {
                    symbol: "60051".into(),
                    ..query()
                },
            ),
            ("negative start", FillsQuery { from_us: -1, ..query() }),
            (
                "empty range",
                FillsQuery {
                    to_us: 1_000,
                    ..query()
                },
            ),
            (
                "malformed cursor",
                FillsQuery {
                    cursor: "x".into(),
                    ..query()
                },
            ),
            (
                "cursor outside the range",
                FillsQuery {
                    cursor: fill_cursor(2_000, "F1"),
                    ..query()
                },
            ),
            (
                "cursor without an ExecID",
                FillsQuery {
                    cursor: "1500:".into(),
                    ..query()
                },
            ),
        ] {
            assert_eq!(q.check(), Err(FillsResult::Invalid), "{what}");
        }
        assert_eq!(
            FillsQuery {
                cursor: fill_cursor(1_500, "F1"),
                ..query()
            }
            .check(),
            Ok(())
        );
        // Real ExecIDs are 19 characters, longer than a symbol.
        let real = "A202611120000000015";
        assert!(exec_id_ok(real));
        assert_eq!(parse_fill_cursor(&fill_cursor(1_500, real)), Some((1_500, real)));
        assert_eq!(
            FillsQuery {
                cursor: fill_cursor(1_500, real),
                ..query()
            }
            .check(),
            Ok(())
        );
        assert!(
            exec_id_ok(&"F".repeat(MAX_EXEC_ID_LEN))
                && !exec_id_ok(&"F".repeat(MAX_EXEC_ID_LEN + 1))
                && !exec_id_ok("")
        );
        assert_eq!(
            parse_fill_cursor("1500:F20261102|1"),
            None,
            "an ExecID the wire cannot carry"
        );
        assert_eq!(
            (
                query().effective_limit(5_000),
                FillsQuery { limit: 10, ..query() }.effective_limit(5),
                FillsQuery {
                    limit: 9_999,
                    ..query()
                }
                .effective_limit(9_999)
            ),
            (FILLS_DEFAULT_LIMIT, 5, FILLS_MAX_LIMIT)
        );
        assert_eq!(
            FillsResult::ALL.map(|r| FillsResult::from_u8(r.as_u8())),
            FillsResult::ALL.map(Some)
        );
        assert_eq!(FillsResult::from_u8(4), None);
    }

    #[test]
    fn pages_hold_their_limit_and_byte_budget() {
        let rows = vec![fill(1_100, "F1"), fill(1_100, "F2"), fill(1_200, "F3")];
        // One more row than the limit: more to come, the cursor at the last fill kept.
        let p = FillsPage::from_rows(&query(), rows.clone(), 2);
        assert_eq!((p.rows.len(), p.has_more, p.next_cursor.as_str()), (2, true, "1100:F2"));
        let p = FillsPage::from_rows(&query(), rows.clone(), 3);
        assert_eq!(
            (p.rows.len(), p.has_more, p.next_cursor.as_str(), p.result),
            (3, false, "1200:F3", FillsResult::Ok)
        );
        // The byte budget cuts the page too, keeping at least one fill.
        let len = rows[0].wire_len();
        let q = FillsQuery {
            max_bytes: u32::try_from(2 * len).unwrap(),
            ..query()
        };
        let p = FillsPage::from_rows(&q, rows.clone(), 3);
        assert_eq!((p.rows.len(), p.has_more), (2, true));
        let q = FillsQuery {
            max_bytes: 1,
            ..query()
        };
        assert_eq!(FillsPage::from_rows(&q, rows.clone(), 3).rows.len(), 1);
        // No fills: the query's cursor stays.
        let q = FillsQuery {
            cursor: fill_cursor(1_500, "F9"),
            ..query()
        };
        assert_eq!(FillsPage::from_rows(&q, Vec::new(), 3).next_cursor, "1500:F9");

        // Through JSON; a page out of order is refused.
        let p = FillsPage::from_rows(&query(), rows.clone(), 3);
        assert_eq!(FillsPage::decode(&p.encode().unwrap()).unwrap(), p);
        let bad = FillsPage {
            rows: vec![rows[1].clone(), rows[0].clone()],
            ..p
        };
        assert!(matches!(
            FillsPage::decode(&bad.encode().unwrap()),
            Err(DataQueryError::Invalid(_))
        ));
        let empty = FillsPage::empty(12, FillsResult::Unavailable, "", "database down");
        assert_eq!(FillsPage::decode(&empty.encode().unwrap()).unwrap(), empty);
        assert!(FillsPage::decode(b"").is_err());
    }
}
