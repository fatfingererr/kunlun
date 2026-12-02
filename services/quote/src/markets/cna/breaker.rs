//! [`Breaker`]: one circuit breaker for the whole A-share source. Blocking is per client
//! address, so a failing source pauses every symbol, not one.
//!
//! | State | Fetches | Leaves it when |
//! |---|---|---|
//! | closed | every scheduled fetch | `trip_after` consecutive anomalies, or one blocking status (403, 429, 456 by default), open it for `backoff_initial_s` |
//! | open | none until `until_us` | the pause ends: half-open |
//! | half-open | one probe | the probe succeeds: closed (backoff back to its start); it fails: open again for twice the last pause, at most `backoff_max_s` |
//!
//! An answer the source gave properly ("unknown symbol", "no bars" included) counts as a
//! success.

use super::source::AnomalyKind;
use crate::config::BreakerConfig;

/// State of the breaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// Fetching normally.
    Closed,
    /// Paused until `until_us` (UTC unix microseconds).
    Open {
        /// End of the pause.
        until_us: i64,
    },
    /// One probe may go out.
    HalfOpen,
}

/// What the breaker allows now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Fetch normally.
    Go,
    /// Send exactly one probe.
    Probe,
    /// Wait until this time.
    Wait(i64),
}

/// Result of a recorded anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened {
    /// End of the pause.
    pub until_us: i64,
    /// Length of the pause in seconds.
    pub backoff_s: u32,
}

/// The source's circuit breaker.
#[derive(Debug, Clone)]
pub struct Breaker {
    trip_after: u32,
    initial_s: u32,
    max_s: u32,
    consecutive: u32,
    backoff_s: u32,
    state: BreakerState,
    last_reason: Option<String>,
    trips: u64,
}

impl Breaker {
    /// A closed breaker with the settings of `cfg`.
    pub fn new(cfg: &BreakerConfig) -> Self {
        Self {
            trip_after: cfg.trip_after.max(1),
            initial_s: cfg.backoff_initial_s.max(1),
            max_s: cfg.backoff_max_s.max(cfg.backoff_initial_s.max(1)),
            consecutive: 0,
            backoff_s: cfg.backoff_initial_s.max(1),
            state: BreakerState::Closed,
            last_reason: None,
            trips: 0,
        }
    }

    /// Current state.
    pub fn state(&self) -> BreakerState {
        self.state
    }

    /// Whether fetching is paused or limited to a probe.
    pub fn is_open(&self) -> bool {
        self.state != BreakerState::Closed
    }

    /// Consecutive anomalies.
    pub fn consecutive(&self) -> u32 {
        self.consecutive
    }

    /// Times the breaker opened.
    pub fn trips(&self) -> u64 {
        self.trips
    }

    /// Why it last opened.
    pub fn last_reason(&self) -> Option<&str> {
        self.last_reason.as_deref()
    }

    /// Length (seconds) of the next or current pause.
    pub fn backoff_s(&self) -> u32 {
        self.backoff_s
    }

    /// What may be sent at `now_us`; an ended pause turns half-open.
    pub fn gate(&mut self, now_us: i64) -> Gate {
        match self.state {
            BreakerState::Closed => Gate::Go,
            BreakerState::HalfOpen => Gate::Probe,
            BreakerState::Open { until_us } if now_us >= until_us => {
                self.state = BreakerState::HalfOpen;
                Gate::Probe
            }
            BreakerState::Open { until_us } => Gate::Wait(until_us),
        }
    }

    /// A proper answer; returns `true` when it closes an open or half-open breaker.
    pub fn success(&mut self) -> bool {
        self.consecutive = 0;
        let recovered = self.state != BreakerState::Closed;
        if recovered {
            self.state = BreakerState::Closed;
            self.backoff_s = self.initial_s;
        }
        recovered
    }

    /// An anomaly at `now_us` described by `reason`; returns the pause when it opens the breaker
    /// (again).
    pub fn anomaly(&mut self, kind: AnomalyKind, reason: &str, now_us: i64) -> Option<Opened> {
        self.consecutive = self.consecutive.saturating_add(1);
        let open = match self.state {
            BreakerState::HalfOpen => {
                self.backoff_s = self.backoff_s.saturating_mul(2).min(self.max_s);
                true
            }
            BreakerState::Open { .. } => false,
            BreakerState::Closed => matches!(kind, AnomalyKind::Blocked(_)) || self.consecutive >= self.trip_after,
        };
        if !open {
            return None;
        }
        let until_us = now_us.saturating_add(i64::from(self.backoff_s) * 1_000_000);
        self.state = BreakerState::Open { until_us };
        self.last_reason = Some(reason.to_string());
        self.trips += 1;
        Some(Opened {
            until_us,
            backoff_s: self.backoff_s,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000;

    fn breaker() -> Breaker {
        Breaker::new(&BreakerConfig {
            trip_after: 3,
            block_statuses: vec![403, 429, 456],
            backoff_initial_s: 30,
            backoff_max_s: 100,
        })
    }

    #[test]
    fn consecutive_anomalies_open_and_a_success_resets() {
        let mut b = breaker();
        assert_eq!(b.gate(0), Gate::Go);
        assert_eq!(b.anomaly(AnomalyKind::Timeout, "timeout", 0), None);
        assert_eq!(b.anomaly(AnomalyKind::Status(503), "http 503", 0), None);
        assert!(!b.success(), "closed stays closed");
        assert_eq!(b.anomaly(AnomalyKind::Timeout, "timeout", 0), None);
        assert_eq!(b.anomaly(AnomalyKind::Body, "body", 0), None);
        assert_eq!(
            b.anomaly(AnomalyKind::Connect, "connect", 5 * S),
            Some(Opened {
                until_us: 35 * S,
                backoff_s: 30
            })
        );
        assert!(b.is_open());
        assert_eq!(b.gate(34 * S), Gate::Wait(35 * S));
        // More anomalies while open (a fetch already in flight) do not move the pause.
        assert_eq!(b.anomaly(AnomalyKind::Timeout, "timeout", 6 * S), None);
        assert_eq!(b.gate(35 * S), Gate::Probe);
        assert_eq!(b.state(), BreakerState::HalfOpen);
        assert!(b.success());
        assert_eq!((b.state(), b.consecutive(), b.trips()), (BreakerState::Closed, 0, 1));
    }

    #[test]
    fn blocking_opens_at_once_and_failed_probes_double_the_pause() {
        let mut b = breaker();
        assert_eq!(
            b.anomaly(AnomalyKind::Blocked(456), "http 456", 0),
            Some(Opened {
                until_us: 30 * S,
                backoff_s: 30
            })
        );
        assert_eq!(b.last_reason(), Some("http 456"));
        assert_eq!(b.gate(30 * S), Gate::Probe);
        assert_eq!(
            b.anomaly(AnomalyKind::Timeout, "timeout", 31 * S),
            Some(Opened {
                until_us: 91 * S,
                backoff_s: 60
            })
        );
        assert_eq!(b.gate(91 * S), Gate::Probe);
        assert_eq!(
            b.anomaly(AnomalyKind::Timeout, "timeout", 91 * S).map(|o| o.backoff_s),
            Some(100),
            "capped at backoff_max_s"
        );
        assert_eq!(b.gate(191 * S), Gate::Probe);
        assert!(b.success());
        assert_eq!(b.backoff_s(), 30, "the pause starts over");
        assert_eq!(b.trips(), 3);
    }
}
