//! Instrument master pages (`0x23 InstrumentsRequest` → `0xA4 InstrumentsResponse`): K23 to
//! kunlun-data, one page per request.
//!
//! ```text
//! client ─0x23 (one page)─► Session: login, account, market, per-connection limits
//!                              │ invalid market / cursor / day, rate limits: answered here
//!                              ▼
//!                           Instruments::fetch ─[0x11][JSON InstrumentsQuery] send_request─► kunlun-data
//!                              ◄────────────────── JSON InstrumentsPage (commit_with_reply) ─┘
//!                              │ rows within [instruments] max_page_bytes
//!                              ▼
//! client ◄─0xA4 (request_id, result, day, rev, phase, total, latest day and state, rows, next_cursor, has_more)─ Outbox
//! ```
//!
//! - The client drives the paging: it asks for the next page with the page's `next_cursor` and
//!   `rev` while `has_more` is set; neither the gateway nor kunlun-data keeps anything between
//!   pages. A page asked with a `rev` the day no longer has answers `changed` (with the current
//!   revision), and the client starts again from the first page.
//! - `limit` 0 lets kunlun-data choose (`[instruments] max_rows` caps it); every page is cut to
//!   `[instruments] max_page_bytes` of rows (kunlun-data applies the same budget), so a page always
//!   fits one client frame. A page kunlun-data sends bigger than that is cut, with `has_more` set
//!   and the cursor at the last row kept, so nothing is skipped.
//! - Every way of not getting rows is an [`InstrumentsResult`]: a market other than A-shares, a
//!   malformed cursor or day are `invalid` without asking kunlun-data; kunlun-data's own answers
//!   (`not_found`, `changed`, `unavailable`) pass through with the day's head; no answer from
//!   kunlun-data (link down, timeout, error reply, an unreadable answer) is `unavailable`; the
//!   per-connection limits are `rate_limited`.
//! - The channel is `gateway_data`, shared with `[bars]` when both name the same kunlun-data;
//!   otherwise its own (two slots unless configured, cumulative acknowledgments).

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::data_query::instrument::{InstrumentsPage, InstrumentsQuery, InstrumentsResult};
use kunlun_common::data_query::DataQuery;
use kunlun_common::market::Market;
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::client::{Downstream, InstrumentsRequest, InstrumentsResponse};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::config::{GatewayConfig, InstrumentsSection};

/// Extra time the channel waits for a reply beyond `[instruments] request_timeout_ms`.
const REPLY_GRACE: Duration = Duration::from_millis(100);

/// Counters of instrument master pages, written to the periodic stats line.
#[derive(Debug, Default)]
pub struct InstrumentsMetrics {
    /// Pages answered, by result in the order of [`InstrumentsResult::ALL`].
    results: [AtomicU64; 6],
    /// Total time (milliseconds) of the pages asked from kunlun-data.
    latency_ms_sum: AtomicU64,
    /// Pages asked from kunlun-data.
    fetched: AtomicU64,
    /// Longest time (milliseconds) of a page asked from kunlun-data.
    latency_ms_max: AtomicU64,
    /// Instrument requests open now, over every connection.
    pub inflight: AtomicI64,
}

impl InstrumentsMetrics {
    /// One page answered with `result`.
    pub fn answered(&self, result: InstrumentsResult) {
        let i = InstrumentsResult::ALL.iter().position(|r| *r == result).unwrap_or(0);
        self.results[i].fetch_add(1, Ordering::Relaxed);
    }

    /// Pages answered with `result`.
    pub fn count(&self, result: InstrumentsResult) -> u64 {
        let i = InstrumentsResult::ALL.iter().position(|r| *r == result).unwrap_or(0);
        self.results[i].load(Ordering::Relaxed)
    }

    fn fetched(&self, elapsed: Duration) {
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.latency_ms_sum.fetch_add(ms, Ordering::Relaxed);
        self.fetched.fetch_add(1, Ordering::Relaxed);
        self.latency_ms_max.fetch_max(ms, Ordering::Relaxed);
    }

    /// One line of `key=value` pairs.
    pub fn summary(&self) -> String {
        let by_result: Vec<String> = InstrumentsResult::ALL
            .iter()
            .map(|r| format!("instruments_requests_{}={}", r.as_str(), self.count(*r)))
            .collect();
        let n = self.fetched.load(Ordering::Relaxed);
        let avg = self.latency_ms_sum.load(Ordering::Relaxed).checked_div(n).unwrap_or(0);
        format!(
            "{} instruments_inflight={} instruments_latency_ms_avg={avg} instruments_latency_ms_max={}",
            by_result.join(" "),
            self.inflight.load(Ordering::Relaxed),
            self.latency_ms_max.load(Ordering::Relaxed)
        )
    }
}

/// K23: instrument master pages from kunlun-data.
pub struct Instruments {
    channel: Arc<RedundantChannel<TcpTransport>>,
    settings: InstrumentsSection,
    next_id: AtomicU64,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    /// Counters.
    pub metrics: InstrumentsMetrics,
}

impl std::fmt::Debug for Instruments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instruments")
            .field("data_addr", &self.settings.data_addr)
            .finish_non_exhaustive()
    }
}

/// The answer to a request without rows, with `result`.
pub fn empty_response(req: &InstrumentsRequest, result: InstrumentsResult) -> InstrumentsResponse {
    InstrumentsResponse::empty(req.request_id, req.market.as_u8(), result, &req.cursor)
}

/// `page` as the client page of request `request_id` for `market`, with at most `max_bytes` of
/// rows. A page over the budget is cut after the last row that fits (at least one), with
/// `has_more` set and the cursor at the last row kept.
pub fn client_page(request_id: u32, market: u8, page: &InstrumentsPage, max_bytes: usize) -> InstrumentsResponse {
    let mut resp = InstrumentsResponse::from_page(request_id, market, page);
    if page.result != InstrumentsResult::Ok {
        resp.items.clear();
        resp.has_more = false;
        return resp;
    }
    let mut used = 0usize;
    let mut keep = 0usize;
    for item in &resp.items {
        used += item.wire_len();
        if keep > 0 && used > max_bytes {
            break;
        }
        keep += 1;
    }
    if keep < resp.items.len() {
        resp.items.truncate(keep);
        resp.has_more = true;
        if let Some(last) = resp.items.last() {
            resp.next_cursor.clone_from(&last.symbol);
        }
    }
    resp
}

/// The frame of `resp`; an answer that cannot be encoded (a row the client wire cannot carry) is
/// answered as `unavailable` instead, so the request never stays without an answer.
pub fn response_frame(resp: InstrumentsResponse) -> Option<Bytes> {
    let (request_id, market, cursor) = (resp.request_id, resp.market, resp.next_cursor.clone());
    match Downstream::InstrumentsResponse(resp).to_frame() {
        Ok(f) => Some(Bytes::from(f)),
        Err(e) => {
            warn!("gateway.instruments: encode.failed request_id={request_id} err=\"{e}\"");
            let cursor = if kunlun_common::wire::codec::validate_symbol(&cursor).is_ok() {
                cursor
            } else {
                String::new()
            };
            let down = InstrumentsResponse::empty(request_id, market, InstrumentsResult::Unavailable, &cursor);
            Downstream::InstrumentsResponse(down).to_frame().ok().map(Bytes::from)
        }
    }
}

impl Instruments {
    /// Use `shared` (the `[bars]` channel to the same kunlun-data) or open a `gateway_data`
    /// channel to `[instruments] data_addr` (its reconnect loops run until [`Instruments::stop`]).
    /// Must run inside a Tokio runtime.
    pub fn start(cfg: &GatewayConfig, shared: Option<Arc<RedundantChannel<TcpTransport>>>) -> Arc<Self> {
        let s = &cfg.instruments;
        let (channel, tasks, slots) = match shared {
            Some(ch) => (ch, Vec::new(), 0),
            None => {
                let runtime = cfg.data_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
                let slots = runtime.slot_count.max(1);
                let channel = RedundantChannel::new(
                    ChannelId::new_v4(),
                    Arc::new(TcpTransport::new(s.data_addr.clone())),
                    runtime,
                    None,
                    None,
                );
                let tasks = (0..slots)
                    .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
                    .collect();
                (channel, tasks, slots)
            }
        };
        info!(
            "gateway.instruments: data.link addr=\"{}\" shared={} slots={slots} timeout.ms={} max_page_bytes={} max_inflight={} max_pages_per_sec={}",
            s.data_addr,
            slots == 0,
            s.request_timeout_ms,
            s.max_page_bytes,
            s.max_inflight_per_session,
            s.max_pages_per_sec
        );
        Arc::new(Self {
            channel,
            settings: s.clone(),
            next_id: AtomicU64::new(1),
            tasks: std::sync::Mutex::new(tasks),
            metrics: InstrumentsMetrics::default(),
        })
    }

    /// `[instruments]`.
    pub fn settings(&self) -> &InstrumentsSection {
        &self.settings
    }

    /// The K23 channel, for `[fills]` when it names the same kunlun-data.
    pub fn channel(&self) -> &Arc<RedundantChannel<TcpTransport>> {
        &self.channel
    }

    /// The query for `req` under the gateway's own request number with the page's byte budget,
    /// or the result of a request that breaks the query rules (`invalid`: a market without an
    /// instrument master, a malformed cursor or day).
    pub fn prepare(&self, req: &InstrumentsRequest) -> Result<InstrumentsQuery, InstrumentsResult> {
        if req.market != Market::CnA {
            return Err(InstrumentsResult::Invalid);
        }
        let q = req.to_query(
            self.next_id.fetch_add(1, Ordering::Relaxed),
            self.settings.max_page_bytes,
        );
        q.check().map(|()| q)
    }

    /// The answer to the client request `req`: one page of `q` from kunlun-data.
    pub async fn fetch(&self, req: &InstrumentsRequest, q: &InstrumentsQuery) -> InstrumentsResponse {
        let started = Instant::now();
        let page = self.ask(q).await;
        self.metrics.fetched(started.elapsed());
        let resp = match page {
            Ok(page) => client_page(
                req.request_id,
                req.market.as_u8(),
                &page,
                self.settings.max_page_bytes as usize,
            ),
            Err(why) => {
                debug!(
                    "gateway.instruments: data.unavailable request_id={} err=\"{why}\"",
                    req.request_id
                );
                empty_response(req, InstrumentsResult::Unavailable)
            }
        };
        debug!(
            "gateway.instruments: page request_id={} day={} rev={} cursor={:?} result={} rows={} has_more={} e.ms={}",
            req.request_id,
            q.trading_day,
            q.rev,
            q.cursor,
            InstrumentsResult::from_u8(resp.result).map_or("?", |r| r.as_str()),
            resp.items.len(),
            resp.has_more,
            started.elapsed().as_millis()
        );
        resp
    }

    async fn ask(&self, q: &InstrumentsQuery) -> Result<InstrumentsPage, String> {
        let payload = DataQuery::CnaInstruments(q.clone())
            .encode()
            .map_err(|e| format!("cannot encode the query: {e}"))?;
        let timeout = Duration::from_millis(self.settings.request_timeout_ms) + REPLY_GRACE;
        let reply = self
            .channel
            .send_request(Bytes::from(payload), timeout)
            .await
            .map_err(|e| e.to_string())?;
        let page = InstrumentsPage::decode(&reply).map_err(|e| e.to_string())?;
        if page.request_id != q.request_id {
            return Err(format!(
                "the answer to query {} carries request_id {}",
                q.request_id, page.request_id
            ));
        }
        if page.result != InstrumentsResult::Ok && !page.detail.is_empty() {
            debug!(
                "gateway.instruments: data.result request_id={} result={} detail=\"{}\"",
                q.request_id,
                page.result.as_str(),
                page.detail
            );
        }
        Ok(page)
    }

    /// Stop the channel's reconnect loops (none when the channel is the `[bars]` one).
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::data_query::instrument::PageHead;
    use kunlun_common::instrument::{DayStatus, Flags, InstrumentPhase, InstrumentRow};

    fn row(symbol: &str, name: &str) -> InstrumentRow {
        InstrumentRow {
            symbol: symbol.into(),
            exchange: 1,
            board: 1,
            name: name.into(),
            status: 1,
            flags: Flags::NONE,
            prev_close_m: Some(170_000),
            limit_up_m: Some(187_000),
            limit_down_m: Some(153_000),
            limit_source: 2,
            limit_pct: Some(10),
            min_qty: 100,
            qty_step: 100,
            list_date: Some(20_010_827),
            total_shares: None,
            float_shares: None,
            industry: None,
        }
    }

    fn head() -> PageHead {
        PageHead {
            trading_day: 20261112,
            rev: 2,
            phase: Some(InstrumentPhase::Confirmed),
            total: 3,
            published_us: 7,
            latest_day: 20261112,
            latest_status: Some(DayStatus::Ready),
        }
    }

    fn page(rows: Vec<InstrumentRow>, has_more: bool) -> InstrumentsPage {
        let q = InstrumentsQuery {
            request_id: 77,
            trading_day: 0,
            rev: 0,
            cursor: String::new(),
            limit: 10,
            max_bytes: 0,
        };
        let n = rows.len();
        let mut p = InstrumentsPage::from_rows(&q, &head(), rows, u32::try_from(n).unwrap());
        p.has_more = has_more;
        p
    }

    #[test]
    fn pages_become_client_pages_within_the_budget() {
        let rows = vec![
            row("600000", "浦发银行"),
            row("600519", "贵州茅台"),
            row("601318", "中国平安"),
        ];
        let len = rows[0].wire_len();
        let r = client_page(5, 2, &page(rows.clone(), false), 10 * len);
        assert_eq!(
            (
                r.request_id,
                r.result,
                r.market,
                r.items.len(),
                r.next_cursor.as_str(),
                r.has_more
            ),
            (5, 0, 2, 3, "601318", false)
        );
        assert_eq!(
            (
                r.trading_day,
                r.rev,
                r.phase,
                r.total,
                r.latest_day,
                r.latest_status,
                r.published_us
            ),
            (20261112, 2, 2, 3, 20261112, 2, 7)
        );
        assert_eq!(r.items[1].name, "贵州茅台");
        // Over the budget: cut, with the cursor at the last row kept and more to come.
        let r = client_page(5, 2, &page(rows.clone(), false), 2 * len);
        assert_eq!((r.items.len(), r.next_cursor.as_str(), r.has_more), (2, "600519", true));
        // At least one row, whatever the budget.
        assert_eq!(client_page(5, 2, &page(rows, false), 1).items.len(), 1);
        // Other results carry the day's head, no rows.
        let changed = InstrumentsPage::empty(77, InstrumentsResult::Changed, Some(&head()), "", "revision 2");
        let r = client_page(5, 2, &changed, 10 * len);
        assert_eq!(
            (r.result, r.rev, r.items.len(), r.has_more),
            (InstrumentsResult::Changed.as_u8(), 2, 0, false)
        );
    }

    #[test]
    fn an_answer_the_wire_cannot_carry_becomes_unavailable() {
        let mut bad = InstrumentsResponse::from_page(9, 2, &page(vec![row("600519", "贵州茅台")], true));
        bad.items[0].symbol = "6005|9".into();
        let frame = response_frame(bad).unwrap();
        let (raw, _) = kunlun_common::wire::client::decode_frame(&frame).unwrap().unwrap();
        match Downstream::from_raw(&raw).unwrap() {
            Downstream::InstrumentsResponse(r) => assert_eq!(
                (r.request_id, r.instruments_result(), r.items.len(), r.has_more),
                (9, Some(InstrumentsResult::Unavailable), 0, false)
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_stats_line_names_every_result() {
        let m = InstrumentsMetrics::default();
        m.answered(InstrumentsResult::Ok);
        m.answered(InstrumentsResult::Changed);
        m.fetched(Duration::from_millis(30));
        m.fetched(Duration::from_millis(10));
        let s = m.summary();
        assert!(
            s.starts_with("instruments_requests_ok=1 instruments_requests_unavailable=0 "),
            "{s}"
        );
        assert!(s.contains(" instruments_requests_changed=1 "), "{s}");
        assert!(
            s.contains(" instruments_inflight=0 instruments_latency_ms_avg=20 instruments_latency_ms_max=30"),
            "{s}"
        );
    }
}
