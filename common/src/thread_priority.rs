//! Cross-platform thread priority utilities.
//!
//! The main entry point is [`set_thread_priority_idle`]: sets the current OS thread
//! to the lowest priority, for background batch tasks (e.g. fsync / archive / metrics
//! flush) so they do not crowd out trading hot paths (e.g. shard workers, the tokio
//! reactor).
//!
//! ## Platform mapping
//!
//! - **Linux**: `sched_setscheduler(0, SCHED_IDLE, 0)`; no root required. On failure it
//!   falls back to `nice(19)` (the lowest user-time scheduler priority), and only returns
//!   `Err` if that also fails.
//! - **Windows**: `SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE)`.
//! - **Other platforms**: no-op; always returns `Ok(())`.
//!
//! ## Design rationale
//!
//! The background fsync thread is set to `SCHED_IDLE` (the lowest user-time class), so it
//! is only scheduled when the CPU is idle and every trading worker is free, never
//! competing with the hot path.
//!
//! ## Failure strategy
//!
//! A failure to set the priority only means the priority was not applied; functional
//! correctness is unaffected. Callers typically `warn!` and keep running their loop. This
//! function returns `Result<(), String>` so the caller can choose the log level.

/// Set the current thread to IDLE priority.
///
/// Returns `Ok(())` on success; returns `Err(reason)` if any platform call fails.
/// See the module-level docs for details.
#[cfg(target_os = "linux")]
pub fn set_thread_priority_idle() -> Result<(), String> {
    unsafe {
        let param: libc::sched_param = std::mem::zeroed();
        let ret = libc::sched_setscheduler(0, libc::SCHED_IDLE, &param);
        if ret != 0 {
            // Fall back to nice(19) when SCHED_IDLE fails.
            if libc::nice(19) == -1 {
                return Err(format!(
                    "sched_setscheduler(SCHED_IDLE)+nice(19) both failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
    }
    Ok(())
}

/// Set the current thread to IDLE priority (Windows path).
#[cfg(target_os = "windows")]
pub fn set_thread_priority_idle() -> Result<(), String> {
    use std::os::raw::c_int;
    extern "system" {
        fn GetCurrentThread() -> *mut std::ffi::c_void;
        fn SetThreadPriority(h_thread: *mut std::ffi::c_void, n_priority: c_int) -> c_int;
    }
    const THREAD_PRIORITY_IDLE: c_int = -15;
    unsafe {
        let h = GetCurrentThread();
        if SetThreadPriority(h, THREAD_PRIORITY_IDLE) == 0 {
            return Err(format!(
                "SetThreadPriority(THREAD_PRIORITY_IDLE) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

/// Other platforms (macOS / BSD etc.): no-op placeholder implementation.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub fn set_thread_priority_idle() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Must not panic on supported platforms; returning Err is also acceptable
    /// (CI environments may lack permission).
    #[test]
    fn set_idle_does_not_panic() {
        let _ = set_thread_priority_idle();
    }
}
