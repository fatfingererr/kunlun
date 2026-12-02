//! The FIX report log: one row per execution report or cancel reject, newest first, with
//! filtering and paging.
//!
//! Rows are extracted once from the SDK's decoded report; the raw FIX is kept as text with
//! SOH shown as `|`, which is both what the detail window displays and what the text filter
//! searches. The log keeps the newest [`MAX_REPORTS`] rows.

use std::collections::VecDeque;

use kunlun_client::common::engine::CxlRejResponseTo;
use kunlun_client::{DecodedReport, ExecEvent, ExecSource, ExecType, Market, OrdStatus, Price, Side};

/// Rows kept in memory.
pub const MAX_REPORTS: usize = 20_000;
/// Rows per page.
pub const PAGE_SIZE: usize = 100;

/// FIX message type of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    /// 35=8
    Exec,
    /// 35=9
    CancelReject,
}

/// One report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportRow {
    /// Local ID, stable while the row is kept
    pub id: u64,
    /// Local receive time (unix microseconds)
    pub recv_us: u64,
    /// `reply_seq` of the frame
    pub reply_seq: u64,
    /// 35=8 or 35=9
    pub kind: ReportKind,
    /// Tag 60 (unix microseconds; 0 when absent)
    pub transact_us: u64,
    /// Market
    pub market: Market,
    /// Tag 37
    pub order_id: u64,
    /// Tag 11
    pub client_order_id: String,
    /// Tag 41
    pub orig_client_order_id: Option<String>,
    /// Tag 55
    pub symbol: Option<String>,
    /// Tag 54
    pub side: Option<Side>,
    /// Tag 150
    pub exec_type: Option<ExecType>,
    /// Tag 39
    pub ord_status: OrdStatus,
    /// Tag 38
    pub order_qty: Option<u64>,
    /// Tag 14
    pub cum_qty: Option<u64>,
    /// Tag 151
    pub leaves_qty: Option<u64>,
    /// Tag 44
    pub price: Option<Price>,
    /// Tag 32
    pub last_qty: u64,
    /// Tag 31
    pub last_px: Option<Price>,
    /// Tag 6
    pub avg_px: Option<Price>,
    /// Tag 58 (English server text)
    pub text: Option<String>,
    /// Tag 103
    pub ord_rej_reason: Option<u16>,
    /// Tag 102
    pub cxl_reject_reason: Option<u16>,
    /// Tag 434
    pub response_to: Option<CxlRejResponseTo>,
    /// Same dedup key and trading day as an earlier report
    pub duplicate: bool,
    /// 43=Y
    pub poss_resend: bool,
    /// Delivered by the post-reconnect backfill
    pub backfill: bool,
    /// Trading day of the dedup key (`YYYYMMDD`)
    pub trading_day: u32,
    /// Tags 49, 56, 34
    pub dedup_fields: (String, String, u64),
    /// Raw FIX with SOH shown as `|`
    pub fix: String,
}

impl ReportRow {
    /// Whether any of the duplicate, 43=Y and backfill flags is set.
    pub fn flagged(&self) -> bool {
        self.duplicate || self.poss_resend || self.backfill
    }

    fn from_event(id: u64, ev: &ExecEvent) -> Self {
        let m = &ev.meta;
        let mut row = ReportRow {
            id,
            recv_us: ev.recv_ts_us,
            reply_seq: ev.reply_seq,
            kind: ReportKind::Exec,
            transact_us: 0,
            market: Market::Fx,
            order_id: m.order_id_u64().unwrap_or(0),
            client_order_id: m.cl_ord_id.clone(),
            orig_client_order_id: None,
            symbol: None,
            side: None,
            exec_type: None,
            ord_status: OrdStatus::New,
            order_qty: None,
            cum_qty: None,
            leaves_qty: None,
            price: None,
            last_qty: 0,
            last_px: None,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            cxl_reject_reason: None,
            response_to: None,
            duplicate: ev.duplicate,
            poss_resend: ev.poss_resend,
            backfill: ev.source == ExecSource::Backfill,
            trading_day: ev.trading_day,
            dedup_fields: (m.sender_comp_id.clone(), m.target_comp_id.clone(), m.msg_seq_num),
            fix: fix_display(&ev.raw),
        };
        match &ev.report {
            DecodedReport::Exec(er) => {
                row.transact_us = u64::try_from(er.transact_time_us).unwrap_or(0);
                row.market = er.market;
                row.orig_client_order_id = er.orig_client_order_id.clone();
                row.symbol = Some(er.symbol.clone());
                row.side = Some(er.side);
                row.exec_type = Some(er.exec_type);
                row.ord_status = er.ord_status;
                row.order_qty = Some(er.order_qty);
                row.cum_qty = Some(er.cum_qty);
                row.leaves_qty = Some(er.leaves_qty);
                row.price = er.price;
                row.last_qty = er.last_qty;
                row.last_px = er.last_px;
                row.avg_px = er.avg_px;
                row.text = er.text.clone();
                row.ord_rej_reason = er.ord_rej_reason;
            }
            DecodedReport::CancelReject(cr) => {
                row.kind = ReportKind::CancelReject;
                row.transact_us = u64::try_from(cr.transact_time_us).unwrap_or(0);
                row.market = cr.market;
                row.orig_client_order_id = Some(cr.orig_client_order_id.clone());
                row.ord_status = cr.ord_status;
                row.text = (!cr.text.is_empty()).then(|| cr.text.clone());
                row.cxl_reject_reason = Some(cr.reason);
                row.response_to = Some(cr.response_to);
            }
        }
        row
    }
}

/// Raw FIX as text, SOH shown as `|`.
pub fn fix_display(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).replace('\u{1}', "|")
}

/// Which reports to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportFilter {
    /// Case-insensitive text matched against symbol, IDs and the raw FIX
    pub text: String,
    /// Only this message type
    pub kind: Option<ReportKind>,
    /// Only this side
    pub side: Option<Side>,
    /// Only duplicate, 43=Y or backfill rows
    pub flagged_only: bool,
}

impl ReportFilter {
    /// Whether `row` passes the filter.
    pub fn matches(&self, row: &ReportRow) -> bool {
        if self.kind.is_some_and(|k| k != row.kind) || self.side.is_some_and(|s| Some(s) != row.side) {
            return false;
        }
        if self.flagged_only && !row.flagged() {
            return false;
        }
        let needle = self.text.trim();
        needle.is_empty() || contains_ignore_case(&row.fix, needle) || row.order_id.to_string() == needle
    }
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    haystack.as_bytes().windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// One page of filtered rows.
#[derive(Debug)]
pub struct Page<'a> {
    /// Rows on the page, newest first
    pub rows: Vec<&'a ReportRow>,
    /// Rows matching the filter
    pub matching: usize,
    /// Page shown (0-based, clamped to the last page)
    pub page: usize,
    /// Number of pages (at least 1)
    pub pages: usize,
}

/// Every report received in this session.
#[derive(Debug, Default)]
pub struct ReportLog {
    rows: VecDeque<ReportRow>,
    next_id: u64,
}

impl ReportLog {
    /// Adds a report; returns its row ID.
    pub fn push(&mut self, ev: &ExecEvent) -> u64 {
        self.next_id += 1;
        if self.rows.len() == MAX_REPORTS {
            self.rows.pop_front();
        }
        self.rows.push_back(ReportRow::from_event(self.next_id, ev));
        self.next_id
    }

    /// Number of rows, shown in the Reply tab label, which is commented out of the tab bar.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Removes every row.
    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// Row by ID.
    pub fn get(&self, id: u64) -> Option<&ReportRow> {
        // IDs increase along the deque, so a binary search finds the row.
        self.rows
            .binary_search_by_key(&id, |r| r.id)
            .ok()
            .map(|i| &self.rows[i])
    }

    /// Page `page` (0-based) of the rows matching `filter`, newest first.
    pub fn page(&self, filter: &ReportFilter, page: usize) -> Page<'_> {
        let matching: Vec<&ReportRow> = self.rows.iter().rev().filter(|r| filter.matches(r)).collect();
        let pages = matching.len().div_ceil(PAGE_SIZE).max(1);
        let page = page.min(pages - 1);
        let rows = matching
            .iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .copied()
            .collect();
        Page {
            rows,
            matching: matching.len(),
            page,
            pages,
        }
    }
}
