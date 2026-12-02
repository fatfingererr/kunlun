//! CPU utilities.
//!
//! Helpers for CPU core operations, primarily for performance tuning and monitoring
//! on multicore systems.

/// Returns the CPU core number currently running this thread.
///
/// Uses the operating system's API to identify the processor currently executing
/// the calling thread.
///
/// # Platform support
///
/// - **Linux**: Calls `sched_getcpu()`.
/// - **Windows**: Calls the Win32 `GetCurrentProcessorNumber()` API.
/// - **Other platforms**: Returns the default value of zero.
///
/// # Returns
///
/// - On success: the zero-based CPU core number.
/// - On failure: zero as a fallback.
///
/// # Use cases
///
/// 1. **Service registration**: Report the service's CPU core to the gateway.
/// 2. **Performance monitoring**: Track thread migration among cores.
/// 3. **Load balancing**: Assign work based on the core number.
///
/// # Example
///
/// ```rust
/// use kunlun_common::system::get_current_cpu_core;
///
/// let core_id = get_current_cpu_core();
/// println!("Current thread runs on CPU core {}", core_id);
/// ```
///
/// # Safety
///
/// Calls system APIs through `unsafe` code and handles failures, including on
/// unsupported platforms.
pub fn get_current_cpu_core() -> usize {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: sched_getcpu takes no arguments and returns -1 on failure.
        let cpu = unsafe { libc::sched_getcpu() };
        if cpu >= 0 {
            cpu as usize
        } else {
            0
        }
    }

    #[cfg(target_os = "windows")]
    {
        extern "system" {
            fn GetCurrentProcessorNumber() -> u32;
        }
        // SAFETY: GetCurrentProcessorNumber takes no arguments and cannot fail.
        unsafe { GetCurrentProcessorNumber() as usize }
    }

    // Default for other platforms.
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_current_cpu_core_returns_non_negative() {
        let core = get_current_cpu_core();

        // The CPU core number should be nonnegative: zero on a single-core system,
        // or between zero and core count minus one on a multicore system.
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(usize::MAX);
        assert!(
            core < cores.max(1024),
            "CPU core ID outside the expected range: {}",
            core
        );
    }

    #[test]
    fn test_get_current_cpu_core_consistency() {
        // Call repeatedly to check stability. Results may differ if the thread
        // migrates between cores, which is expected.
        for _ in 0..10 {
            let core = get_current_cpu_core();
            assert!(core < 1024);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_cpu_core_is_reasonable() {
        let core = get_current_cpu_core();

        // Assume no more than 1,024 CPU cores as a reasonable bound.
        assert!(
            core < 1024,
            "CPU core ID {} is out of reasonable range, possible error",
            core
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_windows_cpu_core_is_reasonable() {
        let core = get_current_cpu_core();

        // Windows systems typically have no more than 256 logical processors.
        assert!(
            core < 256,
            "CPU core ID {} is out of reasonable range, possible error",
            core
        );
    }
}
