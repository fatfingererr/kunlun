//! Fsync thread and trading-day rollover.
//!
//! A normal-priority standard thread periodically flushes both WAL files and the off-hours queue
//! store, and checks the service trading day:
//!
//! - `[account] trading_day_market` determines the trading-day boundary. The default FX boundary
//!   is 17:00 New York time and spans the full A-share trading session.
//! - At rollover, both WAL files move to the new date directory. Open orders are carried into
//!   the new WAL; closed orders and that day's reports are removed from memory. The active ID
//!   range is recorded again from the next unallocated ID so restart cannot reissue an ID.
//!   Deduplication entries are grouped by trading day and need no clearing.
//! - The off-hours queue store belongs to no trading day and does not rotate.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tracing::{info, warn};

use kunlun_common::market::MarketParams;

use crate::order_cache::OrderCache;
use crate::order_id::OrderIdAllocator;
use crate::queue::QueueStore;
use crate::reply_cache::ReplyCache;
use crate::util::date_key;
use crate::wal::{day_dir, ORDER_WAL_FILE, REPLY_WAL_FILE};

/// Calculate the current service trading day (`YYYYMMDD`) from market parameters.
pub fn service_day(params: &MarketParams) -> u32 {
    service_day_at(params, chrono::Utc::now())
}

/// Service trading day (`YYYYMMDD`) at instant `t`.
pub fn service_day_at(params: &MarketParams, t: chrono::DateTime<chrono::Utc>) -> u32 {
    params
        .trading_date(t)
        .map(date_key)
        .unwrap_or_else(|_| date_key(t.date_naive()))
}

/// Trading-day rollover coordinator.
pub struct DayRoller {
    /// Data root directory.
    pub data_dir: PathBuf,
    /// Market parameters that determine the trading day.
    pub params: MarketParams,
    /// Current service trading day.
    pub day: Arc<AtomicU32>,
    /// Order cache.
    pub cache: Arc<OrderCache>,
    /// Report cache.
    pub replies: Arc<ReplyCache>,
    /// Order ID allocator.
    pub ids: Arc<OrderIdAllocator>,
}

impl DayRoller {
    /// Check for rollover and return `true` if the day changed.
    pub fn check(&self) -> bool {
        self.roll_to(service_day(&self.params))
    }

    /// Advance to the specified trading day; never move backward.
    pub fn roll_to(&self, today: u32) -> bool {
        let current = self.day.load(Ordering::Acquire);
        if today <= current {
            return false;
        }
        let dir = day_dir(&self.data_dir, today);
        self.cache.wal().rotate(dir.join(ORDER_WAL_FILE), today);
        self.replies.wal().rotate(dir.join(REPLY_WAL_FILE), today);
        let carried = self.cache.carry_over_open_orders();
        self.replies.clear();
        let (cur, next, remaining, pending) = self.ids.status();
        if let Some(r) = cur {
            if remaining > 0 {
                self.cache.record_range(next, r.end);
            }
        }
        if let Some(p) = pending {
            self.cache.record_range(p.start, p.end);
        }
        self.day.store(today, Ordering::Release);
        info!("account.fsync: day.rollover from={current} to={today} carried.orders={carried}");
        true
    }
}

/// Handle to the fsync thread.
pub struct FsyncThread {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FsyncThread {
    /// Start the thread; `queue` is the off-hours queue store when the queue is enabled.
    pub fn spawn(
        cache: Arc<OrderCache>,
        replies: Arc<ReplyCache>,
        queue: Option<Arc<QueueStore>>,
        interval: Duration,
        roller: Option<DayRoller>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let interval = interval.max(Duration::from_millis(10));
        let spawned = std::thread::Builder::new()
            .name("wal-fsync".to_string())
            .spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    std::thread::sleep(interval);
                    cache.wal().fsync_if_dirty();
                    replies.wal().fsync_if_dirty();
                    if let Some(q) = &queue {
                        q.fsync_if_dirty();
                    }
                    if let Some(r) = &roller {
                        r.check();
                    }
                }
                cache.wal().fsync_if_dirty();
                replies.wal().fsync_if_dirty();
                if let Some(q) = &queue {
                    q.fsync_if_dirty();
                }
            });
        let handle = match spawned {
            Ok(h) => Some(h),
            Err(e) => {
                warn!("account.fsync: spawn.failed err=\"{e}\"");
                None
            }
        };
        Self { stop, handle }
    }

    /// Stop the thread and perform a final flush.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::{fa, sample};
    use crate::order_cache::RangeRecord;
    use crate::order_id::{IdRange, RangeCheckpoint, RangeSource};
    use crate::wal::{replay, WalHandle, ORDER_WAL_MAGIC, REPLY_WAL_MAGIC};

    struct NoSource;
    #[async_trait::async_trait]
    impl RangeSource for NoSource {
        async fn fetch(&self) -> anyhow::Result<IdRange> {
            anyhow::bail!("none")
        }
    }

    #[test]
    fn rollover_moves_wal_and_carries_open_orders() {
        let dir = tempfile::tempdir().unwrap();
        let d1 = 20_260_105;
        let d2 = 20_260_106;
        let order_wal = Arc::new(WalHandle::new(
            "o",
            ORDER_WAL_MAGIC,
            Some(day_dir(dir.path(), d1).join(ORDER_WAL_FILE)),
            d1,
        ));
        let reply_wal = Arc::new(WalHandle::new(
            "r",
            REPLY_WAL_MAGIC,
            Some(day_dir(dir.path(), d1).join(REPLY_WAL_FILE)),
            d1,
        ));
        let cache = Arc::new(OrderCache::new(order_wal.clone()));
        let replies = Arc::new(ReplyCache::new(reply_wal));
        let ids = OrderIdAllocator::new(
            Arc::new(NoSource),
            cache.clone() as Arc<dyn RangeCheckpoint>,
            0.1,
            Duration::from_millis(10),
        );
        ids.restore(&[RangeRecord { start: 1, end: 100 }], 10);
        cache.insert_new(sample(9, "open"));
        cache.insert_new(sample(10, "done"));
        cache.mark_rejected(&fa(1), 10, 6005);
        let roller = DayRoller {
            data_dir: dir.path().to_path_buf(),
            params: MarketParams::fx_default(),
            day: Arc::new(AtomicU32::new(d1)),
            cache: cache.clone(),
            replies,
            ids,
        };
        assert!(!roller.roll_to(d1));
        assert!(roller.roll_to(d2));
        order_wal.fsync_if_dirty();
        let recs = replay(&day_dir(dir.path(), d2).join(ORDER_WAL_FILE), ORDER_WAL_MAGIC, d2).unwrap();
        let restored = OrderCache::new(Arc::new(WalHandle::disabled("o", ORDER_WAL_MAGIC)));
        let stat = restored.restore(&recs);
        assert_eq!(stat.orders, 1);
        assert_eq!(stat.ranges, vec![RangeRecord { start: 11, end: 100 }]);
        assert!(restored.get(&fa(1), 9).is_some());
    }
}
