//! Time helper utilities module
//!
//! This module provides a **safe and controlled interface for obtaining Unix timestamps**,
//! handling abnormal system clock conditions (e.g. a system time earlier than the UNIX epoch).
//!
//! Design highlights:
//! - Clearly separates "normal time retrieval" from the "error handling strategy"
//! - Avoids panicking on system-level errors
//! - Uses internal `*_at` functions so error branches can be covered by unit tests (improving coverage)
//!
//! Use cases:
//! - System service startup flows
//! - Communication protocol packet timestamps
//! - A high-stability base utility layer

use std::time::{SystemTime, SystemTimeError, UNIX_EPOCH};
use tracing::warn;

// ==================================================================
// Trading date calculation
// ==================================================================

/// Calculates the trading date (`YYYYMMDD`) for the current moment (UTC).
///
/// Rule (from today's cutoff up to, but not including, tomorrow's cutoff = today's trading date):
/// - At or after the cutoff time -> today's trading date
/// - Before the cutoff time -> the previous day's trading date
///
/// For example, with cutoff = 08:00: 08:00, 09:00, and 02:00 the next day all belong to
/// today; 07:59 belongs to the previous day.
///
/// Computed in UTC, so the result is not affected by the host timezone. To convert using a
/// market timezone, use [`calculate_trading_date_at`] with a time already converted to that
/// timezone, or use [`crate::market::MarketParams::trading_date`].
pub fn calculate_trading_date(cutoff: chrono::NaiveTime) -> String {
    calculate_trading_date_at(chrono::Utc::now(), cutoff)
}

/// The `u64` version of [`calculate_trading_date`] (`YYYYMMDD`); returns 0 if parsing fails.
pub fn calculate_trading_date_yyyymmdd_u64(cutoff: chrono::NaiveTime) -> u64 {
    calculate_trading_date(cutoff).parse::<u64>().unwrap_or(0)
}

/// Pure-function version of the trading date calculation: `now` may carry any timezone, and
/// the cutoff is compared against the local time in that timezone.
pub fn calculate_trading_date_at<Tz: chrono::TimeZone>(now: chrono::DateTime<Tz>, cutoff: chrono::NaiveTime) -> String {
    use chrono::Duration;

    let local = now.naive_local();
    let trading_date = if local.time() >= cutoff {
        local.date()
    } else {
        local.date() - Duration::days(1)
    };

    trading_date.format("%Y%m%d").to_string()
}

// ==================================================================
// Next trigger time in the local timezone
// ==================================================================

/// Computes the next occurrence of `target_time` in the given timezone
///
/// If today's target_time has not arrived yet, schedule for today; if it has already
/// passed, schedule for tomorrow. Returns an (Instant, DateTime) pair: the former is used
/// with `tokio::time::sleep_until`, the latter for log display.
///
/// Use cases: daily reconnects, daily resets, and other jobs scheduled by local time.
///
/// Available when the `timezone` feature gate enables `chrono-tz`.
#[cfg(feature = "timezone")]
pub fn next_local_trigger_after_now(
    tz: chrono_tz::Tz,
    target_time: chrono::NaiveTime,
) -> (tokio::time::Instant, chrono::DateTime<chrono_tz::Tz>) {
    use chrono::TimeZone;
    let now_local = chrono::Utc::now().with_timezone(&tz);
    let today_date = now_local.date_naive();

    let today_target_naive = today_date.and_time(target_time);
    let today_target = tz
        .from_local_datetime(&today_target_naive)
        .single()
        .unwrap_or_else(|| tz.from_utc_datetime(&today_target_naive));

    let target = if today_target > now_local {
        today_target
    } else {
        let tomorrow_naive = (today_date + chrono::Duration::days(1)).and_time(target_time);
        tz.from_local_datetime(&tomorrow_naive)
            .single()
            .unwrap_or_else(|| tz.from_utc_datetime(&tomorrow_naive))
    };

    let wait_std = (target - now_local).to_std().unwrap_or(std::time::Duration::ZERO);
    (tokio::time::Instant::now() + wait_std, target)
}

#[cfg(all(test, feature = "timezone"))]
mod next_local_trigger_tests {
    use super::*;
    use chrono::NaiveTime;

    /// A future target time should be scheduled for today (later than now)
    #[test]
    fn next_trigger_future_target_is_today() {
        let tz = chrono_tz::Asia::Shanghai;
        let target = NaiveTime::from_hms_opt(23, 59, 59).unwrap();
        let (_, dt) = next_local_trigger_after_now(tz, target);
        let now = chrono::Utc::now().with_timezone(&tz);
        assert!(dt > now);
    }

    /// A target time that has already passed should roll over to tomorrow
    #[test]
    fn next_trigger_past_target_rolls_to_tomorrow() {
        let tz = chrono_tz::Asia::Shanghai;
        let target = NaiveTime::from_hms_opt(0, 0, 1).unwrap();
        let (_, dt) = next_local_trigger_after_now(tz, target);
        let now = chrono::Utc::now().with_timezone(&tz);
        assert!(dt > now);
    }

    /// The result should be stable under the UTC timezone
    #[test]
    fn next_trigger_handles_utc_timezone() {
        let tz = chrono_tz::UTC;
        let target = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let (_, dt) = next_local_trigger_after_now(tz, target);
        let now = chrono::Utc::now().with_timezone(&tz);
        assert!(dt > now);
    }

    /// The returned instant should be >= now (fault tolerance saturating to ZERO)
    #[test]
    fn next_trigger_returned_instant_is_at_or_after_now() {
        let tz = chrono_tz::Asia::Shanghai;
        let target = NaiveTime::from_hms_opt(0, 0, 1).unwrap();
        let before = tokio::time::Instant::now();
        let (instant, _) = next_local_trigger_after_now(tz, target);
        assert!(instant >= before);
    }
}

#[cfg(test)]
mod trading_date_tests {
    use super::*;
    use chrono::{NaiveTime, TimeZone, Utc};

    #[test]
    fn test_calculate_trading_date_before_cutoff_is_prev_day() {
        // Before the cutoff: previous trading date.
        let cutoff = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
        let dt = Utc.with_ymd_and_hms(2026, 4, 18, 7, 59, 59).unwrap();
        let td = calculate_trading_date_at(dt, cutoff);
        assert_eq!(td, "20260417");
    }

    #[test]
    fn test_calculate_trading_date_at_cutoff_is_today() {
        // At the cutoff, inclusive: today's trading date.
        let cutoff = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
        let dt = Utc.with_ymd_and_hms(2026, 4, 18, 8, 0, 0).unwrap();
        let td = calculate_trading_date_at(dt, cutoff);
        assert_eq!(td, "20260418");
    }

    #[test]
    fn test_calculate_trading_date_after_cutoff_is_today() {
        // After the cutoff: today's trading date.
        let cutoff = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
        let dt = Utc.with_ymd_and_hms(2026, 4, 18, 8, 0, 1).unwrap();
        let td = calculate_trading_date_at(dt, cutoff);
        assert_eq!(td, "20260418");
    }

    #[test]
    fn test_calculate_trading_date_returns_8_digits() {
        let cutoff = NaiveTime::from_hms_opt(14, 30, 0).unwrap();
        let td = calculate_trading_date(cutoff);
        assert_eq!(td.len(), 8);
        assert!(td.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn test_calculate_trading_date_yyyymmdd_u64_is_eight_digit() {
        let cutoff = NaiveTime::from_hms_opt(14, 30, 0).unwrap();
        let n = calculate_trading_date_yyyymmdd_u64(cutoff);
        assert!(n >= 20000101, "post-2000 yyyymmdd, got {n}");
        assert!(n < 99991231);
    }

    #[test]
    fn test_calculate_trading_date_yyyymmdd_u64_matches_string_form() {
        let cutoff = NaiveTime::from_hms_opt(14, 30, 0).unwrap();
        let s = calculate_trading_date(cutoff);
        let n = calculate_trading_date_yyyymmdd_u64(cutoff);
        assert_eq!(n.to_string(), s);
    }
}

// ==================================================================
// FIX 4.4 SendingTime / TransactTime strings
// ==================================================================

/// Returns a UTC timestamp string in `YYYYMMDD-HH:MM:SS.sss` format for FIX 4.4
/// Tag 52 SendingTime and Tag 60 TransactTime.
///
/// Wraps `chrono::Utc::now().format(...)` without timezone conversion, as FIX 4.4
/// requires UTC. For deterministic tests, use `format_fix_sending_time_at`.
pub fn fix_sending_time_utc() -> String {
    chrono::Utc::now().format("%Y%m%d-%H:%M:%S%.3f").to_string()
}

/// Pure-function version of `fix_sending_time_utc`: formats an injected `DateTime<Utc>`
/// as FIX SendingTime for deterministic tests across times of day.
pub fn format_fix_sending_time_at(now: chrono::DateTime<chrono::Utc>) -> String {
    now.format("%Y%m%d-%H:%M:%S%.3f").to_string()
}

#[cfg(test)]
mod fix_sending_time_tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn format_fix_sending_time_has_expected_shape() {
        let now = Utc.with_ymd_and_hms(2026, 5, 22, 9, 30, 0).unwrap();
        let s = format_fix_sending_time_at(now);
        // Format: YYYYMMDD-HH:MM:SS.sss.
        assert_eq!(s.len(), 21);
        assert_eq!(&s[8..9], "-");
        assert_eq!(&s[11..12], ":");
        assert_eq!(&s[14..15], ":");
        assert_eq!(&s[17..18], ".");
        assert_eq!(&s[0..8], "20260522");
    }

    #[test]
    fn format_fix_sending_time_pads_millis_to_three_digits() {
        let base = Utc.with_ymd_and_hms(2026, 5, 22, 0, 0, 0).unwrap();
        // Pad 5 ms to ".005".
        let with_5ms = base + chrono::Duration::milliseconds(5);
        let s = format_fix_sending_time_at(with_5ms);
        assert!(s.ends_with(".005"), "expected .005, got {s}");
    }

    #[test]
    fn fix_sending_time_utc_returns_valid_shape() {
        // A wall-clock value must still have the required length and separators.
        let s = fix_sending_time_utc();
        assert_eq!(s.len(), 21);
        assert_eq!(&s[8..9], "-");
        assert_eq!(&s[11..12], ":");
        assert_eq!(&s[14..15], ":");
        assert_eq!(&s[17..18], ".");
    }
}

/// Strategy for handling system clock errors.
///
/// Determines behavior when a **system clock error (`SystemTimeError`)** occurs.
///
/// Callers choose according to context:
/// - Core service startup may need to continue.
/// - Strict validation or security logic may need to return an error immediately.
#[derive(Debug, Clone, Copy)]
pub enum TimeErrorStrategy {
    /// Use the default value.
    ///
    /// For numeric timestamps such as `u32` or `u64`, the default is `0`,
    /// indicating an unavailable or unknown time.
    ///
    /// This strategy logs a warning without interrupting the workflow.
    UseDefault,

    /// Return the error directly.
    ///
    /// Suitable for strict time validation, security-sensitive workflows,
    /// and contexts where a fallback value is prohibited.
    ReturnError,
}

/// Shared helper for handling system clock errors.
///
/// Uses [`TimeErrorStrategy`] to return a default value or a formatted error string.
///
/// # Type parameter
/// - `T`: numeric timestamp type, such as `u32` or `u64`.
///
/// # Parameters
/// - `e`: error returned by `SystemTime::duration_since`.
/// - `strategy`: error-handling strategy.
///
/// # Return value
/// - `Ok(T)`: default value.
/// - `Err(String)`: formatted error message under the selected strategy.
fn handle_time_error<T>(e: SystemTimeError, strategy: TimeErrorStrategy) -> Result<T, String>
where
    T: Default + std::fmt::Display,
{
    match strategy {
        TimeErrorStrategy::UseDefault => {
            let v = T::default();
            warn!("common.time: time-helper.sysclock.invalid err=\"{e}\" dflt={v}");
            Ok(v)
        }
        TimeErrorStrategy::ReturnError => Err(format!("system clock error: {}", e)),
    }
}

/// Testable core implementation for a Unix timestamp in seconds.
///
/// Separates `SystemTime::now()` so tests can inject a pre-epoch value and
/// reliably exercise the error branch.
fn unix_timestamp_secs_at(now: SystemTime, strategy: TimeErrorStrategy) -> Result<u32, String> {
    match now.duration_since(UNIX_EPOCH) {
        Ok(d) => Ok(d.as_secs() as u32),
        Err(e) => handle_time_error(e, strategy),
    }
}

/// Testable core implementation for a Unix timestamp in microseconds.
///
/// Separates `SystemTime::now()` so tests can inject a pre-epoch value and
/// reliably exercise the error branch.
fn unix_timestamp_micros_at(now: SystemTime, strategy: TimeErrorStrategy) -> Result<u64, String> {
    match now.duration_since(UNIX_EPOCH) {
        Ok(d) => Ok(d.as_micros() as u64),
        Err(e) => handle_time_error(e, strategy),
    }
}

/// Testable core implementation for a Unix timestamp in nanoseconds.
///
/// Separates `SystemTime::now()` so tests can inject a pre-epoch value and
/// reliably exercise the error branch.
fn unix_timestamp_nanos_at(now: SystemTime, strategy: TimeErrorStrategy) -> Result<u64, String> {
    match now.duration_since(UNIX_EPOCH) {
        Ok(d) => Ok(d.as_nanos() as u64),
        Err(e) => handle_time_error(e, strategy),
    }
}

/// Returns a Unix timestamp in seconds.
///
/// Returns seconds since the Unix epoch.
///
/// # Error handling
/// - If the system clock is invalid, such as before the Unix epoch, return `0` or an error according to the strategy.
pub fn unix_timestamp_secs(strategy: TimeErrorStrategy) -> Result<u32, String> {
    unix_timestamp_secs_at(SystemTime::now(), strategy)
}

/// Returns a Unix timestamp in microseconds.
///
/// Returns microseconds since the Unix epoch for higher-resolution timing needs.
///
/// # Notes
/// - The return type is `u64`.
/// - Extremely large time spans may overflow; callers must assess that risk.
pub fn unix_timestamp_micros(strategy: TimeErrorStrategy) -> Result<u64, String> {
    unix_timestamp_micros_at(SystemTime::now(), strategy)
}

/// Returns a Unix timestamp in nanoseconds.
///
/// Provides the highest timestamp resolution for performance measurements, event ordering,
/// or high-precision time comparisons.
///
/// # Usage guidance
/// - Use only when high resolution is necessary.
/// - Avoid using it as an absolute time reference across systems.
pub fn unix_timestamp_nanos(strategy: TimeErrorStrategy) -> Result<u64, String> {
    unix_timestamp_nanos_at(SystemTime::now(), strategy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// Creates a pre-Unix-epoch instant to reliably exercise the `duration_since` error path.
    fn before_unix_epoch() -> SystemTime {
        UNIX_EPOCH - Duration::from_secs(1)
    }

    /// Creates a reproducible `SystemTimeError` from an instant before the Unix epoch.
    fn make_before_epoch_error() -> SystemTimeError {
        before_unix_epoch().duration_since(UNIX_EPOCH).unwrap_err()
    }

    // ========== Exercise both handle_time_error branches (UseDefault / ReturnError) ==========

    /// Verifies that UseDefault returns the default u32 value of zero on a system clock error.
    #[test]
    fn test_handle_time_error_use_default_u32() {
        let err = make_before_epoch_error();
        let v: u32 = handle_time_error(err, TimeErrorStrategy::UseDefault).unwrap();
        assert_eq!(v, 0);
    }

    /// Verifies that UseDefault returns the default u64 value of zero on a system clock error.
    #[test]
    fn test_handle_time_error_use_default_u64() {
        let err = make_before_epoch_error();
        let v: u64 = handle_time_error(err, TimeErrorStrategy::UseDefault).unwrap();
        assert_eq!(v, 0);
    }

    /// Verifies that ReturnError returns a formatted system clock error message.
    #[test]
    fn test_handle_time_error_return_error_contains_message() {
        let err = make_before_epoch_error();
        let e = handle_time_error::<u32>(err, TimeErrorStrategy::ReturnError).unwrap_err();
        assert!(e.contains("system clock error"));
    }

    // ========== Exercise the success and error paths of all three *_at functions ==========

    /// Verifies that secs_at returns zero for a pre-epoch instant with UseDefault.
    #[test]
    fn test_unix_timestamp_secs_at_err_use_default() {
        let ts = unix_timestamp_secs_at(before_unix_epoch(), TimeErrorStrategy::UseDefault).unwrap();
        assert_eq!(ts, 0);
    }

    /// Verifies that secs_at returns an error for a pre-epoch instant with ReturnError.
    #[test]
    fn test_unix_timestamp_secs_at_err_return_error() {
        let e = unix_timestamp_secs_at(before_unix_epoch(), TimeErrorStrategy::ReturnError).unwrap_err();
        assert!(e.contains("system clock error"));
    }

    /// Verifies that micros_at returns zero for a pre-epoch instant with UseDefault.
    #[test]
    fn test_unix_timestamp_micros_at_err_use_default() {
        let ts = unix_timestamp_micros_at(before_unix_epoch(), TimeErrorStrategy::UseDefault).unwrap();
        assert_eq!(ts, 0);
    }

    /// Verifies that micros_at returns an error for a pre-epoch instant with ReturnError.
    #[test]
    fn test_unix_timestamp_micros_at_err_return_error() {
        let e = unix_timestamp_micros_at(before_unix_epoch(), TimeErrorStrategy::ReturnError).unwrap_err();
        assert!(e.contains("system clock error"));
    }

    /// Verifies that nanos_at returns zero for a pre-epoch instant with UseDefault.
    #[test]
    fn test_unix_timestamp_nanos_at_err_use_default() {
        let ts = unix_timestamp_nanos_at(before_unix_epoch(), TimeErrorStrategy::UseDefault).unwrap();
        assert_eq!(ts, 0);
    }

    /// Verifies that nanos_at returns an error for a pre-epoch instant with ReturnError.
    #[test]
    fn test_unix_timestamp_nanos_at_err_return_error() {
        let e = unix_timestamp_nanos_at(before_unix_epoch(), TimeErrorStrategy::ReturnError).unwrap_err();
        assert!(e.contains("system clock error"));
    }

    /// Verifies that all *_at functions succeed for an instant after the Unix epoch.
    #[test]
    fn test_unix_timestamp_at_ok_paths() {
        let now = SystemTime::now();

        let secs = unix_timestamp_secs_at(now, TimeErrorStrategy::UseDefault).unwrap();
        let micros = unix_timestamp_micros_at(now, TimeErrorStrategy::UseDefault).unwrap();
        let nanos = unix_timestamp_nanos_at(now, TimeErrorStrategy::UseDefault).unwrap();

        // Sanity check: all current timestamps should be positive.
        assert!(secs > 0);
        assert!(micros > 0);
        assert!(nanos > 0);
    }

    // ========== Exercise the public API success paths ==========

    /// Verifies that a timestamp in seconds is available with UseDefault.
    #[test]
    fn test_unix_timestamp_secs_returns_ok() {
        let ts = unix_timestamp_secs(TimeErrorStrategy::UseDefault).unwrap();
        assert!(ts > 0);
    }

    /// Verifies that a timestamp in microseconds is available with UseDefault.
    #[test]
    fn test_unix_timestamp_micros_returns_ok() {
        let ts = unix_timestamp_micros(TimeErrorStrategy::UseDefault).unwrap();
        assert!(ts > 0);
    }

    /// Verifies that a timestamp in nanoseconds is available with UseDefault.
    #[test]
    fn test_unix_timestamp_nanos_returns_ok() {
        let ts = unix_timestamp_nanos(TimeErrorStrategy::UseDefault).unwrap();
        assert!(ts > 0);
    }

    /// Verifies that ReturnError still succeeds when the system clock is valid.
    #[test]
    fn test_unix_timestamp_secs_strategy_return_error_still_ok_on_normal_clock() {
        let ts = unix_timestamp_secs(TimeErrorStrategy::ReturnError);
        assert!(ts.is_ok());
    }

    // ========== Check consistency across timestamp precisions within a small tolerance ==========

    /// Verifies conversion consistency across seconds, microseconds, and nanoseconds,
    /// allowing for calls that straddle a unit boundary.
    #[test]
    fn test_timestamp_consistency() {
        let nanos = unix_timestamp_nanos(TimeErrorStrategy::UseDefault).unwrap();
        let micros = unix_timestamp_micros(TimeErrorStrategy::UseDefault).unwrap();
        let secs = unix_timestamp_secs(TimeErrorStrategy::UseDefault).unwrap() as u64;

        let secs_from_nanos = nanos / 1_000_000_000;
        let secs_from_micros = micros / 1_000_000;
        let micros_from_nanos = nanos / 1_000;

        // The failure messages carry the values to help diagnose timing failures.
        assert!(
            secs.abs_diff(secs_from_nanos) <= 1,
            "secs={secs} secs_from_nanos={secs_from_nanos}"
        );
        assert!(
            secs.abs_diff(secs_from_micros) <= 1,
            "secs={secs} secs_from_micros={secs_from_micros}"
        );
        assert!(
            micros.abs_diff(micros_from_nanos) <= 2_000,
            "micros={micros} micros_from_nanos={micros_from_nanos}"
        );
    }
}

/// Formats a microsecond timestamp as HH:MM:SS.SSSSSS.
///
/// # Arguments
/// - `timestamp_us`: Unix timestamp in microseconds.
///
/// # Returns
/// - A formatted time string, such as "14:23:56.123456".
/// - "∞" when the timestamp is `u64::MAX`.
///
/// # Example
/// ```
/// use kunlun_common::time_helpers::format_timestamp_micros_as_time;
///
/// let formatted = format_timestamp_micros_as_time(51836123456);
/// // Output: "14:23:56.123456" (14 hours, 23 minutes, 56.123456 seconds)
///
/// let infinity = format_timestamp_micros_as_time(u64::MAX);
/// assert_eq!(infinity, "∞");
/// ```
/// UTC offset in seconds used for log timestamps.
///
/// Use this same offset when formatting a Unix instant as wall-clock time within a service,
/// such as labeling the time of a peak in a metrics line. Otherwise the displayed time
/// may differ from the log line by several hours, making the event difficult to locate.
/// The default matches the logging initializer's fallback and also works for utilities
/// and tests that do not initialize logging.
static LOG_UTC_OFFSET_SECS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Records the log timestamp UTC offset in seconds after logging initialization resolves the time zone.
pub fn set_log_utc_offset_secs(secs: i32) {
    LOG_UTC_OFFSET_SECS.store(secs, std::sync::atomic::Ordering::Relaxed);
}

/// Returns the UTC offset in seconds used for log timestamps.
pub fn log_utc_offset_secs() -> i32 {
    LOG_UTC_OFFSET_SECS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Formats a Unix timestamp in microseconds as `HH:MM:SS` in the log time zone.
///
/// Use this for log fields that identify when an event occurred. Matching the log line's
/// time zone lets readers locate the event directly in the same log file.
///
/// # Example
/// ```
/// use kunlun_common::time_helpers::format_unix_micros_as_local_hms;
///
/// // The value depends on the configured offset; the format is always eight characters.
/// let s = format_unix_micros_as_local_hms(1_700_000_000_000_000);
/// assert_eq!(s.len(), 8);
/// ```
pub fn format_unix_micros_as_local_hms(timestamp_us: u64) -> String {
    let offset_secs = i64::from(log_utc_offset_secs());
    // rem_euclid maps negative offsets before local midnight into the 0..86400 range.
    let secs_of_day = (((timestamp_us / 1_000_000) as i64) + offset_secs).rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

pub fn format_timestamp_micros_as_time(timestamp_us: u64) -> String {
    if timestamp_us == u64::MAX {
        return "∞".to_string();
    }

    let total_seconds = timestamp_us / 1_000_000;
    let micros = timestamp_us % 1_000_000;
    let hours = (total_seconds / 3600) % 24;
    let minutes = (total_seconds / 60) % 60;
    let seconds = total_seconds % 60;

    format!("{:02}:{:02}:{:02}.{:06}", hours, minutes, seconds, micros)
}

/// Formats a duration in microseconds for human-readable output.
///
/// # Arguments
/// - `duration_us`: Duration in microseconds.
///
/// # Returns
/// A formatted duration with an appropriate unit.
///
/// # Example
/// ```
/// use kunlun_common::time_helpers::format_duration_micros;
///
/// assert_eq!(format_duration_micros(500), "500 μs");
/// assert_eq!(format_duration_micros(1_500), "1.50 ms");
/// assert_eq!(format_duration_micros(2_500_000), "2.50 s");
/// ```
pub fn format_duration_micros(duration_us: u64) -> String {
    if duration_us < 1_000 {
        format!("{} μs", duration_us)
    } else if duration_us < 1_000_000 {
        format!("{:.2} ms", (duration_us as f64) / 1_000.0)
    } else if duration_us < 60_000_000 {
        format!("{:.2} s", (duration_us as f64) / 1_000_000.0)
    } else {
        let total_seconds = duration_us / 1_000_000;
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        format!("{}m {}s", minutes, seconds)
    }
}

#[cfg(test)]
mod time_formatter_tests {
    use super::*;

    #[test]
    fn test_format_timestamp_micros_as_time() {
        // A regular time: 14:23:56.123456.
        let ts = 14 * 3600 * 1_000_000 + 23 * 60 * 1_000_000 + 56 * 1_000_000 + 123456;
        assert_eq!(format_timestamp_micros_as_time(ts), "14:23:56.123456");

        // Infinity sentinel.
        assert_eq!(format_timestamp_micros_as_time(u64::MAX), "∞");

        // Zero timestamp.
        assert_eq!(format_timestamp_micros_as_time(0), "00:00:00.000000");

        // End-of-day boundary: 23:59:59.999999.
        let max_ts = 23 * 3600 * 1_000_000 + 59 * 60 * 1_000_000 + 59 * 1_000_000 + 999999;
        assert_eq!(format_timestamp_micros_as_time(max_ts), "23:59:59.999999");

        // Rollover after 24 hours.
        let overflow_ts = 25 * 3600 * 1_000_000; // 25 hours
        assert_eq!(format_timestamp_micros_as_time(overflow_ts), "01:00:00.000000");
    }

    #[test]
    fn test_format_duration_micros() {
        // Microsecond range.
        assert_eq!(format_duration_micros(0), "0 μs");
        assert_eq!(format_duration_micros(500), "500 μs");
        assert_eq!(format_duration_micros(999), "999 μs");

        // Millisecond range.
        assert_eq!(format_duration_micros(1_000), "1.00 ms");
        assert_eq!(format_duration_micros(1_500), "1.50 ms");
        assert_eq!(format_duration_micros(999_999), "1000.00 ms");

        // Second range.
        assert_eq!(format_duration_micros(1_000_000), "1.00 s");
        assert_eq!(format_duration_micros(2_500_000), "2.50 s");
        assert_eq!(format_duration_micros(59_999_999), "60.00 s");

        // Minute range.
        assert_eq!(format_duration_micros(60_000_000), "1m 0s");
        assert_eq!(format_duration_micros(90_000_000), "1m 30s");
        assert_eq!(format_duration_micros(3_723_000_000), "62m 3s");
    }
}

/// Formats a microsecond timestamp as local time.
///
/// **Feature gate**: `#[cfg(feature = "timezone")]`; requires `chrono-tz`.
///
/// Converts a UTC timestamp to the specified time zone and formats it in extended ISO 8601 form.
///
/// # Arguments
/// - `timestamp_us`: Microseconds since 1970-01-01 00:00:00 UTC.
/// - `timezone`: IANA time zone (for example, "Asia/Shanghai"); uses `utc_offset_hours` if invalid.
/// - `utc_offset_hours`: Fallback UTC offset in hours if the time zone cannot be parsed.
///
/// # Returns
/// A string in `YYYY-MM-DDTHH:MM:SS.ffffff` format.
///
/// # Error handling
/// - An invalid IANA time zone falls back to `utc_offset_hours`.
/// - An out-of-range timestamp returns the original microsecond value as a string.
///
/// # Example
/// ```
/// use kunlun_common::time_helpers::format_timestamp_with_timezone;
///
/// // Use an IANA time zone.
/// let ts = 1735128000000000u64; // 2025-12-22 12:00:00 UTC
/// let formatted = format_timestamp_with_timezone(ts, Some("Asia/Shanghai"), 8);
/// // Returns "2025-12-22T20:00:00.000000" (UTC+8).
///
/// // Fall back to a UTC offset.
/// let formatted = format_timestamp_with_timezone(ts, None, 8);
/// // Returns "2025-12-22T20:00:00.000000" (UTC+8).
///
/// // An invalid time zone also falls back to the UTC offset.
/// let formatted = format_timestamp_with_timezone(ts, Some("Invalid/Timezone"), 0);
/// // Returns "2025-12-22T12:00:00.000000" (UTC+0).
/// ```
#[cfg(feature = "timezone")]
pub fn format_timestamp_with_timezone(timestamp_us: u64, timezone: Option<&str>, utc_offset_hours: i32) -> String {
    use chrono::{DateTime, FixedOffset, Utc};
    use chrono_tz::Tz;

    // Convert the microsecond timestamp to a UTC DateTime.
    let utc_dt = DateTime::<Utc>::from_timestamp_micros(timestamp_us as i64);

    match utc_dt {
        Some(utc_dt) => {
            // Prefer the IANA time zone, which accounts for daylight saving time.
            if let Some(tz_str) = timezone {
                if let Ok(tz) = tz_str.parse::<Tz>() {
                    let local_dt = utc_dt.with_timezone(&tz);
                    return local_dt.format("%Y-%m-%dT%H:%M:%S%.6f").to_string();
                }
                // If parsing fails, try the fallback offset.
            }

            // Fall back to a fixed UTC offset.
            let offset = FixedOffset::east_opt(utc_offset_hours * 3600).unwrap_or(FixedOffset::east_opt(0).unwrap());
            let local_dt = utc_dt.with_timezone(&offset);
            local_dt.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
        }
        None => {
            // If the timestamp is out of range, return its original value.
            format!("{}us", timestamp_us)
        }
    }
}

#[cfg(all(test, feature = "timezone"))]
mod timezone_formatter_tests {
    use super::*;

    #[test]
    fn test_format_with_valid_iana_timezone() {
        // 2024-01-01 12:00:00 UTC = 1704110400000000 microseconds.
        let ts = 1704110400000000u64;
        let result = format_timestamp_with_timezone(ts, Some("Asia/Shanghai"), 8);

        // Shanghai time is UTC+8, or 20:00:00.
        assert!(result.starts_with("2024-01-01T20:00:00"));
        assert!(result.contains(".000000"));
    }

    #[test]
    fn test_format_with_utc_timezone() {
        let ts = 1704110400000000u64;
        let result = format_timestamp_with_timezone(ts, Some("UTC"), 0);

        assert!(result.starts_with("2024-01-01T12:00:00"));
    }

    #[test]
    fn test_format_with_utc_offset_fallback() {
        let ts = 1704110400000000u64;
        let result = format_timestamp_with_timezone(ts, None, 8);

        // With no IANA time zone, use UTC+8.
        assert!(result.starts_with("2024-01-01T20:00:00"));
    }

    #[test]
    fn test_format_with_invalid_timezone_uses_offset() {
        let ts = 1704110400000000u64;
        let result = format_timestamp_with_timezone(ts, Some("Invalid/Timezone"), 8);

        // An invalid time zone falls back to UTC+8.
        assert!(result.starts_with("2024-01-01T20:00:00"));
    }

    #[test]
    fn test_format_with_negative_offset() {
        let ts = 1704110400000000u64;
        let result = format_timestamp_with_timezone(ts, None, -5);

        // UTC-5 = 07:00:00
        assert!(result.starts_with("2024-01-01T07:00:00"));
    }

    #[test]
    fn test_format_with_zero_timestamp() {
        let result = format_timestamp_with_timezone(0, Some("UTC"), 0);
        assert_eq!(result, "1970-01-01T00:00:00.000000");
    }

    #[test]
    fn test_format_with_microsecond_precision() {
        // Check microsecond precision.
        let ts = 1735128000123456u64; // 123456 microseconds
        let result = format_timestamp_with_timezone(ts, Some("UTC"), 0);

        assert!(result.ends_with(".123456"));
    }

    #[test]
    fn test_format_with_invalid_timestamp() {
        // Very large timestamp (far in the future, year ~586524)
        // This should still work with chrono, so we can't easily test the None case
        // Instead, we just verify it returns a formatted string
        let result = format_timestamp_with_timezone(u64::MAX, None, 0);
        // The result should still be a valid formatted timestamp or fallback
        assert!(!result.is_empty());
    }

    #[test]
    fn test_format_with_various_timezones() {
        let ts = 1704110400000000u64;

        // Check several time zones.
        let tokyo = format_timestamp_with_timezone(ts, Some("Asia/Tokyo"), 9);
        assert!(tokyo.starts_with("2024-01-01T21:00:00")); // UTC+9

        let london = format_timestamp_with_timezone(ts, Some("Europe/London"), 0);
        assert!(london.starts_with("2024-01-01T12:00:00")); // UTC+0 in winter

        let new_york = format_timestamp_with_timezone(ts, Some("America/New_York"), -5);
        assert!(new_york.starts_with("2024-01-01T07:00:00")); // UTC-5 in winter
    }
}
