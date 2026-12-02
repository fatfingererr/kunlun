//! Bar pages (`0x22 BarsRequest` → `0xA2 BarsResponse`): K23 to kunlun-data, one page per request.
//!
//! ```text
//! client ─0x22 (one page)─► Session: login, account, own checks, per-connection limits
//!                              │ invalid range / period / symbol, rate limits: answered here
//!                              ▼
//!                           Bars::fetch ─[0x11][JSON BarsQuery] send_request─► kunlun-data
//!                              ◄────────────── JSON BarsPage (commit_with_reply) ─┘
//!                              │ bars as Prices, at most [bars] max_page_bytes of them
//!                              ▼
//! client ◄─0xA2 (request_id, result, bars, next_cursor_us, has_more)─ Outbox
//! ```
//!
//! - The client drives the paging: it asks for the next page with the page's `next_cursor_us`
//!   while `has_more` is set; neither the gateway nor kunlun-data keeps anything between pages,
//!   so a client that stops asking has cancelled.
//! - `limit` 0 becomes `[bars] default_limit`; larger ones are capped by `[bars] max_limit` and the
//!   byte budget `[bars] max_page_bytes`. A page kunlun-data sends bigger than that is cut, with
//!   `has_more` set and the cursor at the last bar kept, so nothing is skipped.
//! - Every way of not getting bars is a [`BarsResult`]: the query's own rules (`unknown_symbol`,
//!   `unsupported_period`, `invalid_range`) are answered without asking kunlun-data; no answer
//!   from kunlun-data (link down, timeout, error reply, an unreadable answer) is `unavailable`;
//!   the per-connection limits are `rate_limited`.
//! - The channel is `gateway_data` (two slots unless configured, cumulative acknowledgments); it
//!   reconnects on its own.

use std::str::FromStr;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, DataQuery};
use kunlun_common::market::Price;
use kunlun_common::quote::cna::CnaBar;
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::client::{BarItem, BarsRequest, BarsResponse};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::config::{BarsSection, GatewayConfig};

/// Extra time the channel waits for a reply beyond `[bars] request_timeout_ms`.
const REPLY_GRACE: Duration = Duration::from_millis(100);

/// Counters of bar pages, written to the periodic stats line.
#[derive(Debug, Default)]
pub struct BarsMetrics {
    /// Pages answered, by result in the order of [`BarsResult::ALL`].
    results: [AtomicU64; 6],
    /// Total time (milliseconds) of the pages asked from kunlun-data.
    latency_ms_sum: AtomicU64,
    /// Pages asked from kunlun-data.
    fetched: AtomicU64,
    /// Longest time (milliseconds) of a page asked from kunlun-data.
    latency_ms_max: AtomicU64,
    /// Bar requests open now, over every connection.
    pub inflight: AtomicI64,
}

impl BarsMetrics {
    /// One page answered with `result`.
    pub fn answered(&self, result: BarsResult) {
        let i = BarsResult::ALL.iter().position(|r| *r == result).unwrap_or(0);
        self.results[i].fetch_add(1, Ordering::Relaxed);
    }

    /// Pages answered with `result`.
    pub fn count(&self, result: BarsResult) -> u64 {
        let i = BarsResult::ALL.iter().position(|r| *r == result).unwrap_or(0);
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
        let by_result: Vec<String> = BarsResult::ALL
            .iter()
            .map(|r| format!("bars_requests_{}={}", r.as_str(), self.count(*r)))
            .collect();
        let n = self.fetched.load(Ordering::Relaxed);
        let avg = self.latency_ms_sum.load(Ordering::Relaxed).checked_div(n).unwrap_or(0);
        format!(
            "{} bars_inflight={} bars_latency_ms_avg={avg} bars_latency_ms_max={}",
            by_result.join(" "),
            self.inflight.load(Ordering::Relaxed),
            self.latency_ms_max.load(Ordering::Relaxed)
        )
    }
}

/// K23: bar pages from kunlun-data.
pub struct Bars {
    channel: Arc<RedundantChannel<TcpTransport>>,
    settings: BarsSection,
    next_id: AtomicU64,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    /// Counters.
    pub metrics: BarsMetrics,
}

impl std::fmt::Debug for Bars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bars")
            .field("data_addr", &self.settings.data_addr)
            .finish_non_exhaustive()
    }
}

/// A bar of kunlun-data as a client bar; `None` when a price is not a decimal.
fn bar_item(b: &CnaBar) -> Option<BarItem> {
    let px = |s: &str| Price::from_str(s).ok();
    Some(BarItem {
        bar_end_us: b.bar_end_us,
        open: px(&b.open)?,
        high: px(&b.high)?,
        low: px(&b.low)?,
        close: px(&b.close)?,
        volume: b.volume,
        is_final: b.is_final,
    })
}

/// The answer to a request without bars.
pub fn empty_response(request_id: u32, result: BarsResult, cursor_us: i64) -> BarsResponse {
    BarsResponse {
        request_id,
        result: result.as_u8(),
        bars: Vec::new(),
        next_cursor_us: cursor_us,
        has_more: false,
    }
}

/// `page` as the client page of request `request_id`, at most `max_bars` bars. A bar whose price
/// cannot be read ends the page there (`has_more`, the cursor before it), so it is not skipped
/// silently; the client sees the same bar again on its next page.
pub fn client_page(request_id: u32, page: &BarsPage, cursor_us: i64, max_bars: usize) -> BarsResponse {
    if page.result != BarsResult::Ok {
        return empty_response(request_id, page.result, cursor_us);
    }
    let mut bars = Vec::with_capacity(page.bars.len().min(max_bars));
    let mut cut = false;
    for b in &page.bars {
        if bars.len() == max_bars {
            cut = true;
            break;
        }
        match bar_item(b) {
            Some(item) => bars.push(item),
            None => {
                warn!(
                    "gateway.bars: bar.unreadable bar_end_us={} open={:?} close={:?}",
                    b.bar_end_us, b.open, b.close
                );
                cut = true;
                break;
            }
        }
    }
    if bars.is_empty() && cut {
        return empty_response(request_id, BarsResult::Unavailable, cursor_us);
    }
    let next_cursor_us = if cut {
        bars.last().map_or(cursor_us, |b: &BarItem| b.bar_end_us)
    } else {
        page.next_cursor_us
    };
    BarsResponse {
        request_id,
        result: BarsResult::Ok.as_u8(),
        bars,
        next_cursor_us,
        has_more: cut || page.has_more,
    }
}

impl Bars {
    /// Open the `gateway_data` channel to `[bars] data_addr` (its reconnect loops run until
    /// [`Bars::stop`]). Must run inside a Tokio runtime.
    pub fn start(cfg: &GatewayConfig) -> Arc<Self> {
        let runtime = cfg.data_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let slots = runtime.slot_count.max(1);
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(cfg.bars.data_addr.clone())),
            runtime,
            None,
            None,
        );
        let tasks = (0..slots)
            .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
            .collect();
        let b = &cfg.bars;
        info!(
            "gateway.bars: data.link addr=\"{}\" slots={slots} timeout.ms={} default_limit={} max_limit={} max_page_bytes={} max_inflight={} max_pages_per_sec={}",
            b.data_addr,
            b.request_timeout_ms,
            b.default_limit,
            b.max_limit,
            b.max_page_bytes,
            b.max_inflight_per_session,
            b.max_pages_per_sec
        );
        Arc::new(Self {
            channel,
            settings: cfg.bars.clone(),
            next_id: AtomicU64::new(1),
            tasks: std::sync::Mutex::new(tasks),
            metrics: BarsMetrics::default(),
        })
    }

    /// `[bars]`.
    pub fn settings(&self) -> &BarsSection {
        &self.settings
    }

    /// The K23 channel, shared with instrument pages to the same kunlun-data.
    pub fn channel(&self) -> &Arc<RedundantChannel<TcpTransport>> {
        &self.channel
    }

    /// The query for `req` under the gateway's own request number, with the page size settled
    /// (`limit` 0 is `[bars] default_limit`, larger ones capped by the page budget), or the
    /// result of a request that breaks the query rules.
    pub fn prepare(&self, req: &BarsRequest) -> Result<BarsQuery, BarsResult> {
        let mut q = req.to_query(self.next_id.fetch_add(1, Ordering::Relaxed));
        let want = if q.limit == 0 {
            self.settings.default_limit
        } else {
            q.limit
        };
        q.limit =
            u16::try_from(usize::from(want).min(self.settings.page_bars())).unwrap_or(self.settings.default_limit);
        q.check().map(|()| q)
    }

    /// The answer to the client request `request_id`: one page of `q` from kunlun-data.
    pub async fn fetch(&self, request_id: u32, q: &BarsQuery) -> BarsResponse {
        let started = Instant::now();
        let page = self.ask(q).await;
        self.metrics.fetched(started.elapsed());
        let resp = match page {
            Ok(page) => client_page(request_id, &page, q.cursor_us, self.settings.page_bars()),
            Err(why) => {
                debug!(
                    "gateway.bars: data.unavailable request_id={request_id} sym={} err=\"{why}\"",
                    q.symbol
                );
                empty_response(request_id, BarsResult::Unavailable, q.cursor_us)
            }
        };
        debug!(
            "gateway.bars: page request_id={request_id} sym={} from_us={} to_us={} cursor_us={} result={} bars={} has_more={} e.ms={}",
            q.symbol,
            q.from_us,
            q.to_us,
            q.cursor_us,
            BarsResult::from_u8(resp.result).map_or("?", |r| r.as_str()),
            resp.bars.len(),
            resp.has_more,
            started.elapsed().as_millis()
        );
        resp
    }

    async fn ask(&self, q: &BarsQuery) -> Result<BarsPage, String> {
        let payload = DataQuery::CnaBars(q.clone())
            .encode()
            .map_err(|e| format!("cannot encode the query: {e}"))?;
        let timeout = Duration::from_millis(self.settings.request_timeout_ms) + REPLY_GRACE;
        let reply = self
            .channel
            .send_request(Bytes::from(payload), timeout)
            .await
            .map_err(|e| e.to_string())?;
        let page = BarsPage::decode(&reply).map_err(|e| e.to_string())?;
        if page.request_id != q.request_id {
            return Err(format!(
                "the answer to query {} carries request_id {}",
                q.request_id, page.request_id
            ));
        }
        if page.result != BarsResult::Ok && !page.detail.is_empty() {
            debug!(
                "gateway.bars: data.result request_id={} result={} detail=\"{}\"",
                q.request_id,
                page.result.as_str(),
                page.detail
            );
        }
        Ok(page)
    }

    /// Stop the channel's reconnect loops.
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(end: i64, close: &str) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: "1700.00".into(),
            high: "1701.50".into(),
            low: "1699.00".into(),
            close: close.into(),
            volume: 300,
            is_final: true,
            rev: 1,
        }
    }

    fn page(bars: Vec<CnaBar>, has_more: bool) -> BarsPage {
        let next_cursor_us = bars.last().map_or(0, |b| b.bar_end_us);
        BarsPage {
            request_id: 77,
            result: BarsResult::Ok,
            bars,
            next_cursor_us,
            has_more,
            detail: String::new(),
        }
    }

    #[test]
    fn pages_become_client_pages_within_the_budget() {
        let p = page(vec![bar(1, "1700.10"), bar(2, "1700.20"), bar(3, "1700.30")], false);
        let r = client_page(5, &p, 0, 10);
        assert_eq!(
            (r.request_id, r.result, r.bars.len(), r.next_cursor_us, r.has_more),
            (5, 0, 3, 3, false)
        );
        assert_eq!(r.bars[1].close, Price::new(170_020, 2).unwrap());
        assert_eq!(
            (r.bars[0].high, r.bars[0].volume, r.bars[0].is_final),
            (Price::new(170_150, 2).unwrap(), 300, true)
        );
        // Over the budget: cut, with the cursor at the last bar kept and more to come.
        let r = client_page(5, &p, 0, 2);
        assert_eq!((r.bars.len(), r.next_cursor_us, r.has_more), (2, 2, true));
        // An unreadable price ends the page before it.
        let p = page(vec![bar(1, "1700.10"), bar(2, "x"), bar(3, "1700.30")], false);
        let r = client_page(5, &p, 0, 10);
        assert_eq!((r.bars.len(), r.next_cursor_us, r.has_more), (1, 1, true));
        let r = client_page(5, &page(vec![bar(9, "x")], false), 4, 10);
        assert_eq!(
            (r.result, r.bars.len(), r.next_cursor_us, r.has_more),
            (BarsResult::Unavailable.as_u8(), 0, 4, false)
        );
        // Other results carry no bars and keep the request's cursor.
        let down = BarsPage::empty(77, BarsResult::UnknownSymbol, 0, "never stored");
        let r = client_page(5, &down, 42, 10);
        assert_eq!(
            (r.result, r.bars.len(), r.next_cursor_us, r.has_more),
            (1, 0, 42, false)
        );
    }

    #[test]
    fn the_stats_line_names_every_result() {
        let m = BarsMetrics::default();
        m.answered(BarsResult::Ok);
        m.answered(BarsResult::RateLimited);
        m.fetched(Duration::from_millis(30));
        m.fetched(Duration::from_millis(10));
        let s = m.summary();
        assert!(
            s.starts_with("bars_requests_ok=1 bars_requests_unknown_symbol=0 "),
            "{s}"
        );
        assert!(
            s.contains(" bars_requests_rate_limited=1 bars_inflight=0 bars_latency_ms_avg=20 bars_latency_ms_max=30"),
            "{s}"
        );
    }
}
