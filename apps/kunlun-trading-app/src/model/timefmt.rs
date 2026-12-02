//! Fixed-format time display in a configured IANA time zone.
//!
//! Times are formatted with common's `format_timestamp_with_timezone` and the bundled zone
//! database; the local time zone of the machine is never consulted. The display format is
//! `YYYY-MM-DD HH:MM:SS.mmm` regardless of language, `YYYY/MM/DD HH:MM` where minutes suffice
//! (the time of the mark on the positions and plan tabs), or `HH:MM:SS` where the day is known (the
//! time the risk plan's day started). A screenshot's file name carries the time of the status bar
//! clock ([`shot_stamp`]).

use kunlun_common::time_helpers::format_timestamp_with_timezone;

/// Display time zone when none is configured.
pub const DEFAULT_TZ: &str = "Asia/Shanghai";

/// UTC offset of the status bar clock, in hours.
pub const CLOCK_UTC_OFFSET_HOURS: i32 = 8;

/// Whether `tz` names a zone of the bundled IANA database.
pub fn is_known_zone(tz: &str) -> bool {
    // An unknown zone makes the formatter fall back to the fixed offset argument, so two
    // different offsets give two different results; a known zone ignores the offset.
    !tz.trim().is_empty()
        && format_timestamp_with_timezone(0, Some(tz), 0) == format_timestamp_with_timezone(0, Some(tz), 1)
}

/// Current time in unix microseconds.
pub fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// `YYYY-MM-DDTHH:MM:SS.ffffff`, or `None` when `us` is out of range.
fn iso(us: u64, tz: &str) -> Option<String> {
    let s = format_timestamp_with_timezone(us, Some(tz), 0);
    let b = s.as_bytes();
    (b.len() >= 26 && b[4] == b'-' && b[10] == b'T' && b[19] == b'.').then_some(s)
}

/// `YYYY-MM-DD HH:MM:SS.mmm` in `tz`; `—` for 0 (no time).
pub fn date_time(us: u64, tz: &str) -> String {
    if us == 0 {
        return "—".to_string();
    }
    match iso(us, tz) {
        Some(s) => format!("{} {}", &s[..10], &s[11..23]),
        None => us.to_string(),
    }
}

/// `YYYY/MM/DD HH:MM` in `tz`; `—` for 0 (no time).
pub fn date_minute(us: u64, tz: &str) -> String {
    if us == 0 {
        return "—".to_string();
    }
    match iso(us, tz) {
        Some(s) => format!("{}/{}/{} {}", &s[0..4], &s[5..7], &s[8..10], &s[11..16]),
        None => us.to_string(),
    }
}

/// `HH:MM:SS` in `tz`; `—` for 0 (no time).
pub fn time_of_day(us: u64, tz: &str) -> String {
    if us == 0 {
        return "—".to_string();
    }
    match iso(us, tz) {
        Some(s) => s[11..19].to_string(),
        None => us.to_string(),
    }
}

/// `YYYYMMDD-HHMMSS` in `tz`, for file names.
pub fn file_stamp(us: u64, tz: &str) -> String {
    match iso(us, tz) {
        Some(s) => format!(
            "{}{}{}-{}{}{}",
            &s[0..4],
            &s[5..7],
            &s[8..10],
            &s[11..13],
            &s[14..16],
            &s[17..19]
        ),
        None => us.to_string(),
    }
}

/// `YYYY/MM/DD (weekday) HH:MM:SS` at UTC+8 for the status bar clock, the weekday named by
/// `weekdays` (Monday first); the offset itself is not shown.
pub fn clock(us: u64, weekdays: &[&str; 7]) -> String {
    let s = format_timestamp_with_timezone(us, None, CLOCK_UTC_OFFSET_HOURS);
    if s.len() < 19 {
        return s;
    }
    let days = (us / 1_000_000 + CLOCK_UTC_OFFSET_HOURS as u64 * 3_600) / 86_400;
    // 1970-01-01 was a Thursday, index 3 counting from Monday.
    let weekday = weekdays[((days + 3) % 7) as usize];
    format!("{}/{}/{} ({weekday}) {}", &s[0..4], &s[5..7], &s[8..10], &s[11..19])
}

/// `YYYYMMDD_HHMMSS` at UTC+8, the time the status bar clock shows, for a screenshot's file name.
pub fn shot_stamp(us: u64) -> String {
    let s = format_timestamp_with_timezone(us, None, CLOCK_UTC_OFFSET_HOURS);
    if s.len() < 19 {
        return us.to_string();
    }
    format!(
        "{}{}{}_{}{}{}",
        &s[0..4],
        &s[5..7],
        &s[8..10],
        &s[11..13],
        &s[14..16],
        &s[17..19]
    )
}

/// `YYYY-MM-DDTHH:MM:SS.ffffff` in `tz` (the log file timestamp format).
pub fn log_stamp(us: u64, tz: &str) -> String {
    iso(us, tz).unwrap_or_else(|| us.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-10-29 12:00:00.123456 UTC
    const TS: u64 = 1_793_275_200_123_456;

    #[test]
    fn formats_in_the_configured_zone_only() {
        assert_eq!(date_time(TS, "UTC"), "2026-10-29 12:00:00.123");
        assert_eq!(date_time(TS, "Asia/Shanghai"), "2026-10-29 20:00:00.123");
        assert_eq!(file_stamp(TS, "Asia/Shanghai"), "20261029-200000");
        let zh = ["一", "二", "三", "四", "五", "六", "日"];
        let en = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        assert_eq!(clock(TS, &zh), "2026/10/29 (四) 20:00:00");
        assert_eq!(clock(TS, &en), "2026/10/29 (Thu) 20:00:00");
        // 16:00 UTC is already the next day, a Friday, at UTC+8.
        assert_eq!(clock(TS + 4 * 3_600_000_000, &en), "2026/10/30 (Fri) 00:00:00");
        assert_eq!(log_stamp(TS, "UTC"), "2026-10-29T12:00:00.123456");
        assert_eq!(date_time(0, "UTC"), "—");
        assert_eq!(
            (date_minute(TS, "Asia/Shanghai"), date_minute(TS, "UTC")),
            ("2026/10/29 20:00".to_string(), "2026/10/29 12:00".to_string())
        );
        assert_eq!(date_minute(0, "UTC"), "—");
        assert_eq!(
            (
                time_of_day(TS, "Asia/Shanghai"),
                time_of_day(TS, "UTC"),
                time_of_day(0, "UTC")
            ),
            ("20:00:00".to_string(), "12:00:00".to_string(), "—".to_string())
        );
        // A screenshot is named after the status bar clock, which ignores the configured zone.
        assert_eq!(shot_stamp(TS), "20261029_200000");
        assert_eq!(
            shot_stamp(TS + 4 * 3_600_000_000),
            "20261030_000000",
            "past midnight at UTC+8"
        );
    }

    #[test]
    fn recognises_zone_names() {
        assert!(is_known_zone("Asia/Shanghai"));
        assert!(is_known_zone("UTC"));
        assert!(is_known_zone("America/New_York"));
        assert!(!is_known_zone("Mars/Olympus"));
        assert!(!is_known_zone(""));
    }
}
