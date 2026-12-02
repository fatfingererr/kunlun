//! End-of-day export: `{data_dir}/eod/{market}/{YYYYMMDD}.jsonl` and
//! `{YYYYMMDD}.summary.json`, and their revisions `{YYYYMMDD}.r{N}.jsonl` and
//! `{YYYYMMDD}.r{N}.summary.json`.
//!
//! Written at the market's rollover from the closing marks: one JSON line per open lot
//! (`"kind": "lot"`) and one per PnL node (`"kind": "pnl"`, with `level` = `total`, `fund`,
//! `account`, `symbol`, `carry`, or `order`), plus a summary with the revision, the export
//! version, the closes, the price ranges of the day (`extremes`: `symbol`, `low`, `high`, the
//! symbols with bars of the day), whether the day is a trading day of the market (`session`), the
//! totals per currency, and the row counts. A PnL line has the
//! fields of its `/admin/pnl` row ([`crate::query::views`]): a symbol line carries the round of its
//! track (`lc`, `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`, `round_since_day`, `ended_lc`, `ended_qty`)
//! as it stood at the end of the day; a total, fund, account, or symbol line the drawdown of its
//! node (`dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`, and on a symbol line
//! `ended_mdd`, `ended_round_pnl`) with the day's adverse point and close applied, as the rollover
//! leaves it; a total, fund, or account line the summary of the day (`cash`, `intraday_sum` at the
//! closes, `session`). Amounts and prices are decimal strings.
//!
//! A day corrected after its rollover (a late fill, a corrected close) gets a new revision in new
//! files; no file is ever rewritten, so every revision stays available for reconciliation as it
//! was produced. The newest revision of a day is its current end of day ([`read_day`],
//! [`read_summary`]).
//!
//! The drawdown backfill ([`crate::engine::backfill`]) reads the newest revision of every day
//! before a market's oldest kept day (its symbol, account, fund, and total lines) and the summary
//! of every kept day without closes (its closes); it writes no file.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use kunlun_common::cache_wal::snapshot::write_snapshot;
use kunlun_common::market::Market;
use serde_json::Value;

/// Directory of the exports under `[position] data_dir`.
pub const EOD_DIR: &str = "eod";

fn stem(day: u32, revision: u32) -> String {
    if revision == 0 {
        format!("{day:08}")
    } else {
        format!("{day:08}.r{revision}")
    }
}

/// Rows file of `market` and `day`, first revision.
pub fn rows_path(data_dir: &Path, market: Market, day: u32) -> PathBuf {
    revision_rows_path(data_dir, market, day, 0)
}

/// Summary file of `market` and `day`, first revision.
pub fn summary_path(data_dir: &Path, market: Market, day: u32) -> PathBuf {
    revision_summary_path(data_dir, market, day, 0)
}

/// Rows file of revision `revision` of `market` and `day`.
pub fn revision_rows_path(data_dir: &Path, market: Market, day: u32, revision: u32) -> PathBuf {
    data_dir
        .join(EOD_DIR)
        .join(market.as_str())
        .join(format!("{}.jsonl", stem(day, revision)))
}

/// Summary file of revision `revision` of `market` and `day`.
pub fn revision_summary_path(data_dir: &Path, market: Market, day: u32, revision: u32) -> PathBuf {
    data_dir
        .join(EOD_DIR)
        .join(market.as_str())
        .join(format!("{}.summary.json", stem(day, revision)))
}

/// (trading day, revision) of a rows file name.
fn parse_name(name: &str) -> Option<(u32, u32)> {
    let base = name.strip_suffix(".jsonl")?;
    let (day, revision) = match base.split_once(".r") {
        Some((d, r)) if !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()) => (d, r.parse().ok()?),
        Some(_) => {
            return None;
        }
        None => (base, 0),
    };
    (day.len() == 8 && day.bytes().all(|b| b.is_ascii_digit()))
        .then(|| day.parse().ok().map(|d| (d, revision)))
        .flatten()
}

/// Every export of `market` as (trading day, revision), ascending.
pub fn files(data_dir: &Path, market: Market) -> Vec<(u32, u32)> {
    let Ok(entries) = fs::read_dir(data_dir.join(EOD_DIR).join(market.as_str())) else {
        return Vec::new();
    };
    let mut out: Vec<(u32, u32)> = entries
        .flatten()
        .filter_map(|e| parse_name(&e.file_name().to_string_lossy()))
        .collect();
    out.sort_unstable();
    out
}

/// Trading days with an export of `market`, ascending.
pub fn days(data_dir: &Path, market: Market) -> Vec<u32> {
    let mut days: Vec<u32> = files(data_dir, market).into_iter().map(|(d, _)| d).collect();
    days.dedup();
    days
}

/// Revisions of the export of `market` and `day`, ascending.
pub fn revisions(data_dir: &Path, market: Market, day: u32) -> Vec<u32> {
    files(data_dir, market)
        .into_iter()
        .filter(|(d, _)| *d == day)
        .map(|(_, r)| r)
        .collect()
}

/// Outcome of [`write_day`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EodWrite {
    /// Written to this rows file.
    Written(PathBuf),
    /// The day already had an export, left as it was.
    Exists(PathBuf),
}

/// Write the first revision of the export of `market` and `day`, unless it exists.
pub fn write_day(
    data_dir: &Path,
    market: Market,
    day: u32,
    rows: &[Value],
    summary: &Value,
) -> Result<EodWrite, String> {
    write_revision(data_dir, market, day, 0, rows, summary)
}

/// Write revision `revision` of the export of `market` and `day`, unless it exists.
pub fn write_revision(
    data_dir: &Path,
    market: Market,
    day: u32,
    revision: u32,
    rows: &[Value],
    summary: &Value,
) -> Result<EodWrite, String> {
    let rows_file = revision_rows_path(data_dir, market, day, revision);
    if rows_file.exists() {
        return Ok(EodWrite::Exists(rows_file));
    }
    let mut buf = Vec::with_capacity(rows.len() * 256);
    for r in rows {
        serde_json::to_writer(&mut buf, r).map_err(|e| format!("cannot encode EOD row: {e}"))?;
        buf.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    let summary = serde_json::to_vec_pretty(summary).map_err(|e| format!("cannot encode EOD summary: {e}"))?;
    // The summary goes first: a rows file only exists next to its summary.
    write_snapshot(&revision_summary_path(data_dir, market, day, revision), &summary)?;
    write_snapshot(&rows_file, &buf)?;
    Ok(EodWrite::Written(rows_file))
}

/// The export of one market and day.
#[derive(Debug, Clone, PartialEq)]
pub struct EodDay {
    /// Revision.
    pub revision: u32,
    /// Summary.
    pub summary: Value,
    /// Rows in file order.
    pub rows: Vec<Value>,
}

/// Read the newest revision of the export of `market` and `day`; `Ok(None)` when there is none.
pub fn read_day(data_dir: &Path, market: Market, day: u32) -> Result<Option<EodDay>, String> {
    match revisions(data_dir, market, day).last() {
        Some(r) => read_revision(data_dir, market, day, *r),
        None => Ok(None),
    }
}

/// The summary of the newest revision of the export of `market` and `day`, with its revision;
/// `Ok(None)` when the day has no export or its newest revision has no summary.
pub fn read_summary(data_dir: &Path, market: Market, day: u32) -> Result<Option<(u32, Value)>, String> {
    let Some(revision) = revisions(data_dir, market, day).last().copied() else {
        return Ok(None);
    };
    let sp = revision_summary_path(data_dir, market, day, revision);
    match fs::read(&sp) {
        Ok(b) => serde_json::from_slice(&b)
            .map(|v| Some((revision, v)))
            .map_err(|e| format!("{}: {e}", sp.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", sp.display())),
    }
}

/// Read revision `revision` of the export of `market` and `day`; `Ok(None)` when there is none.
pub fn read_revision(data_dir: &Path, market: Market, day: u32, revision: u32) -> Result<Option<EodDay>, String> {
    let rows_file = revision_rows_path(data_dir, market, day, revision);
    if !rows_file.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&rows_file).map_err(|e| format!("{}: {e}", rows_file.display()))?;
    let rows = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("{}: {e}", rows_file.display())))
        .collect::<Result<Vec<Value>, String>>()?;
    let sp = revision_summary_path(data_dir, market, day, revision);
    let summary = match fs::read(&sp) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", sp.display()))?,
        Err(_) => Value::Null,
    };
    Ok(Some(EodDay {
        revision,
        summary,
        rows,
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn written_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_day(dir.path(), Market::CnA, 20261030).unwrap(), None);
        let rows = vec![
            json!({"kind": "lot", "qty": 1000}),
            json!({"kind": "pnl", "level": "total"}),
        ];
        let summary = json!({"market": "cna", "trading_day": 20261030});
        let w = write_day(dir.path(), Market::CnA, 20261030, &rows, &summary).unwrap();
        assert_eq!(w, EodWrite::Written(rows_path(dir.path(), Market::CnA, 20261030)));
        assert!(w_path(&w).ends_with(Path::new("eod").join("cna").join("20261030.jsonl")));
        let again = write_day(dir.path(), Market::CnA, 20261030, &[], &json!({})).unwrap();
        assert!(matches!(again, EodWrite::Exists(_)));
        let day = read_day(dir.path(), Market::CnA, 20261030).unwrap().unwrap();
        assert_eq!(day.rows, rows);
        assert_eq!(day.summary, summary);
        assert_eq!(read_day(dir.path(), Market::Fx, 20261030).unwrap(), None);
        write_day(dir.path(), Market::CnA, 20261029, &rows, &summary).unwrap();
        assert_eq!(
            days(dir.path(), Market::CnA),
            vec![20261029, 20261030],
            "summary files are not days"
        );
        assert!(days(dir.path(), Market::Fx).is_empty());
    }

    #[test]
    fn revisions_are_new_files_and_the_newest_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let first = vec![json!({"kind": "pnl", "realized": "1"})];
        write_day(dir.path(), Market::Fx, 20261030, &first, &json!({"revision": 0})).unwrap();
        let second = vec![json!({"kind": "pnl", "realized": "2"})];
        let w = write_revision(dir.path(), Market::Fx, 20261030, 1, &second, &json!({"revision": 1})).unwrap();
        assert!(
            matches!(&w, EodWrite::Written(p) if p.ends_with("20261030.r1.jsonl")),
            "{w:?}"
        );
        assert!(matches!(
            write_revision(dir.path(), Market::Fx, 20261030, 1, &[], &json!({})).unwrap(),
            EodWrite::Exists(_)
        ));
        write_revision(dir.path(), Market::Fx, 20261031, 0, &first, &json!({})).unwrap();
        assert_eq!(
            files(dir.path(), Market::Fx),
            vec![(20261030, 0), (20261030, 1), (20261031, 0)]
        );
        assert_eq!(days(dir.path(), Market::Fx), vec![20261030, 20261031]);
        assert_eq!(revisions(dir.path(), Market::Fx, 20261030), vec![0, 1]);
        let newest = read_day(dir.path(), Market::Fx, 20261030).unwrap().unwrap();
        assert_eq!((newest.revision, newest.rows.clone()), (1, second));
        let old = read_revision(dir.path(), Market::Fx, 20261030, 0).unwrap().unwrap();
        assert_eq!(
            (old.revision, old.rows),
            (0, first),
            "the first revision is kept as written"
        );
        assert_eq!(
            read_summary(dir.path(), Market::Fx, 20261030).unwrap(),
            Some((1, json!({"revision": 1})))
        );
        assert_eq!(read_summary(dir.path(), Market::Fx, 20261029).unwrap(), None);
        std::fs::remove_file(revision_summary_path(dir.path(), Market::Fx, 20261031, 0)).unwrap();
        assert_eq!(
            read_summary(dir.path(), Market::Fx, 20261031).unwrap(),
            None,
            "a rows file without its summary"
        );
        std::fs::write(revision_summary_path(dir.path(), Market::Fx, 20261030, 1), b"{").unwrap();
        assert!(read_summary(dir.path(), Market::Fx, 20261030).is_err());
        assert_eq!(parse_name("20261030.r.jsonl"), None);
        assert_eq!(parse_name("20261030.r12.jsonl"), Some((20261030, 12)));
        assert_eq!(parse_name("2026103.jsonl"), None);
    }

    fn w_path(w: &EodWrite) -> &Path {
        match w {
            EodWrite::Written(p) | EodWrite::Exists(p) => p,
        }
    }
}
