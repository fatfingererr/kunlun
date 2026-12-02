//! Order ID allocation: request ranges from system over K7 and allocate `u64` IDs sequentially.
//!
//! - System supplies inclusive ranges (`start..=end`). This module converts them to half-open
//!   [`IdRange`] values with `end = system_end + 1`. System never reissues a range.
//! - Hold at most two ranges: one active and one prefetched when the remaining count falls below a threshold.
//! - Checkpoint acquired ranges in the order-cache WAL. Each allocated ID is also written with
//!   its order or cancel/replace request. Recovery resumes from the last range and highest ID in
//!   the WAL, preserving unused IDs. IDs allocated but not written were never sent and may safely be reused.
//! - If system is unavailable, reject new orders as "service not ready" and keep retrying in the background.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Notify;
use tracing::{info, warn};

use kunlun_common::system_redundant_client::SystemClient;

use crate::order_cache::RangeRecord;

/// Half-open ID range, `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdRange {
    /// Inclusive start.
    pub start: u64,
    /// Exclusive end.
    pub end: u64,
}

impl IdRange {
    /// Range size.
    pub fn size(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
}

/// Source of ID ranges.
#[async_trait]
pub trait RangeSource: Send + Sync + 'static {
    /// Request a new range.
    async fn fetch(&self) -> Result<IdRange>;
}

/// Checkpoint sink for ranges in the order-cache WAL.
pub trait RangeCheckpoint: Send + Sync + 'static {
    /// Record an acquired range.
    fn record(&self, range: IdRange);
}

impl RangeCheckpoint for crate::order_cache::OrderCache {
    fn record(&self, range: IdRange) {
        self.record_range(range.start, range.end);
    }
}

#[derive(Debug, Default)]
struct AllocState {
    current: Option<IdRange>,
    next: u64,
    pending: Option<IdRange>,
}

impl AllocState {
    fn remaining(&self) -> u64 {
        match self.current {
            Some(r) => r.end.saturating_sub(self.next),
            None => 0,
        }
    }

    /// Allocate one ID, switching to the prefetched range when needed.
    fn take(&mut self) -> Option<u64> {
        loop {
            let cur = self.current?;
            if self.next < cur.end {
                let id = self.next;
                self.next += 1;
                return Some(id);
            }
            let pending = self.pending.take();
            match pending {
                Some(p) => {
                    self.current = Some(p);
                    self.next = p.start;
                }
                None => {
                    self.current = None;
                    return None;
                }
            }
        }
    }

    fn install(&mut self, range: IdRange) {
        if self.current.is_none() || self.remaining() == 0 {
            self.current = Some(range);
            self.next = range.start;
        } else {
            self.pending = Some(range);
        }
    }
}

/// Order ID allocator.
pub struct OrderIdAllocator {
    state: Mutex<AllocState>,
    source: Arc<dyn RangeSource>,
    checkpoint: Arc<dyn RangeCheckpoint>,
    prefetch_ratio: f64,
    retry_interval: Duration,
    fetching: AtomicBool,
    refilled: Notify,
}

impl OrderIdAllocator {
    /// Create an allocator.
    pub fn new(
        source: Arc<dyn RangeSource>,
        checkpoint: Arc<dyn RangeCheckpoint>,
        prefetch_ratio: f64,
        retry_interval: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(AllocState::default()),
            source,
            checkpoint,
            prefetch_ratio,
            retry_interval,
            fetching: AtomicBool::new(false),
            refilled: Notify::new(),
        })
    }

    /// Resume from ranges and the highest allocated ID recovered from the WAL.
    ///
    /// Resume from the next ID when the highest allocated ID falls within the last range;
    /// otherwise start at its beginning. An exhausted range is not restored; request a new one.
    pub fn restore(&self, ranges: &[RangeRecord], max_issued_id: u64) -> Option<IdRange> {
        let last = ranges.last()?;
        let range = IdRange {
            start: last.start,
            end: last.end,
        };
        // The last range may be prefetched; resume the preceding range first if it has unused IDs.
        let candidates: Vec<IdRange> = ranges
            .iter()
            .rev()
            .take(2)
            .map(|r| IdRange {
                start: r.start,
                end: r.end,
            })
            .collect();
        let mut st = self.state.lock();
        for r in candidates.iter().rev() {
            let next = if (r.start..r.end).contains(&max_issued_id) {
                max_issued_id + 1
            } else if max_issued_id >= r.end {
                r.end
            } else {
                r.start
            };
            if next < r.end {
                if st.current.is_none() {
                    st.current = Some(*r);
                    st.next = next;
                } else if st.pending.is_none() && st.current != Some(*r) {
                    st.pending = Some(*r);
                }
            }
        }
        let restored = st.current;
        drop(st);
        if restored.is_none() {
            info!(
                "account.oid: restore.exhausted last.start={} last.end={}",
                range.start, range.end
            );
        }
        restored
    }

    /// Active range, next ID, and remaining count.
    pub fn status(&self) -> (Option<IdRange>, u64, u64, Option<IdRange>) {
        let st = self.state.lock();
        (st.current, st.next, st.remaining(), st.pending)
    }

    /// Whether an available range is held.
    pub fn is_ready(&self) -> bool {
        let st = self.state.lock();
        st.remaining() > 0 || st.pending.is_some()
    }

    /// Allocate immediately; return `None` and request replenishment if no range is available.
    pub fn try_next(self: &Arc<Self>) -> Option<u64> {
        let (id, low) = {
            let mut st = self.state.lock();
            let id = st.take();
            let low = st.pending.is_none() && self.below_threshold(&st);
            (id, low)
        };
        if id.is_none() || low {
            self.trigger_refill();
        }
        id
    }

    /// Allocate an ID, waiting at most `wait` when ranges are exhausted.
    pub async fn next(self: &Arc<Self>, wait: Duration) -> Result<u64> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = self.refilled.notified();
            if let Some(id) = self.try_next() {
                return Ok(id);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                bail!("order ID ranges exhausted; timed out waiting for replenishment");
            }
        }
    }

    fn below_threshold(&self, st: &AllocState) -> bool {
        match st.current {
            Some(r) => {
                let threshold = ((r.size() as f64) * self.prefetch_ratio).ceil() as u64;
                st.remaining() <= threshold.max(1)
            }
            None => true,
        }
    }

    /// Replenish in one background task, retrying at the configured interval until a range arrives.
    pub fn trigger_refill(self: &Arc<Self>) {
        if self.fetching.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                match me.source.fetch().await {
                    Ok(range) => {
                        me.install(range);
                        break;
                    }
                    Err(e) => {
                        warn!(
                            "account.oid: range.fetch.failed err=\"{e}\" retry.ms={}",
                            me.retry_interval.as_millis()
                        );
                        tokio::time::sleep(me.retry_interval).await;
                    }
                }
            }
            me.fetching.store(false, Ordering::Release);
            // A prefetched range removes the need to replenish even if the active range remains below threshold.
        });
    }

    /// Install a range only after checkpointing it.
    pub fn install(&self, range: IdRange) {
        if range.size() == 0 {
            warn!("account.oid: range.empty start={} end={}", range.start, range.end);
            return;
        }
        self.checkpoint.record(range);
        self.state.lock().install(range);
        info!("account.oid: range.installed start={} end={}", range.start, range.end);
        self.refilled.notify_waiters();
    }

    /// Wait up to `total` for the first range at startup; on timeout, return `false` and keep replenishing in the background.
    pub async fn wait_ready(self: &Arc<Self>, total: Duration) -> bool {
        if self.is_ready() {
            // Prefetch if an existing range is running low.
            let low = {
                let st = self.state.lock();
                st.pending.is_none() && self.below_threshold(&st)
            };
            if low {
                self.trigger_refill();
            }
            return true;
        }
        self.trigger_refill();
        let deadline = tokio::time::Instant::now() + total;
        loop {
            let notified = self.refilled.notified();
            if self.is_ready() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.is_ready();
            }
        }
    }
}

/// System's ID-range response.
#[derive(Debug, Deserialize)]
struct RangeReply {
    ok: bool,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    start: Option<u64>,
    #[serde(default)]
    end: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

/// Parse system's inclusive range response: `{"ok":true,"kind":"order_id","start":..,"end":..}`.
///
/// Return a half-open [`IdRange`] (`end + 1`), skipping any type prefix before the first `{`.
pub fn parse_range_reply(payload: &[u8]) -> Result<IdRange> {
    let json_start = payload
        .iter()
        .position(|b| *b == b'{')
        .ok_or_else(|| anyhow!("ID-range response is not JSON"))?;
    let reply: RangeReply = serde_json::from_slice(&payload[json_start..])?;
    if !reply.ok {
        bail!("system rejected ID-range request: {}", reply.error.unwrap_or_default());
    }
    if let Some(kind) = &reply.kind {
        if kind != "order_id" {
            bail!("unexpected ID-range kind: {kind}");
        }
    }
    let (Some(start), Some(end)) = (reply.start, reply.end) else {
        bail!("ID-range response is missing start or end");
    };
    if start == 0 || end < start {
        bail!("invalid ID range: start={start} end={end}");
    }
    Ok(IdRange {
        start,
        end: end.saturating_add(1),
    })
}

/// Request an ID range from system over K7.
pub struct SystemRangeSource {
    client: Arc<SystemClient>,
    service: String,
    timeout: Duration,
}

impl SystemRangeSource {
    /// Create the source.
    pub fn new(client: Arc<SystemClient>, service: impl Into<String>, timeout: Duration) -> Self {
        Self {
            client,
            service: service.into(),
            timeout,
        }
    }
}

#[async_trait]
impl RangeSource for SystemRangeSource {
    async fn fetch(&self) -> Result<IdRange> {
        if !self.client.wait_for_slot_up(self.timeout).await {
            bail!("system is not connected");
        }
        let req = json!({ "action": "allocate_range", "kind": "order_id", "service": self.service });
        let reply = self
            .client
            .query_with_reply(&serde_json::to_vec(&req)?, self.timeout)
            .await?;
        parse_range_reply(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    struct FakeSource {
        next_start: AtomicU64,
        size: u64,
        calls: AtomicU64,
        fail: AtomicBool,
    }

    #[async_trait]
    impl RangeSource for FakeSource {
        async fn fetch(&self) -> Result<IdRange> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) {
                bail!("down");
            }
            let start = self.next_start.fetch_add(self.size, Ordering::SeqCst);
            Ok(IdRange {
                start,
                end: start + self.size,
            })
        }
    }

    #[derive(Default)]
    struct Recorder(Mutex<Vec<IdRange>>);

    impl RangeCheckpoint for Recorder {
        fn record(&self, range: IdRange) {
            self.0.lock().push(range);
        }
    }

    fn setup(size: u64) -> (Arc<OrderIdAllocator>, Arc<FakeSource>, Arc<Recorder>) {
        let src = Arc::new(FakeSource {
            next_start: AtomicU64::new(1_000),
            size,
            calls: AtomicU64::new(0),
            fail: AtomicBool::new(false),
        });
        let rec = Arc::new(Recorder::default());
        let alloc = OrderIdAllocator::new(src.clone(), rec.clone(), 0.1, Duration::from_millis(10));
        (alloc, src, rec)
    }

    #[tokio::test]
    async fn allocates_sequentially_and_prefetches_below_ten_percent() {
        let (alloc, src, rec) = setup(20);
        assert!(alloc.wait_ready(Duration::from_secs(1)).await);
        assert_eq!(src.calls.load(Ordering::SeqCst), 1);
        // After the first 17 IDs, the remaining count still exceeds 10% (2 IDs).
        for i in 0..17 {
            assert_eq!(alloc.next(Duration::from_millis(100)).await.unwrap(), 1_000 + i);
        }
        assert_eq!(src.calls.load(Ordering::SeqCst), 1);
        // After ID 18, two IDs remain and trigger prefetch.
        assert_eq!(alloc.next(Duration::from_millis(100)).await.unwrap(), 1_017);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(src.calls.load(Ordering::SeqCst), 2);
        let (_, _, _, pending) = alloc.status();
        assert_eq!(
            pending,
            Some(IdRange {
                start: 1_020,
                end: 1_040
            })
        );
        // Switch to the prefetched range after exhausting the old range.
        assert_eq!(alloc.next(Duration::from_millis(100)).await.unwrap(), 1_018);
        assert_eq!(alloc.next(Duration::from_millis(100)).await.unwrap(), 1_019);
        assert_eq!(alloc.next(Duration::from_millis(100)).await.unwrap(), 1_020);
        assert_eq!(rec.0.lock().len(), 2);
    }

    #[tokio::test]
    async fn exhausted_without_source_times_out_then_recovers() {
        let (alloc, src, _) = setup(5);
        src.fail.store(true, Ordering::SeqCst);
        assert!(!alloc.wait_ready(Duration::from_millis(50)).await);
        assert!(alloc.next(Duration::from_millis(30)).await.is_err());
        src.fail.store(false, Ordering::SeqCst);
        assert_eq!(alloc.next(Duration::from_secs(1)).await.unwrap(), 1_000);
    }

    #[tokio::test]
    async fn restore_continues_after_max_issued_id() {
        let (alloc, src, _) = setup(100);
        let ranges = [RangeRecord { start: 500, end: 600 }];
        assert_eq!(alloc.restore(&ranges, 549), Some(IdRange { start: 500, end: 600 }));
        assert!(alloc.wait_ready(Duration::from_millis(100)).await);
        assert_eq!(alloc.next(Duration::from_millis(100)).await.unwrap(), 550);
        assert_eq!(src.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn restore_prefers_unfinished_earlier_range() {
        let (alloc, _, _) = setup(100);
        let ranges = [
            RangeRecord { start: 500, end: 600 },
            RangeRecord { start: 600, end: 700 },
        ];
        assert_eq!(alloc.restore(&ranges, 595), Some(IdRange { start: 500, end: 600 }));
        let (cur, next, _, pending) = alloc.status();
        assert_eq!((cur, next), (Some(IdRange { start: 500, end: 600 }), 596));
        assert_eq!(pending, Some(IdRange { start: 600, end: 700 }));
    }

    #[test]
    fn restore_of_exhausted_range_is_none() {
        let (alloc, _, _) = setup(100);
        assert_eq!(alloc.restore(&[RangeRecord { start: 1, end: 3 }], 2), None);
        assert!(!alloc.is_ready());
    }

    #[test]
    fn range_reply_parsing() {
        // Inclusive endpoints: 1000..=1999 contains 1000 IDs.
        let r = parse_range_reply(br#"{"ok":true,"kind":"order_id","start":1000,"end":1999}"#).unwrap();
        assert_eq!(
            r,
            IdRange {
                start: 1_000,
                end: 2_000
            }
        );
        assert_eq!(r.size(), 1_000);
        assert_eq!(
            parse_range_reply(br#"{"ok":true,"start":5,"end":5}"#).unwrap(),
            IdRange { start: 5, end: 6 }
        );
        assert!(parse_range_reply(br#"{"ok":false,"error":"busy"}"#).is_err());
        assert!(parse_range_reply(br#"{"ok":true,"kind":"reply_seq","start":1,"end":2}"#).is_err());
        assert!(parse_range_reply(br#"{"ok":true,"start":5,"end":4}"#).is_err());
        assert!(parse_range_reply(br#"{"ok":true,"start":0,"end":4}"#).is_err());
        let prefixed = [&[0x01u8][..], br#"{"ok":true,"start":7,"end":9}"#].concat();
        assert_eq!(parse_range_reply(&prefixed).unwrap(), IdRange { start: 7, end: 10 });
    }
}
