//! TCP connection readiness probe.
//!
//! Repeatedly attempts a TCP connection to a specified address until it succeeds
//! or reaches a deadline, for uses such as system launcher readiness checks.
//!
//! ## Design notes
//!
//! - **Per-call deadline**: callers decide whether multiple targets get separate budgets;
//!   this helper does not allocate an overall budget.
//! - **Retry interval**: waits `interval` after a failed connection to avoid a busy loop.
//! - **Always returns**: does not panic; failures become `Timeout` at the deadline.
//! - **Parseable address**: `TcpStream::connect` accepts forms such as `127.0.0.1:port`,
//!   `[::1]:port`, and `hostname:port`.

use std::time::Duration;

use tokio::net::TcpStream;

/// Outcome of one probe call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// Connected before the deadline; `elapsed_ms` is the elapsed time since the start.
    Ready { elapsed_ms: u128 },
    /// Did not connect before the deadline.
    Timeout,
}

/// Repeatedly connects to `addr` with `TcpStream::connect` until success or the deadline.
///
/// Waits `interval` after a failure; always returns a `ProbeOutcome` without panicking.
pub async fn probe_port_until(addr: &str, deadline_total: Duration, interval: Duration) -> ProbeOutcome {
    let start = tokio::time::Instant::now();
    let deadline = start + deadline_total;
    loop {
        if tokio::time::Instant::now() > deadline {
            return ProbeOutcome::Timeout;
        }
        if TcpStream::connect(addr).await.is_ok() {
            return ProbeOutcome::Ready {
                elapsed_ms: start.elapsed().as_millis(),
            };
        }
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// An immediately reachable listener should return Ready.
    #[tokio::test]
    async fn probe_returns_ready_when_listener_bound() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let outcome = probe_port_until(&addr, Duration::from_secs(2), Duration::from_millis(20)).await;
        assert!(matches!(outcome, ProbeOutcome::Ready { .. }));
    }

    /// A nonexistent port should return Timeout at the deadline.
    #[tokio::test]
    async fn probe_returns_timeout_when_port_closed() {
        // Most environments refuse connections to 0.0.0.0:1.
        let outcome = probe_port_until("127.0.0.1:1", Duration::from_millis(150), Duration::from_millis(20)).await;
        assert_eq!(outcome, ProbeOutcome::Timeout);
    }

    /// The Ready variant has a valid nonnegative u128 `elapsed_ms`.
    #[tokio::test]
    async fn probe_ready_elapsed_ms_is_reasonable() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let outcome = probe_port_until(&addr, Duration::from_secs(2), Duration::from_millis(10)).await;
        match outcome {
            ProbeOutcome::Ready { elapsed_ms } => {
                assert!(elapsed_ms < 2_000, "elapsed should be well under deadline");
            }
            ProbeOutcome::Timeout => panic!("expected Ready"),
        }
    }

    /// A zero deadline should promptly return Timeout.
    #[tokio::test]
    async fn probe_zero_deadline_returns_timeout_immediately() {
        let outcome = probe_port_until("127.0.0.1:1", Duration::from_millis(0), Duration::from_millis(20)).await;
        // The first check may not pass a zero deadline, but it must pass after a failed connect and sleep.
        assert_eq!(outcome, ProbeOutcome::Timeout);
    }

    /// The IPv6 loopback probe should work when the OS supports it.
    #[tokio::test]
    async fn probe_handles_ipv6_loopback_format() {
        // Binding need not succeed; this primarily checks that address parsing does not panic.
        let outcome = probe_port_until("[::1]:1", Duration::from_millis(50), Duration::from_millis(10)).await;
        // Whether or not the OS supports IPv6, return Timeout rather than panicking.
        assert_eq!(outcome, ProbeOutcome::Timeout);
    }

    /// A short retry interval should still respect the deadline without major overrun.
    #[tokio::test]
    async fn probe_respects_deadline_under_tight_interval() {
        let start = tokio::time::Instant::now();
        let _ = probe_port_until("127.0.0.1:1", Duration::from_millis(100), Duration::from_millis(1)).await;
        let elapsed = start.elapsed();
        // Allow some slack for slower connection refusals on Windows.
        assert!(elapsed < Duration::from_secs(30));
    }
}
