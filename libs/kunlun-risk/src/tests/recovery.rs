//! Recovery: a crash after any record, and at every step of a checkpoint, reopens to the same
//! state; replaying every generation from the first record gives the same state too; torn tails
//! are cut, damage in the middle, LSN gaps and damaged snapshots stop the engine; unknown record
//! types are skipped.

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::Ccy;
use kunlun_common::risk::RiskMode;
use kunlun_common::risk_management::{LeavesChange, QueuedExposure, ReleaseReason, ReplyKind};
use kunlun_common::wire::codec::ReplaceChange;

use super::*;
use crate::apply;
use crate::engine::CheckpointStop;
use crate::record::{op, WalRecord};
use crate::types::Store;
use crate::wal::{self, Tail, WalProblem, WalWriter};

fn cfg() -> RiskConfig {
    config(&[(Market::CnA, RiskMode::Enforce), (Market::Fx, RiskMode::Shadow)])
}

const STEPS: usize = 18;

/// Step `i` of a day and a half of activity on both markets.
fn step(e: &mut Engine, i: usize) {
    let d = day("2026-11-10");
    let d2 = day("2026-11-11");
    match i {
        0 => {
            e.expect_day(d);
            let row = account_row(
                vec![cash(Ccy::CNY, "1000000", "0"), cash(Ccy::USD, "100000", "1000")],
                vec![
                    pos(Market::CnA, "600519", 2000, 2000),
                    pos(Market::Fx, "EURUSD", 200_000, 0),
                ],
            );
            e.on_baseline(&baseline(d, &[Market::CnA, Market::Fx], vec![row]))
                .unwrap();
        }
        1 => {
            let s = with_level(
                with_limit(settings(1, d), Ccy::CNY, 5000),
                Market::Fx,
                "GBPUSD",
                Some(-50_000),
                Some(0),
            );
            assert!(e.on_settings(&acct(), Some(&s)).unwrap());
        }
        2 => assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(1, Market::CnA, "600519", Side::Buy, "1700.00", 200),
        )),
        3 => assert!(e
            .apply_report(&acct(), &trade(1, "600519", Side::Buy, 100, "1690.00", 1))
            .unwrap()),
        4 => assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(2, Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000),
        )),
        5 => assert_pass(&e.check_replace(&acct(), &replace(3, 2, ReplaceChange::Price(px("1.08600"))))),
        6 => {
            let ok = ReplyKind::ReplaceSuccess {
                account: acct(),
                order_id: 2,
                symbol: "EURUSD".into(),
                side: Side::Buy,
                original_price: None,
                original_quantity: 100_000,
                new_price: Some(px("1.08600")),
                new_quantity: 100_000,
                filled_quantity: 0,
                leaves_change: Some(LeavesChange {
                    before: 100_000,
                    after: 100_000,
                }),
                reply_seq: Some(2),
            };
            assert!(e.apply_report(&acct(), &ok).unwrap());
        }
        7 => assert!(e
            .apply_report(&acct(), &cancel(1, "600519", Side::Buy, 100, 50))
            .unwrap()),
        8 => assert!(e
            .apply_report(&acct(), &trade(1, "600519", Side::Buy, 50, "1695.00", 3))
            .unwrap()),
        9 => assert_reject(
            &e.check_new_order(
                &acct(),
                &limit_order(4, Market::CnA, "600519", Side::Buy, "1700.00", 1000),
            ),
            5015,
            "risk: day_limit ccy=CNY market=cna used=253750.00 limit=500000.00 order=1700000.00",
        ),
        10 => assert!(e
            .apply_report(&acct(), &trade(2, "EURUSD", Side::Buy, 40_000, "1.08550", 4))
            .unwrap()),
        11 => {
            let mut q = QueuedExposure::default();
            q.add(Side::Buy, &px("1700.00"), 200);
            assert!(
                e.check_queued(
                    &acct(),
                    &limit_order(5, Market::CnA, "600519", Side::Buy, "1700.00", 100),
                    &q
                )
                .wrote_wal
            );
        }
        12 => assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(6, Market::CnA, "600519", Side::Buy, "1000.00", 100),
        )),
        13 => assert!(e.release(&acct(), 6, ReleaseReason::ForwardFailed).unwrap()),
        14 => {
            let d = e.check_new_order(
                &acct(),
                &limit_order(7, Market::Fx, "GBPUSD", Side::Sell, "1.27000", 60_000),
            );
            assert!(d.is_pass() && d.shadow_would_reject.is_some());
        }
        15 => {
            e.expect_day(d2);
            let row = account_row(
                vec![cash(Ccy::CNY, "900000", "0"), cash(Ccy::USD, "100000", "0")],
                vec![
                    pos(Market::CnA, "600519", 2150, 2150),
                    pos(Market::Fx, "EURUSD", 240_000, 0),
                ],
            );
            e.on_baseline(&baseline(d2, &[Market::CnA, Market::Fx], vec![row]))
                .unwrap();
        }
        16 => assert!(e.on_settings(&acct(), None).unwrap()),
        17 => assert!(e
            .apply_report(&acct(), &trade(2, "EURUSD", Side::Buy, 60_000, "1.08000", 5))
            .unwrap()),
        _ => unreachable!(),
    }
}

/// Replays every generation (archive first) from the first record.
fn replay_all(dir: &Path) -> Store {
    let mut store = Store::default();
    let mut files = Vec::new();
    for base in [wal::archive_dir(dir), dir.to_path_buf()] {
        for g in wal::list_generations(&base).unwrap() {
            files.push(wal::wal_path(&base, g));
        }
    }
    for f in files {
        let scan = wal::scan(&f).unwrap();
        assert!(scan.problem.is_none());
        for r in &scan.records {
            if r.lsn <= store.last_lsn {
                continue;
            }
            assert_eq!(r.lsn, store.last_lsn + 1, "{}", f.display());
            match WalRecord::decode(r.op, &r.json).unwrap() {
                Some(WalRecord::Checkpoint(_)) | None => store.last_lsn = r.lsn,
                Some(rec) => apply::apply(&mut store, &rec, r.lsn),
            }
        }
    }
    store
}

#[test]
fn every_prefix_reopens_to_the_same_state() {
    for k in 0..=STEPS {
        for checkpoints in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut e = open(dir.path(), &cfg());
            for i in 0..k {
                step(&mut e, i);
                if checkpoints && (i == 4 || i == 10) {
                    e.checkpoint().unwrap();
                }
            }
            let expected = e.store().clone();
            drop(e);
            let e = open(dir.path(), &cfg());
            assert_eq!(e.store(), &expected, "prefix {k}, checkpoints {checkpoints}");
            assert_eq!(replay_all(dir.path()), expected, "full replay of prefix {k}");
        }
    }
}

#[test]
fn a_crash_at_any_checkpoint_step_recovers() {
    for stop in [
        CheckpointStop::AfterNewLog,
        CheckpointStop::AfterSnapshotTmp,
        CheckpointStop::AfterSnapshot,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut e = open(dir.path(), &cfg());
        for i in 0..9 {
            step(&mut e, i);
        }
        let gen = e.generation();
        e.checkpoint_steps(Some(stop)).unwrap();
        let expected = e.store().clone();
        drop(e);
        match stop {
            CheckpointStop::AfterNewLog => assert!(wal::wal_path(dir.path(), gen + 1).exists()),
            CheckpointStop::AfterSnapshotTmp => assert!(crate::snapshot::tmp_path(dir.path()).exists()),
            CheckpointStop::AfterSnapshot => assert!(wal::wal_path(dir.path(), gen).exists()),
        }
        let mut e = open(dir.path(), &cfg());
        assert_eq!(e.store(), &expected, "{stop:?}");
        let want_gen = if stop == CheckpointStop::AfterSnapshot {
            gen + 1
        } else {
            gen
        };
        assert_eq!(e.generation(), want_gen, "{stop:?}");
        assert_eq!(wal::list_generations(dir.path()).unwrap(), vec![want_gen], "{stop:?}");
        assert!(!crate::snapshot::tmp_path(dir.path()).exists());
        // The engine goes on from there and recovers again.
        for i in 9..STEPS {
            step(&mut e, i);
        }
        let expected = e.store().clone();
        drop(e);
        assert_eq!(
            open(dir.path(), &cfg()).store(),
            &expected,
            "{stop:?} after more records"
        );
        assert_eq!(replay_all(dir.path()), expected, "{stop:?} full replay");
    }
}

fn current_log(e: &Engine) -> std::path::PathBuf {
    wal::wal_path(e.dir(), e.generation())
}

fn write_at(path: &Path, at: u64, bytes: &[u8]) {
    let mut f = OpenOptions::new().write(true).open(path).unwrap();
    f.seek(SeekFrom::Start(at)).unwrap();
    f.write_all(bytes).unwrap();
}

#[test]
fn a_torn_tail_is_cut_and_writing_continues() {
    for torn in [
        &[40u8, 0, 0, 0, 1, 6, 9, 9][..],
        &{
            // A whole frame whose checksum does not match.
            let mut f = vec![12u8, 0, 0, 0, 1, 6];
            f.extend_from_slice(&[0u8; 8]);
            f.extend_from_slice(&[1, 2]);
            f.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
            f
        }[..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut e = open(dir.path(), &cfg());
        for i in 0..7 {
            step(&mut e, i);
        }
        let expected = e.store().clone();
        let path = current_log(&e);
        drop(e);
        let end = wal::scan(&path).unwrap().valid_end;
        write_at(&path, end, torn);
        assert_eq!(wal::scan(&path).unwrap().tail, Tail::Torn { at: end });
        let mut e = open(dir.path(), &cfg());
        assert_eq!(e.store(), &expected);
        assert_eq!(wal::scan(&path).unwrap().tail, Tail::Clean);
        for i in 7..STEPS {
            step(&mut e, i);
        }
        let expected = e.store().clone();
        drop(e);
        assert_eq!(open(dir.path(), &cfg()).store(), &expected);
    }
}

#[test]
fn damage_in_the_middle_stops_the_engine_until_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(dir.path(), &cfg());
    step(&mut e, 0);
    let mut prefix_state = None;
    for i in 1..11 {
        if i == 4 {
            prefix_state = Some(e.store().clone());
        }
        step(&mut e, i);
    }
    let path = current_log(&e);
    drop(e);
    let scan = wal::scan(&path).unwrap();
    // Records after the day's checkpoint mark: steps 1, 2, 3, 4, … ; damage step 4's record.
    let damaged = scan.records[4].clone();
    write_at(&path, damaged.offset + 20, b"#");
    let after = wal::scan(&path).unwrap();
    assert!(
        matches!(after.problem, Some(WalProblem::Corrupt { last_lsn, found_lsn, .. }) if last_lsn == damaged.lsn - 1 && found_lsn == damaged.lsn + 1)
    );
    let err = Engine::open(dir.path(), &cfg()).unwrap_err().to_string();
    assert!(err.contains("risk-wal"), "{err}");
    let report = crate::tool::inspect(dir.path()).unwrap();
    assert!(report.has_problems() && report.render().contains("PROBLEM"));
    // The operator cuts the log at the damaged record.
    assert!(crate::tool::truncate(&path, damaged.lsn, false)
        .unwrap()
        .contains("nothing changed"));
    crate::tool::truncate(&path, damaged.lsn, true).unwrap();
    let e = open(dir.path(), &cfg());
    assert_eq!(e.last_lsn(), damaged.lsn - 1);
    assert_eq!(e.store(), &prefix_state.unwrap());
}

#[test]
fn an_lsn_gap_stops_the_engine_and_unknown_records_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(dir.path(), &cfg());
    for i in 0..3 {
        step(&mut e, i);
    }
    let (gen, last) = (e.generation(), e.last_lsn());
    let expected = e.store().clone();
    drop(e);
    // A record type this version does not know, with the next LSN: skipped, its LSN counts.
    let mut w = WalWriter::new(dir.path(), gen, 1 << 20);
    let mut payload = (last + 1).to_le_bytes().to_vec();
    payload.extend_from_slice(b"{\"future\":true}");
    w.append(200, 1, &payload).unwrap();
    w.fsync().unwrap();
    w.close();
    let mut e = open(dir.path(), &cfg());
    assert_eq!(
        (e.last_lsn(), e.store().accounts.clone()),
        (last + 1, expected.accounts.clone())
    );
    step(&mut e, 3);
    assert_eq!(e.last_lsn(), last + 2);
    let expected = e.store().clone();
    drop(e);
    assert_eq!(open(dir.path(), &cfg()).store(), &expected);
    // A record whose LSN skips one.
    let mut w = WalWriter::new(dir.path(), gen, 1 << 20);
    let rec = WalRecord::Checkpoint(crate::record::CheckpointMark { gen, last_lsn: 0 });
    w.append(op::CHECKPOINT, 1, &rec.encode(last + 4).unwrap()).unwrap();
    w.close();
    assert!(
        matches!(wal::scan(&wal::wal_path(dir.path(), gen)).unwrap().problem, Some(WalProblem::LsnGap { expected: e, found: f, .. }) if e == last + 3 && f == last + 4)
    );
    assert!(Engine::open(dir.path(), &cfg()).is_err());
}

#[test]
fn a_damaged_snapshot_stops_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = open(dir.path(), &cfg());
    step(&mut e, 0);
    drop(e);
    let snap = crate::snapshot::snapshot_path(dir.path());
    let len = std::fs::metadata(&snap).unwrap().len();
    write_at(&snap, len / 2, b"\xff\xff");
    let err = Engine::open(dir.path(), &cfg()).unwrap_err().to_string();
    assert!(err.contains("damaged"), "{err}");
}
