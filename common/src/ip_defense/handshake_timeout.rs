// Handshake wrapper: the login phase must finish before the configured timeout.
//
// Purpose:
//   - Defend against Slowloris: an attacker opens a connection but sends login data
//     slowly or not at all, tying up a worker.
//   - On failure, the caller records `IpBlacklist::record_failure(SlowHandshake)`.
//     (2) `silent_reject(stream, HandshakeTimeout)`
//
// Design:
//   - Thin wrapper around `tokio::time::timeout`, with no additional state.
//   - Returns `Result<T, HandshakeTimeoutError>`, preserving the future's output type.
//   - On timeout, the inner future is dropped, releasing resources such as TcpStream.

use std::future::Future;
use std::time::Duration;

/// Handshake timeout error.
#[derive(Debug, Clone, Copy)]
pub struct HandshakeTimeoutError {
    /// Configured timeout in seconds.
    pub timeout_secs: u32,
}

impl std::fmt::Display for HandshakeTimeoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "handshake timeout after {}s", self.timeout_secs)
    }
}

impl std::error::Error for HandshakeTimeoutError {}

/// Wraps a handshake future with a timeout.
///
/// Returns `Ok(T)` if `fut` completes. If it exceeds `timeout`, returns
/// `Err(HandshakeTimeoutError)` and cancels `fut`.
pub async fn with_handshake_timeout<F, T>(timeout: Duration, fut: F) -> Result<T, HandshakeTimeoutError>
where
    F: Future<Output = T>,
{
    let timeout_secs = timeout.as_secs() as u32;
    match tokio::time::timeout(timeout, fut).await {
        Ok(v) => Ok(v),
        Err(_) => Err(HandshakeTimeoutError { timeout_secs }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn completes_within_timeout() {
        let r = with_handshake_timeout(Duration::from_secs(1), async { 42u32 }).await;
        assert_eq!(r.unwrap(), 42);
    }

    #[tokio::test]
    async fn times_out_when_slow() {
        let r: Result<u32, _> = with_handshake_timeout(Duration::from_millis(20), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            7
        })
        .await;
        match r {
            Err(e) => {
                assert_eq!(e.timeout_secs, 0);
                // Keep the Display string stable.
                assert!(e.to_string().contains("handshake timeout"));
            }
            Ok(_) => panic!("expected timeout"),
        }
    }

    #[tokio::test]
    async fn cancels_inner_future_on_timeout() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        struct CancelFlag(Arc<AtomicBool>);
        impl Drop for CancelFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let flag = Arc::new(AtomicBool::new(false));
        let flag_clone = Arc::clone(&flag);
        let r: Result<(), _> = with_handshake_timeout(Duration::from_millis(20), async move {
            let _g = CancelFlag(flag_clone);
            tokio::time::sleep(Duration::from_millis(200)).await;
        })
        .await;
        assert!(r.is_err());
        // Give the runtime time to drop the future.
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(flag.load(Ordering::Acquire), "inner future should be cancelled");
    }
}
