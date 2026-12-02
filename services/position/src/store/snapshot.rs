//! Engine snapshot: `{data_dir}/{YYYYMMDD}/position.snapshot`.
//!
//! A snapshot is the complete engine state as JSON (ledger with every lot, the day's fills, the
//! drawdown windows of every track, account, fund, and the total, and the kept ended days with
//! their closes and price ranges, marks with the bars of the symbols' trading days, report dedup
//! keys, finished orders still kept, imported opening
//! files, last reply_seq, the last PnL version handed out, the export cursor, the FIX log read
//! offsets, the closes and revisions of the kept days, the last mark stamp sent per symbol, the
//! funding book: cash and answered transfers of kunlun-system's fund banks, the target book:
//! every key of a client target ever changed, with its version, active target, last event and
//! last expiry, and the drawdown basis) together with the number of records of the same
//! directory's WAL it already reflects. It is
//! written atomically (temporary file, `sync_all`, rename) through `cache_wal::snapshot`, at every
//! `[position] snapshot_interval_ms`, at every rollover, and at shutdown; only the shutdown
//! snapshot is marked `clean` (nothing happened after it).
//!
//! Recovery takes the newest readable snapshot, replays its WAL from that record on, then the
//! WAL of every later daily directory in order. A snapshot without drawdown state reads as no
//! window anywhere and its kept days without closes. At startup the drawdown backfill
//! ([`crate::engine::backfill`]) measures the windows of such a state from the end-of-day exports
//! while it still has a kept day without closes; otherwise every held track, account, fund, and
//! the total starts its window at the next close. A snapshot without the drawdown basis reads as
//! basis 0 (windows measured at the closes only), which the startup rebase
//! ([`crate::engine::rebase`]) measures again with the daily price ranges.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kunlun_common::account_id::FullAccount;
use kunlun_common::cache_wal::snapshot::{read_snapshot, write_snapshot};
use kunlun_common::market::Market;
use serde::{Deserialize, Serialize};

use super::dto::{EodDayDto, LedgerDto, MarkStampDto, MarksDto, OrderDto};
use crate::export::cursor::ExportCursorRec;
use crate::reconcile::fixlog::FileProgress;

/// Snapshot file name inside a daily directory.
pub const SNAPSHOT_FILE: &str = "position.snapshot";
/// Snapshot format version.
pub const SNAPSHOT_VERSION: u32 = 1;

/// Finished orders of one market and trading day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedDayDto {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: u32,
    /// Orders.
    pub orders: Vec<OrderDto>,
}

/// One report dedup key with its trading day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DedupDto {
    /// Trading day.
    pub day: u32,
    /// (49,56,34) key.
    pub key: u64,
}

/// Snapshot content.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// [`SNAPSHOT_VERSION`].
    pub version: u32,
    /// Trading day of the directory and of its WAL.
    pub wal_day: u32,
    /// WAL records of the directory already reflected.
    pub wal_records: u64,
    /// Time written.
    pub created_us: i64,
    /// Ledger.
    pub ledger: LedgerDto,
    /// Marks.
    pub marks: MarksDto,
    /// Report dedup keys.
    pub dedup: Vec<DedupDto>,
    /// Finished orders kept for queries.
    pub archive: Vec<ArchivedDayDto>,
    /// Content hashes of the opening files already imported.
    pub seeded: Vec<String>,
    /// Highest reply_seq seen.
    pub last_reply_seq: Option<u64>,
    /// Per account: the highest reply_seq of an FX fill booked.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fx_fill_seq: BTreeMap<FullAccount, u64>,
    /// Last version given to exported PnL figures; versions keep increasing across restarts.
    #[serde(default)]
    pub pnl_version: u64,
    /// What kunlun-data has acknowledged.
    #[serde(default)]
    pub export: ExportCursorRec,
    /// How far reply's FIX log files were read.
    #[serde(default)]
    pub reconcile: Vec<FileProgress>,
    /// Closes, previous closes, and end-of-day revisions of the kept days.
    #[serde(default)]
    pub eod_days: Vec<EodDayDto>,
    /// Time stamp of the last mark record sent per symbol.
    #[serde(default)]
    pub mark_stamps: Vec<MarkStampDto>,
    /// Cash and answered transfers of kunlun-system's fund banks.
    #[serde(default)]
    pub funding: crate::funding::FundingDto,
    /// The clients' trading targets: every key ever changed.
    #[serde(default)]
    pub targets: crate::targets::TargetsDto,
    /// What the drawdown windows are measured with ([`crate::engine::rebase`]): 0 the closes
    /// alone (a snapshot without the field), 1 the closes and the daily price ranges.
    #[serde(default)]
    pub drawdown_basis: u8,
    /// Written at shutdown: nothing was sent or booked after it.
    #[serde(default)]
    pub clean: bool,
}

/// Path of the snapshot in `dir`.
pub fn path(dir: &Path) -> PathBuf {
    dir.join(SNAPSHOT_FILE)
}

/// Write `snap` into `dir` atomically.
pub fn write(dir: &Path, snap: &Snapshot) -> Result<PathBuf, String> {
    let bytes = serde_json::to_vec(snap).map_err(|e| format!("cannot encode snapshot: {e}"))?;
    let p = path(dir);
    write_snapshot(&p, &bytes)?;
    Ok(p)
}

/// Read the snapshot of `dir`; `Ok(None)` when there is none.
pub fn read(dir: &Path) -> Result<Option<Snapshot>, String> {
    let p = path(dir);
    if !p.exists() {
        return Ok(None);
    }
    let bytes = read_snapshot(&p)?;
    let snap: Snapshot = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", p.display()))?;
    if snap.version != SNAPSHOT_VERSION {
        return Err(format!(
            "{}: unsupported snapshot version {}",
            p.display(),
            snap.version
        ));
    }
    Ok(Some(snap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_then_read() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()).unwrap(), None);
        let snap = Snapshot {
            version: SNAPSHOT_VERSION,
            wal_day: 20261030,
            wal_records: 12,
            created_us: 1,
            dedup: vec![DedupDto { day: 20261030, key: 9 }],
            seeded: vec!["abc".into()],
            last_reply_seq: Some(1000),
            fx_fill_seq: BTreeMap::from([("A0010000001".parse().unwrap(), (1 << 32) + 7)]),
            pnl_version: 1_793_334_000_000_001,
            ..Snapshot::default()
        };
        write(dir.path(), &snap).unwrap();
        assert_eq!(read(dir.path()).unwrap(), Some(snap.clone()));
        let old = Snapshot { version: 99, ..snap };
        write(dir.path(), &old).unwrap();
        assert!(read(dir.path()).unwrap_err().contains("version"));
        std::fs::write(path(dir.path()), b"{").unwrap();
        assert!(read(dir.path()).is_err());
        // A snapshot without the version and the cursor starts them from zero.
        let mut v = serde_json::to_value(Snapshot {
            version: SNAPSHOT_VERSION,
            pnl_version: 9,
            ..Snapshot::default()
        })
        .unwrap();
        v.as_object_mut().unwrap().remove("pnl_version");
        v.as_object_mut().unwrap().remove("export");
        v.as_object_mut().unwrap().remove("targets");
        write_snapshot(&path(dir.path()), &serde_json::to_vec(&v).unwrap()).unwrap();
        let back = read(dir.path()).unwrap().unwrap();
        assert_eq!((back.pnl_version, back.export), (0, ExportCursorRec::default()));
        assert_eq!(
            back.targets,
            crate::targets::TargetsDto::default(),
            "a snapshot without targets has none"
        );
        // A snapshot without the drawdown basis is at basis 0; the basis is written.
        assert_eq!(back.drawdown_basis, 0);
        let mut v = serde_json::to_value(Snapshot {
            version: SNAPSHOT_VERSION,
            drawdown_basis: 1,
            ..Snapshot::default()
        })
        .unwrap();
        assert_eq!(v["drawdown_basis"], 1);
        v.as_object_mut().unwrap().remove("drawdown_basis");
        write_snapshot(&path(dir.path()), &serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(read(dir.path()).unwrap().unwrap().drawdown_basis, 0);
    }
}
