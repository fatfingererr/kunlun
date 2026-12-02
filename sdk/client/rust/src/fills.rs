//! The fill history of the logged-in account (`0x24 FillsRequest` → `0xA5 FillsResponse`): its
//! A-share fills in one symbol over a time range, oldest first, as kunlun-position booked them.
//!
//! - **One page**: [`crate::Client::fills_page`] asks for one page after a cursor. A request the
//!   gateway rejects (4004 from a server without the fill history, 2205 before the login answer,
//!   2206 for another account) ends at once with `unavailable` and the reject code
//!   ([`FillsPage::not_served`] for 4004).
//! - **A range**: [`crate::Client::fills_all`] reads a whole range page by page into a
//!   [`FillHistory`]; `rate_limited` pages are asked for again after [`FILLS_RATE_RETRY_DELAY`].
//!
//! Every fill carries its ExecID (tag 17), unique by market and day, so fills read here and fills
//! seen in the execution reports are told apart by it. The history is what kunlun-position has
//! handed to kunlun-data; a fill of the last seconds may not be in it yet.
//!
//! ```no_run
//! use kunlun_client::Client;
//!
//! # async fn run(client: Client, from_us: i64, to_us: i64) -> Result<(), Box<dyn std::error::Error>> {
//! let history = client.fills_all("600519", from_us, to_us, 64).await?;
//! for f in &history.items {
//!     println!("{} {:?} {} @ {} at {}", f.exec_id, f.side, f.qty, f.price, f.transact_us);
//! }
//! # Ok(())
//! # }
//! ```

use std::time::Duration;

use kunlun_common::data_query::fills::FillsResult;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::wire::client::{FillItem, FillsResponse};

/// Pages [`crate::Client::fills_all`] reads at most when the caller gives no limit of its own.
pub const DEFAULT_MAX_FILL_PAGES: usize = 64;

/// Times [`crate::Client::fills_all`] asks for the same page again after a `rate_limited` answer.
pub const FILLS_RATE_RETRIES: u32 = 20;

/// Wait before a page answered `rate_limited` is asked for again.
pub const FILLS_RATE_RETRY_DELAY: Duration = Duration::from_millis(300);

/// One page of the fill history to ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillsRequest {
    /// Market (A-shares only)
    pub market: Market,
    /// A-share code
    pub symbol: String,
    /// Start of the range (UTC microseconds, inclusive)
    pub from_us: i64,
    /// End of the range (UTC microseconds, exclusive)
    pub to_us: i64,
    /// Fills after this one (the `next_cursor` of the page before); empty for the first page
    pub cursor: String,
    /// Fills per page; 0 lets the server choose
    pub limit: u16,
}

impl FillsRequest {
    /// The first page of the A-share fills in `symbol` with `from_us <= time < to_us`.
    pub fn cna(symbol: &str, from_us: i64, to_us: i64) -> Self {
        Self {
            market: Market::CnA,
            symbol: symbol.to_string(),
            from_us,
            to_us,
            cursor: String::new(),
            limit: 0,
        }
    }
}

/// One page of the fill history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillsPage {
    /// Request ID of the page
    pub request_id: u32,
    /// [`FillsResult`] code
    pub result: u8,
    /// Reject code when the gateway rejected the request (then `result` is `unavailable`); 0
    /// otherwise
    pub reject_code: u16,
    /// Fills, oldest first
    pub items: Vec<FillItem>,
    /// Cursor of the next page
    pub next_cursor: String,
    /// Whether more fills follow
    pub has_more: bool,
}

impl FillsPage {
    pub(crate) fn from_response(r: FillsResponse) -> Self {
        Self {
            request_id: r.request_id,
            result: r.result,
            reject_code: 0,
            items: r.items,
            next_cursor: r.next_cursor,
            has_more: r.has_more,
        }
    }

    /// The page of a request the gateway rejected with `code`.
    pub(crate) fn rejected(request_id: u32, code: u16, cursor: &str) -> Self {
        Self {
            request_id,
            result: FillsResult::Unavailable.as_u8(),
            reject_code: code,
            items: Vec::new(),
            next_cursor: cursor.to_string(),
            has_more: false,
        }
    }

    /// Typed form of `result`; `None` for a code this version does not know.
    pub fn fills_result(&self) -> Option<FillsResult> {
        FillsResult::from_u8(self.result)
    }

    /// Whether the page is an answer (`ok`, possibly without fills).
    pub fn is_ok(&self) -> bool {
        self.result == FillsResult::Ok.as_u8() && self.reject_code == 0
    }

    /// Whether the server does not provide the fill history (rejected with 4004).
    pub fn not_served(&self) -> bool {
        self.reject_code == RejectCode::UnsupportedMessage.as_u16()
    }
}

/// How a reading of a range ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillsEnd {
    /// Every fill of the range was read.
    #[default]
    Complete,
    /// A page was not `ok` (its result and reject code are in the history).
    Failed,
    /// The page limit was reached before the range's end.
    PageLimit,
}

/// The fills of a range, read page by page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FillHistory {
    /// Fills, oldest first
    pub items: Vec<FillItem>,
    /// How the reading ended
    pub end: FillsEnd,
    /// Result of the page that ended a failed reading
    pub result: u8,
    /// Reject code of the page that ended a failed reading; 0 otherwise
    pub reject_code: u16,
    /// Pages read
    pub pages: usize,
}

impl FillHistory {
    /// Whether every fill of the range was read.
    pub fn complete(&self) -> bool {
        self.end == FillsEnd::Complete
    }

    /// Whether the server does not provide the fill history (rejected with 4004).
    pub fn not_served(&self) -> bool {
        self.reject_code == RejectCode::UnsupportedMessage.as_u16()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_tell_answers_from_rejections() {
        let page = FillsPage::from_response(FillsResponse {
            request_id: 3,
            result: 0,
            market: 2,
            symbol: "600519".into(),
            items: Vec::new(),
            next_cursor: "5:F1".into(),
            has_more: true,
        });
        assert!(page.is_ok() && !page.not_served());
        assert_eq!(
            (page.fills_result(), page.next_cursor.as_str(), page.has_more),
            (Some(FillsResult::Ok), "5:F1", true)
        );
        let rejected = FillsPage::rejected(4, RejectCode::UnsupportedMessage.as_u16(), "5:F1");
        assert!(!rejected.is_ok() && rejected.not_served());
        assert_eq!(
            (
                rejected.fills_result(),
                rejected.next_cursor.as_str(),
                rejected.has_more
            ),
            (Some(FillsResult::Unavailable), "5:F1", false)
        );
        assert_eq!(
            FillsRequest::cna("600519", 1, 2),
            FillsRequest {
                market: Market::CnA,
                symbol: "600519".into(),
                from_us: 1,
                to_us: 2,
                cursor: String::new(),
                limit: 0
            }
        );
    }
}
