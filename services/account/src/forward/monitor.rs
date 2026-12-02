//! Connection monitor for downstream order endpoints.
//!
//! Poll each endpoint slot at a fixed interval and store whether it can currently accept orders
//! in shared atomic flags for the order gate and route resolution.
//!
//! - Each endpoint has its own flag, so a disconnected downstream affects only orders routed to it.
//! - Up-to-down transitions require `threshold` consecutive failures to avoid rejecting orders
//!   during brief outages. Down-to-up recovery is immediate. Every slot starts down, so orders
//!   targeting endpoints that have not connected yet are rejected.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::{info, warn};

use super::fleet::OrderFleet;

/// Connectivity flags for endpoint slots.
#[derive(Debug)]
pub struct LinkFlags {
    flags: Vec<AtomicBool>,
}

impl LinkFlags {
    /// Create flags with every slot down.
    pub fn new(slots: usize) -> Arc<Self> {
        Arc::new(Self {
            flags: (0..slots).map(|_| AtomicBool::new(false)).collect(),
        })
    }

    /// Set a slot's connectivity state.
    pub fn set(&self, slot: usize, up: bool) {
        if let Some(f) = self.flags.get(slot) {
            f.store(up, Ordering::Release);
        }
    }

    /// Whether a slot is connected.
    pub fn is_up(&self, slot: usize) -> bool {
        self.flags.get(slot).is_some_and(|f| f.load(Ordering::Acquire))
    }

    /// Whether any slot is connected.
    pub fn any_up(&self) -> bool {
        self.flags.iter().any(|f| f.load(Ordering::Acquire))
    }

    /// Snapshot of all slot states.
    pub fn snapshot(&self) -> Vec<bool> {
        self.flags.iter().map(|f| f.load(Ordering::Acquire)).collect()
    }
}

/// Connectivity hysteresis state machine independent of I/O.
#[derive(Debug)]
pub struct LinkHysteresis {
    up: bool,
    down_streak: u32,
    threshold: u32,
}

impl LinkHysteresis {
    /// Create in the down state.
    pub fn new(threshold: u32) -> Self {
        Self {
            up: false,
            down_streak: 0,
            threshold: threshold.max(1),
        }
    }

    /// Record an observation and return the new state if it changed.
    pub fn observe(&mut self, raw_up: bool) -> Option<bool> {
        if raw_up {
            self.down_streak = 0;
            if !self.up {
                self.up = true;
                return Some(true);
            }
            return None;
        }
        if !self.up {
            return None;
        }
        self.down_streak += 1;
        if self.down_streak >= self.threshold {
            self.up = false;
            self.down_streak = 0;
            return Some(false);
        }
        None
    }
}

/// Start the continuous connectivity monitor.
pub fn spawn_link_monitor(
    fleet: Arc<OrderFleet>,
    flags: Arc<LinkFlags>,
    poll: Duration,
    threshold: u32,
) -> tokio::task::JoinHandle<()> {
    let slots = fleet.slot_count();
    info!("account.fwd: link.monitor.start slots={slots}");
    tokio::spawn(async move {
        let mut hyst: Vec<LinkHysteresis> = (0..slots).map(|_| LinkHysteresis::new(threshold)).collect();
        let mut down_since: Vec<Instant> = (0..slots).map(|_| Instant::now()).collect();
        let mut ticker = tokio::time::interval(poll.max(Duration::from_millis(10)));
        loop {
            ticker.tick().await;
            for (i, h) in hyst.iter_mut().enumerate() {
                let raw = fleet.slot_up(i).await;
                match h.observe(raw) {
                    Some(true) => {
                        flags.set(i, true);
                        info!(
                            "account.fwd: link.up slot={i} addr={} down.ms={}",
                            fleet.slot_addr(i),
                            down_since[i].elapsed().as_millis()
                        );
                    }
                    Some(false) => {
                        flags.set(i, false);
                        down_since[i] = Instant::now();
                        warn!("account.fwd: link.down slot={i} addr={}", fleet.slot_addr(i));
                    }
                    None => {}
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_down_and_recovers_immediately() {
        let mut h = LinkHysteresis::new(2);
        assert_eq!(h.observe(false), None);
        assert_eq!(h.observe(true), Some(true));
        assert_eq!(h.observe(true), None);
    }

    #[test]
    fn needs_consecutive_failures_to_go_down() {
        let mut h = LinkHysteresis::new(2);
        h.observe(true);
        assert_eq!(h.observe(false), None);
        assert_eq!(h.observe(true), None);
        assert_eq!(h.observe(false), None);
        assert_eq!(h.observe(false), Some(false));
    }

    #[test]
    fn flags_track_slots() {
        let f = LinkFlags::new(2);
        assert!(!f.any_up());
        f.set(1, true);
        assert!(f.any_up());
        assert!(!f.is_up(0));
        assert!(!f.is_up(5));
        assert_eq!(f.snapshot(), vec![false, true]);
    }
}
