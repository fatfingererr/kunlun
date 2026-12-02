//! Service health check utilities
//! This module provides asynchronous checking and waiting tools for service readiness
//!
//! # Notes
//! - This module targets `127.0.0.1`, suitable for local or same-host deployments (e.g. multiple services on one host)

use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Service health check configuration
/// Uses the builder pattern to configure health check parameters, suitable for quick chained
/// assembly in startup flows or test programs
///
/// - `services`: The set of services to wait for, expressed as `(service name, HTTP port)`
///   - The service name is mainly used for log display and deduplication (readiness is keyed by name)
/// - `timeout`: The total upper bound for waiting for all services to become ready (global timeout)
/// - `poll_interval`: The wait between polling rounds, avoiding a busy loop that wastes CPU
/// ```
#[derive(Debug, Clone)]
pub struct HealthCheckConfig {
    /// The list of services to check: (service name, HTTP port)
    /// - Uses a `Vec` to preserve the caller's insertion order, making log output more predictable
    /// - Readiness deduplication is handled by a `HashSet` (keyed by service name)
    pub services: Vec<(String, u16)>,

    /// Total timeout
    /// - The global upper bound for waiting for all services to become ready; the wait ends immediately with an error once exceeded
    /// - Prevents deployment/test flows from hanging forever
    pub timeout: Duration,

    /// Polling interval
    /// - A shorter interval detects readiness faster, but puts more pressure on the target services and local CPU
    /// - Can be adjusted per environment (shorter for local development, longer in production to reduce noise and load)
    pub poll_interval: Duration,
}

impl Default for HealthCheckConfig {
    /// Creates the default configuration
    fn default() -> Self {
        Self {
            services: Vec::new(),
            timeout: Duration::from_secs(60),
            poll_interval: Duration::from_millis(500),
        }
    }
}

impl HealthCheckConfig {
    /// Creates a new health check configuration (using default values)
    /// - Provides a consistent starting point so callers can override step by step in builder style
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the overall timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the polling interval.
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// Add a service to check.
    /// - The name appears in logs and deduplicates readiness; identical names share one state.
    /// - Use distinct names when checking the same service on different ports.
    pub fn add_service(mut self, name: String, port: u16) -> Self {
        self.services.push((name, port));
        self
    }

    /// Add multiple services from a configuration or constant list in one call.
    pub fn add_services(mut self, services: Vec<(String, u16)>) -> Self {
        self.services.extend(services);
        self
    }
}

/// Wait for all configured services to become ready.
///
/// Poll until every service is ready or the overall timeout expires. A service is
/// ready when `GET http://127.0.0.1:{port}/ready` returns a 2xx status.
///
/// - **Overall timeout:** Uses `Instant` to enforce `config.timeout`.
/// - **Per-service checks:** Probes only services that are not yet ready.
/// - **Throttling:** Sleeps for `poll_interval` between rounds while services remain pending.
///
/// # Error handling
/// A failed probe (connection error or non-2xx response) is logged at `debug` level
/// and retried in the next round. Only an overall timeout returns `Err(String)`;
/// the error includes ready and total service counts and the configured wait duration.
/// ```
pub async fn wait_services_ready(config: HealthCheckConfig) -> Result<(), String> {
    // Phase 1: Return immediately when there are no services.
    if let Some(early) = early_return_if_no_services(&config) {
        return early;
    }

    // Phase 2: Initialize state and log the start of the wait.
    let ctx = WaitContext::new(&config);

    // Phase 3: Poll, enforce the timeout, and throttle retries.
    poll_until_all_ready(&config, ctx).await
}

/// Polling context with start time, expected service count, and readiness set.
/// `ready` deduplicates by service name.
struct WaitContext {
    start: Instant,
    expected: usize,
    ready: HashSet<String>,
}

impl WaitContext {
    /// Create the polling context, record its start time, and log the wait.
    fn new(config: &HealthCheckConfig) -> Self {
        let expected = config.services.len();
        log_start_wait(config, expected);

        Self {
            start: Instant::now(),
            expected,
            ready: HashSet::new(),
        }
    }
}

/// Return early for an empty service list to avoid unnecessary initialization and polling.
fn early_return_if_no_services(config: &HealthCheckConfig) -> Option<Result<(), String>> {
    if config.services.is_empty() {
        log::info!("common.svchealth: svc-health.wait.empty");
        return Some(Ok(()));
    }
    None
}

/// Log a summary when the wait begins.
fn log_start_wait(config: &HealthCheckConfig, expected: usize) {
    let tmo_s = config.timeout.as_secs();
    let poll_ms = config.poll_interval.as_millis();
    log::info!("common.svchealth: svc-health.wait.begin tot={expected} tmo.s={tmo_s} poll.ms={poll_ms}");
}

/// Poll until all services are ready or the timeout expires.
/// Each round checks the timeout, scans pending services, then sleeps if needed.
async fn poll_until_all_ready(config: &HealthCheckConfig, mut ctx: WaitContext) -> Result<(), String> {
    while !all_ready(&ctx) {
        // Phase 3-1: Return an error if the timeout has expired.
        check_timeout_or_fail(config, &ctx)?;

        // Phase 3-2: Scan pending services, update readiness, and log progress.
        scan_one_round(config, &mut ctx).await;

        // Phase 3-3: Sleep to avoid a busy loop.
        sleep_if_needed(config.poll_interval, &ctx).await;
    }

    // Phase 4: Log completion after all services are ready.
    log_all_ready(ctx.expected);
    Ok(())
}

/// Return whether all configured services are ready.
fn all_ready(ctx: &WaitContext) -> bool {
    ctx.ready.len() >= ctx.expected
}

/// Return an error when the overall timeout expires. `Instant` avoids wall-clock jumps;
/// the reported wait duration uses the configured timeout.
fn check_timeout_or_fail(config: &HealthCheckConfig, ctx: &WaitContext) -> Result<(), String> {
    if ctx.start.elapsed() > config.timeout {
        return Err(format!(
            "Timed out waiting for services to become ready ({}/{} ready after {} seconds)",
            ctx.ready.len(),
            ctx.expected,
            config.timeout.as_secs()
        ));
    }
    Ok(())
}

/// Scan services still pending, marking and logging each one as it becomes ready.
async fn scan_one_round(config: &HealthCheckConfig, ctx: &mut WaitContext) {
    for (name, port) in &config.services {
        if ctx.ready.contains(name) {
            continue;
        }

        if check_service_health(*port).await {
            mark_service_ready(ctx, name, *port);
        }
    }
}

/// Mark a service ready and log progress.
fn mark_service_ready(ctx: &mut WaitContext, name: &str, port: u16) {
    ctx.ready.insert(name.to_string());
    let rdy_n = ctx.ready.len();
    let tot = ctx.expected;
    log::info!("common.svchealth: svc-health.service.ready name={name} port={port} rdy.n={rdy_n} tot={tot}");
}

/// Sleep only while services remain pending to avoid busy polling and completion delay.
async fn sleep_if_needed(poll_interval: Duration, ctx: &WaitContext) {
    if !all_ready(ctx) {
        tokio::time::sleep(poll_interval).await;
    }
}

/// Log a summary after all services become ready.
fn log_all_ready(expected: usize) {
    log::info!("common.svchealth: svc-health.wait.all-ready tot={expected}");
}

/// Probe one service with a minimal HTTP/1.1 `GET /ready` request to `127.0.0.1:{port}`.
/// Any 2xx status indicates readiness. A failed probe returns false for the polling caller.
async fn check_service_health(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let addr = format!("127.0.0.1:{port}");
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(&addr).await?;
        stream
            .write_all(b"GET /ready HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await?;
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).await?;
        Ok::<Option<u16>, std::io::Error>(parse_status_code(&buf[..n]))
    };
    match tokio::time::timeout(Duration::from_secs(2), probe).await {
        Ok(Ok(Some(code))) if (200..300).contains(&code) => true,
        Ok(Ok(code)) => {
            log::debug!("common.svchealth: svc-health.health.non-2xx port={port} st={code:?}");
            false
        }
        Ok(Err(e)) => {
            log::debug!("common.svchealth: svc-health.health.connect.failed port={port} err=\"{e}\"");
            false
        }
        Err(_) => {
            log::debug!("common.svchealth: svc-health.health.timeout port={port}");
            false
        }
    }
}

/// Extract the status code from an HTTP status line such as `HTTP/1.1 200 OK`.
fn parse_status_code(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head).ok()?.lines().next()?;
    let mut parts = line.split_whitespace();
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse().ok()
}

/// Check whether one service is ready, returning only a boolean.
/// Uses the same HTTP 2xx criterion as `check_service_health`. Suitable for quick
/// startup probes and monitoring with a caller-managed retry or timeout policy.
/// Wrap the probe in a `Result` if the caller needs error details.
/// ```
pub async fn is_service_ready(port: u16) -> bool {
    check_service_health(port).await
}

/// Wait for one service to become ready, bounded by `timeout`.
/// Sleep for `poll_interval` after each failed probe.
///
/// # Error handling
/// Failed probes are retried. Only a timeout returns `Err(String)` with the
/// service name, port, and configured wait duration.
/// ```
pub async fn wait_single_service_ready(
    name: &str,
    port: u16,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<(), String> {
    let start = std::time::Instant::now();

    log::info!("common.svchealth: svc-health.single.wait.begin name={name} port={port}");

    loop {
        // Enforce the overall timeout to avoid waiting indefinitely.
        if start.elapsed() > timeout {
            return Err(format!(
                "Timed out waiting for service {} (port {}) after {} seconds",
                name,
                port,
                timeout.as_secs()
            ));
        }

        if check_service_health(port).await {
            log::info!("common.svchealth: svc-health.single.ready name={name} port={port}");
            return Ok(());
        }

        tokio::time::sleep(poll_interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::sync::oneshot;
    use tokio::{io::AsyncWriteExt, net::TcpListener, task::JoinHandle};

    // ------------------------------------------------------------------------
    // Coverage-friendly asserts
    // ------------------------------------------------------------------------

    // ------------------------------------------------------------------------
    // Minimal test HTTP server without additional dependencies.
    // It returns a status code and empty body for each connection, covering
    // 2xx/non-2xx probes and polling, throttling, success, and timeout paths.
    // ------------------------------------------------------------------------

    struct TestHttpServer {
        port: u16,
        shutdown_tx: oneshot::Sender<()>,
        handle: JoinHandle<()>,
    }

    impl TestHttpServer {
        fn port(&self) -> u16 {
            self.port
        }

        async fn shutdown(self) {
            let _ = self.shutdown_tx.send(());
            let _ = self.handle.await;
        }
    }

    fn http_response(status_line: &str) -> Vec<u8> {
        // Send a valid HTTP response; Content-Length: 0 lets the client finish promptly.
        format!("{status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
    }

    async fn spawn_fixed_status_server(status_line: &'static str) -> TestHttpServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let resp = http_response(status_line);

        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let (mut sock, _) = match accept_res {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let resp = resp.clone();
                        tokio::spawn(async move {
                            // No request parsing is needed; return the fixed response.
                            let _ = sock.write_all(&resp).await;
                            let _ = sock.shutdown().await;
                        });
                    }
                }
            }
        });

        TestHttpServer {
            port,
            shutdown_tx,
            handle,
        }
    }

    /// Return non-2xx N times, then 200 OK to exercise repeated polling and ready-service skipping.
    async fn spawn_flaky_server(fail_count: usize) -> TestHttpServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let counter = Arc::new(AtomicUsize::new(0));

        let resp_503 = http_response("HTTP/1.1 503 Service Unavailable");
        let resp_200 = http_response("HTTP/1.1 200 OK");

        let handle = tokio::spawn({
            let counter = Arc::clone(&counter);
            async move {
                loop {
                    tokio::select! {
                        _ = &mut shutdown_rx => break,
                        accept_res = listener.accept() => {
                            let (mut sock, _) = match accept_res {
                                Ok(v) => v,
                                Err(_) => continue,
                            };

                            let n = counter.fetch_add(1, Ordering::Relaxed);
                            let resp = if n < fail_count { resp_503.clone() } else { resp_200.clone() };

                            tokio::spawn(async move {
                                let _ = sock.write_all(&resp).await;
                                let _ = sock.shutdown().await;
                            });
                        }
                    }
                }
            }
        });

        TestHttpServer {
            port,
            shutdown_tx,
            handle,
        }
    }

    /// Obtain a port with no listener to exercise the connection error branch.
    async fn pick_unused_port() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener); // Releasing the listener usually makes this port refuse connections.
        port
    }

    // ------------------------------------------------------------------------
    // 1) HealthCheckConfig builder and defaults.
    // ------------------------------------------------------------------------

    #[test]
    fn test_health_check_config_default() {
        let config = HealthCheckConfig::default();
        assert_eq!(config.services.len(), 0);
        assert_eq!(config.timeout, Duration::from_secs(60));
        assert_eq!(config.poll_interval, Duration::from_millis(500));
    }

    #[test]
    fn test_health_check_config_builder() {
        let config = HealthCheckConfig::new()
            .with_timeout(Duration::from_secs(120))
            .with_poll_interval(Duration::from_millis(1000))
            .add_service("service1".to_string(), 8001)
            .add_service("service2".to_string(), 8002);

        assert_eq!(config.timeout, Duration::from_secs(120));
        assert_eq!(config.poll_interval, Duration::from_millis(1000));
        assert_eq!(config.services.len(), 2);
        assert_eq!(config.services[0], ("service1".to_string(), 8001));
        assert_eq!(config.services[1], ("service2".to_string(), 8002));
    }

    #[test]
    fn test_health_check_config_add_services_batch() {
        let services = vec![
            ("s1".to_string(), 8001),
            ("s2".to_string(), 8002),
            ("s3".to_string(), 8003),
        ];

        let config = HealthCheckConfig::new().add_services(services);
        assert_eq!(config.services.len(), 3);
    }

    // ------------------------------------------------------------------------
    // 2) check_service_health and is_service_ready: 2xx, non-2xx, and connection errors.
    // ------------------------------------------------------------------------

    #[tokio::test]
    async fn test_check_service_health_success_2xx() {
        let server = spawn_fixed_status_server("HTTP/1.1 200 OK").await;
        let ok = check_service_health(server.port()).await;
        assert!(ok);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn test_check_service_health_non_2xx() {
        let server = spawn_fixed_status_server("HTTP/1.1 503 Service Unavailable").await;
        let ok = check_service_health(server.port()).await;
        assert!(!ok);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn test_check_service_health_connection_error() {
        let port = pick_unused_port().await;
        let ok = check_service_health(port).await;
        assert!(!ok);
    }

    #[tokio::test]
    async fn test_is_service_ready_true_false() {
        let ok_server = spawn_fixed_status_server("HTTP/1.1 200 OK").await;
        assert!(is_service_ready(ok_server.port()).await);

        let bad_server = spawn_fixed_status_server("HTTP/1.1 503 Service Unavailable").await;
        assert!(!is_service_ready(bad_server.port()).await);

        ok_server.shutdown().await;
        bad_server.shutdown().await;
    }

    // ------------------------------------------------------------------------
    // 3) wait_single_service_ready: success and timeout.
    // ------------------------------------------------------------------------

    #[tokio::test]
    async fn test_wait_single_service_ready_success() {
        let server = spawn_fixed_status_server("HTTP/1.1 200 OK").await;

        let r =
            wait_single_service_ready("svc", server.port(), Duration::from_secs(1), Duration::from_millis(20)).await;

        assert!(r.is_ok());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn test_wait_single_service_ready_timeout() {
        let port = pick_unused_port().await;

        let r = wait_single_service_ready("svc", port, Duration::from_millis(150), Duration::from_millis(20)).await;

        assert!(r.is_err());
        let msg = r.unwrap_err();
        assert!(msg.contains("Timed out"));
        assert!(msg.contains("svc"));
    }

    // ------------------------------------------------------------------------
    // 4) wait_services_ready: empty list, eventual success, and timeout after failed probes.
    // ------------------------------------------------------------------------

    #[tokio::test]
    async fn test_wait_services_ready_empty() {
        let config = HealthCheckConfig::new();
        let result = wait_services_ready(config).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_wait_services_ready_success_multi_rounds_and_skip_ready() {
        // svc_b returns 200 OK immediately.
        let server_b = spawn_fixed_status_server("HTTP/1.1 200 OK").await;

        // svc_a returns 503 twice, then 200, forcing multiple polling rounds and sleeps.
        let server_a = spawn_flaky_server(2).await;

        let config = HealthCheckConfig::new()
            .with_timeout(Duration::from_secs(2))
            .with_poll_interval(Duration::from_millis(20))
            .add_service("svc_a".to_string(), server_a.port())
            .add_service("svc_b".to_string(), server_b.port());

        let r = wait_services_ready(config).await;
        assert!(r.is_ok());

        server_a.shutdown().await;
        server_b.shutdown().await;
    }

    #[tokio::test]
    async fn test_wait_services_ready_timeout_connection_error() {
        let port = pick_unused_port().await;

        let config = HealthCheckConfig::new()
            .with_timeout(Duration::from_millis(150))
            .with_poll_interval(Duration::from_millis(20))
            .add_service("svc".to_string(), port);

        let r = wait_services_ready(config).await;
        assert!(r.is_err());

        let msg = r.unwrap_err();
        assert!(msg.contains("Timed out"));
        assert!(msg.contains("0/1") || msg.contains("0/"));
    }

    #[tokio::test]
    async fn test_wait_services_ready_timeout_non_2xx_always() {
        // Repeated 503 responses exercise the successful HTTP response/non-2xx branch until timeout.
        let server = spawn_fixed_status_server("HTTP/1.1 503 Service Unavailable").await;

        let config = HealthCheckConfig::new()
            .with_timeout(Duration::from_millis(150))
            .with_poll_interval(Duration::from_millis(20))
            .add_service("svc".to_string(), server.port());

        let r = wait_services_ready(config).await;
        assert!(r.is_err());

        let msg = r.unwrap_err();
        assert!(msg.contains("Timed out"));

        server.shutdown().await;
    }
}
