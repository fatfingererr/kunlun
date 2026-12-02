//! Startup environment checks that log findings without blocking startup.
//!
//! 1. Raise the `RLIMIT_NOFILE` soft limit to the hard limit and log both values; log a skip on unsupported platforms.
//! 2. On Linux, use `adjtimex` to check kernel clock synchronization and warn if unsynchronized
//!    or estimated offset exceeds `[system] max_clock_offset_ms`; log a skip elsewhere.

use tracing::{info, warn};

/// Clock synchronization check result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockStatus {
    /// Synchronized, with kernel-reported `offset_us` in microseconds, possibly negative.
    Synced {
        /// Offset in microseconds.
        offset_us: i64,
        /// Estimated maximum error in microseconds.
        max_error_us: i64,
    },
    /// Kernel reports an unsynchronized clock.
    Unsynced,
    /// Unsupported platform or read failure.
    Unknown,
}

/// Run all checks.
pub fn run(max_clock_offset_ms: u64) {
    check_nofile();
    check_clock(max_clock_offset_ms);
}

fn check_nofile() {
    match kunlun_common::system::raise_nofile_to_hard() {
        Ok(r) if r.supported => {
            info!(
                "system.env: nofile soft.before={} soft.after={} hard={}",
                r.before, r.after, r.hard
            );
        }
        Ok(_) => info!("system.env: nofile.skipped reason=unsupported_platform"),
        Err(e) => warn!("system.env: nofile.raise.failed err=\"{e}\""),
    }
}

/// Read kernel clock synchronization status.
pub fn clock_status() -> ClockStatus {
    imp::clock_status()
}

fn check_clock(max_offset_ms: u64) {
    let max_us = (max_offset_ms as i64).saturating_mul(1_000);
    match clock_status() {
        ClockStatus::Synced {
            offset_us,
            max_error_us,
        } => {
            if offset_us.abs() > max_us || max_error_us > max_us {
                warn!(
                    "system.env: clock.offset.high offset.us={offset_us} max.error.us={max_error_us} limit.ms={max_offset_ms}"
                );
            } else {
                info!("system.env: clock.ok offset.us={offset_us} max.error.us={max_error_us}");
            }
        }
        ClockStatus::Unsynced => {
            warn!("system.env: clock.unsynced hint=\"confirm that NTP or chrony is running\"");
        }
        ClockStatus::Unknown => info!("system.env: clock.check.skipped reason=unsupported_platform"),
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::ClockStatus;

    #[allow(clippy::unnecessary_cast)]
    pub fn clock_status() -> ClockStatus {
        // SAFETY: timex is plain data initialized to zero; modes = 0 is a read-only query.
        let mut tx: libc::timex = unsafe { std::mem::zeroed() };
        let state = unsafe { libc::adjtimex(&mut tx) };
        if state < 0 {
            return ClockStatus::Unknown;
        }
        if state == libc::TIME_ERROR || (tx.status & libc::STA_UNSYNC) != 0 {
            return ClockStatus::Unsynced;
        }
        // With STA_NANO, offset is measured in nanoseconds.
        let offset_us = if (tx.status & libc::STA_NANO) != 0 {
            tx.offset / 1_000
        } else {
            tx.offset
        };
        ClockStatus::Synced {
            offset_us: offset_us as i64,
            max_error_us: tx.maxerror as i64,
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::ClockStatus;

    pub fn clock_status() -> ClockStatus {
        ClockStatus::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_never_panic() {
        run(500);
        let s = clock_status();
        #[cfg(not(target_os = "linux"))]
        assert_eq!(s, ClockStatus::Unknown);
        let _ = s;
    }
}
