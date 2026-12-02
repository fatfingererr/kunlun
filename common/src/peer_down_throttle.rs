//! Three-state per-peer downtime log throttle.
//!
//! # Purpose
//!
//! A `RedundantChannel` sender receives `failover: all standby down` when every
//! standby slot for a peer is down. Logging every failed send would generate records
//! at the business send rate multiplied by the number of fan-out tasks, drowning out
//! other signals. This helper condenses those failures into bounded logs while
//! preserving visibility of initial degradation, escalation, and recovery.
//!
//! # State machine
//!
//! Each peer has one `PeerDownThrottle` with three states:
//!
//! ```text
//! Healthy   ──first fail──→  Warning   (log WARN, record down_since/last_log)
//! Warning   ──fail within cfg.warn_relog──→  Warning   (silent, suppressed += 1)
//! Warning   ──fail after cfg.warn_relog──→  Warning   (log WARN with suppressed_since_last)
//! Warning   ──fail after cfg.escalation──→  Escalated (log one ERROR, then silence)
//! Escalated ──any fail────→  Escalated (silent, suppressed += 1)
//! Warning   ──success─────→  Healthy   (return RecoveryStats; caller logs INFO)
//! Escalated ──success─────→  Healthy   (return RecoveryStats; caller logs INFO)
//! ```
//!
//! # Design notes
//!
//! - **Reactive**: State advances only in `on_failure` or `on_success`; no background
//!   tick is needed. No sends or failures means no logs or synthetic state changes.
//!
//! - **Time-based escalation**: Thirty failures in one millisecond produce one WARN;
//!   thirty failures spread over ten seconds can produce a WARN and an ERROR.
//!   Persistent downtime matters more than burst size.
//!
//! - **No await or allocation in the critical section**: A `std::sync::Mutex` guards
//!   only integer and Instant comparisons, suitable for fan-out task hot paths.
//!   Competing tasks for one peer do not await while locked or panic inside the lock.
//!
//! - **Caller-controlled log format**: Returns `LogDecision` or `RecoveryStats`
//!   without calling `log!`, so callers include their own event names and context
//!   fields such as `acct`, `tag17`, and `account_port`.
//!
//! # Typical use
//!
//! ```ignore
//! use kunlun_common::peer_down_throttle::{ LogDecision, PeerDownThrottle };
//!
//! let throttle = std::sync::Arc::new(PeerDownThrottle::new());
//!
//! // Failure path.
//! match channel.send(payload).await {
//!     Err(e) => match throttle.on_failure() {
//!         LogDecision::Warn { suppressed_since_last } => {
//!             warn!("svc.evt: peer.send.failed peer=... suppressed={suppressed_since_last} err=\"{e}\"");
//!         }
//!         LogDecision::Escalate { down_for_ms, suppressed } => {
//!             error!("svc.evt: peer.down.persistent peer=... down.for.ms={down_for_ms} suppressed={suppressed} err=\"{e}\"");
//!         }
//!         LogDecision::Suppress => { /* silent */ }
//!     }
//!     Ok(_) => {
//!         if let Some(stats) = throttle.on_success() {
//!             info!(
//!                 "svc.evt: peer.recovered peer=... downtime.ms={} suppressed={}",
//!                 stats.downtime_ms, stats.suppressed,
//!             );
//!         }
//!     }
//! }
//! ```

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default minimum interval between WARN records while in Warning state.
pub const DEFAULT_WARN_RELOG_INTERVAL: Duration = Duration::from_secs(5);

/// Default cumulative downtime threshold for entering Escalated and silencing further failures.
pub const DEFAULT_ESCALATION_THRESHOLD: Duration = Duration::from_secs(10);

/// Throttle settings with defaults; callers can adjust intervals as needed.
#[derive(Clone, Copy, Debug)]
pub struct ThrottleConfig {
    /// Minimum interval between WARN records in Warning state.
    pub warn_relog_interval: Duration,
    /// Cumulative downtime after the first failure that triggers one ERROR on the
    /// next failure, followed by silence in Escalated state.
    pub escalation_threshold: Duration,
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        Self {
            warn_relog_interval: DEFAULT_WARN_RELOG_INTERVAL,
            escalation_threshold: DEFAULT_ESCALATION_THRESHOLD,
        }
    }
}

/// Return value of `on_failure`, telling callers whether and at what level to log.
#[derive(Debug, Clone, Copy)]
pub enum LogDecision {
    /// Log WARN. `suppressed_since_last` counts failures since the prior WARN;
    /// it is zero on initial degradation.
    Warn { suppressed_since_last: u64 },
    /// Log one ERROR and enter Escalated; subsequent failures for this peer are silent.
    /// `down_for_ms` is elapsed downtime since the first failure; `suppressed` counts
    /// Warning-state failures not yet reported.
    Escalate { down_for_ms: u64, suppressed: u64 },
    /// Do not log; the failure is counted internally.
    Suppress,
}

/// Recovery statistics returned by `on_success` after a peer leaves Warning or Escalated.
#[derive(Debug, Clone, Copy)]
pub struct RecoveryStats {
    /// Elapsed milliseconds since the first failure.
    pub downtime_ms: u64,
    /// Total failures suppressed from logs during the downtime period.
    pub suppressed: u64,
}

/// Per-peer throttle state with `on_failure` and `on_success` methods.
///
/// An internal `std::sync::Mutex` serializes brief critical sections. Tasks for one
/// peer cannot await while holding the lock; the section performs only
/// `Instant::now()` comparisons and a few integer updates.
pub struct PeerDownThrottle {
    state: Mutex<PeerState>,
    cfg: ThrottleConfig,
}

impl PeerDownThrottle {
    /// Creates a throttle with default settings, initially Healthy.
    pub fn new() -> Self {
        Self::with_config(ThrottleConfig::default())
    }

    /// Creates a throttle with custom settings, such as a 30-second escalation threshold.
    pub fn with_config(cfg: ThrottleConfig) -> Self {
        Self {
            state: Mutex::new(PeerState::Healthy),
            cfg,
        }
    }

    /// Applies a failure and returns a logging decision.
    pub fn on_failure(&self) -> LogDecision {
        let mut st = self.state.lock().expect("peer down throttle mutex");
        classify_failure(&mut st, self.cfg, Instant::now())
    }

    /// Applies a success to the state machine.
    ///
    /// - If the peer was in Warning or Escalated, resets to Healthy and returns
    ///   `Some(RecoveryStats)` for a recovery log.
    /// - If already Healthy, returns `None` without a recovery log.
    pub fn on_success(&self) -> Option<RecoveryStats> {
        let mut st = self.state.lock().expect("peer down throttle mutex");
        classify_success(&mut st, Instant::now())
    }
}

impl Default for PeerDownThrottle {
    fn default() -> Self {
        Self::new()
    }
}

/// Internal three-state implementation. Callers rely on `on_failure` and
/// `on_success` results rather than inspecting the peer's state.
enum PeerState {
    Healthy,
    Warning {
        down_since: Instant,
        last_log: Instant,
        suppressed: u64,
    },
    Escalated {
        down_since: Instant,
        suppressed: u64,
    },
}

/// Pure failure classifier with injected `now` for unit tests.
fn classify_failure(state: &mut PeerState, cfg: ThrottleConfig, now: Instant) -> LogDecision {
    match state {
        PeerState::Healthy => {
            *state = PeerState::Warning {
                down_since: now,
                last_log: now,
                suppressed: 0,
            };
            LogDecision::Warn {
                suppressed_since_last: 0,
            }
        }
        PeerState::Warning {
            down_since,
            last_log,
            suppressed,
        } => {
            let downtime = now.duration_since(*down_since);
            if downtime >= cfg.escalation_threshold {
                let dropped = *suppressed;
                let since = *down_since;
                *state = PeerState::Escalated {
                    down_since: since,
                    suppressed: 0,
                };
                LogDecision::Escalate {
                    down_for_ms: downtime.as_millis() as u64,
                    suppressed: dropped,
                }
            } else if now.duration_since(*last_log) >= cfg.warn_relog_interval {
                let dropped = *suppressed;
                *last_log = now;
                *suppressed = 0;
                LogDecision::Warn {
                    suppressed_since_last: dropped,
                }
            } else {
                *suppressed += 1;
                LogDecision::Suppress
            }
        }
        PeerState::Escalated { suppressed, .. } => {
            *suppressed += 1;
            LogDecision::Suppress
        }
    }
}

/// Pure success classifier: Healthy returns None; Warning or Escalated resets
/// to Healthy and returns accumulated statistics.
fn classify_success(state: &mut PeerState, now: Instant) -> Option<RecoveryStats> {
    let (down_since, suppressed) = match state {
        PeerState::Healthy => {
            return None;
        }
        PeerState::Warning {
            down_since, suppressed, ..
        } => (*down_since, *suppressed),
        PeerState::Escalated { down_since, suppressed } => (*down_since, *suppressed),
    };
    *state = PeerState::Healthy;
    Some(RecoveryStats {
        downtime_ms: now.duration_since(down_since).as_millis() as u64,
        suppressed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_5s_10s() -> ThrottleConfig {
        ThrottleConfig {
            warn_relog_interval: Duration::from_secs(5),
            escalation_threshold: Duration::from_secs(10),
        }
    }

    #[test]
    fn first_failure_emits_warn_with_zero_suppressed() {
        let mut state = PeerState::Healthy;
        let cfg = cfg_5s_10s();
        let t0 = Instant::now();
        match classify_failure(&mut state, cfg, t0) {
            LogDecision::Warn { suppressed_since_last } => {
                assert_eq!(suppressed_since_last, 0);
            }
            other => panic!("expected Warn, got {other:?}"),
        }
        assert!(matches!(state, PeerState::Warning { .. }));
    }

    #[test]
    fn burst_inside_warn_relog_window_is_suppressed() {
        let mut state = PeerState::Healthy;
        let cfg = cfg_5s_10s();
        let t0 = Instant::now();
        let _ = classify_failure(&mut state, cfg, t0);

        for i in 1..=30u64 {
            let d = classify_failure(&mut state, cfg, t0 + Duration::from_micros(i));
            assert!(matches!(d, LogDecision::Suppress), "i={i} got {d:?}");
        }
        if let PeerState::Warning { suppressed, .. } = state {
            assert_eq!(suppressed, 30);
        } else {
            panic!("expected Warning state");
        }
    }

    #[test]
    fn relog_after_warn_relog_interval_carries_suppressed_count() {
        let mut state = PeerState::Healthy;
        let cfg = cfg_5s_10s();
        let t0 = Instant::now();
        let _ = classify_failure(&mut state, cfg, t0);
        for i in 1..=10u64 {
            classify_failure(&mut state, cfg, t0 + Duration::from_millis(i));
        }

        let later = t0 + cfg.warn_relog_interval + Duration::from_millis(1);
        match classify_failure(&mut state, cfg, later) {
            LogDecision::Warn { suppressed_since_last } => {
                assert_eq!(suppressed_since_last, 10);
            }
            other => panic!("expected Warn, got {other:?}"),
        }
        // After logging, reset suppressed and advance last_log to later.
        if let PeerState::Warning {
            suppressed, last_log, ..
        } = state
        {
            assert_eq!(suppressed, 0);
            assert_eq!(last_log, later);
        } else {
            panic!("expected Warning state");
        }
    }

    #[test]
    fn sustained_downtime_escalates_once() {
        let mut state = PeerState::Healthy;
        let cfg = cfg_5s_10s();
        let t0 = Instant::now();
        let _ = classify_failure(&mut state, cfg, t0);

        for i in 1..=5u64 {
            classify_failure(&mut state, cfg, t0 + Duration::from_millis(i));
        }

        let escalate_at = t0 + cfg.escalation_threshold + Duration::from_millis(1);
        match classify_failure(&mut state, cfg, escalate_at) {
            LogDecision::Escalate {
                down_for_ms,
                suppressed,
            } => {
                assert!(down_for_ms >= cfg.escalation_threshold.as_millis() as u64);
                assert_eq!(suppressed, 5);
            }
            other => panic!("expected Escalate, got {other:?}"),
        }
        assert!(matches!(state, PeerState::Escalated { .. }));

        let next = escalate_at + Duration::from_secs(1);
        assert!(matches!(classify_failure(&mut state, cfg, next), LogDecision::Suppress));
    }

    #[test]
    fn success_from_healthy_returns_none() {
        let mut state = PeerState::Healthy;
        let t0 = Instant::now();
        assert!(classify_success(&mut state, t0).is_none());
        assert!(matches!(state, PeerState::Healthy));
    }

    #[test]
    fn success_from_warning_reports_downtime_and_resets() {
        let mut state = PeerState::Healthy;
        let cfg = cfg_5s_10s();
        let t0 = Instant::now();
        let _ = classify_failure(&mut state, cfg, t0);
        for i in 1..=7u64 {
            classify_failure(&mut state, cfg, t0 + Duration::from_millis(i));
        }
        let t_recover = t0 + Duration::from_secs(3);
        let stats = classify_success(&mut state, t_recover).expect("recovery stats");
        assert_eq!(stats.downtime_ms, 3000);
        assert_eq!(stats.suppressed, 7);
        assert!(matches!(state, PeerState::Healthy));
    }

    #[test]
    fn success_from_escalated_reports_total_downtime_and_resets() {
        let mut state = PeerState::Healthy;
        let cfg = cfg_5s_10s();
        let t0 = Instant::now();
        let _ = classify_failure(&mut state, cfg, t0);
        let escalate_at = t0 + cfg.escalation_threshold + Duration::from_millis(1);
        let _ = classify_failure(&mut state, cfg, escalate_at);
        for i in 1..=4u64 {
            classify_failure(&mut state, cfg, escalate_at + Duration::from_millis(i));
        }
        let t_recover = escalate_at + Duration::from_secs(5);
        let stats = classify_success(&mut state, t_recover).expect("recovery stats");
        let expected_downtime = t_recover.duration_since(t0).as_millis() as u64;
        assert_eq!(stats.downtime_ms, expected_downtime);
        assert_eq!(stats.suppressed, 4);
        assert!(matches!(state, PeerState::Healthy));
    }

    #[test]
    fn public_api_round_trip() {
        let throttle = PeerDownThrottle::new();
        match throttle.on_failure() {
            LogDecision::Warn { suppressed_since_last } => assert_eq!(suppressed_since_last, 0),
            other => panic!("expected Warn, got {other:?}"),
        }
        assert!(matches!(throttle.on_failure(), LogDecision::Suppress));
        let stats = throttle.on_success().expect("recovery");
        assert_eq!(stats.suppressed, 1);
    }
}
