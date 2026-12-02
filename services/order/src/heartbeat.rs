//! K8 Ver=6 heartbeats from system to order, sharing the K5 listener.
//!
//! - On Start or Alive, reply with order's current status when `[heartbeat] reply_alive` is set:
//!   Stop during a trading halt, otherwise Alive. Log other statuses only.
//! - Each market may have a local stop time in `[heartbeat.stop_times]`. At that time, enter a
//!   halt and broadcast Stop once to all heartbeat connections. The halt lasts until the market's
//!   local date changes, after which replies return Alive. Connections made during the halt
//!   receive Stop on their first heartbeat.
//! - Ver=6 frames carry status without a market field. Each market broadcasts Stop at its own
//!   stop time; reply Stop while any market is halted. System with `resume_on_alive = true` halts
//!   on Stop and resumes on a later Alive.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use kunlun_common::heartbeat_protocol::{build_heartbeat_frame, HeartbeatStatus};
use kunlun_common::market::{Market, MarketParams};
use kunlun_sim_core::Clock;
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::{info, warn};

/// Shared writer for a heartbeat connection.
pub type SharedWriter = Arc<Mutex<OwnedWriteHalf>>;

/// Registry of heartbeat connections.
pub struct HeartbeatHub {
    peers: Mutex<HashMap<SocketAddr, SharedWriter>>,
    reply_alive: bool,
    stop_days: parking_lot::Mutex<HashMap<Market, NaiveDate>>,
    params: BTreeMap<Market, MarketParams>,
    clock: Clock,
}

impl HeartbeatHub {
    /// Create a registry.
    pub fn new(reply_alive: bool, params: BTreeMap<Market, MarketParams>, clock: Clock) -> Self {
        Self {
            peers: Mutex::new(HashMap::new()),
            reply_alive,
            stop_days: parking_lot::Mutex::new(HashMap::new()),
            params,
            clock,
        }
    }

    /// Whether to reply with current status on Start or Alive.
    pub fn reply_alive(&self) -> bool {
        self.reply_alive
    }

    /// Current heartbeat status: Stop if any market is halted, otherwise Alive.
    pub fn current_status(&self) -> HeartbeatStatus {
        if self.stop_pending() {
            HeartbeatStatus::Stop
        } else {
            HeartbeatStatus::Alive
        }
    }

    /// Register a heartbeat connection and return whether a halt is active.
    pub async fn register(&self, peer: SocketAddr, writer: SharedWriter) -> bool {
        let total = {
            let mut g = self.peers.lock().await;
            g.insert(peer, writer);
            g.len()
        };
        info!("order.hb: register peer={peer} total={total}");
        self.stop_pending()
    }

    /// Remove a heartbeat connection.
    pub async fn unregister(&self, peer: SocketAddr) {
        self.peers.lock().await.remove(&peer);
        info!("order.hb: unregister peer={peer}");
    }

    /// Number of registered connections.
    pub async fn peer_count(&self) -> usize {
        self.peers.lock().await.len()
    }

    /// Broadcast status, remove failed connections, and return the number of successful sends.
    pub async fn broadcast(&self, status: HeartbeatStatus) -> usize {
        let frame = build_heartbeat_frame(status);
        let peers: Vec<(SocketAddr, SharedWriter)> =
            self.peers.lock().await.iter().map(|(a, w)| (*a, w.clone())).collect();
        let mut ok = 0;
        let mut failed = Vec::new();
        for (addr, w) in peers {
            let mut g = w.lock().await;
            match g.write_all(&frame).await {
                Ok(()) => {
                    let _ = g.flush().await;
                    ok += 1;
                }
                Err(e) => {
                    warn!("order.hb: write.failed peer={addr} err=\"{e}\"");
                    failed.push(addr);
                }
            }
        }
        if !failed.is_empty() {
            let mut g = self.peers.lock().await;
            for a in failed {
                g.remove(&a);
            }
        }
        ok
    }

    /// Record that Stop was sent on a market's local date.
    pub fn mark_stop(&self, market: Market, local_date: NaiveDate) {
        self.stop_days.lock().insert(market, local_date);
    }

    /// Whether any market has sent Stop on its local date today.
    pub fn stop_pending(&self) -> bool {
        let now = (self.clock)();
        let g = self.stop_days.lock();
        g.iter().any(|(m, d)| {
            self.params
                .get(m)
                .and_then(|p| p.local_time(now).ok())
                .is_some_and(|local| local.date() == *d)
        })
    }
}

/// Next stop time in UTC: today if local `stop` has not passed, otherwise tomorrow.
pub fn next_stop_after(now: DateTime<Utc>, tz: Tz, stop: NaiveTime) -> DateTime<Utc> {
    let local = now.with_timezone(&tz);
    let mut date = local.date_naive();
    for _ in 0..3 {
        let candidate = tz
            .from_local_datetime(&date.and_time(stop))
            .earliest()
            .unwrap_or_else(|| tz.from_utc_datetime(&date.and_time(stop)));
        if candidate > local {
            return candidate.with_timezone(&Utc);
        }
        date = date.checked_add_days(Days::new(1)).unwrap_or(date);
    }
    now + chrono::Duration::days(1)
}

/// Start each market's trading-halt schedule.
pub fn spawn_stop_schedulers(hub: Arc<HeartbeatHub>, stops: Vec<(Market, NaiveTime)>) -> Vec<JoinHandle<()>> {
    let mut handles = Vec::new();
    for (market, stop) in stops {
        let Some(params) = hub.params.get(&market).cloned() else {
            continue;
        };
        let Ok(tz) = params.tz() else {
            warn!("order.hb: stop.tz.invalid market={market}");
            continue;
        };
        let hub = hub.clone();
        info!(
            "order.hb: stop.scheduled market={market} at={stop} tz={}",
            params.timezone
        );
        handles.push(tokio::spawn(async move {
            loop {
                let now = (hub.clock)();
                let at = next_stop_after(now, tz, stop);
                let wait = (at - now).to_std().unwrap_or(Duration::ZERO);
                tokio::time::sleep(wait).await;
                let local_date = (hub.clock)().with_timezone(&tz).date_naive();
                hub.mark_stop(market, local_date);
                let n = hub.broadcast(HeartbeatStatus::Stop).await;
                info!("order.hb: stop.broadcast market={market} peers={n}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }));
    }
    handles
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    #[test]
    fn next_stop_today_or_tomorrow() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let stop = NaiveTime::from_hms_opt(15, 0, 0).unwrap();
        // 10:00 Shanghai time -> 15:00 today.
        let now = Utc.with_ymd_and_hms(2026, 1, 7, 2, 0, 0).unwrap();
        assert_eq!(
            next_stop_after(now, tz, stop),
            Utc.with_ymd_and_hms(2026, 1, 7, 7, 0, 0).unwrap()
        );
        // 16:00 Shanghai time -> 15:00 tomorrow.
        let now = Utc.with_ymd_and_hms(2026, 1, 7, 8, 0, 0).unwrap();
        assert_eq!(
            next_stop_after(now, tz, stop),
            Utc.with_ymd_and_hms(2026, 1, 8, 7, 0, 0).unwrap()
        );
    }

    #[test]
    fn stop_pending_follows_local_date() {
        let cell = Arc::new(AtomicI64::new(
            Utc.with_ymd_and_hms(2026, 1, 7, 8, 0, 0).unwrap().timestamp_micros(),
        ));
        let c = cell.clone();
        let clock: Clock = Arc::new(move || DateTime::<Utc>::from_timestamp_micros(c.load(Ordering::SeqCst)).unwrap());
        let mut params = BTreeMap::new();
        params.insert(Market::CnA, MarketParams::cna_default());
        let hub = HeartbeatHub::new(true, params, clock);
        assert!(!hub.stop_pending());
        assert_eq!(hub.current_status(), HeartbeatStatus::Alive);
        hub.mark_stop(Market::CnA, NaiveDate::from_ymd_opt(2026, 1, 7).unwrap());
        assert!(hub.stop_pending());
        assert_eq!(
            hub.current_status(),
            HeartbeatStatus::Stop,
            "every heartbeat returns Stop during a halt"
        );
        // Next day in Shanghai.
        cell.store(
            Utc.with_ymd_and_hms(2026, 1, 7, 17, 0, 0).unwrap().timestamp_micros(),
            Ordering::SeqCst,
        );
        assert!(!hub.stop_pending());
        assert_eq!(
            hub.current_status(),
            HeartbeatStatus::Alive,
            "status returns Alive after rollover"
        );
    }
}
