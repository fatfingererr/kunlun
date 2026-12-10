//! The codes and names of the instrument master kept on this computer from one run to the next:
//! `cache/instruments.json` next to the executable ([`file_in`]). Every complete master read is
//! saved ([`save`]); the first login of a run, and a login to another server, start with the one
//! saved ([`load`], [`super::instruments::InstrumentBook::from_saved`]) until the server's master
//! is read, which takes a few seconds.
//!
//! Only what seldom changes from one day to the next is kept: per instrument its code, its short
//! name, its exchange, its board, its smallest order, its step, its listing date and its industry
//! (left out of the row while unknown); with them the trading day and the revision of the master they come from, and when they were saved. The
//! previous close, the price limits, the trading status (`停牌`, `待上市`) and the flags (risk
//! warnings, no price limit) are the day's own and are not kept.
//!
//! ```text
//! {"version":1,"trading_day":20261126,"rev":2,"saved_us":1795652400000000,"items":[
//! {"symbol":"000001","name":"平安银行","exchange":2,"board":3,"min_qty":100,"qty_step":100,"list_date":19910403,"industry":"银行·股份制银行"},
//! …
//! ]}
//! ```
//!
//! The file is JSON with one instrument per line, in code order. One that is not such JSON, or of
//! another `version`, is not used (the log says why) and is replaced at the next save; a row whose
//! code is not six digits or whose name is empty is left out.

use std::io;
use std::path::{Path, PathBuf};

use kunlun_client::{Flags, InstrumentItem, InstrumentSet, InstrumentStatus, Market};
use serde::{Deserialize, Serialize};

use super::cache_file;

/// The file's name in `cache/`.
pub const FILE: &str = "instruments.json";

/// The layout of the file this version writes and reads.
pub const VERSION: u32 = 1;

/// The file kept for the App started from `exe_dir`.
pub fn file_in(exe_dir: &Path) -> PathBuf {
    cache_file::file_in(exe_dir, FILE)
}

/// One instrument as the file keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedRow {
    symbol: String,
    name: String,
    #[serde(default)]
    exchange: u8,
    #[serde(default)]
    board: u8,
    #[serde(default)]
    min_qty: u32,
    #[serde(default)]
    qty_step: u32,
    #[serde(default)]
    list_date: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    industry: Option<String>,
}

impl SavedRow {
    fn of(item: &InstrumentItem) -> Self {
        SavedRow {
            symbol: item.symbol.clone(),
            name: item.name.clone(),
            exchange: item.exchange,
            board: item.board,
            min_qty: item.min_qty,
            qty_step: item.qty_step,
            list_date: item.list_date,
            industry: item.industry.clone(),
        }
    }

    /// A row worth keeping: a six-digit code and a name.
    fn usable(&self) -> bool {
        self.symbol.len() == 6 && self.symbol.bytes().all(|b| b.is_ascii_digit()) && !self.name.trim().is_empty()
    }

    /// The row as the master's, trading normally, without flags, prices or limits.
    fn item(self) -> InstrumentItem {
        InstrumentItem {
            symbol: self.symbol,
            exchange: self.exchange,
            board: self.board,
            status: InstrumentStatus::Normal.as_u8(),
            flags: Flags::NONE,
            limit_source: 0,
            limit_pct: 0,
            name: self.name,
            prev_close_m: None,
            limit_up_m: None,
            limit_down_m: None,
            min_qty: self.min_qty,
            qty_step: self.qty_step,
            list_date: self.list_date,
            industry: self.industry.filter(|i| !i.trim().is_empty()),
        }
    }
}

/// The file's contents.
#[derive(Debug, Deserialize)]
struct SavedFile {
    version: u32,
    trading_day: u32,
    #[serde(default)]
    rev: u32,
    #[serde(default)]
    saved_us: u64,
    items: Vec<SavedRow>,
}

/// What is kept of a master: its rows reduced to their codes, names and industries, the day and revision they
/// come from, and when they were saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMaster {
    pub trading_day: u32,
    pub rev: u32,
    /// When it was saved (unix microseconds)
    pub saved_us: u64,
    rows: Vec<SavedRow>,
}

impl SavedMaster {
    /// What is kept of `set`, saved at `saved_us`.
    pub fn of(set: &InstrumentSet, saved_us: u64) -> Self {
        SavedMaster {
            trading_day: set.trading_day,
            rev: set.rev,
            saved_us,
            rows: set.items.iter().map(SavedRow::of).collect(),
        }
    }

    /// Instruments kept.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// The text of the file: a line with the header, one line per instrument, the closing line.
    pub fn text(&self) -> String {
        let mut out = format!(
            "{{\"version\":{VERSION},\"trading_day\":{},\"rev\":{},\"saved_us\":{},\"items\":[\n",
            self.trading_day, self.rev, self.saved_us
        );
        let rows: Vec<String> = self
            .rows
            .iter()
            .map(|r| serde_json::to_string(r).unwrap_or_default())
            .filter(|r| !r.is_empty())
            .collect();
        out.push_str(&rows.join(",\n"));
        if !rows.is_empty() {
            out.push('\n');
        }
        out.push_str("]}\n");
        out
    }

    /// Reads the text of a file; returns it and the rows left out, or why it cannot be used
    /// (English, for the log).
    pub fn parse(text: &str) -> Result<(Self, usize), String> {
        let file: SavedFile =
            serde_json::from_str(text).map_err(|e| format!("is not a saved instrument master: {e}"))?;
        if file.version != VERSION {
            return Err(format!("is of version {}, not {VERSION}", file.version));
        }
        let all = file.items.len();
        let rows: Vec<SavedRow> = file.items.into_iter().filter(SavedRow::usable).collect();
        let skipped = all - rows.len();
        Ok((
            SavedMaster {
                trading_day: file.trading_day,
                rev: file.rev,
                saved_us: file.saved_us,
                rows,
            },
            skipped,
        ))
    }

    /// The A-share master of the codes, names and industries kept, in code order: every instrument trading
    /// normally, without flags, prices or limits.
    pub fn into_set(self) -> InstrumentSet {
        InstrumentSet::from_items(
            Market::CnA,
            self.trading_day,
            self.rev,
            self.rows.into_iter().map(SavedRow::item).collect(),
        )
    }
}

/// What [`load`] read.
#[derive(Debug)]
pub struct Loaded {
    pub master: SavedMaster,
    /// Rows left out: a code not of six digits, an empty name
    pub skipped: usize,
}

/// Reads the master saved in the file at `path`: `None` without a file, an error (English, for
/// the log) for one that cannot be read or used.
pub fn load(path: &Path) -> Result<Option<Loaded>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(e) => {
            return Err(format!("cannot be read: {e}"));
        }
    };
    let (master, skipped) = SavedMaster::parse(&text)?;
    Ok(Some(Loaded { master, skipped }))
}

/// Keeps `master` in the file at `path`, in place of what it held ([`cache_file::write_replacing`]).
pub fn save(path: &Path, master: &SavedMaster) -> io::Result<()> {
    cache_file::write_replacing(path, &master.text())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::instruments::tests::{item, items, DAY};

    fn master() -> InstrumentSet {
        let mut odd = item("830799", "艾融软件");
        (odd.exchange, odd.board, odd.min_qty, odd.qty_step, odd.list_date) = (3, 7, 100, 1, 20_211_115);
        odd.status = InstrumentStatus::Suspended.as_u8();
        odd.flags = Flags::RISK_WARNING;
        let mut all = items();
        all.iter_mut()
            .filter(|i| i.symbol == "600519")
            .for_each(|i| i.industry = Some("食品饮料·白酒".into()));
        all.push(odd);
        InstrumentSet::from_items(Market::CnA, DAY, 3, all)
    }

    #[test]
    fn the_codes_and_names_are_kept_without_the_days_prices_and_marks() {
        let set = master();
        let saved = SavedMaster::of(&set, 1_794_450_000_000_000);
        assert_eq!((saved.trading_day, saved.rev, saved.len()), (DAY, 3, 9));
        let text = saved.text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 11, "the header, a line per instrument, the end: {text}");
        assert_eq!(
            lines[0],
            "{\"version\":1,\"trading_day\":20261112,\"rev\":3,\"saved_us\":1794450000000000,\"items\":["
        );
        assert_eq!(lines[1], "{\"symbol\":\"000001\",\"name\":\"平安银行\",\"exchange\":1,\"board\":1,\"min_qty\":100,\"qty_step\":100,\"list_date\":20010827},");
        assert_eq!(lines[9], "{\"symbol\":\"830799\",\"name\":\"艾融软件\",\"exchange\":3,\"board\":7,\"min_qty\":100,\"qty_step\":1,\"list_date\":20211115}");
        assert!(
            lines.iter().any(|l| l.starts_with("{\"symbol\":\"600519\"")
                && l.ends_with("\"list_date\":20010827,\"industry\":\"食品饮料·白酒\"},")),
            "{text}"
        );
        assert_eq!(lines[10], "]}");
        assert!(
            !text.contains("prev_close")
                && !text.contains("limit")
                && !text.contains("status")
                && !text.contains("flags")
        );

        let (read, skipped) = SavedMaster::parse(&text).unwrap();
        assert_eq!((&read, skipped), (&saved, 0));
        let back = read.into_set();
        assert_eq!(
            (back.market, back.trading_day, back.rev, back.len()),
            (Market::CnA, DAY, 3, 9)
        );
        for (kept, read) in back.items.iter().zip(&set.items) {
            assert_eq!(
                (&kept.symbol, &kept.name, kept.exchange, kept.board),
                (&read.symbol, &read.name, read.exchange, read.board)
            );
            assert_eq!(
                (kept.min_qty, kept.qty_step, kept.list_date, &kept.industry),
                (read.min_qty, read.qty_step, read.list_date, &read.industry)
            );
            assert_eq!(
                (
                    kept.status(),
                    kept.flags,
                    kept.prev_close_m,
                    kept.limit_up_m,
                    kept.limit_down_m
                ),
                (Some(InstrumentStatus::Normal), Flags::NONE, None, None, None)
            );
        }
        assert_eq!(
            back.get("600519").map(|i| i.name.as_str()),
            Some("贵州茅台"),
            "looked up by code"
        );
        // An empty master is still a file that reads back.
        let empty = SavedMaster::of(&InstrumentSet::from_items(Market::CnA, DAY, 1, Vec::new()), 1);
        assert_eq!(SavedMaster::parse(&empty.text()).unwrap(), (empty, 0));
    }

    #[test]
    fn the_file_is_written_and_read_back_and_a_bad_one_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        assert_eq!(path, dir.path().join("cache").join("instruments.json"));
        assert!(load(&path).unwrap().is_none(), "no file yet");
        let saved = SavedMaster::of(&master(), 7);
        save(&path, &saved).unwrap();
        let read = load(&path).unwrap().unwrap();
        assert_eq!((read.master, read.skipped), (saved, 0));

        // Rows without a six-digit code or a name are left out; a missing number reads as 0.
        std::fs::write(
            &path,
            "{\"version\":1,\"trading_day\":20261112,\"items\":[{\"symbol\":\"600519\",\"name\":\"贵州茅台\"},{\"symbol\":\"EURUSD\",\"name\":\"x\"},{\"symbol\":\"000002\",\"name\":\" \"}],\"later\":true}"
        ).unwrap();
        let read = load(&path).unwrap().unwrap();
        assert_eq!(
            (read.master.len(), read.skipped, read.master.rev, read.master.saved_us),
            (1, 2, 0, 0)
        );
        for (bad, why) in [
            ("", "is not a saved instrument master"),
            ("[]", "is not a saved instrument master"),
            ("{\"version\":1,\"items\":[]}", "is not a saved instrument master"),
            (
                "{\"version\":2,\"trading_day\":20261112,\"items\":[]}",
                "is of version 2, not 1",
            ),
        ] {
            std::fs::write(&path, bad).unwrap();
            let err = load(&path).unwrap_err();
            assert!(err.starts_with(why), "{bad:?}: {err}");
        }
        // A folder in the file's place cannot be read.
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        std::fs::create_dir_all(&path).unwrap();
        assert!(load(&path).unwrap_err().starts_with("cannot be read"));
        assert!(save(&path, &SavedMaster::of(&master(), 7)).is_err());
    }
}
