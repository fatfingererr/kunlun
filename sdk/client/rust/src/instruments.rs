//! The daily A-share instrument master (商品档): pages (`0x23 InstrumentsRequest` → `0xA4
//! InstrumentsResponse`), the whole master of a day, the notice of a new version, whether today's
//! master is ready, and the text `名称 (代码)`.
//!
//! kunlun-quote builds the master every trading day before the open (Shanghai time): one row per
//! listed share with its exchange, board, short name, trading status, flags (ST, new listing,
//! ex-dividend, no price limit, …), base price (the previous close, the ex-rights reference price
//! on an ex-date), price limits and order sizes. A day can get several revisions: the pre-open one
//! (`preopen`, limits possibly computed by kunlun), the confirmed one after the opening auction
//! started (`confirmed`), an operator's fetch (`manual`).
//!
//! - **One page**: [`crate::Client::instruments_page`] asks for one page of a day (the newest
//!   ready day for day 0), after a cursor, held to a revision. Every page carries the newest stored
//!   day and its state (`latest_day`, `latest_status`), so the first page tells whether today's
//!   master is ready ([`today_status`]). A request the gateway rejects (4004 from a server without
//!   the instrument master, 2205 before the login answer) ends at once with `unavailable` and the
//!   reject code ([`InstrumentsPage::not_served`] for 4004).
//! - **The head**: [`crate::Client::instruments_head`] asks for the first page with one row: the
//!   newest ready day, its revision and the state of today, without the rows. Compare
//!   `(trading_day, rev)` with the master held to decide whether to read it again.
//! - **The whole master**: [`crate::Client::instruments_all`] reads a day page by page into an
//!   [`InstrumentSet`], every page held to the first page's revision. A page answered `changed` (a
//!   new revision was published meanwhile) starts the reading again from the first page, once; so
//!   does a reading whose row count differs from the revision's `total`. `rate_limited` pages are
//!   asked for again after [`INSTRUMENTS_RATE_RETRY_DELAY`].
//! - **New versions**: after kunlun-quote publishes a revision, every logged-in connection gets
//!   the market notice [`MarketNoticeKind::InstrumentsUpdated`] (6); [`is_instruments_updated`]
//!   and [`instruments_notice`] recognise it.
//! - **Today's master**: [`today_status`] reads `latest_day` and `latest_status` against today's
//!   date in Shanghai ([`shanghai_day_number`]):
//!
//! | [`TodayStatus`] | When | What a client does |
//! |---|---|---|
//! | `Ready` | `latest_day` is today and ready | read it when `(trading_day, rev)` differs from the master held |
//! | `NotStarted` | `latest_day` is before today | keep the newest ready day; ask again later |
//! | `Pending` | today is being fetched | keep the newest ready day; ask again every two minutes until 15:00 |
//! | `Failed` | today's fetch gave up | keep the newest ready day; no more automatic retries |
//! | `NonTrading` | today is not a trading day | the newest ready day is the valid one |
//! | `Unknown` | `latest_day` after today, or a state this version does not know | keep what is held |
//!
//! While the master held is not today's and today is a trading day, names, boards and flags stay
//! valid but the base price and the limits are those of an earlier day
//! ([`InstrumentSet::prices_current`]).
//!
//! ```no_run
//! use kunlun_client::{ instruments_notice, shanghai_day_number, today_status, Client, Event, Market, TodayStatus };
//!
//! # async fn run(client: Client, ev: Event) -> Result<(), Box<dyn std::error::Error>> {
//! let set = client.instruments_all(Market::CnA, 0, 64, None, |_| {}).await?;
//! println!("{} rows of {} rev {}: {}", set.len(), set.trading_day, set.rev, set.label("600519"));
//! let today = shanghai_day_number(chrono::Utc::now().timestamp_micros());
//! if today_status(set.latest_day, set.latest_status, today) == TodayStatus::Pending {
//!     println!("today's master is not ready yet; prices are current: {}", set.prices_current(today));
//! }
//! if let Event::MarketNotice(n) = ev {
//!     if let Some(head) = instruments_notice(&n) {
//!         println!("new version {} rev {}", head.trading_day, head.rev);
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::time::Duration;

use chrono::TimeZone;
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::error::RejectCode;
use kunlun_common::instrument::wire::InstrumentItem;
use kunlun_common::instrument::{day_number, instrument_label, DayStatus, InstrumentPhase, InstrumentsHead};
use kunlun_common::market::{Market, Price};
use kunlun_common::wire::client::{InstrumentsResponse, MarketNotice, MarketNoticeKind};

/// Pages [`crate::Client::instruments_all`] reads at most when the caller gives no limit of its
/// own (a whole master of the four boards takes about eight).
pub const DEFAULT_MAX_INSTRUMENT_PAGES: usize = 64;

/// Times [`crate::Client::instruments_all`] asks for the same page again after a `rate_limited`
/// answer.
pub const INSTRUMENTS_RATE_RETRIES: u32 = 20;

/// Wait before asking for a page again after a `rate_limited` answer.
pub const INSTRUMENTS_RATE_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Times [`crate::Client::instruments_all`] starts again from the first page (a new revision
/// meanwhile, or a reading whose row count differs from the revision's total).
pub const INSTRUMENTS_RESTARTS: u32 = 1;

/// One page of the instrument master to ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentsRequest {
    /// Market (A-shares)
    pub market: Market,
    /// Trading day `YYYYMMDD`; 0 for the newest ready day
    pub trading_day: u32,
    /// The revision of the earlier pages; 0 for any (the first page)
    pub rev: u32,
    /// Rows after this code (exclusive); empty for the first page
    pub cursor: String,
    /// Rows per page; 0 lets the server choose (a page always fits one frame)
    pub limit: u16,
}

impl InstrumentsRequest {
    /// The first page of the newest ready day of the A-share master.
    pub fn cna() -> Self {
        Self {
            market: Market::CnA,
            trading_day: 0,
            rev: 0,
            cursor: String::new(),
            limit: 0,
        }
    }

    /// Sets the trading day (`YYYYMMDD`; 0 for the newest ready day).
    pub fn with_day(mut self, trading_day: u32) -> Self {
        self.trading_day = trading_day;
        self
    }

    /// Holds the page to the revision of the earlier pages.
    pub fn with_rev(mut self, rev: u32) -> Self {
        self.rev = rev;
        self
    }

    /// Continues after `cursor` (a page's `next_cursor`).
    pub fn with_cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = cursor.into();
        self
    }

    /// Sets the rows per page (0: the server's choice).
    pub fn with_limit(mut self, limit: u16) -> Self {
        self.limit = limit;
        self
    }
}

/// One page of the instrument master: the answer to one [`InstrumentsRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentsPage {
    /// The request's ID
    pub request_id: u32,
    /// [`InstrumentsResult`] code (0 ok); `unavailable` (1) when the request was rejected
    pub result: u8,
    /// Code of the Reject that ended the request, 0 when it was answered
    pub reject_code: u16,
    /// Market code
    pub market: u8,
    /// Trading day of the rows; 0 when none
    pub trading_day: u32,
    /// Current revision of the day (with `changed`, the one to start again with)
    pub rev: u32,
    /// [`InstrumentPhase`] code; 0 when none
    pub phase: u8,
    /// Rows of the revision
    pub total: u32,
    /// The newest stored trading day; 0 when none
    pub latest_day: u32,
    /// [`DayStatus`] code of `latest_day`; 0 when none
    pub latest_status: u8,
    /// Publication of the revision (UTC unix microseconds); 0 when none
    pub published_us: i64,
    /// Price scale of the rows' prices
    pub px_scale: u8,
    /// Rows in ascending code order
    pub items: Vec<InstrumentItem>,
    /// Cursor of the next page
    pub next_cursor: String,
    /// Whether more rows follow
    pub has_more: bool,
}

impl InstrumentsPage {
    pub(crate) fn from_response(r: InstrumentsResponse) -> Self {
        Self {
            request_id: r.request_id,
            result: r.result,
            reject_code: 0,
            market: r.market,
            trading_day: r.trading_day,
            rev: r.rev,
            phase: r.phase,
            total: r.total,
            latest_day: r.latest_day,
            latest_status: r.latest_status,
            published_us: r.published_us,
            px_scale: r.px_scale,
            items: r.items,
            next_cursor: r.next_cursor,
            has_more: r.has_more,
        }
    }

    pub(crate) fn rejected(request_id: u32, market: u8, code: u16, cursor: &str) -> Self {
        let mut p = Self::from_response(InstrumentsResponse::empty(
            request_id,
            market,
            InstrumentsResult::Unavailable,
            cursor,
        ));
        p.reject_code = code;
        p
    }

    /// Typed form of `result`; `None` for a code this version does not know.
    pub fn instruments_result(&self) -> Option<InstrumentsResult> {
        InstrumentsResult::from_u8(self.result)
    }

    /// Typed form of `phase`.
    pub fn phase(&self) -> Option<InstrumentPhase> {
        InstrumentPhase::from_u8(self.phase)
    }

    /// Typed form of `latest_status`.
    pub fn latest_status(&self) -> Option<DayStatus> {
        DayStatus::from_u8(self.latest_status)
    }

    /// Whether the page was answered with `ok`.
    pub fn is_ok(&self) -> bool {
        self.result == InstrumentsResult::Ok.as_u8() && self.reject_code == 0
    }

    /// Whether the server does not provide the instrument master (the request was rejected with
    /// 4004 `unsupported_message`: a gateway without it); the client then shows codes alone.
    pub fn not_served(&self) -> bool {
        self.reject_code == RejectCode::UnsupportedMessage.as_u16()
    }
}

/// Why [`crate::Client::instruments_all`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstrumentsEnd {
    /// Every row of the revision was read
    Complete,
    /// A page was not `ok` (see [`InstrumentSet::result`] and [`InstrumentSet::reject_code`]),
    /// or the revision changed again after the reading started over
    Failed,
    /// The cancel flag was set
    Cancelled,
    /// `max_pages` pages were read and more follow
    PageLimit,
}

/// How today's master stands, from the newest stored day and its state ([`today_status`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TodayStatus {
    /// Today's master is ready
    Ready,
    /// The server has not started today yet (its newest day is earlier)
    NotStarted,
    /// Today's master is being fetched
    Pending,
    /// Today's fetch gave up; the newest ready day stays in use
    Failed,
    /// Today is not a trading day; the newest ready day is the valid one
    NonTrading,
    /// The newest day is after today (a clock behind), or its state is unknown
    Unknown,
}

impl TodayStatus {
    /// Whether a client asks again later by itself: `NotStarted` and `Pending`.
    pub fn retry_later(self) -> bool {
        matches!(self, TodayStatus::NotStarted | TodayStatus::Pending)
    }
}

/// How today's master stands: `latest_day` and `latest_status` of any page (or of
/// [`InstrumentSet`]) against `today` (`YYYYMMDD`, Shanghai; [`shanghai_day_number`]).
pub fn today_status(latest_day: u32, latest_status: Option<DayStatus>, today: u32) -> TodayStatus {
    if latest_day < today {
        return TodayStatus::NotStarted;
    }
    if latest_day > today {
        return TodayStatus::Unknown;
    }
    match latest_status {
        Some(DayStatus::Ready) => TodayStatus::Ready,
        Some(DayStatus::Pending) => TodayStatus::Pending,
        Some(DayStatus::Failed) => TodayStatus::Failed,
        Some(DayStatus::NonTrading) => TodayStatus::NonTrading,
        None => TodayStatus::Unknown,
    }
}

/// `YYYYMMDD` of the Shanghai date of `utc_us` (UTC unix microseconds); 0 out of range.
pub fn shanghai_day_number(utc_us: i64) -> u32 {
    chrono::DateTime::from_timestamp_micros(utc_us).map_or(0, |t| {
        day_number(chrono_tz::Asia::Shanghai.from_utc_datetime(&t.naive_utc()).date_naive())
    })
}

/// Whether `n` is the market notice of a new version of the instrument master.
pub fn is_instruments_updated(n: &MarketNotice) -> bool {
    n.notice_kind() == Some(MarketNoticeKind::InstrumentsUpdated)
}

/// The version a notice [`MarketNoticeKind::InstrumentsUpdated`] announces (day, revision, phase,
/// rows, publication time); `None` for another notice.
pub fn instruments_notice(n: &MarketNotice) -> Option<InstrumentsHead> {
    InstrumentsHead::from_notice(n)
}

/// The whole master of one day as [`crate::Client::instruments_all`] read it: the revision's
/// head, every row in code order, and how the reading ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentSet {
    /// Market
    pub market: Market,
    /// Trading day of the rows; 0 when none was read
    pub trading_day: u32,
    /// Revision of the rows
    pub rev: u32,
    /// Phase of the revision
    pub phase: Option<InstrumentPhase>,
    /// Rows of the revision as the server counts them
    pub total: u32,
    /// Price scale of the prices
    pub px_scale: u8,
    /// Publication of the revision (UTC unix microseconds)
    pub published_us: i64,
    /// The newest stored trading day, from the last page
    pub latest_day: u32,
    /// The state of `latest_day`, from the last page
    pub latest_status: Option<DayStatus>,
    /// Every row read, in ascending code order
    pub items: Vec<InstrumentItem>,
    /// Pages received (`rate_limited` answers asked again not counted)
    pub pages: usize,
    /// Times the reading started again from the first page
    pub restarts: u32,
    /// Why the reading stopped
    pub end: InstrumentsEnd,
    /// Result code of the last page (0 unless the reading failed)
    pub result: u8,
    /// Reject code of the last page, 0 when none
    pub reject_code: u16,
    by_symbol: HashMap<String, usize>,
}

impl InstrumentSet {
    pub(crate) fn new(market: Market) -> Self {
        Self {
            market,
            trading_day: 0,
            rev: 0,
            phase: None,
            total: 0,
            px_scale: kunlun_common::instrument::CNA_PX_SCALE,
            published_us: 0,
            latest_day: 0,
            latest_status: None,
            items: Vec::new(),
            pages: 0,
            restarts: 0,
            end: InstrumentsEnd::Complete,
            result: InstrumentsResult::Ok.as_u8(),
            reject_code: 0,
            by_symbol: HashMap::new(),
        }
    }

    /// A set of `items` (any order; kept in code order) for `trading_day` at revision `rev`, as
    /// a client that keeps the master elsewhere (or a test) builds it.
    pub fn from_items(market: Market, trading_day: u32, rev: u32, mut items: Vec<InstrumentItem>) -> Self {
        items.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        let mut set = Self::new(market);
        set.trading_day = trading_day;
        set.rev = rev;
        set.total = u32::try_from(items.len()).unwrap_or(u32::MAX);
        set.items = items;
        set.index();
        set
    }

    /// Takes the head of `page` (the first page of a reading).
    pub(crate) fn take_head(&mut self, page: &InstrumentsPage) {
        self.trading_day = page.trading_day;
        self.rev = page.rev;
        self.phase = page.phase();
        self.total = page.total;
        self.px_scale = page.px_scale;
        self.published_us = page.published_us;
        self.latest_day = page.latest_day;
        self.latest_status = page.latest_status();
    }

    /// Forgets the rows read so far (a reading that starts again).
    pub(crate) fn clear_rows(&mut self) {
        self.items.clear();
        self.by_symbol.clear();
    }

    pub(crate) fn index(&mut self) {
        self.by_symbol = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.symbol.clone(), i))
            .collect();
    }

    /// Rows read.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether no row was read.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether every row of the revision was read.
    pub fn is_complete(&self) -> bool {
        self.end == InstrumentsEnd::Complete
    }

    /// Typed form of `result`.
    pub fn instruments_result(&self) -> Option<InstrumentsResult> {
        InstrumentsResult::from_u8(self.result)
    }

    /// Whether the server does not provide the instrument master (rejected with 4004).
    pub fn not_served(&self) -> bool {
        self.reject_code == RejectCode::UnsupportedMessage.as_u16()
    }

    /// The row of `symbol`.
    pub fn get(&self, symbol: &str) -> Option<&InstrumentItem> {
        self.by_symbol.get(symbol).and_then(|i| self.items.get(*i))
    }

    /// The short name of `symbol` as the exchange gives it (`*ST`, `C`, `-U` and full-width
    /// characters included).
    pub fn name(&self, symbol: &str) -> Option<&str> {
        self.get(symbol).map(|r| r.name.as_str())
    }

    /// The text `名称 (代码)` of `symbol` (`贵州茅台 (600519)`), the code alone when the master
    /// has no name for it (a code not in the master, an FX symbol).
    pub fn label(&self, symbol: &str) -> String {
        instrument_label(symbol, self.name(symbol))
    }

    /// The codes starting with `prefix`, in code order.
    pub fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a InstrumentItem> + 'a {
        let start = self.items.partition_point(|r| r.symbol.as_str() < prefix);
        self.items[start..]
            .iter()
            .take_while(move |r| r.symbol.starts_with(prefix))
    }

    /// A mantissa of the set (`prev_close_m`, `limit_up_m`, `limit_down_m`) as a price.
    pub fn price(&self, mantissa: Option<i64>) -> Option<Price> {
        mantissa.and_then(|m| Price::new(m, self.px_scale))
    }

    /// How today's master stands for this set's newest day ([`today_status`]).
    pub fn today_status(&self, today: u32) -> TodayStatus {
        today_status(self.latest_day, self.latest_status, today)
    }

    /// Whether the base prices and the limits apply to `today` (`YYYYMMDD`, Shanghai): the set is
    /// today's, or today is not a trading day. Names, boards and flags apply either way.
    pub fn prices_current(&self, today: u32) -> bool {
        self.trading_day != 0 && (self.trading_day == today || self.today_status(today) == TodayStatus::NonTrading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::instrument::Flags;

    fn item(symbol: &str, name: &str) -> InstrumentItem {
        InstrumentItem {
            symbol: symbol.into(),
            exchange: 1,
            board: 1,
            status: 1,
            flags: Flags::NONE,
            limit_source: 2,
            limit_pct: 10,
            name: name.into(),
            prev_close_m: Some(170_000),
            limit_up_m: Some(187_000),
            limit_down_m: Some(153_000),
            min_qty: 100,
            qty_step: 100,
            list_date: 20_010_827,
            industry: None,
        }
    }

    #[test]
    fn today_follows_the_newest_day_and_its_state() {
        let today = 20261112;
        assert_eq!(
            today_status(20261111, Some(DayStatus::Ready), today),
            TodayStatus::NotStarted
        );
        assert_eq!(
            today_status(20261112, Some(DayStatus::Ready), today),
            TodayStatus::Ready
        );
        assert_eq!(
            today_status(20261112, Some(DayStatus::Pending), today),
            TodayStatus::Pending
        );
        assert_eq!(
            today_status(20261112, Some(DayStatus::Failed), today),
            TodayStatus::Failed
        );
        assert_eq!(
            today_status(20261112, Some(DayStatus::NonTrading), today),
            TodayStatus::NonTrading
        );
        assert_eq!(
            today_status(20261113, Some(DayStatus::Pending), today),
            TodayStatus::Unknown
        );
        assert_eq!(today_status(20261112, None, today), TodayStatus::Unknown);
        assert_eq!(today_status(0, None, today), TodayStatus::NotStarted);
        assert!(TodayStatus::Pending.retry_later() && TodayStatus::NotStarted.retry_later());
        assert!(
            !TodayStatus::Failed.retry_later()
                && !TodayStatus::NonTrading.retry_later()
                && !TodayStatus::Ready.retry_later()
        );
        // 2026-11-12 23:59 and 2026-11-13 00:01 Shanghai.
        assert_eq!(shanghai_day_number(1_794_499_140_000_000), 20261112);
        assert_eq!(shanghai_day_number(1_794_499_260_000_000), 20261113);
        assert_eq!(shanghai_day_number(i64::MAX), 0);
    }

    #[test]
    fn a_set_finds_rows_names_and_labels() {
        let set = InstrumentSet::from_items(
            Market::CnA,
            20261112,
            2,
            vec![
                item("600519", "贵州茅台"),
                item("000002", "万  科Ａ"),
                item("600000", "浦发银行"),
            ],
        );
        assert_eq!(
            set.items.iter().map(|r| r.symbol.as_str()).collect::<Vec<_>>(),
            ["000002", "600000", "600519"]
        );
        assert_eq!(
            (set.len(), set.total, set.is_complete(), set.is_empty()),
            (3, 3, true, false)
        );
        assert_eq!(set.name("600519"), Some("贵州茅台"));
        assert_eq!(set.label("600519"), "贵州茅台 (600519)");
        assert_eq!(
            set.label("000002"),
            "万  科Ａ (000002)",
            "the name as the exchange gives it"
        );
        assert_eq!(
            set.label("300750"),
            "300750",
            "the code alone when the master has no name"
        );
        assert_eq!(set.label("EURUSD"), "EURUSD");
        assert_eq!(
            set.with_prefix("600").map(|r| r.symbol.as_str()).collect::<Vec<_>>(),
            ["600000", "600519"]
        );
        assert_eq!(set.with_prefix("6005").count(), 1);
        assert_eq!(set.with_prefix("9").count(), 0);
        assert_eq!(
            set.price(set.get("600519").unwrap().limit_up_m),
            Some(Price::new(187_000, 2).unwrap())
        );
        assert_eq!(set.price(None), None);
    }

    #[test]
    fn prices_apply_to_the_set_s_own_day_or_a_day_without_trading() {
        let mut set = InstrumentSet::from_items(Market::CnA, 20261111, 2, vec![item("600519", "贵州茅台")]);
        set.latest_day = 20261112;
        set.latest_status = Some(DayStatus::Pending);
        assert!(!set.prices_current(20261112), "yesterday's limits are wrong today");
        assert!(set.prices_current(20261111));
        set.latest_status = Some(DayStatus::NonTrading);
        assert!(
            set.prices_current(20261112),
            "no trading today: the newest ready day is valid"
        );
        assert!(!InstrumentSet::new(Market::CnA).prices_current(20261112));
    }

    #[test]
    fn pages_read_the_wire_answer_and_rejects() {
        let p = InstrumentsPage::rejected(7, 2, 4004, "600519");
        assert_eq!(
            (
                p.request_id,
                p.instruments_result(),
                p.reject_code,
                p.next_cursor.as_str(),
                p.has_more
            ),
            (7, Some(InstrumentsResult::Unavailable), 4004, "600519", false)
        );
        assert!(p.not_served() && !p.is_ok());
        let ok = InstrumentsPage::from_response(InstrumentsResponse {
            request_id: 8,
            result: 0,
            market: 2,
            trading_day: 20261112,
            rev: 2,
            phase: 2,
            total: 1,
            latest_day: 20261113,
            latest_status: 1,
            published_us: 5,
            px_scale: 2,
            items: vec![item("600519", "贵州茅台")],
            next_cursor: "600519".into(),
            has_more: false,
        });
        assert!(ok.is_ok() && !ok.not_served());
        assert_eq!(
            (ok.phase(), ok.latest_status()),
            (Some(InstrumentPhase::Confirmed), Some(DayStatus::Pending))
        );
        let req = InstrumentsRequest::cna()
            .with_day(20261112)
            .with_rev(2)
            .with_cursor("600000")
            .with_limit(500);
        assert_eq!(
            (req.market, req.trading_day, req.rev, req.cursor.as_str(), req.limit),
            (Market::CnA, 20261112, 2, "600000", 500)
        );
    }

    #[test]
    fn notices_of_new_versions_are_recognised() {
        let head = InstrumentsHead {
            market: 2,
            trading_day: 20261112,
            rev: 2,
            phase: InstrumentPhase::Confirmed,
            rows: 5310,
            published_us: 9,
            limit_computed: 0,
            mismatch: 0,
        };
        let n = head.market_notice();
        assert!(is_instruments_updated(&n));
        assert_eq!(instruments_notice(&n), Some(head));
        let other = MarketNotice {
            market: Some(Market::CnA),
            kind: MarketNoticeKind::MarketState.as_u8(),
            state: 1,
            symbol: String::new(),
            until_us: 0,
            text: String::new(),
        };
        assert!(!is_instruments_updated(&other) && instruments_notice(&other).is_none());
    }
}
