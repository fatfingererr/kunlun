//! Reply-sequence range management and allocation.
//!
//! # Ranges
//!
//! - Use one range at a time and prefetch at most one spare. When the active range falls below
//!   `refill_threshold_pct` remaining, request the next range from system in the background.
//! - Startup does not block: request the first range in the background and retry at the configured
//!   interval while system is unavailable. Allocation waits until a range arrives.
//! - Ranges are inclusive (`start..=end`). The Ver=11 header's u48 limit ([`MAX_REPLY_SEQ`])
//!   truncates an oversized end; reject and rerequest a range entirely beyond the limit.
//!
//! # Allocation
//!
//! - Increment by `1..=increment_max`; with `increment_max = 1`, IDs are consecutive.
//! - The first ID is the range start.
//! - One worker handles reports, so allocation order matches send order.
//!
//! # Logging
//!
//! Append `<UTC time>,received,<start>,<end>` to `{logs_dir}/{UTC YYYYMMDD}/reply-seq.log`
//! for every received range. Log the range, not allocation progress.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_common::ver11_protocol::MAX_REPLY_SEQ;
use rand::Rng;
use tokio::sync::Notify;
use tracing::{info, warn};

use crate::fix_log::{now_us, utc_date_dir};
use crate::metrics::ReplyMetrics;

/// Range log filename.
pub const SEQ_LOG_FILE: &str = "reply-seq.log";

/// Range snapshot: active `(start, end, next)` and spare `(start, end)`.
pub type SeqSnapshot = (Option<(u64, u64, u64)>, Option<(u64, u64)>);

/// Range source, supplied by system in production and replaceable in tests.
#[async_trait]
pub trait RangeSource: Send + Sync + 'static {
    /// Request an inclusive `(start, end)` range.
    async fn allocate(&self) -> Result<(u64, u64)>;
}

/// Request reply-sequence ranges from system over K10.
///
/// Request: `{"action":"allocate_range","kind":"reply_seq","service":"kunlun-reply"}`.
/// Response: `{"ok":true,"kind":"reply_seq","start":<u64>,"end":<u64>}` or `{"ok":false,"error":"..."}`.
pub struct SystemRangeSource {
    client: Arc<SystemClient>,
    service: String,
    timeout: Duration,
}

impl SystemRangeSource {
    /// Create using the shared persistent `client` connection to system.
    pub fn new(client: Arc<SystemClient>, service: impl Into<String>, timeout: Duration) -> Self {
        Self {
            client,
            service: service.into(),
            timeout,
        }
    }

    /// Build the range request JSON.
    pub fn request_body(service: &str) -> Vec<u8> {
        serde_json::json!({ "action": "allocate_range", "kind": "reply_seq", "service": service })
            .to_string()
            .into_bytes()
    }

    /// Parse system's response.
    pub fn parse_response(body: &[u8]) -> Result<(u64, u64)> {
        let v: serde_json::Value = serde_json::from_slice(body).map_err(|e| anyhow!("response is not JSON: {e}"))?;
        if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
            let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("reason not provided");
            bail!("system rejected allocation: {err}");
        }
        if let Some(kind) = v.get("kind").and_then(|x| x.as_str()) {
            if kind != "reply_seq" {
                bail!("system returned an unexpected range kind: {kind}");
            }
        }
        let start = v
            .get("start")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| anyhow!("response missing start"))?;
        let end = v
            .get("end")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| anyhow!("response missing end"))?;
        Ok((start, end))
    }
}

#[async_trait]
impl RangeSource for SystemRangeSource {
    async fn allocate(&self) -> Result<(u64, u64)> {
        if !self.client.wait_for_slot_up(self.timeout).await {
            bail!("system connection is not ready");
        }
        let body = Self::request_body(&self.service);
        let resp = self.client.query_with_reply(&body, self.timeout).await?;
        Self::parse_response(&resp)
    }
}

/// Sequence allocation parameters.
#[derive(Debug, Clone)]
pub struct SeqParams {
    /// Maximum increment per allocation (at least 1).
    pub increment_max: u64,
    /// Prefetch threshold as a percentage.
    pub refill_threshold_pct: f64,
    /// Retry interval after a failed request.
    pub retry_backoff: Duration,
    /// Root directory for range logs, or `None` to disable logging.
    pub log_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
struct ActiveRange {
    start: u64,
    end: u64,
    next: u64,
}

#[derive(Debug, Default)]
struct State {
    current: Option<ActiveRange>,
    standby: Option<(u64, u64)>,
    refilling: bool,
}

/// Reply-sequence generator.
pub struct ReplySeqGenerator {
    state: Mutex<State>,
    source: Arc<dyn RangeSource>,
    params: SeqParams,
    range_available: Notify,
    metrics: Arc<ReplyMetrics>,
}

impl ReplySeqGenerator {
    /// Create a generator without requesting a range; call [`Self::start`] to begin.
    pub fn new(source: Arc<dyn RangeSource>, params: SeqParams, metrics: Arc<ReplyMetrics>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            source,
            params,
            range_available: Notify::new(),
            metrics,
        })
    }

    /// Request the first range in the background without blocking.
    pub fn start(self: &Arc<Self>) {
        let mut st = self.lock();
        if st.current.is_none() && st.standby.is_none() {
            self.trigger_refill_locked(&mut st);
        }
    }

    /// Allocate the next reply_seq, waiting for a background range request if necessary.
    ///
    /// Cancellation-safe: cancellation while waiting does not lose an ID or change state.
    pub async fn next(self: &Arc<Self>) -> u64 {
        loop {
            let notified = self.range_available.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = self.lock();
                if let Some(v) = self.take_locked(&mut st) {
                    return v;
                }
                self.trigger_refill_locked(&mut st);
            }
            notified.await;
        }
    }

    /// Active `(start, end, next)` and spare ranges.
    pub fn snapshot(&self) -> SeqSnapshot {
        let st = self.lock();
        (st.current.map(|r| (r.start, r.end, r.next)), st.standby)
    }

    /// Whether an available range is held.
    pub fn has_range(&self) -> bool {
        let st = self.lock();
        st.current.is_some_and(|r| r.next <= r.end) || st.standby.is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn step(&self) -> u64 {
        if self.params.increment_max <= 1 {
            1
        } else {
            rand::thread_rng().gen_range(1..=self.params.increment_max)
        }
    }

    fn take_locked(self: &Arc<Self>, st: &mut State) -> Option<u64> {
        loop {
            if let Some(cur) = st.current.as_mut() {
                if cur.next <= cur.end {
                    let v = cur.next;
                    cur.next = v.saturating_add(self.step());
                    let total = (cur.end - cur.start) as f64 + 1.0;
                    let remaining = (cur.end - v) as f64;
                    let low = remaining < total * self.params.refill_threshold_pct / 100.0;
                    if low && st.standby.is_none() {
                        self.trigger_refill_locked(st);
                    }
                    return Some(v);
                }
                info!("reply.seq: range.exhausted start={} end={}", cur.start, cur.end);
                st.current = None;
            }
            match st.standby.take() {
                Some((start, end)) => {
                    info!("reply.seq: range.switch start={start} end={end}");
                    st.current = Some(ActiveRange {
                        start,
                        end,
                        next: start,
                    });
                }
                None => {
                    return None;
                }
            }
        }
    }

    fn trigger_refill_locked(self: &Arc<Self>, st: &mut State) {
        if st.refilling {
            return;
        }
        st.refilling = true;
        let me = self.clone();
        tokio::spawn(async move {
            me.refill_loop().await;
        });
    }

    async fn refill_loop(self: Arc<Self>) {
        let mut attempt: u64 = 0;
        loop {
            attempt += 1;
            match self.source.allocate().await {
                Ok((start, end)) => match self.install(start, end) {
                    Ok(()) => {
                        return;
                    }
                    Err(e) => {
                        warn!("reply.seq: range.rejected att={attempt} start={start} end={end} err=\"{e}\"");
                    }
                },
                Err(e) => {
                    warn!(
                        "reply.seq: range.request.failed att={attempt} back.ms={} err=\"{e}\"",
                        self.params.retry_backoff.as_millis()
                    );
                }
            }
            tokio::time::sleep(self.params.retry_backoff).await;
        }
    }

    /// Validate and install a range, then wake waiting allocators.
    fn install(&self, start: u64, end: u64) -> Result<(), String> {
        let (start, end) = clamp_range(start, end)?;
        self.append_log(start, end);
        ReplyMetrics::inc(&self.metrics.seq_ranges);
        {
            let mut st = self.lock();
            let active = st.current.is_some_and(|r| r.next <= r.end);
            if active {
                st.standby = Some((start, end));
                info!("reply.seq: range.standby start={start} end={end}");
            } else {
                st.current = Some(ActiveRange {
                    start,
                    end,
                    next: start,
                });
                info!("reply.seq: range.active start={start} end={end}");
            }
            st.refilling = false;
        }
        self.range_available.notify_waiters();
        Ok(())
    }

    fn append_log(&self, start: u64, end: u64) {
        let Some(root) = &self.params.log_dir else {
            return;
        };
        let now = now_us();
        let dir = root.join(utc_date_dir(now));
        let path = dir.join(SEQ_LOG_FILE);
        let ts = chrono::DateTime::<chrono::Utc>::from_timestamp_micros(now as i64)
            .map(|d| d.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string())
            .unwrap_or_default();
        let r = std::fs::create_dir_all(&dir).and_then(|_| {
            let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
            writeln!(f, "{ts},received,{start},{end}")?;
            f.flush()
        });
        if let Err(e) = r {
            warn!("reply.seq: range.log.failed path=\"{}\" err=\"{e}\"", path.display());
        }
    }
}

/// Validate a range and truncate its end to the u48 limit.
fn clamp_range(start: u64, end: u64) -> Result<(u64, u64), String> {
    if start == 0 {
        return Err("range start must not be zero".into());
    }
    if start > end {
        return Err(format!("range start {start} exceeds end {end}"));
    }
    if start > MAX_REPLY_SEQ {
        return Err(format!("range start {start} exceeds u48 limit {MAX_REPLY_SEQ}"));
    }
    if end > MAX_REPLY_SEQ {
        warn!("reply.seq: range.clamped end={end} max={MAX_REPLY_SEQ}");
        return Ok((start, MAX_REPLY_SEQ));
    }
    Ok((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Return predefined ranges in order and fail after they are exhausted.
    struct ScriptedSource {
        ranges: Mutex<VecDeque<Result<(u64, u64), String>>>,
        calls: AtomicUsize,
    }

    impl ScriptedSource {
        fn new(list: Vec<Result<(u64, u64), String>>) -> Arc<Self> {
            Arc::new(Self {
                ranges: Mutex::new(list.into()),
                calls: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl RangeSource for ScriptedSource {
        async fn allocate(&self) -> Result<(u64, u64)> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.ranges.lock().unwrap().pop_front() {
                Some(Ok(r)) => Ok(r),
                Some(Err(e)) => Err(anyhow!(e)),
                None => Err(anyhow!("no more ranges")),
            }
        }
    }

    fn params(increment_max: u64, log_dir: Option<PathBuf>) -> SeqParams {
        SeqParams {
            increment_max,
            refill_threshold_pct: 10.0,
            retry_backoff: Duration::from_millis(5),
            log_dir,
        }
    }

    async fn next_with_timeout(g: &Arc<ReplySeqGenerator>) -> u64 {
        tokio::time::timeout(Duration::from_secs(5), g.next())
            .await
            .expect("sequence allocation timed out")
    }

    #[tokio::test]
    async fn consecutive_with_step_one_and_switches_to_refilled_range() {
        let src = ScriptedSource::new(vec![Ok((1, 10)), Ok((101, 110))]);
        let g = ReplySeqGenerator::new(src.clone(), params(1, None), Arc::new(ReplyMetrics::default()));
        g.start();
        let mut got = Vec::new();
        for _ in 0..12 {
            got.push(next_with_timeout(&g).await);
        }
        assert_eq!(got, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 101, 102]);
        assert!(src.calls.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn refill_is_prefetched_below_threshold() {
        let src = ScriptedSource::new(vec![Ok((1, 100)), Ok((1001, 1100))]);
        let g = ReplySeqGenerator::new(src.clone(), params(1, None), Arc::new(ReplyMetrics::default()));
        g.start();
        // After allocating 90, ten remain (10%), not yet below threshold.
        for _ in 0..90 {
            next_with_timeout(&g).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(src.calls.load(Ordering::SeqCst), 1);
        assert!(g.snapshot().1.is_none());
        // After allocating 91, nine remain (<10%), triggering prefetch.
        assert_eq!(next_with_timeout(&g).await, 91);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while g.snapshot().1.is_none() {
            assert!(tokio::time::Instant::now() < deadline, "prefetch did not complete");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(g.snapshot().1, Some((1001, 1100)));
        // Switch seamlessly to the prefetched range after exhausting the active one.
        for expect in 92..=100 {
            assert_eq!(next_with_timeout(&g).await, expect);
        }
        assert_eq!(next_with_timeout(&g).await, 1001);
    }

    #[tokio::test]
    async fn random_step_stays_within_bounds() {
        let src = ScriptedSource::new(vec![Ok((1, 1_000_000))]);
        let g = ReplySeqGenerator::new(src, params(256, None), Arc::new(ReplyMetrics::default()));
        g.start();
        let mut prev = 0u64;
        for _ in 0..1000 {
            let v = next_with_timeout(&g).await;
            assert!(v > prev, "values must strictly increase");
            if prev != 0 {
                assert!(v - prev <= 256, "step must not exceed increment_max");
            }
            prev = v;
        }
    }

    #[tokio::test]
    async fn waits_and_retries_until_source_succeeds() {
        let src = ScriptedSource::new(vec![Err("down".into()), Err("down".into()), Ok((50, 60))]);
        let g = ReplySeqGenerator::new(src.clone(), params(1, None), Arc::new(ReplyMetrics::default()));
        g.start();
        assert_eq!(next_with_timeout(&g).await, 50);
        assert_eq!(src.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn u48_upper_bound_is_enforced() {
        // Truncate an end beyond u48; reject and rerequest a range entirely beyond u48.
        let src = ScriptedSource::new(vec![
            Ok((MAX_REPLY_SEQ + 1, MAX_REPLY_SEQ + 10)),
            Ok((MAX_REPLY_SEQ - 1, MAX_REPLY_SEQ + 100)),
            Ok((7, 8)),
        ]);
        let g = ReplySeqGenerator::new(src, params(1, None), Arc::new(ReplyMetrics::default()));
        g.start();
        assert_eq!(next_with_timeout(&g).await, MAX_REPLY_SEQ - 1);
        assert_eq!(next_with_timeout(&g).await, MAX_REPLY_SEQ);
        assert_eq!(next_with_timeout(&g).await, 7);
        assert!(clamp_range(0, 5).is_err());
        assert!(clamp_range(9, 5).is_err());
    }

    #[tokio::test]
    async fn received_ranges_are_logged() {
        let dir = tempfile::tempdir().unwrap();
        let src = ScriptedSource::new(vec![Ok((1, 3)), Ok((10, 12))]);
        let g = ReplySeqGenerator::new(
            src,
            params(1, Some(dir.path().to_path_buf())),
            Arc::new(ReplyMetrics::default()),
        );
        g.start();
        for _ in 0..4 {
            next_with_timeout(&g).await;
        }
        let path = dir.path().join(utc_date_dir(now_us())).join(SEQ_LOG_FILE);
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(",received,1,3"));
        assert!(lines[1].ends_with(",received,10,12"));
    }

    #[test]
    fn system_response_parsing() {
        assert_eq!(
            SystemRangeSource::parse_response(br#"{"ok":true,"kind":"reply_seq","start":1,"end":1000000}"#).unwrap(),
            (1, 1_000_000)
        );
        assert!(SystemRangeSource::parse_response(br#"{"ok":false,"error":"exhausted"}"#).is_err());
        assert!(SystemRangeSource::parse_response(br#"{"ok":true,"kind":"order_id","start":1,"end":2}"#).is_err());
        assert!(SystemRangeSource::parse_response(b"not json").is_err());
        let req: serde_json::Value = serde_json::from_slice(&SystemRangeSource::request_body("kunlun-reply")).unwrap();
        assert_eq!(req["action"], "allocate_range");
        assert_eq!(req["kind"], "reply_seq");
        assert_eq!(req["service"], "kunlun-reply");
    }
}
