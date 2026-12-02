//! Local persistence: the computation's source of truth.
//!
//! ```text
//! {data_dir}/
//! ├── {YYYYMMDD}/              trading day of [position] wal_day_market
//! │   ├── position.wal         records applied since the directory was opened (wal)
//! │   └── position.snapshot    complete state + WAL records already reflected (snapshot)
//! ├── eod/{market}/{YYYYMMDD}.jsonl, .summary.json   end-of-day export (eod)
//! └── dead_letter/{UTC YYYYMMDD}.jsonl               inputs that could not be booked (dead_letter)
//! ```
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`wal`] | WAL records, append handle, file replay |
//! | [`snapshot`] | Snapshot content, atomic write, read |
//! | [`dto`] | JSON forms of fills, lots, orders, books, marks shared by WAL and snapshot |
//! | [`eod`] | End-of-day export per market and trading day |
//! | [`dead_letter`] | Dead-letter records |
//!
//! A new daily directory starts with a snapshot of the state after the rollover that opened it,
//! so the newest directory with a snapshot plus the WALs of the directories after it are always
//! enough to rebuild the state; older directories beyond `[position] keep_wal_days` are removed,
//! except those whose fills kunlun-data has not acknowledged yet (the WALs are the outbox of the
//! fill export, see [`crate::export`]). Removal runs when the WAL moves to a new directory, when
//! the acknowledged fill cursor reaches a later directory, and after recovery. The kept ended
//! days for late fills, the FIX log read offsets, and the end-of-day cursor are part of the state
//! and are trimmed with it; end-of-day files and dead letters are never removed.

pub mod dead_letter;
pub mod dto;
pub mod eod;
pub mod snapshot;
pub mod wal;

use std::fs;
use std::path::{Path, PathBuf};

/// Daily directory of `day` under `data_dir`.
pub fn day_dir(data_dir: &Path, day: u32) -> PathBuf {
    data_dir.join(format!("{day:08}"))
}

/// Trading days of the daily directories under `data_dir`, ascending. Only directories named
/// with eight digits count.
pub fn day_dirs(data_dir: &Path) -> Vec<u32> {
    let Ok(entries) = fs::read_dir(data_dir) else {
        return Vec::new();
    };
    let mut days: Vec<u32> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            (name.len() == 8 && name.bytes().all(|b| b.is_ascii_digit()))
                .then(|| name.parse().ok())
                .flatten()
        })
        .collect();
    days.sort_unstable();
    days
}

/// Which daily directories must stay for the fill export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFloor {
    /// No export: only `keep` decides.
    None,
    /// Nothing acknowledged yet: every directory stays.
    KeepAll,
    /// Directories of this trading day and later stay.
    From(u32),
}

/// Remove the daily directories before `newest` beyond the `keep` most recent (the newest
/// included) that `floor` does not hold back; returns the days removed.
pub fn prune_day_dirs(data_dir: &Path, newest: u32, keep: usize, floor: ExportFloor) -> Result<Vec<u32>, String> {
    let days: Vec<u32> = day_dirs(data_dir).into_iter().filter(|d| *d <= newest).collect();
    let excess = days.len().saturating_sub(keep.max(1));
    let mut removed = Vec::new();
    let held = |day: u32| match floor {
        ExportFloor::None => false,
        ExportFloor::KeepAll => true,
        ExportFloor::From(f) => day >= f,
    };
    for day in days.into_iter().take(excess).filter(|d| !held(*d)) {
        let dir = day_dir(data_dir, day);
        fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        removed.push(day);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_dirs_are_listed_and_pruned() {
        let dir = tempfile::tempdir().unwrap();
        assert!(day_dirs(dir.path()).is_empty());
        for d in [20261029u32, 20261027, 20261030, 20261028] {
            fs::create_dir_all(day_dir(dir.path(), d)).unwrap();
        }
        fs::create_dir_all(dir.path().join("eod")).unwrap();
        fs::create_dir_all(dir.path().join("2026103")).unwrap();
        fs::write(dir.path().join("20261031"), b"file").unwrap();
        assert_eq!(day_dirs(dir.path()), vec![20261027, 20261028, 20261029, 20261030]);
        assert_eq!(
            prune_day_dirs(dir.path(), 20261029, 2, ExportFloor::None).unwrap(),
            vec![20261027]
        );
        assert_eq!(
            day_dirs(dir.path()),
            vec![20261028, 20261029, 20261030],
            "directories after the newest one are kept"
        );
        assert!(dir.path().join("eod").is_dir());
        assert!(prune_day_dirs(dir.path(), 20261030, 3, ExportFloor::None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn directories_with_unacknowledged_fills_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for d in [20261026u32, 20261027, 20261028, 20261029, 20261030] {
            fs::create_dir_all(day_dir(dir.path(), d)).unwrap();
        }
        // Nothing acknowledged yet: everything stays, whatever keep says.
        assert!(prune_day_dirs(dir.path(), 20261030, 1, ExportFloor::KeepAll)
            .unwrap()
            .is_empty());
        // The cursor is in 20261028: that directory and the later ones stay.
        assert_eq!(
            prune_day_dirs(dir.path(), 20261030, 1, ExportFloor::From(20261028)).unwrap(),
            vec![20261026, 20261027]
        );
        assert_eq!(day_dirs(dir.path()), vec![20261028, 20261029, 20261030]);
        // Once the cursor moves on, keep_wal_days decides again.
        assert_eq!(
            prune_day_dirs(dir.path(), 20261030, 2, ExportFloor::From(20261030)).unwrap(),
            vec![20261028]
        );
    }
}
