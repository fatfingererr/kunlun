//! Small time and identifier utilities.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Datelike, NaiveDate};

/// Current unix time in microseconds.
pub fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// Current unix time in milliseconds.
pub fn now_ms() -> u64 {
    now_us() / 1_000
}

/// Converts a trading date into a `YYYYMMDD` integer (WAL epoch, per-day key of the dedup set).
pub fn date_key(d: NaiveDate) -> u32 {
    (d.year() as u32) * 10_000 + d.month() * 100 + d.day()
}

/// Converts a `YYYYMMDD` integer back into a date.
pub fn date_from_key(k: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt((k / 10_000) as i32, (k / 100) % 100, k % 100)
}

/// Identifier for this boot: a non-zero random u64, carried by the K4 `HelloAck` so dispatch can tell whether account has restarted.
pub fn new_boot_id() -> u64 {
    loop {
        let v: u64 = rand::random();
        if v != 0 {
            return v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_key_round_trip() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        assert_eq!(date_key(d), 20_260_105);
        assert_eq!(date_from_key(20_260_105), Some(d));
        assert_eq!(date_from_key(20_261_340), None);
    }

    #[test]
    fn boot_id_is_non_zero() {
        assert_ne!(new_boot_id(), 0);
    }
}
