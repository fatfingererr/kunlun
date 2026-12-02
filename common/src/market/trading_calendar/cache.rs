//! The trading calendar a consumer of kunlun-quote keeps on disk, and its merge with the holiday
//! file.
//!
//! A consumer stores every snapshot it applies in a directory of its own (`{data_dir}/calendar/`):
//!
//! | File | Contents |
//! |---|---|
//! | [`SNAPSHOT_FILE`] (`cna.json`) | The [`CalendarSnapshot`] as JSON; read back at the next start |
//! | [`GENERATED_FILE`] (`cna_holidays.generated.txt`) | The same dates in the holiday file format ([`CalendarSnapshot::generated_text`]), for people to read or copy |
//!
//! Each file is written to a temporary file next to it, synced, and renamed over it, so a reader
//! never sees half a file. kunlun-quote writes the same two files from its own calendar.
//!
//! # Which calendar a consumer uses
//!
//! | Situation | Calendar | [`CalendarOrigin`] |
//! |---|---|---|
//! | kunlun-quote sent a snapshot | that snapshot merged with the holiday file | `quote` |
//! | no answer yet, the cache holds a valid snapshot | the cached snapshot merged with the holiday file | `cache` |
//! | neither | the holiday file alone | `file` |
//!
//! The cache only bridges the time before kunlun-quote answers: once a snapshot arrives from
//! kunlun-quote it is used whatever its version. A cache file that cannot be read or fails
//! [`CalendarSnapshot::validate`] counts as no cache.
//!
//! [`merge_with_fallback`]: the snapshot decides every year it covers (`years`); the holiday file
//! supplies the dates of the other years. The provisional days of the snapshot are holidays too.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use chrono::Datelike;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::CalendarSnapshot;
use crate::market::calendar::HolidayCalendar;
use crate::market::Market;

/// File name of the cached snapshot.
pub const SNAPSHOT_FILE: &str = "cna.json";
/// File name of the cached snapshot in the holiday file format.
pub const GENERATED_FILE: &str = "cna_holidays.generated.txt";
/// Origin named in the header of [`GENERATED_FILE`].
pub const GENERATED_ORIGIN: &str = "kunlun-quote";

/// Where the calendar a consumer uses came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarOrigin {
    /// A snapshot sent by kunlun-quote
    Quote,
    /// The snapshot cached on disk
    Cache,
    /// The holiday file alone
    File,
}

impl CalendarOrigin {
    /// Literal for logs and status views: `quote`, `cache`, `file`.
    pub const fn as_str(self) -> &'static str {
        match self {
            CalendarOrigin::Quote => "quote",
            CalendarOrigin::Cache => "cache",
            CalendarOrigin::File => "file",
        }
    }
}

impl std::fmt::Display for CalendarOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The snapshot files of one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarCache {
    dir: PathBuf,
}

impl CalendarCache {
    /// The cache in `dir` (created on the first [`CalendarCache::store`]).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of [`SNAPSHOT_FILE`].
    pub fn snapshot_path(&self) -> PathBuf {
        self.dir.join(SNAPSHOT_FILE)
    }

    /// Path of [`GENERATED_FILE`].
    pub fn generated_path(&self) -> PathBuf {
        self.dir.join(GENERATED_FILE)
    }

    /// The cached snapshot: `Ok(None)` when there is none, `Err` when the file cannot be read, is
    /// not a snapshot, or fails [`CalendarSnapshot::validate`].
    pub fn read(&self) -> Result<Option<CalendarSnapshot>, String> {
        let path = self.snapshot_path();
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(e) => {
                return Err(format!("cannot read {}: {e}", path.display()));
            }
        };
        let snapshot: CalendarSnapshot = serde_json::from_slice(&bytes)
            .map_err(|e| format!("{} is not a calendar snapshot: {e}", path.display()))?;
        snapshot
            .validate()
            .map_err(|e| format!("{} is not a valid calendar snapshot: {e}", path.display()))?;
        Ok(Some(snapshot))
    }

    /// The cached snapshot, or `None` when there is none or it cannot be used (logged as a
    /// warning).
    pub fn load(&self) -> Option<CalendarSnapshot> {
        match self.read() {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "calendar.cache: load.invalid dir=\"{}\" err=\"{}\" hint=\"treated as no cache\"",
                    self.dir.display(),
                    e.replace('"', "'")
                );
                None
            }
        }
    }

    /// Writes `snapshot` to [`SNAPSHOT_FILE`] and [`GENERATED_FILE`], creating the directory when
    /// it is missing; each file is replaced as a whole.
    pub fn store(&self, snapshot: &CalendarSnapshot) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut json = serde_json::to_vec_pretty(snapshot).map_err(std::io::Error::other)?;
        json.push(b'\n');
        write_replacing(&self.snapshot_path(), &json)?;
        write_replacing(
            &self.generated_path(),
            snapshot.generated_text(GENERATED_ORIGIN).as_bytes(),
        )
    }
}

/// Writes `body` to a temporary file next to `path`, syncs it, and renames it over `path`.
fn write_replacing(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(body)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// The calendar a consumer checks trading days against: the A-share holidays and provisional
/// days of `snapshot`, plus the A-share dates of `fallback` in years the snapshot does not cover,
/// plus every date `fallback` holds for other markets. Without a snapshot, `fallback` itself.
pub fn merge_with_fallback(snapshot: Option<&CalendarSnapshot>, fallback: &HolidayCalendar) -> HolidayCalendar {
    let Some(snapshot) = snapshot else {
        return fallback.clone();
    };
    let mut cal = snapshot.to_holiday_calendar();
    for market in Market::ALL {
        for date in fallback.dates(market) {
            if market != Market::CnA || !snapshot.covers(date.year()) {
                cal.add_holiday(market, date);
            }
        }
    }
    cal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::trading_calendar::sha256_of;
    use crate::market::TradingCalendar;
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn snapshot(version: u64, holidays: Vec<NaiveDate>, provisional: Vec<NaiveDate>) -> CalendarSnapshot {
        CalendarSnapshot {
            market: "cna".into(),
            version,
            sha256: sha256_of(&holidays, &provisional),
            years: vec![2025, 2026],
            holidays,
            provisional,
            overrides: vec![],
            as_of_us: 1_793_930_112_000_000,
        }
    }

    #[test]
    fn stored_snapshots_read_back_and_replace_the_previous_one() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = CalendarCache::new(tmp.path().join("data").join("calendar"));
        assert_eq!(cache.load(), None, "no file yet");
        assert_eq!(cache.read(), Ok(None));
        let first = snapshot(3, vec![d(2025, 1, 1), d(2026, 10, 7)], vec![d(2027, 1, 1)]);
        cache.store(&first).unwrap();
        assert_eq!(cache.load(), Some(first.clone()));
        let text = std::fs::read_to_string(cache.generated_path()).unwrap();
        assert!(
            text.contains("origin: kunlun-quote") && text.contains("version: 3"),
            "{text}"
        );
        let mut from_text = HolidayCalendar::new();
        assert_eq!(from_text.parse_into(Market::CnA, &text).unwrap(), 3);
        assert_eq!(
            from_text.dates(Market::CnA),
            first.to_holiday_calendar().dates(Market::CnA)
        );
        let second = snapshot(4, vec![d(2025, 1, 1)], vec![]);
        cache.store(&second).unwrap();
        assert_eq!(cache.load(), Some(second));
        let names: Vec<String> = std::fs::read_dir(cache.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "no temporary file is left behind: {names:?}");
        assert_eq!(cache.snapshot_path(), cache.dir().join("cna.json"));
    }

    #[test]
    fn unusable_cache_files_count_as_no_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = CalendarCache::new(tmp.path());
        std::fs::write(cache.snapshot_path(), b"{ not json").unwrap();
        assert!(cache.read().unwrap_err().contains("is not a calendar snapshot"));
        assert_eq!(cache.load(), None);
        // A snapshot edited by hand: the dates no longer match its sha256.
        let mut edited = snapshot(3, vec![d(2026, 10, 7)], vec![]);
        edited.holidays.push(d(2026, 10, 8));
        std::fs::write(cache.snapshot_path(), serde_json::to_vec(&edited).unwrap()).unwrap();
        assert!(cache.read().unwrap_err().contains("is not a valid calendar snapshot"));
        assert_eq!(cache.load(), None);
        // A directory where the file should be cannot be read.
        let blocked = CalendarCache::new(tmp.path().join("blocked"));
        std::fs::create_dir_all(blocked.snapshot_path()).unwrap();
        assert!(blocked.read().is_err());
        assert_eq!(blocked.load(), None);
    }

    #[test]
    fn the_snapshot_decides_its_years_and_the_holiday_file_the_others() {
        let snap = snapshot(
            3,
            vec![d(2025, 1, 1), d(2026, 1, 1), d(2026, 10, 7)],
            vec![d(2027, 1, 1)],
        );
        let mut fallback = HolidayCalendar::new();
        fallback.add_holiday(Market::CnA, d(2026, 1, 1));
        fallback.add_holiday(Market::CnA, d(2026, 10, 8));
        fallback.add_holiday(Market::CnA, d(2027, 2, 8));
        fallback.add_holiday(Market::Fx, d(2026, 12, 25));
        let merged = merge_with_fallback(Some(&snap), &fallback);
        assert_eq!(
            merged.dates(Market::CnA),
            vec![
                d(2025, 1, 1),
                d(2026, 1, 1),
                d(2026, 10, 7),
                d(2027, 1, 1),
                d(2027, 2, 8)
            ],
            "2026 comes from the snapshot alone; 2027 from the holiday file plus the provisional day"
        );
        assert!(merged.is_trading_day(Market::CnA, d(2026, 10, 8)));
        assert!(!merged.is_trading_day(Market::CnA, d(2027, 1, 1)));
        assert_eq!(
            merged.dates(Market::Fx),
            vec![d(2026, 12, 25)],
            "other markets keep the holiday file"
        );
        // Without a snapshot the holiday file is used as it is.
        let alone = merge_with_fallback(None, &fallback);
        assert_eq!(alone.dates(Market::CnA), fallback.dates(Market::CnA));
        assert_eq!(alone.dates(Market::Fx), fallback.dates(Market::Fx));
        // Without a holiday file the snapshot is used as it is.
        let only = merge_with_fallback(Some(&snap), &HolidayCalendar::new());
        assert_eq!(only.dates(Market::CnA), snap.to_holiday_calendar().dates(Market::CnA));
    }

    #[test]
    fn origin_literals() {
        for (o, s) in [
            (CalendarOrigin::Quote, "quote"),
            (CalendarOrigin::Cache, "cache"),
            (CalendarOrigin::File, "file"),
        ] {
            assert_eq!(o.as_str(), s);
            assert_eq!(o.to_string(), s);
            assert_eq!(serde_json::to_string(&o).unwrap(), format!("\"{s}\""));
        }
    }
}
