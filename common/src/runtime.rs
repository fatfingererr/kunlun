//! Shared Tokio runtime builder for latency-sensitive services.
//!
//! Preserves the existing `TOKIO_WORKER_THREADS` environment override while also
//! setting `event_interval` to shorten I/O wakeup delays. Does not pin CPU cores.
//!
//! # Why build parameters are stored for later logging
//!
//! The runtime must exist before `block_on`, while the logging subscriber is installed
//! inside `block_on`. Calling `tracing::info!` during construction loses the message,
//! leaving no log record of the worker count or `event_interval` actually applied.
//!
//! The builder stores parameters in [`BUILD_INFO`]. Callers invoke [`log_build_info`]
//! after `init_logging`. A process-wide `OnceLock` avoids passing a return value
//! through several reactor layers in services that initialize logging deep in the call chain.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// When `TOKIO_EVENT_INTERVAL` is unset, `event_interval` comes from the caller's argument.
const ENV_EVENT_INTERVAL: &str = "TOKIO_EVENT_INTERVAL";

/// Environment override for worker thread count, set by the system launcher for child processes.
const ENV_WORKER_THREADS: &str = "TOKIO_WORKER_THREADS";

/// This process's runtime build parameters, written by [`build_hotpath_runtime`]
/// and read by [`log_build_info`].
///
/// A process normally builds one latency-sensitive runtime, so a `OnceLock` suffices.
/// Repeated builds in tests may make later `set` calls return `Err`; ignoring that
/// does not affect the runtime itself.
static BUILD_INFO: OnceLock<RuntimeBuildInfo> = OnceLock::new();

/// Runtime build parameters actually used, including each value's source.
///
/// `*_src` distinguishes an explicit setting from a default. The values may look
/// identical in logs, but the source reveals whether configuration injection worked
/// or the value was intentionally left unset.
#[derive(Debug, Clone)]
pub struct RuntimeBuildInfo {
    /// Service identifier, such as `"dispatch.main"`.
    pub svc_name: String,
    /// Explicit worker thread count; `None` uses Tokio's default (logical CPU count).
    pub worker_threads: Option<usize>,
    /// Worker count source: `"env"` or `"tokio_default"`.
    pub worker_threads_src: &'static str,
    /// Applied `event_interval`.
    pub event_interval: u32,
    /// `event_interval` source: `"env"` or `"arg"`.
    pub event_interval_src: &'static str,
}

impl RuntimeBuildInfo {
    /// Logs build parameters after the logging subscriber is installed.
    pub fn log(&self) {
        let workers = match self.worker_threads {
            Some(n) => n.to_string(),
            None => "default".to_string(),
        };
        tracing::info!(
            "common.rt: rt.build svc={svc} workers={workers} wsrc={wsrc} evint={evint} esrc={esrc}",
            svc = self.svc_name,
            wsrc = self.worker_threads_src,
            evint = self.event_interval,
            esrc = self.event_interval_src
        );
    }
}

/// Builds a multithreaded Tokio runtime for a latency-sensitive service.
///
/// - `event_interval`: Number of tasks a worker runs before polling the I/O driver
///   again (Tokio defaults to 61). Smaller values improve I/O wakeup latency at a
///   slight throughput cost. `TOKIO_EVENT_INTERVAL` overrides this argument.
/// - `worker_threads`: Set explicitly only if `TOKIO_WORKER_THREADS` parses as at
///   least one; otherwise use Tokio's default logical CPU count. The launcher can
///   control worker counts across services through this environment variable.
///
/// `svc_name` is a service identifier such as `"reply.main"`, recorded with the parameters.
///
/// Parameters are stored in [`BUILD_INFO`]; callers should invoke [`log_build_info`]
/// after logging initialization.
pub fn build_hotpath_runtime(event_interval: u32, svc_name: &str) -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    builder.thread_name_fn(thread_namer(svc_name));

    let (event_interval, event_interval_src) = resolve_event_interval(event_interval);
    builder.event_interval(event_interval);

    let (worker_threads, worker_threads_src) = resolve_worker_threads();
    if let Some(n) = worker_threads {
        builder.worker_threads(n);
    }

    let _ = BUILD_INFO.set(RuntimeBuildInfo {
        svc_name: svc_name.to_string(),
        worker_threads,
        worker_threads_src,
        event_interval,
        event_interval_src,
    });

    builder.build()
}

/// Creates a runtime thread naming function using `<short-name>-rt<sequence>`.
///
/// The default name `tokio-rt-worker` does not identify which service owns a thread
/// when several run on one host. The short name is the part of `svc_name` before
/// the first `.` (for example, `"dispatch.main"` → `"dispatch"`), preserving the
/// service and sequence within Linux `comm`'s 15-character limit.
///
/// # Meaning and limits of the sequence number
///
/// Tokio core workers and the blocking pool **share the same naming function**, so
/// the name alone does not identify the pool. The sequence only counts threads
/// named by this runtime. Core workers are named at runtime creation; blocking
/// threads appear on first use. Numbers below the worker count therefore refer to
/// core workers and later numbers to blocking threads. **Use the `workers` field in
/// `rt.snapshot` for worker count**, not thread names.
fn thread_namer(svc_name: &str) -> impl Fn() -> String + Send + Sync + 'static {
    let short = svc_name.split('.').next().unwrap_or(svc_name).to_string();
    let seq = AtomicUsize::new(0);
    move || {
        let i = seq.fetch_add(1, Ordering::Relaxed);
        format!("{short}-rt{i}")
    }
}

/// Resolves `event_interval`, preferring the environment override to the argument.
///
/// Zero or an invalid environment value is treated as unset. Tokio panics on
/// `event_interval(0)`; a mistyped variable should not prevent service startup.
fn resolve_event_interval(arg: u32) -> (u32, &'static str) {
    match std::env::var(ENV_EVENT_INTERVAL)
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
    {
        Some(n) if n >= 1 => (n, "env"),
        _ => (arg, "arg"),
    }
}

/// Resolves worker thread count: explicitly sets only a valid environment value;
/// otherwise uses Tokio's default.
fn resolve_worker_threads() -> (Option<usize>, &'static str) {
    match std::env::var(ENV_WORKER_THREADS)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        Some(n) if n >= 1 => (Some(n), "env"),
        _ => (None, "tokio_default"),
    }
}

/// Returns this process's runtime build parameters, or `None` before a runtime is built.
///
/// Used by components that need the service identity or worker count, such as
/// runtime metrics samplers.
pub fn build_info() -> Option<&'static RuntimeBuildInfo> {
    BUILD_INFO.get()
}

/// Logs runtime build parameters. **Call after `init_logging`** so the subscriber
/// receives the message.
///
/// No-op if [`build_hotpath_runtime`] has not been used, such as a service using
/// plain `#[tokio::main]`.
pub fn log_build_info() {
    if let Some(info) = BUILD_INFO.get() {
        info.log();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    #[test]
    #[serial]
    fn event_interval_falls_back_to_arg_when_env_absent() {
        std::env::remove_var(ENV_EVENT_INTERVAL);
        assert_eq!(resolve_event_interval(16), (16, "arg"));
    }

    #[test]
    #[serial]
    fn event_interval_prefers_env() {
        std::env::set_var(ENV_EVENT_INTERVAL, "31");
        assert_eq!(resolve_event_interval(16), (31, "env"));
        std::env::remove_var(ENV_EVENT_INTERVAL);
    }

    #[test]
    #[serial]
    fn event_interval_rejects_zero_and_garbage() {
        // Zero would panic in Tokio's builder; an unparseable string is also treated as unset.
        for bad in ["0", "abc", ""] {
            std::env::set_var(ENV_EVENT_INTERVAL, bad);
            assert_eq!(resolve_event_interval(16), (16, "arg"), "bad value {bad:?}");
        }
        std::env::remove_var(ENV_EVENT_INTERVAL);
    }

    #[test]
    #[serial]
    fn worker_threads_absent_means_tokio_default() {
        std::env::remove_var(ENV_WORKER_THREADS);
        assert_eq!(resolve_worker_threads(), (None, "tokio_default"));
    }

    #[test]
    #[serial]
    fn worker_threads_reads_env() {
        std::env::set_var(ENV_WORKER_THREADS, "8");
        assert_eq!(resolve_worker_threads(), (Some(8), "env"));
        std::env::remove_var(ENV_WORKER_THREADS);
    }

    #[test]
    #[serial]
    fn worker_threads_rejects_zero() {
        std::env::set_var(ENV_WORKER_THREADS, "0");
        assert_eq!(resolve_worker_threads(), (None, "tokio_default"));
        std::env::remove_var(ENV_WORKER_THREADS);
    }

    #[test]
    fn log_build_info_is_noop_without_runtime() {
        // Calling this without a previously built runtime (such as in a unit test) must not panic.
        log_build_info();
    }

    #[test]
    fn thread_names_carry_service_and_sequence() {
        let namer = thread_namer("dispatch.main");
        assert_eq!(namer(), "dispatch-rt0");
        assert_eq!(namer(), "dispatch-rt1");
        assert_eq!(namer(), "dispatch-rt2");
    }

    #[test]
    fn thread_names_fit_linux_comm_limit() {
        // Linux /proc/<pid>/task/<tid>/comm keeps only 15 characters and truncates the rest.
        for svc in ["dispatch.main", "account.main", "reply.main"] {
            let namer = thread_namer(svc);
            for _ in 0..64 {
                let name = namer();
                assert!(name.len() <= 15, "{svc} produced {name:?} longer than 15 characters");
            }
        }
    }

    #[test]
    fn thread_namer_tolerates_name_without_dot() {
        let namer = thread_namer("standalone");
        assert_eq!(namer(), "standalone-rt0");
    }
}
