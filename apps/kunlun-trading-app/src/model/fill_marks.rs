//! The fills on the chart: every A-share fill of the account ([`FillMarks`]), which the chart
//! draws on the bar its time falls in ([`bar_end_of`]) at its price, a red arrow pointing up just
//! below the price for a buy and a blue one pointing down just above it for a sell. Buys and sells
//! are not matched against each other; each fill is one mark.
//!
//! The marks come from the execution reports: a fill (150=F) with its quantity (32) and price
//! (31), as it arrives and as the backfill after a reconnect brings it, and once after the login
//! from the day's reports the account service keeps (`Query RepliesSinceSeq(0)`,
//! [`FillMarks::take_replies`]), so the day's earlier fills are on the chart after the App starts.
//! A fill seen twice (the reconnect's backfill, the day's reports) is one mark, told apart by its
//! ExecID (17, unique by market and day). A trade cancel (150=H) leaves the mark of its fill: its
//! report does not name the fill it cancels.
//!
//! The day's reports are read once per session: after the first login, and again after a
//! reconnect while that reading has not been answered ([`FillMarks::wants_day`]).
//!
//! **History**: the earlier fills come from the server's fill history (`0x24 FillsRequest`, the
//! account's fills as kunlun-position booked them), per symbol and as far back as the chart has
//! bars ([`FillMarks::history_due`]): the first reading of a symbol covers from the start of the
//! chart's first loaded day to a minute after now, and a chart that loads earlier days reads only
//! the time before what is covered. One reading runs at a time. A reading that fails is tried
//! again after [`HISTORY_RETRY_US`]; a server without the fill history (4004) is not asked again
//! in the session. Fills of the history are marks like those of the reports, one per ExecID.
//!
//! The marks are kept in memory for the session, at most [`MAX_MARKS`] (the oldest go first), and
//! go with the account at logout, together with what the history covered.

use std::collections::{HashMap, HashSet, VecDeque};

use kunlun_client::common::fix_protocol::dialect::decode_report;
use kunlun_client::{
    market_local_to_utc, DecodedReport, ExecReport, ExecType, FillItem, Market, Price, ReplyRecord, Side,
};

use crate::model::chart::{bar_day, day_date, TradingAxis, BAR_MINUTES};

/// Marks kept in memory; the oldest go first.
pub const MAX_MARKS: usize = 20_000;

/// Time after a failed reading of the fill history before the next one.
pub const HISTORY_RETRY_US: u64 = 30_000_000;

/// How far after now the first reading of a symbol's history reaches (later fills come with the
/// reports).
pub const HISTORY_AHEAD_US: i64 = 60_000_000;

/// How a reading of the fill history ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryOutcome {
    /// The fills of the range (all of them, or as many as the page limit allowed).
    Read(Vec<FillItem>),
    /// The server does not provide the fill history (4004).
    NotServed,
    /// No answer, or a page that was not `ok`.
    Failed,
}

/// What the fill history of one symbol covers.
#[derive(Debug, Clone, Default)]
struct Covered {
    /// Start of the time read (UTC microseconds); everything after it is known, the latest part
    /// from the reports; `None` before the first reading succeeded
    from_us: Option<i64>,
    /// The range of the reading running
    reading: Option<(i64, i64)>,
    /// When a failed reading may be tried again
    retry_at_us: u64,
}

/// One fill on the chart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillMark {
    /// Tag 17
    pub exec_id: String,
    /// Tag 54
    pub side: Side,
    /// Tag 31
    pub price: Price,
    /// Tag 32, in shares
    pub qty: u64,
    /// Tag 60 (UTC microseconds)
    pub at_us: i64,
    /// End of the 5-minute bar the fill is drawn on ([`bar_end_of`])
    pub bar_end_us: i64,
}

/// The account's A-share fills of the session, by symbol.
#[derive(Debug, Default)]
pub struct FillMarks {
    by_symbol: HashMap<String, Vec<FillMark>>,
    /// Symbol and ExecID of every mark, oldest first
    order: VecDeque<(String, String)>,
    /// ExecIDs of the marks kept
    seen: HashSet<String>,
    /// Request ID of the reading of the day's reports in flight
    day_query: Option<u32>,
    /// Whether the day's reports were read in this session
    day_read: bool,
    /// What the fill history covers, by symbol
    history: HashMap<String, Covered>,
    /// The server does not provide the fill history
    history_not_served: bool,
}

impl FillMarks {
    /// Takes the fill `er` reports: an A-share fill (150=F) with a quantity, a price and a time,
    /// not seen before. Returns whether it became a mark.
    pub fn take(&mut self, er: &ExecReport) -> bool {
        if er.exec_type != ExecType::Trade
            || er.market != Market::CnA
            || er.last_qty == 0
            || er.exec_id.is_empty()
            || self.seen.contains(&er.exec_id)
        {
            return false;
        }
        let Some(price) = er.last_px else {
            return false;
        };
        self.insert(
            &er.symbol,
            &er.exec_id,
            er.side,
            price,
            er.last_qty,
            er.transact_time_us,
        )
    }

    /// Adds the mark of a fill of `symbol` not seen before, unless it has no quantity or time.
    fn insert(&mut self, symbol: &str, exec_id: &str, side: Side, price: Price, qty: u64, at_us: i64) -> bool {
        if qty == 0 || exec_id.is_empty() || self.seen.contains(exec_id) {
            return false;
        }
        let Some(bar_end_us) = bar_end_of(at_us) else {
            return false;
        };
        let mark = FillMark {
            exec_id: exec_id.to_string(),
            side,
            price,
            qty,
            at_us,
            bar_end_us,
        };
        self.seen.insert(exec_id.to_string());
        self.order.push_back((symbol.to_string(), exec_id.to_string()));
        self.by_symbol.entry(symbol.to_string()).or_default().push(mark);
        while self.order.len() > MAX_MARKS {
            let Some((symbol, exec_id)) = self.order.pop_front() else {
                break;
            };
            self.seen.remove(&exec_id);
            if let Some(marks) = self.by_symbol.get_mut(&symbol) {
                marks.retain(|m| m.exec_id != exec_id);
                if marks.is_empty() {
                    self.by_symbol.remove(&symbol);
                }
            }
        }
        true
    }

    /// Takes the fills among `replies` (raw FIX reports); a report that cannot be decoded is
    /// skipped. Returns how many became marks.
    pub fn take_replies(&mut self, replies: &[ReplyRecord]) -> usize {
        replies
            .iter()
            .filter_map(|r| match decode_report(&r.fix) {
                Ok((_, DecodedReport::Exec(er))) => Some(er),
                _ => None,
            })
            .filter(|er| self.take(er))
            .count()
    }

    /// The marks of `symbol`, in the order they came.
    pub fn of(&self, symbol: &str) -> &[FillMark] {
        self.by_symbol.get(symbol).map_or(&[], Vec::as_slice)
    }

    /// Number of marks kept.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether the day's reports are to be read now: not read in this session yet and no reading
    /// in flight.
    pub fn wants_day(&self) -> bool {
        !self.day_read && self.day_query.is_none()
    }

    /// The reading of the day's reports went out as request `request_id`.
    pub fn on_day_sent(&mut self, request_id: u32) {
        self.day_query = Some(request_id);
    }

    /// Whether `request_id` is the reading of the day's reports; it is answered then, read once
    /// `ok` (a failed one is tried again after the next login).
    pub fn on_answer(&mut self, request_id: u32, ok: bool) -> bool {
        if self.day_query != Some(request_id) {
            return false;
        }
        self.day_query = None;
        self.day_read |= ok;
        true
    }

    /// The connection went down; a reading in flight gets no answer.
    pub fn on_disconnected(&mut self) {
        self.day_query = None;
    }

    /// The range of `symbol`'s fill history to read at `now_us` so that the marks reach back to
    /// `from_us` (the start of the chart's first loaded day): from there to a minute after now for
    /// a symbol not read yet, otherwise to where what is covered starts; `None` when it is covered,
    /// a reading runs or waits to be tried again, or the server does not provide the history.
    pub fn history_due(&self, symbol: &str, from_us: i64, now_us: u64) -> Option<(i64, i64)> {
        if self.history_not_served {
            return None;
        }
        let covered = self.history.get(symbol).cloned().unwrap_or_default();
        if covered.reading.is_some() || now_us < covered.retry_at_us {
            return None;
        }
        let to = covered.from_us.unwrap_or_else(|| {
            i64::try_from(now_us)
                .unwrap_or(i64::MAX)
                .saturating_add(HISTORY_AHEAD_US)
        });
        (from_us < to).then_some((from_us, to))
    }

    /// When a reading of the fill history may be due again: the earliest time a failed one may be
    /// tried again, while none runs.
    pub fn history_retry_at(&self) -> Option<u64> {
        if self.history_not_served || self.history.values().any(|c| c.reading.is_some()) {
            return None;
        }
        self.history.values().map(|c| c.retry_at_us).filter(|t| *t > 0).min()
    }

    /// The reading of `symbol`'s fill history over `range` started.
    pub fn on_history_sent(&mut self, symbol: &str, range: (i64, i64)) {
        self.history.entry(symbol.to_string()).or_default().reading = Some(range);
    }

    /// The reading of `symbol`'s fill history over `range` ended at `now_us` with `outcome`;
    /// returns how many fills became marks.
    pub fn on_history(&mut self, symbol: &str, range: (i64, i64), outcome: HistoryOutcome, now_us: u64) -> usize {
        let covered = self.history.entry(symbol.to_string()).or_default();
        if covered.reading == Some(range) {
            covered.reading = None;
        }
        match outcome {
            HistoryOutcome::Read(items) => {
                covered.from_us = Some(covered.from_us.map_or(range.0, |f| f.min(range.0)));
                covered.retry_at_us = 0;
                items
                    .iter()
                    .filter(|f| self.insert(symbol, &f.exec_id, f.side, f.price, f.qty, f.transact_us))
                    .count()
            }
            HistoryOutcome::NotServed => {
                self.history_not_served = true;
                0
            }
            HistoryOutcome::Failed => {
                covered.retry_at_us = now_us.saturating_add(HISTORY_RETRY_US);
                0
            }
        }
    }
}

/// Where the fill history of a chart whose first loaded bar ends at `bar_end_us` starts: 00:00
/// Shanghai time of that bar's day, so that the day's opening call auction is in it.
pub fn history_start(bar_end_us: i64) -> i64 {
    day_date(bar_day(bar_end_us))
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|t| market_local_to_utc(Market::CnA, t))
        .unwrap_or(bar_end_us - 86_400_000_000)
}

/// End of the 5-minute A-share bar a fill at `at_us` (UTC microseconds) is drawn on: the bar of
/// its Shanghai day whose time `(end - 5 min, end]` holds it, or the nearest one for a fill outside
/// the sessions (the opening call auction's on the first bar, 09:35); `None` without a time.
pub fn bar_end_of(at_us: i64) -> Option<i64> {
    if at_us <= 0 {
        return None;
    }
    let len = i64::from(BAR_MINUTES) * 60_000_000;
    let away = |end: i64| {
        let start = end - len;
        if at_us <= start {
            start - at_us
        } else {
            (at_us - end).max(0)
        }
    };
    // The first of two equally near bars: a time on the edge of two bars is the earlier one's.
    TradingAxis::cna()
        .bar_ends(bar_day(at_us))
        .into_iter()
        .min_by_key(|e| away(*e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
    use kunlun_client::common::fix_protocol::dialect::{encode_exec_report, Header};
    use kunlun_client::{market_local_to_utc, OrdStatus, OrdType, TimeInForce};

    /// UTC microseconds of `h:m:s` Shanghai time on 2026-11-25.
    fn at(h: u32, m: u32, s: u32) -> i64 {
        let local = NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2026, 11, 25).unwrap(),
            NaiveTime::from_hms_opt(h, m, s).unwrap(),
        );
        market_local_to_utc(Market::CnA, local).unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// A fill of `qty` shares of 600519 at `price` with ExecID `id` at `at_us`.
    fn fill(id: &str, side: Side, qty: u64, price: &str, at_us: i64) -> ExecReport {
        ExecReport {
            exec_id: id.into(),
            order_id: 7,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: "C1".into(),
            orig_client_order_id: None,
            market: Market::CnA,
            exchange: Some(kunlun_client::common::market::Exchange::Sse),
            symbol: "600519".into(),
            side,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::Trade,
            ord_status: OrdStatus::PartiallyFilled,
            order_qty: 1_000,
            price: Some(px(price)),
            last_qty: qty,
            last_px: Some(px(price)),
            cum_qty: qty,
            leaves_qty: 1_000 - qty,
            avg_px: Some(px(price)),
            text: None,
            ord_rej_reason: None,
            transact_time_us: at_us,
        }
    }

    #[test]
    fn a_fill_is_drawn_on_the_bar_its_time_falls_in() {
        // Inside a bar, and on the edge of two: the earlier bar's.
        assert_eq!(bar_end_of(at(10, 2, 31)), Some(at(10, 5, 0)));
        assert_eq!(bar_end_of(at(10, 5, 0)), Some(at(10, 5, 0)));
        assert_eq!(bar_end_of(at(10, 5, 1)), Some(at(10, 10, 0)));
        assert_eq!(bar_end_of(at(9, 30, 0)), Some(at(9, 35, 0)), "the session's start");
        // Outside the sessions: the nearest bar.
        assert_eq!(bar_end_of(at(9, 25, 0)), Some(at(9, 35, 0)), "the opening call auction");
        assert_eq!(bar_end_of(at(11, 30, 0)), Some(at(11, 30, 0)));
        assert_eq!(bar_end_of(at(11, 40, 0)), Some(at(11, 30, 0)), "early in the break");
        assert_eq!(bar_end_of(at(12, 50, 0)), Some(at(13, 5, 0)), "late in the break");
        assert_eq!(bar_end_of(at(13, 0, 0)), Some(at(13, 5, 0)));
        assert_eq!(bar_end_of(at(15, 0, 0)), Some(at(15, 0, 0)), "the closing auction");
        assert_eq!(bar_end_of(at(15, 20, 0)), Some(at(15, 0, 0)), "after the close");
        assert_eq!(bar_end_of(0), None, "no time");
        // The history of a chart starts at midnight of its first bar's day.
        assert_eq!(history_start(at(9, 35, 0)), at(0, 0, 0));
        assert_eq!(history_start(at(15, 0, 0)), at(0, 0, 0));
    }

    #[test]
    fn every_a_share_fill_is_one_mark() {
        let mut marks = FillMarks::default();
        assert!(marks.take(&fill("F1", Side::Buy, 300, "1455.00", at(10, 2, 31))));
        assert!(marks.take(&fill("F2", Side::Sell, 100, "1460.50", at(14, 1, 0))));
        assert!(
            !marks.take(&fill("F1", Side::Buy, 300, "1455.00", at(10, 2, 31))),
            "seen before"
        );
        assert_eq!(marks.len(), 2);
        let got: Vec<_> = marks
            .of("600519")
            .iter()
            .map(|m| (m.exec_id.as_str(), m.side, m.price, m.qty, m.bar_end_us))
            .collect();
        assert_eq!(
            got,
            [
                ("F1", Side::Buy, px("1455.00"), 300, at(10, 5, 0)),
                ("F2", Side::Sell, px("1460.50"), 100, at(14, 5, 0))
            ]
        );
        assert!(marks.of("000001").is_empty(), "another symbol");

        // Not a fill, not an A-share, without a quantity, price or time: no mark.
        let mut other = fill("F3", Side::Buy, 100, "1455.00", at(10, 0, 0));
        for (what, change) in [
            (
                "a new order",
                (|e: &mut ExecReport| e.exec_type = ExecType::New) as fn(&mut ExecReport),
            ),
            ("a trade cancel", |e| e.exec_type = ExecType::TradeCancel),
            ("FX", |e| e.market = Market::Fx),
            ("no quantity", |e| e.last_qty = 0),
            ("no price", |e| e.last_px = None),
            ("no time", |e| e.transact_time_us = 0),
            ("no ExecID", |e| e.exec_id.clear()),
        ] {
            let mut er = other.clone();
            change(&mut er);
            assert!(!marks.take(&er), "{what}");
        }
        other.exec_id = "F3".into();
        assert!(marks.take(&other));
        assert_eq!(marks.len(), 3);
    }

    #[test]
    fn the_oldest_marks_go_beyond_the_limit() {
        let mut marks = FillMarks::default();
        for k in 0..=MAX_MARKS {
            let mut er = fill(&format!("F{k}"), Side::Buy, 100, "10.00", at(10, 0, 0));
            if k == 0 {
                er.symbol = "000001".into();
            }
            assert!(marks.take(&er));
        }
        assert_eq!(marks.len(), MAX_MARKS);
        assert!(marks.of("000001").is_empty(), "the oldest went, and its symbol with it");
        assert_eq!(marks.of("600519").len(), MAX_MARKS);
        // The ExecID that went is no longer known.
        let mut back = fill("F0", Side::Buy, 100, "10.00", at(10, 0, 0));
        back.symbol = "000001".into();
        assert!(marks.take(&back));
        assert_eq!(marks.of("600519").first().map(|m| m.exec_id.as_str()), Some("F2"));
    }

    #[test]
    fn the_days_reports_bring_their_fills() {
        let record = |seq: u64, er: &ExecReport| ReplyRecord {
            reply_seq: seq,
            ts_us: 0,
            fix: Bytes::from(encode_exec_report(
                er,
                &Header::for_market(Market::CnA, "KUNLUN-ORD", seq, false, er.transact_time_us),
            )),
        };
        let mut new = fill("A1", Side::Buy, 0, "1455.00", at(9, 31, 0));
        (
            new.exec_type,
            new.ord_status,
            new.last_px,
            new.cum_qty,
            new.leaves_qty,
            new.avg_px,
        ) = (ExecType::New, OrdStatus::New, None, 0, 1_000, None);
        let replies = [
            record(1, &new),
            record(2, &fill("F1", Side::Buy, 300, "1455.00", at(10, 2, 31))),
            ReplyRecord {
                reply_seq: 3,
                ts_us: 0,
                fix: Bytes::from_static(b"not FIX"),
            },
            record(4, &fill("F2", Side::Sell, 100, "1460.50", at(14, 1, 0))),
        ];
        let mut marks = FillMarks::default();
        assert!(
            marks.take(&fill("F2", Side::Sell, 100, "1460.50", at(14, 1, 0))),
            "already arrived"
        );
        assert_eq!(marks.take_replies(&replies), 1, "the earlier fill");
        let ids: Vec<_> = marks.of("600519").iter().map(|m| m.exec_id.as_str()).collect();
        assert_eq!(ids, ["F2", "F1"]);
    }

    #[test]
    fn the_days_reports_are_read_once_per_session() {
        let mut marks = FillMarks::default();
        assert!(marks.wants_day());
        marks.on_day_sent(5);
        assert!(!marks.wants_day(), "in flight");
        assert!(!marks.on_answer(6, true), "another query");
        // The connection went down before the answer: read after the next login.
        marks.on_disconnected();
        assert!(marks.wants_day());
        marks.on_day_sent(7);
        assert!(!marks.on_answer(5, true), "the old reading's");
        assert!(marks.on_answer(7, false), "refused");
        assert!(marks.wants_day(), "tried again");
        marks.on_day_sent(8);
        assert!(marks.on_answer(8, true));
        assert!(!marks.wants_day(), "read");
        marks.on_disconnected();
        assert!(!marks.wants_day(), "still read after a reconnect");
    }

    /// A fill of the history: ExecID `id`, `side`, 100 shares at `price` at `at_us`.
    fn item(id: &str, side: Side, price: &str, at_us: i64) -> FillItem {
        FillItem {
            exec_id: id.into(),
            order_id: 7,
            side,
            trade_class: 0,
            qty: 100,
            price: px(price),
            transact_us: at_us,
        }
    }

    #[test]
    fn the_history_is_read_back_as_far_as_the_chart_reaches() {
        // 15:30 on the fixtures' day.
        let now = at(15, 30, 0);
        let now_us = now as u64;
        let mut marks = FillMarks::default();
        // The first reading reaches from the chart's first day to a minute after now.
        let day = at(9, 0, 0);
        let first = (day, now + HISTORY_AHEAD_US);
        assert_eq!(marks.history_due("600519", day, now_us), Some(first));
        marks.on_history_sent("600519", first);
        assert_eq!(marks.history_due("600519", day, now_us), None, "one reading at a time");
        assert_eq!(marks.history_retry_at(), None);
        // A fill the reports brought already is one mark.
        assert!(marks.take(&fill("F2", Side::Sell, 100, "1460.50", at(14, 1, 0))));
        let read = vec![
            item("F1", Side::Buy, "1455.00", at(10, 2, 31)),
            item("F2", Side::Sell, "1460.50", at(14, 1, 0)),
        ];
        assert_eq!(marks.on_history("600519", first, HistoryOutcome::Read(read), now_us), 1);
        let ids: Vec<_> = marks
            .of("600519")
            .iter()
            .map(|m| (m.exec_id.as_str(), m.bar_end_us))
            .collect();
        assert_eq!(ids, [("F2", at(14, 5, 0)), ("F1", at(10, 5, 0))]);
        // Covered: nothing more for the same day; an earlier day reads only the time before it.
        assert_eq!(marks.history_due("600519", day, now_us), None);
        let earlier = day - 86_400_000_000;
        assert_eq!(marks.history_due("600519", earlier, now_us), Some((earlier, day)));
        // Another symbol has its own reading.
        assert_eq!(marks.history_due("000001", day, now_us), Some(first));

        // A failed reading is tried again after a while; covered stays as it was.
        marks.on_history_sent("600519", (earlier, day));
        assert_eq!(
            marks.on_history("600519", (earlier, day), HistoryOutcome::Failed, now_us),
            0
        );
        assert_eq!(marks.history_due("600519", earlier, now_us), None, "waits");
        assert_eq!(marks.history_retry_at(), Some(now_us + HISTORY_RETRY_US));
        assert_eq!(
            marks.history_due("600519", earlier, now_us + HISTORY_RETRY_US),
            Some((earlier, day))
        );
        // A server without the history is not asked again in the session.
        marks.on_history_sent("000001", first);
        assert_eq!(marks.on_history("000001", first, HistoryOutcome::NotServed, now_us), 0);
        assert_eq!(
            (
                marks.history_due("000001", day, now_us),
                marks.history_due("600519", earlier, now_us + HISTORY_RETRY_US),
                marks.history_retry_at()
            ),
            (None, None, None)
        );
    }
}
