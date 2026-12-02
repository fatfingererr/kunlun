//! Fill history pages (`0x24 FillsRequest` → `0xA5 FillsResponse`): K23 to kunlun-data, one page
//! per request, only for the account the connection logged in as.
//!
//! ```text
//! client ─0x24 (one page)─► Session: login, the request's account = the logged-in one (else 2206),
//!                              │       per-connection limits
//!                              │ another market, not an A-share code, a malformed range or
//!                              │ cursor, rate limits: answered here
//!                              ▼
//!                           Fills::fetch ─[0x11][JSON FillsQuery] send_request─► kunlun-data (position_fill)
//!                              ◄──────────────── JSON FillsPage (commit_with_reply) ─┘
//!                              │ fills within [fills] max_page_bytes
//!                              ▼
//! client ◄─0xA5 (request_id, result, market, symbol, fills, next_cursor, has_more)─ Outbox
//! ```
//!
//! - The client drives the paging: it asks for the next page with the page's `next_cursor`
//!   while `has_more` is set; neither the gateway nor kunlun-data keeps anything between pages.
//! - `limit` 0 lets kunlun-data choose; every page is cut to `[fills] max_page_bytes` of fills
//!   (kunlun-data applies the same budget), so a page always fits one client frame. A page
//!   kunlun-data sends bigger than that is cut, with `has_more` set and the cursor at the last
//!   fill kept, so nothing is skipped.
//! - Every way of not getting fills is a [`FillsResult`]: a market other than A-shares, a symbol
//!   that is not an A-share code, a malformed range or cursor are `invalid` without asking
//!   kunlun-data; kunlun-data's own answers pass through; no answer from kunlun-data (link down,
//!   timeout, error reply, an unreadable answer, a fill the client wire cannot carry) is
//!   `unavailable`; the per-connection limits are `rate_limited`.
//! - The channel is `gateway_data`, shared with `[bars]` or `[instruments]` when one of them
//!   names the same kunlun-data; otherwise its own.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::data_query::fills::{FillsPage, FillsQuery, FillsResult};
use kunlun_common::data_query::DataQuery;
use kunlun_common::market::Market;
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::client::{Downstream, FillsRequest, FillsResponse};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::config::{FillsSection, GatewayConfig};

/// Extra time the channel waits for a reply beyond `[fills] request_timeout_ms`.
const REPLY_GRACE: Duration = Duration::from_millis(100);

/// Counters of fill history pages, written to the periodic stats line.
#[derive(Debug, Default)]
pub struct FillsMetrics {
    /// Pages answered, by result in the order of [`FillsResult::ALL`].
    results: [AtomicU64; 4],
    /// Total time (milliseconds) of the pages asked from kunlun-data.
    latency_ms_sum: AtomicU64,
    /// Pages asked from kunlun-data.
    fetched: AtomicU64,
    /// Longest time (milliseconds) of a page asked from kunlun-data.
    latency_ms_max: AtomicU64,
    /// Fill requests open now, over every connection.
    pub inflight: AtomicI64,
}

impl FillsMetrics {
    /// One page answered with `result`.
    pub fn answered(&self, result: FillsResult) {
        self.results[usize::from(result.as_u8()) % 4].fetch_add(1, Ordering::Relaxed);
    }

    /// Pages answered with `result`.
    pub fn count(&self, result: FillsResult) -> u64 {
        self.results[usize::from(result.as_u8()) % 4].load(Ordering::Relaxed)
    }

    fn fetched(&self, elapsed: Duration) {
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.latency_ms_sum.fetch_add(ms, Ordering::Relaxed);
        self.fetched.fetch_add(1, Ordering::Relaxed);
        self.latency_ms_max.fetch_max(ms, Ordering::Relaxed);
    }

    /// One line of `key=value` pairs.
    pub fn summary(&self) -> String {
        let by_result: Vec<String> = FillsResult::ALL
            .iter()
            .map(|r| format!("fills_requests_{}={}", r.as_str(), self.count(*r)))
            .collect();
        let n = self.fetched.load(Ordering::Relaxed);
        let avg = self.latency_ms_sum.load(Ordering::Relaxed).checked_div(n).unwrap_or(0);
        format!(
            "{} fills_inflight={} fills_latency_ms_avg={avg} fills_latency_ms_max={}",
            by_result.join(" "),
            self.inflight.load(Ordering::Relaxed),
            self.latency_ms_max.load(Ordering::Relaxed)
        )
    }
}

/// K23: fill history pages from kunlun-data.
pub struct Fills {
    channel: Arc<RedundantChannel<TcpTransport>>,
    settings: FillsSection,
    next_id: AtomicU64,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    /// Counters.
    pub metrics: FillsMetrics,
}

impl std::fmt::Debug for Fills {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fills")
            .field("data_addr", &self.settings.data_addr)
            .finish_non_exhaustive()
    }
}

/// `page` as the client page answering `req`, with at most `max_bytes` of fills. A page over the
/// budget is cut after the last fill that fits (at least one), with `has_more` set and the cursor
/// at the last fill kept. A fill the client wire cannot carry makes the page `unavailable`.
pub fn client_page(req: &FillsRequest, page: &FillsPage, max_bytes: usize) -> FillsResponse {
    let mut page = page.clone();
    if page.result == FillsResult::Ok {
        let (mut used, mut keep) = (0usize, 0usize);
        for r in &page.rows {
            used += r.wire_len();
            if keep > 0 && used > max_bytes {
                break;
            }
            keep += 1;
        }
        if keep < page.rows.len() {
            page.rows.truncate(keep);
            page.has_more = true;
            if let Some(last) = page.rows.last() {
                page.next_cursor = last.cursor();
            }
        }
    }
    match FillsResponse::from_page(req, &page) {
        Ok(resp) => resp,
        Err(why) => {
            warn!(
                "gateway.fills: page.unsendable request_id={} err=\"{why}\"",
                req.request_id
            );
            FillsResponse::empty(req, FillsResult::Unavailable)
        }
    }
}

/// The frame of `resp`; an answer that cannot be encoded is answered as `unavailable` instead, so
/// the request never stays without an answer.
pub fn response_frame(req: &FillsRequest, resp: FillsResponse) -> Option<Bytes> {
    let request_id = resp.request_id;
    match Downstream::FillsResponse(resp).to_frame() {
        Ok(f) => Some(Bytes::from(f)),
        Err(e) => {
            warn!("gateway.fills: encode.failed request_id={request_id} err=\"{e}\"");
            Downstream::FillsResponse(FillsResponse::empty(req, FillsResult::Unavailable))
                .to_frame()
                .ok()
                .map(Bytes::from)
        }
    }
}

impl Fills {
    /// Use `shared` (the `[bars]` or `[instruments]` channel to the same kunlun-data) or open a
    /// `gateway_data` channel to `[fills] data_addr` (its reconnect loops run until
    /// [`Fills::stop`]). Must run inside a Tokio runtime.
    pub fn start(cfg: &GatewayConfig, shared: Option<Arc<RedundantChannel<TcpTransport>>>) -> Arc<Self> {
        let s = &cfg.fills;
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
            "gateway.fills: data.link addr=\"{}\" shared={} slots={slots} timeout.ms={} max_page_bytes={} max_inflight={} max_pages_per_sec={}",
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
            metrics: FillsMetrics::default(),
        })
    }

    /// `[fills]`.
    pub fn settings(&self) -> &FillsSection {
        &self.settings
    }

    /// The query for `req` under the gateway's own request number with the page's byte budget,
    /// or the result of a request that breaks the query rules (`invalid`: another market, not an
    /// A-share code, a malformed range or cursor).
    pub fn prepare(&self, req: &FillsRequest) -> Result<FillsQuery, FillsResult> {
        if req.market != Market::CnA {
            return Err(FillsResult::Invalid);
        }
        let q = req.to_query(
            self.next_id.fetch_add(1, Ordering::Relaxed),
            self.settings.max_page_bytes,
        );
        q.check().map(|()| q)
    }

    /// The answer to the client request `req`: one page of `q` from kunlun-data.
    pub async fn fetch(&self, req: &FillsRequest, q: &FillsQuery) -> FillsResponse {
        let started = Instant::now();
        let page = self.ask(q).await;
        self.metrics.fetched(started.elapsed());
        let resp = match page {
            Ok(page) => client_page(req, &page, self.settings.max_page_bytes as usize),
            Err(why) => {
                debug!(
                    "gateway.fills: data.unavailable request_id={} err=\"{why}\"",
                    req.request_id
                );
                FillsResponse::empty(req, FillsResult::Unavailable)
            }
        };
        debug!(
            "gateway.fills: page request_id={} acct={} sym={} from_us={} to_us={} cursor={:?} result={} fills={} has_more={} e.ms={}",
            req.request_id,
            req.full_account,
            req.symbol,
            req.from_us,
            req.to_us,
            req.cursor,
            FillsResult::from_u8(resp.result).map_or("?", |r| r.as_str()),
            resp.items.len(),
            resp.has_more,
            started.elapsed().as_millis()
        );
        resp
    }

    async fn ask(&self, q: &FillsQuery) -> Result<FillsPage, String> {
        let payload = DataQuery::CnaFills(q.clone())
            .encode()
            .map_err(|e| format!("cannot encode the query: {e}"))?;
        let timeout = Duration::from_millis(self.settings.request_timeout_ms) + REPLY_GRACE;
        let reply = self
            .channel
            .send_request(Bytes::from(payload), timeout)
            .await
            .map_err(|e| e.to_string())?;
        let page = FillsPage::decode(&reply).map_err(|e| e.to_string())?;
        if page.request_id != q.request_id {
            return Err(format!(
                "the answer to query {} carries request_id {}",
                q.request_id, page.request_id
            ));
        }
        if page.result != FillsResult::Ok && !page.detail.is_empty() {
            debug!(
                "gateway.fills: data.result request_id={} result={} detail=\"{}\"",
                q.request_id,
                page.result.as_str(),
                page.detail
            );
        }
        Ok(page)
    }

    /// Stop the channel's reconnect loops (none when the channel is a shared one).
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::data_query::fills::FillRecord;

    fn req() -> FillsRequest {
        FillsRequest {
            full_account: "A0010000001".parse().unwrap(),
            request_id: 5,
            market: Market::CnA,
            symbol: "600519".into(),
            from_us: 1_000,
            to_us: 9_000,
            cursor: String::new(),
            limit: 0,
        }
    }

    fn row(t: i64, id: &str) -> FillRecord {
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

    fn page(rows: Vec<FillRecord>, has_more: bool) -> FillsPage {
        let next_cursor = rows.last().map(FillRecord::cursor).unwrap_or_default();
        FillsPage {
            request_id: 77,
            result: FillsResult::Ok,
            rows,
            next_cursor,
            has_more,
            detail: String::new(),
        }
    }

    #[test]
    fn pages_become_client_pages_within_the_budget() {
        let rows = vec![row(1_100, "F1"), row(1_200, "F2"), row(1_300, "F3")];
        let len = rows[0].wire_len();
        let r = client_page(&req(), &page(rows.clone(), false), 10 * len);
        assert_eq!(
            (
                r.request_id,
                r.result,
                r.market,
                r.symbol.as_str(),
                r.items.len(),
                r.next_cursor.as_str(),
                r.has_more
            ),
            (5, 0, 2, "600519", 3, "1300:F3", false)
        );
        // Over the budget: cut, with the cursor at the last fill kept and more to come.
        let r = client_page(&req(), &page(rows.clone(), false), 2 * len);
        assert_eq!(
            (r.items.len(), r.next_cursor.as_str(), r.has_more),
            (2, "1200:F2", true)
        );
        // At least one fill, whatever the budget.
        assert_eq!(client_page(&req(), &page(rows, false), 1).items.len(), 1);
        // Other results carry no fills; a fill the wire cannot carry makes the page unavailable.
        let r = client_page(&req(), &FillsPage::empty(77, FillsResult::Invalid, "", "bad"), 10 * len);
        assert_eq!(
            (r.fills_result(), r.items.len(), r.has_more),
            (Some(FillsResult::Invalid), 0, false)
        );
        let r = client_page(
            &req(),
            &page(
                vec![FillRecord {
                    side: 7,
                    ..row(1_100, "F1")
                }],
                false,
            ),
            10 * len,
        );
        assert_eq!((r.fills_result(), r.items.len()), (Some(FillsResult::Unavailable), 0));
        // The frame decodes as the page.
        let frame = response_frame(
            &req(),
            client_page(&req(), &page(vec![row(1_100, "F1")], true), 10 * len),
        )
        .unwrap();
        let (raw, _) = kunlun_common::wire::client::decode_frame(&frame).unwrap().unwrap();
        match Downstream::from_raw(&raw).unwrap() {
            Downstream::FillsResponse(r) => assert_eq!(
                (r.request_id, r.items.len(), r.has_more, r.items[0].price.to_string()),
                (5, 1, true, "1455.00".to_string())
            ),
            other => panic!("{other:?}"),
        }
    }
}
