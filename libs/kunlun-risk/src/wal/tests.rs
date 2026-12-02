use std::fs;
use std::io::{Seek, SeekFrom, Write};

use super::*;
use crate::record::{CheckpointMark, WalRecord};

fn payload(lsn: u64) -> Vec<u8> {
    WalRecord::Checkpoint(CheckpointMark { gen: 1, last_lsn: lsn })
        .encode(lsn)
        .unwrap()
}

fn write_records(dir: &Path, gen: u64, lsns: &[u64]) -> PathBuf {
    let mut w = WalWriter::new(dir, gen, 8192);
    for l in lsns {
        w.append(crate::record::op::CHECKPOINT, *l, &payload(*l)).unwrap();
    }
    w.fsync().unwrap();
    w.close();
    wal_path(dir, gen)
}

fn poke(path: &Path, at: u64, bytes: &[u8]) {
    let mut f = fs::OpenOptions::new().write(true).open(path).unwrap();
    f.seek(SeekFrom::Start(at)).unwrap();
    f.write_all(bytes).unwrap();
}

#[test]
fn names_and_generations() {
    assert_eq!(wal_file_name(12), "risk-12.wal");
    assert_eq!(parse_wal_gen("risk-12.wal"), Some(12));
    for bad in [
        "risk-.wal",
        "risk-1x.wal",
        "risk-1.wal.tmp",
        "snapshot.bin",
        "risk-+1.wal",
    ] {
        assert_eq!(parse_wal_gen(bad), None, "{bad}");
    }
    let dir = tempfile::tempdir().unwrap();
    assert!(list_generations(&dir.path().join("missing")).unwrap().is_empty());
    write_records(dir.path(), 3, &[0]);
    write_records(dir.path(), 1, &[0]);
    fs::write(dir.path().join("risk-x.wal"), b"").unwrap();
    assert_eq!(list_generations(dir.path()).unwrap(), vec![1, 3]);
    move_to_archive(dir.path(), 1).unwrap();
    assert_eq!(list_generations(dir.path()).unwrap(), vec![3]);
    assert_eq!(list_generations(&archive_dir(dir.path())).unwrap(), vec![1]);
    assert_eq!(purge_archive(dir.path(), 10).unwrap(), 0);
    assert_eq!(purge_archive(dir.path(), 0).unwrap(), 1);
}

#[test]
fn clean_and_torn_tails() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_records(dir.path(), 1, &[5, 6, 7]);
    let s = scan(&path).unwrap();
    assert_eq!(
        (s.gen, s.records.len(), s.last_lsn(), s.tail, s.problem.clone()),
        (1, 3, Some(7), Tail::Clean, None)
    );
    assert_eq!(s.records[0].offset, WAL_HEADER_LEN as u64);
    assert_eq!(s.records[1].offset, s.records[0].end);
    // Half a frame after the last record: a torn write.
    poke(&path, s.valid_end, &[30, 0, 0, 0, 1, 11, 0]);
    let t = scan(&path).unwrap();
    assert_eq!(
        (t.records.len(), t.tail, t.problem),
        (3, Tail::Torn { at: s.valid_end }, None)
    );
    cut_file(&path, s.valid_end).unwrap();
    assert_eq!(scan(&path).unwrap().tail, Tail::Clean);
    assert_eq!(fs::metadata(&path).unwrap().len(), s.valid_end);
    // The writer continues after the cut (and preallocates again).
    let path = write_records(dir.path(), 1, &[8]);
    let s = scan(&path).unwrap();
    assert_eq!((s.last_lsn(), s.tail), (Some(8), Tail::Clean));
}

#[test]
fn damage_in_the_middle_is_not_a_torn_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_records(dir.path(), 1, &[1, 2, 3, 4]);
    let s = scan(&path).unwrap();
    poke(&path, s.records[1].offset + 16, b"!");
    let d = scan(&path).unwrap();
    assert_eq!(d.records.len(), 1);
    assert_eq!(
        d.problem,
        Some(WalProblem::Corrupt {
            at: s.records[1].offset,
            last_lsn: 1,
            found_at: s.records[2].offset,
            found_lsn: 3
        })
    );
    assert!(d.problem.unwrap().to_string().contains("damaged record at byte"));
    let plan = plan_truncate(&scan(&path).unwrap(), 2).unwrap();
    assert_eq!((plan.cut_at, plan.removed.clone()), (s.records[1].offset, vec![]));
    assert!(plan_truncate(&scan(&path).unwrap(), 3).is_err());
    // Damage of the first record: any later valid record is damage too.
    let path2 = write_records(&dir.path().join("b"), 1, &[1, 2]);
    poke(&path2, WAL_HEADER_LEN as u64 + 16, b"!");
    assert!(matches!(
        scan(&path2).unwrap().problem,
        Some(WalProblem::Corrupt {
            last_lsn: 0,
            found_lsn: 2,
            ..
        })
    ));
}

#[test]
fn gaps_foreign_records_and_headers() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_records(dir.path(), 1, &[1, 2, 4]);
    let s = scan(&path).unwrap();
    assert_eq!(s.records.len(), 2);
    assert!(matches!(
        s.problem,
        Some(WalProblem::LsnGap {
            expected: 3,
            found: 4,
            ..
        })
    ));
    let mut w = WalWriter::new(&dir.path().join("f"), 1, 8192);
    w.mgr.append(CacheId(9), WalOp(1), 0, &payload(1)).unwrap();
    w.close();
    assert!(matches!(
        scan(&wal_path(&dir.path().join("f"), 1)).unwrap().problem,
        Some(WalProblem::Foreign { cache_id: 9, .. })
    ));
    let mut w = WalWriter::new(&dir.path().join("s"), 1, 8192);
    w.append(1, 0, &[1, 2, 3]).unwrap();
    w.close();
    assert!(matches!(
        scan(&wal_path(&dir.path().join("s"), 1)).unwrap().problem,
        Some(WalProblem::NoLsn { .. })
    ));
    // Not a risk log.
    let other = dir.path().join("other.wal");
    fs::write(&other, b"ACCWAL01\x01\x00\x01\x00\x00\x00\x00\x00\x00\x00").unwrap();
    assert!(matches!(scan(&other), Err(WalError::Header { .. })));
    fs::write(&other, b"short").unwrap();
    assert!(matches!(scan(&other), Err(WalError::Header { .. })));
    assert!(matches!(scan(&dir.path().join("none.wal")), Err(WalError::Io { .. })));
}

#[test]
fn truncate_plans() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_records(dir.path(), 1, &[10, 11, 12]);
    let s = scan(&path).unwrap();
    let p = plan_truncate(&s, 11).unwrap();
    assert_eq!((p.cut_at, p.removed), (s.records[1].offset, vec![11, 12]));
    assert_eq!(plan_truncate(&s, 13).unwrap().cut_at, s.valid_end);
    assert_eq!(plan_truncate(&s, 5).unwrap().removed, vec![10, 11, 12]);
    assert!(plan_truncate(&s, 14).is_err());
}
