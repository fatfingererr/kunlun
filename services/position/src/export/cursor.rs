//! Export cursors and the WAL reader behind the fill export.
//!
//! Fills and their FIFO matches are not kept in memory for the export: the daily WALs are the
//! durable outbox. The exporter reads `FillRec` records from a position ([`WalPos`]: trading day of
//! the daily directory and byte offset in its `position.wal`) onwards with ordinary file reads,
//! so it never maps a file the engine may grow. The cursor that kunlun-data has acknowledged is
//! written into the WAL itself (record `0x0A`, [`ExportCursorRec`]) and into every snapshot, so a
//! restart resumes there; everything after it is sent again, which kunlun-data skips as
//! duplicates.
//!
//! Recalculation records (`0x09`, a track's day rebuilt in ExecID order) are read the same way:
//! their matches go out with their FIFO revision, like the matches of the fill records; so do the
//! matches of transfer records (`0x0B`) of a recall of shares at a cost basis. So are target
//! records (`0x0C`, every change of a client's trading target, the expiries at the rollover and
//! the revisions of their day totals included): each becomes one target event, in WAL order with
//! the fills, under the same cursor.
//!
//! The end-of-day exports have their own cursor in the same record: per market and trading day,
//! the newest revision of the day's export kunlun-data acknowledged completely, for the newest
//! [`EOD_CURSOR_DAYS`] days of each market. An export is due when it is a newer revision of a day
//! in the cursor, or of a day after every day in the cursor; days older than the cursor's oldest
//! day were acknowledged (corrections only reach back the few days kept for late fills).
//!
//! Reading moves on to the next daily directory only after the current file was read to its end
//! once more *after* the next directory was seen: the engine opens a new directory only after the
//! last record of the old one, so nothing appended to the old file can be missed.

use std::path::{Path, PathBuf};

use kunlun_common::cache_wal;
use kunlun_common::market::Market;
use kunlun_common::position::{FillRecord, MatchRecord, TargetEventRecord};
use serde::{Deserialize, Serialize};

use super::batch::{fill_records, recalc_records, target_event_record, transfer_records};
use crate::store::wal::{kind, FillRec, RecalcRec, TargetRec, TransferRec, WAL_FILE, WAL_MAGIC};
use crate::store::{day_dir, day_dirs};

/// A position in the daily WALs: the trading day of the directory and a byte offset in its file
/// (0 is the start, before the header).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WalPos {
    /// Trading day of the daily directory (`YYYYMMDD`).
    pub day: u32,
    /// Byte offset of the next record in that directory's WAL.
    pub offset: u64,
}

impl WalPos {
    /// Start of the WAL of `day`.
    pub const fn start(day: u32) -> Self {
        Self { day, offset: 0 }
    }
}

/// Trading days per market the end-of-day cursor keeps.
pub const EOD_CURSOR_DAYS: usize = 32;

/// The newest acknowledged revision of the end-of-day export of one market and day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EodCursor {
    /// Market.
    pub market: Market,
    /// Trading day whose export was acknowledged completely.
    pub day: u32,
    /// Newest revision acknowledged.
    #[serde(default)]
    pub revision: u32,
}

/// WAL record `0x0A` and snapshot field: what kunlun-data has acknowledged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportCursorRec {
    /// Every fill before this position is stored; `None` before the first acknowledgment.
    pub fills: Option<WalPos>,
    /// End-of-day exports acknowledged, per market and trading day.
    #[serde(default)]
    pub eod: Vec<EodCursor>,
}

impl ExportCursorRec {
    /// Newest trading day of `market` with an acknowledged end-of-day export.
    pub fn eod_day(&self, market: Market) -> Option<u32> {
        self.eod.iter().filter(|c| c.market == market).map(|c| c.day).max()
    }

    /// Newest acknowledged revision of the export of `market` and `day`.
    pub fn eod_revision(&self, market: Market, day: u32) -> Option<u32> {
        self.eod
            .iter()
            .find(|c| c.market == market && c.day == day)
            .map(|c| c.revision)
    }

    /// Record that revision `revision` of the export of `market` and `day` is acknowledged.
    pub fn set_eod(&mut self, market: Market, day: u32, revision: u32) {
        match self.eod.iter_mut().find(|c| c.market == market && c.day == day) {
            Some(c) => c.revision = c.revision.max(revision),
            None => {
                self.eod.push(EodCursor { market, day, revision });
                self.eod.sort_by_key(|c| (c.market, c.day));
            }
        }
        while self.eod.iter().filter(|c| c.market == market).count() > EOD_CURSOR_DAYS {
            if let Some(i) = self.eod.iter().position(|c| c.market == market) {
                self.eod.remove(i);
            }
        }
    }

    /// Whether revision `revision` of the export of `market` and `day` is still to be sent.
    pub fn eod_pending(&self, market: Market, day: u32, revision: u32) -> bool {
        match self.eod_revision(market, day) {
            Some(acked) => revision > acked,
            None => self.eod_day(market).is_none_or(|newest| day > newest),
        }
    }

    /// Oldest trading day whose daily directory still holds fills that are not acknowledged:
    /// `None` keeps every directory (nothing acknowledged yet).
    pub fn wal_floor(&self) -> Option<u32> {
        self.fills.map(|p| p.day)
    }
}

/// Fills, matches, and target events read from the WAL, up to `end`.
#[derive(Debug, Default)]
pub struct FillChunk {
    /// One record per fill.
    pub fills: Vec<FillRecord>,
    /// The FIFO matches of those fills.
    pub matches: Vec<MatchRecord>,
    /// One record per target change.
    pub target_events: Vec<TargetEventRecord>,
    /// Encoded size of the records, approximately.
    pub bytes: usize,
    /// Position right after the last WAL record taken.
    pub end: WalPos,
}

impl FillChunk {
    /// Number of records (fills, matches, and target events).
    pub fn rows(&self) -> usize {
        self.fills.len() + self.matches.len() + self.target_events.len()
    }

    /// Records whose acknowledgment makes the engine write the cursor: fills and target events.
    pub fn cursor_records(&self) -> u64 {
        (self.fills.len() + self.target_events.len()) as u64
    }
}

/// Records read from the WAL per file read.
const READ_RECORDS: usize = 512;

/// Reader of the fills and target changes of the daily WALs, from a position onwards.
#[derive(Debug)]
pub struct FillReader {
    data_dir: PathBuf,
    pos: WalPos,
}

impl FillReader {
    /// Reader at `pos`.
    pub fn new(data_dir: &Path, pos: WalPos) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            pos,
        }
    }

    /// Where reading starts for `cursor`: the cursor itself, or the start of the oldest daily
    /// directory (or of `current_day` when there is none) when nothing was acknowledged yet.
    pub fn start_of(data_dir: &Path, cursor: Option<WalPos>, current_day: u32) -> WalPos {
        cursor.unwrap_or_else(|| WalPos::start(day_dirs(data_dir).first().copied().unwrap_or(current_day)))
    }

    /// Current position.
    pub fn position(&self) -> WalPos {
        self.pos
    }

    /// Records from the current position until `max_rows` records or about `max_bytes` encoded
    /// bytes (the records of one WAL record are never split, so the first one is always taken),
    /// and the position after them; `None` when no new WAL record was found. A chunk may hold no
    /// records at all when the WAL records it covers are neither fills, recalculations, recalls
    /// at a cost basis, nor target changes.
    pub fn next_chunk(&mut self, max_rows: usize, max_bytes: usize) -> Result<Option<FillChunk>, String> {
        loop {
            // Looked up before reading: a later directory exists only once the current file is
            // complete, so this read sees every record of it.
            let later = day_dirs(&self.data_dir).into_iter().find(|d| *d > self.pos.day);
            let path = day_dir(&self.data_dir, self.pos.day).join(WAL_FILE);
            let read = cache_wal::read_from(
                &path,
                WAL_MAGIC,
                Some(u64::from(self.pos.day)),
                self.pos.offset,
                READ_RECORDS,
            )?;
            if read.records.is_empty() {
                match later {
                    Some(next) => {
                        self.pos = WalPos::start(next);
                        continue;
                    }
                    None => {
                        return Ok(None);
                    }
                }
            }
            let mut chunk = FillChunk {
                end: self.pos,
                ..FillChunk::default()
            };
            for r in read.records {
                let bad = |e: serde_json::Error| format!("{} at {}: {e}", path.display(), r.end);
                let (fill, matches, target) = match r.record.cache_id {
                    kind::FILL => {
                        let rec: FillRec = serde_json::from_slice(&r.record.payload).map_err(bad)?;
                        let applied_us = i64::try_from(r.record.ts_us).unwrap_or(i64::MAX);
                        let (fill, matches) = fill_records(&rec, applied_us)?;
                        (Some(fill), matches, None)
                    }
                    kind::RECALC => {
                        let rec: RecalcRec = serde_json::from_slice(&r.record.payload).map_err(bad)?;
                        (None, recalc_records(&rec), None)
                    }
                    kind::TRANSFER => {
                        let rec: TransferRec = serde_json::from_slice(&r.record.payload).map_err(bad)?;
                        (None, transfer_records(&rec), None)
                    }
                    kind::TARGET => {
                        let rec: TargetRec = serde_json::from_slice(&r.record.payload).map_err(bad)?;
                        (None, Vec::new(), Some(target_event_record(&rec)))
                    }
                    _ => (None, Vec::new(), None),
                };
                let rows = usize::from(fill.is_some()) + matches.len() + usize::from(target.is_some());
                if rows > 0 {
                    let bytes = fill.as_ref().map_or(0, encoded_len)
                        + matches.iter().map(encoded_len).sum::<usize>()
                        + target.as_ref().map_or(0, encoded_len);
                    if chunk.rows() > 0 && (chunk.rows() + rows > max_rows || chunk.bytes + bytes > max_bytes) {
                        break;
                    }
                    chunk.fills.extend(fill);
                    chunk.matches.extend(matches);
                    chunk.target_events.extend(target);
                    chunk.bytes += bytes;
                }
                chunk.end = WalPos {
                    day: self.pos.day,
                    offset: r.end,
                };
            }
            self.pos = chunk.end;
            return Ok(Some(chunk));
        }
    }
}

/// Encoded JSON size of a record, with its separator.
pub fn encoded_len<T: Serialize>(record: &T) -> usize {
    serde_json::to_vec(record).map_or(0, |v| v.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_record_keeps_the_newest_revision_per_day() {
        let mut c = ExportCursorRec::default();
        assert_eq!(c.wal_floor(), None);
        assert_eq!(c.eod_day(Market::CnA), None);
        assert!(
            c.eod_pending(Market::CnA, 20261029, 0),
            "nothing acknowledged: everything is due"
        );
        c.set_eod(Market::CnA, 20261030, 0);
        c.set_eod(Market::Fx, 20261029, 0);
        c.set_eod(Market::CnA, 20261029, 0);
        assert_eq!(c.eod_day(Market::CnA), Some(20261030));
        assert_eq!(
            c.eod.iter().map(|e| (e.market, e.day)).collect::<Vec<_>>(),
            vec![(Market::Fx, 20261029), (Market::CnA, 20261029), (Market::CnA, 20261030)]
        );
        // A correction of an acknowledged day is due; the acknowledged revision never moves back.
        assert!(c.eod_pending(Market::CnA, 20261029, 1));
        c.set_eod(Market::CnA, 20261029, 2);
        c.set_eod(Market::CnA, 20261029, 1);
        assert_eq!(c.eod_revision(Market::CnA, 20261029), Some(2));
        assert!(!c.eod_pending(Market::CnA, 20261029, 2));
        assert!(c.eod_pending(Market::CnA, 20261031, 0), "a later day");
        assert!(
            !c.eod_pending(Market::CnA, 20261001, 0),
            "an older day than the cursor holds was acknowledged"
        );
        // The newest days per market are kept.
        for d in 1..=40u32 {
            c.set_eod(Market::Fx, 20261100 + d, 0);
        }
        assert_eq!(c.eod.iter().filter(|e| e.market == Market::Fx).count(), EOD_CURSOR_DAYS);
        assert_eq!(c.eod_day(Market::Fx), Some(20261140));
        assert_eq!(
            c.eod_revision(Market::CnA, 20261029),
            Some(2),
            "another market is untouched"
        );
        c.fills = Some(WalPos {
            day: 20261030,
            offset: 18,
        });
        assert_eq!(c.wal_floor(), Some(20261030));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<ExportCursorRec>(&json).unwrap(), c);
        assert_eq!(
            serde_json::from_str::<ExportCursorRec>(r#"{"fills":null}"#).unwrap(),
            ExportCursorRec::default()
        );
        // A cursor written before revisions existed reads as revision 0 of its day.
        let old: ExportCursorRec =
            serde_json::from_str(r#"{"fills":null,"eod":[{"market":"cna","day":20261030}]}"#).unwrap();
        assert_eq!(old.eod_revision(Market::CnA, 20261030), Some(0));
        assert!(
            WalPos {
                day: 20261030,
                offset: 100
            } < WalPos {
                day: 20261031,
                offset: 0
            }
        );
    }
}
