//! Graceful shutdown utilities shared by services.
//!
//! # Motivation
//!
//! - In-flight buffers, outboxes, and journal write queues need time to drain;
//!   immediate process termination loses packets still in memory.
//! - Returning from main immediately after `tokio::signal::ctrl_c().await` drops
//!   runtime tasks and their buffered data.
//!
//! # Approach
//!
//! 1. `ShutdownToken` broadcasts a cancel-safe shutdown signal via `tokio::sync::watch`.
//!    An accept loop can stop with `select! { _ = listener.accept() => ..., _ = token.wait() => break }`.
//! 2. `ShutdownCoordinator` tracks critical task handles; `shutdown()` broadcasts
//!    the signal and waits for all handles or returns at the timeout.
//! 3. `wait_for_shutdown_signal()` handles SIGTERM and SIGINT on Unix and Ctrl+C on Windows.
//!
//! # Usage pattern
//!
//! ```ignore
//! use kunlun_common::graceful_shutdown::{ShutdownCoordinator, wait_for_shutdown_signal};
//!
//! let coordinator = ShutdownCoordinator::new(30); // 30-second overall limit.
//! let token = coordinator.token();
//!
//! // Pass the token to accept loops and writer tasks that need to drain.
//! let task = tokio::spawn({
//!     let mut t = token.clone();
//!     async move {
//!         loop {
//!             tokio::select! {
//!                 res = listener.accept() => { /* ... */ }
//!                 _ = t.wait() => break,
//!             }
//!         }
//!     }
//! });
//! coordinator.register("accept_loop", task);
//!
//! // Final phase of the main loop:
//! wait_for_shutdown_signal().await;
//! // 1. Stop accepting new connections.
//! // 2. Wait for in-flight permits to reach zero.
//! // 3. Drain outbox and journal write queues, subject to the timeout.
//! let (drained, force_dropped, elapsed_ms) = coordinator.shutdown().await;
//! ```
//!
//! # Design choices
//!
//! - `ShutdownToken` uses `watch::Receiver<bool>` rather than `Notify` because watch
//!   is cancel-safe, broadcasts to subscribers, and retains signals sent before `changed()`.
//! - `ShutdownCoordinator::shutdown` receives `Arc<Self>` and takes the handle vector
//!   from a `Mutex` in one operation.
//! - Call `register` immediately after spawning a task; it is synchronous.

use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;
use tracing::{info, warn};

/// Cancel-safe shutdown signal token that can be cloned for multiple subscribers.
///
/// Wraps `watch::Receiver<bool>`, initially `false`. `ShutdownCoordinator::shutdown`
/// broadcasts `true` to all subscribers.
///
/// `wait()` is cancel-safe and can be used in a `tokio::select!` arm.
#[derive(Clone)]
pub struct ShutdownToken {
    rx: watch::Receiver<bool>,
}

impl ShutdownToken {
    /// Wait for a shutdown signal inside `select!` (cancel-safe).
    ///
    /// Returns immediately if `true` was already sent or the sender was dropped.
    /// Awaits only once; callers can inspect the state with `is_shutdown()`.
    pub async fn wait(&mut self) {
        // Return immediately if shutdown is already active.
        if *self.rx.borrow() {
            return;
        }
        // Wait for a state change; treat a dropped sender as shutdown.
        let _ = self.rx.changed().await;
    }

    /// Check shutdown state without blocking, for accept loops and polling paths.
    pub fn is_shutdown(&self) -> bool {
        *self.rx.borrow()
    }
}

/// Internal coordinator state: task handles and timeout.
///
/// This separate struct lets `Arc<ShutdownCoordinator>::shutdown(self)` take the
/// entire vector without a mutable self reference.
struct CoordinatorState {
    handles: Vec<(String, JoinHandle<()>)>,
    timeout: Duration,
}

/// Manage the shutdown token and critical task handles to await.
///
/// `shutdown()` broadcasts `true`, waits for registered handles until the timeout,
/// and returns `(drained, force_dropped, elapsed_ms)`.
pub struct ShutdownCoordinator {
    tx: watch::Sender<bool>,
    token: ShutdownToken,
    state: Mutex<CoordinatorState>,
}

impl ShutdownCoordinator {
    /// Create a new coordinator.
    ///
    /// `timeout_secs` is the overall shutdown limit; remaining tasks count as
    /// force-dropped after it expires. A 30-second limit is recommended.
    pub fn new(timeout_secs: u64) -> Arc<Self> {
        let (tx, rx) = watch::channel(false);
        Arc::new(Self {
            tx,
            token: ShutdownToken { rx },
            state: Mutex::new(CoordinatorState {
                handles: Vec::new(),
                timeout: Duration::from_secs(timeout_secs),
            }),
        })
    }

    /// Get a cancel-safe `ShutdownToken` that can be cloned.
    ///
    /// Wait in a `select!` arm or check nonblocking state with `is_shutdown()`.
    pub fn token(&self) -> ShutdownToken {
        self.token.clone()
    }

    /// Register a critical task to await during shutdown, subject to the timeout.
    ///
    /// `name` is used only in logs to identify slow tasks. `handle` must be a
    /// `JoinHandle<()>`; callers should log task-specific errors inside the task.
    ///
    /// Registration uses `try_lock` because `blocking_lock` can panic inside a
    /// runtime. Register during startup, before shutdown begins, to avoid contention.
    pub fn register(&self, name: &str, handle: JoinHandle<()>) {
        // Startup registration should be uncontended. Use try_lock because
        // blocking_lock can panic in async startup code such as dispatch or account.
        match self.state.try_lock() {
            Ok(mut state) => {
                state.handles.push((name.to_string(), handle));
            }
            Err(_) => {
                // If shutdown holds the lock, warn and skip late registration.
                // Callers should register all tasks before shutdown can start.
                warn!("common.gshut: gshut.register.lock-busy name={name}");
            }
        }
    }

    /// Trigger shutdown and await all handles until the timeout.
    ///
    /// Returns `(drained, force_dropped, elapsed_ms)`: completed handles, handles
    /// unfinished at timeout, and total elapsed milliseconds.
    ///
    /// Uses `Mutex<CoordinatorState>` and `take()` to move handles out of `Arc<Self>`.
    pub async fn shutdown(self: Arc<Self>) -> (usize, usize, u64) {
        let start = Instant::now();
        // Broadcast shutdown, even if there are no subscribers.
        let _ = self.tx.send(true);

        // Take handles and timeout from the mutex in one operation.
        let (handles, timeout) = {
            let mut state = self.state.lock().await;
            let handles: Vec<(String, JoinHandle<()>)> = std::mem::take(&mut state.handles);
            (handles, state.timeout)
        };
        let total = handles.len();

        let tmo_s = timeout.as_secs();
        info!("common.gshut: gshut.broadcast.begin total={total} tmo.s={tmo_s}");

        if handles.is_empty() {
            return (0, 0, start.elapsed().as_millis() as u64);
        }

        // Avoid a futures crate dependency; join handles sequentially under one
        // overall deadline.
        let mut drained = 0usize;
        let mut force_dropped = 0usize;
        let deadline = Instant::now() + timeout;

        for (name, handle) in handles {
            let now = Instant::now();
            if now >= deadline {
                // Count remaining handles as force-dropped after the deadline.
                // Let runtime shutdown cancel them instead of explicitly aborting.
                force_dropped += 1;
                warn!("common.gshut: gshut.task.timeout name={name:?} kind=overall");
                continue;
            }
            let remaining = deadline.duration_since(now);
            match tokio::time::timeout(remaining, handle).await {
                Ok(Ok(())) => {
                    drained += 1;
                }
                Ok(Err(e)) => {
                    // Count a panicked or canceled task as drained because it has ended.
                    warn!("common.gshut: gshut.task.err name={name:?} err=\"{e}\"");
                    drained += 1;
                }
                Err(_) => {
                    // This handle timed out and counts as force-dropped.
                    force_dropped += 1;
                    let tmo_ms = remaining.as_millis();
                    warn!("common.gshut: gshut.task.timeout name={name:?} kind=per-task tmo.ms={tmo_ms}");
                }
            }
        }

        let elapsed_ms = start.elapsed().as_millis() as u64;
        info!("common.gshut: gshut.complete drained={drained} force.dropped={force_dropped} e.ms={elapsed_ms}");
        (drained, force_dropped, elapsed_ms)
    }
}

/// Wait for a shutdown signal across platforms.
///
/// On Unix, return on either SIGTERM or SIGINT.
/// - **Windows**：tokio::signal::ctrl_c()
///
/// Signal-handler installation failures panic because shutdown cannot safely proceed.
pub async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT handler");
        tokio::select! {
            _ = sigterm.recv() => info!("common.gshut: gshut.signal.sigterm"),
            _ = sigint.recv() => info!("common.gshut: gshut.signal.sigint"),
        }
    }
    #[cfg(windows)]
    {
        let _ = tokio::signal::ctrl_c().await;
        info!("common.gshut: gshut.signal.ctrlc");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::{sleep, Duration as TokioDuration};

    /// Verify that all three subscribers receive the cancel-safe shutdown broadcast.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_shutdown_token_broadcasts_to_all_subscribers() {
        let coordinator = ShutdownCoordinator::new(5);
        let counter = Arc::new(AtomicUsize::new(0));

        // Three subscribers each call wait() and increment the counter on wakeup.
        let mut handles = Vec::new();
        for i in 0..3 {
            let mut token = coordinator.token();
            let counter_c = Arc::clone(&counter);
            handles.push(tokio::spawn(async move {
                token.wait().await;
                counter_c.fetch_add(1, Ordering::SeqCst);
                let _ = i; // Avoid an unused-variable warning.
            }));
        }

        // Give subscribers time to enter wait().
        sleep(TokioDuration::from_millis(50)).await;
        assert_eq!(
            counter.load(Ordering::SeqCst),
            0,
            "counter should be zero before shutdown"
        );

        // Register handles with the coordinator.
        for (i, h) in handles.into_iter().enumerate() {
            coordinator.register(&format!("sub-{}", i), h);
        }

        // Trigger shutdown.
        let (drained, force_dropped, _elapsed_ms) = coordinator.shutdown().await;

        // All three subscribers should wake and increment the counter.
        assert_eq!(
            counter.load(Ordering::SeqCst),
            3,
            "all three subscribers should receive the broadcast"
        );
        assert_eq!(drained, 3, "all three tasks should drain");
        assert_eq!(force_dropped, 0, "no tasks should be force-dropped");
    }

    /// Verify that ShutdownCoordinator waits for every handle before returning.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_shutdown_coordinator_waits_for_all_handles() {
        let coordinator = ShutdownCoordinator::new(5);
        let completion_order = Arc::new(Mutex::new(Vec::<usize>::new()));

        // Five mock tasks finish after different delays.
        for i in 0..5 {
            let mut token = coordinator.token();
            let order = Arc::clone(&completion_order);
            let handle = tokio::spawn(async move {
                token.wait().await;
                // Stagger delays to simulate varying task exit times.
                sleep(TokioDuration::from_millis(50 + (i as u64) * 30)).await;
                order.lock().await.push(i);
            });
            coordinator.register(&format!("task-{}", i), handle);
        }

        let start = Instant::now();
        let (drained, force_dropped, elapsed_ms) = coordinator.shutdown().await;
        let elapsed = start.elapsed();

        assert_eq!(drained, 5, "all five tasks should drain");
        assert_eq!(force_dropped, 0);
        // The slowest task takes about 50 + 4*30 = 170 ms; shutdown must wait at least 150 ms.
        assert!(
            elapsed >= TokioDuration::from_millis(150),
            "shutdown should wait for all tasks (>= 150 ms), actual = {:?}",
            elapsed
        );
        assert!(elapsed_ms >= 150, "elapsed_ms should be >= 150");
        // Every task should appear in the completion order.
        let order_final = completion_order.lock().await.clone();
        assert_eq!(order_final.len(), 5);
    }

    /// Verify timeout return and the force-dropped count.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_shutdown_coordinator_force_timeout() {
        // Use a one-second timeout.
        let coordinator = ShutdownCoordinator::new(1);

        // Register a task that keeps sleeping even after shutdown.
        let handle = tokio::spawn(async move {
            // Ignore the token to simulate a stuck task, such as a send loop.
            sleep(TokioDuration::from_secs(60)).await;
        });
        coordinator.register("zombie", handle);

        let start = Instant::now();
        let (drained, force_dropped, elapsed_ms) = coordinator.shutdown().await;
        let elapsed = start.elapsed();

        assert_eq!(drained, 0, "stuck task should not count as drained");
        assert_eq!(force_dropped, 1, "stuck task should count as force-dropped");
        // Expect a return after one second, allowing 200 ms of scheduling slack.
        assert!(
            elapsed >= TokioDuration::from_millis(900) && elapsed <= TokioDuration::from_millis(1500),
            "force_timeout should return after about one second, actual = {:?}",
            elapsed
        );
        assert!(
            elapsed_ms >= 900,
            "elapsed_ms should be about 1000, actual = {}",
            elapsed_ms
        );
    }

    /// Verify that is_shutdown() returns true immediately after the broadcast.
    #[tokio::test]
    async fn test_token_is_shutdown_reflects_broadcast() {
        let coordinator = ShutdownCoordinator::new(5);
        let token = coordinator.token();
        assert!(!token.is_shutdown(), "is_shutdown should be false before shutdown");

        // Trigger shutdown with a background task that exits immediately.
        let handle = tokio::spawn(async {});
        coordinator.register("noop", handle);
        let _ = coordinator.shutdown().await;

        assert!(token.is_shutdown(), "is_shutdown should be true after shutdown");
    }
}
