//! The columns each account hides, kept on this computer from one run to the next: the file
//! `cache/columns.json` next to the executable ([`file_in`]), read at every login ([`load`]) and
//! written at every change in a tab's `设置` menu ([`save`]).
//!
//! The file names each account by its 11 characters and lists the columns it hides
//! ([`HiddenColumns::items`]):
//!
//! ```json
//! {
//!   "accounts": {
//!     "A0010000001": ["orders.market", "positions.weight"]
//!   }
//! }
//! ```
//!
//! - An account the file does not name shows every column; showing every column again takes the
//!   account out of the file.
//! - A save reads the file again and changes only the account's own list, so the other accounts'
//!   lists stay as they are, also those an App running beside this one saved meanwhile. The file
//!   is written whole and renamed over the old one ([`cache_file::write_replacing`]), so a reader
//!   finds the old file or the new one, never a part of either.
//! - An item that names no column that can be hidden (one an earlier version had, or one written
//!   by hand) is left out when the account's list is read, and dropped at its next save. A file
//!   that is not such a list is read as naming no account and is replaced at the next save.
//! - `cache/` is no part of the package, so installing an update leaves it as it is
//!   ([`super::cache_file`]).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::cache_file;
use super::columns::HiddenColumns;

/// The file's name in `cache/`.
pub const FILE: &str = "columns.json";

/// The file kept for the App started from `exe_dir`.
pub fn file_in(exe_dir: &Path) -> PathBuf {
    cache_file::file_in(exe_dir, FILE)
}

/// The file's contents.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ColumnsFile {
    /// Each account's hidden columns, `table.column`
    #[serde(default)]
    accounts: BTreeMap<String, Vec<String>>,
}

impl ColumnsFile {
    /// Reads `text`; one that is not the file's JSON is an error.
    fn read(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// The text to write: indented JSON, one line per item, with a line end at the end.
    fn text(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into());
        text.push('\n');
        text
    }

    /// Makes `hidden` the list of `account`; one that hides nothing is taken out.
    fn set(&mut self, account: &str, hidden: &HiddenColumns) {
        let items = hidden.items();
        if items.is_empty() {
            self.accounts.remove(account);
        } else {
            self.accounts.insert(account.to_string(), items);
        }
    }
}

/// What reading the file for an account found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    /// The columns the account hides; none when the file does not name it
    pub hidden: HiddenColumns,
    /// The account's items that name no column that can be hidden, left out
    pub unknown: Vec<String>,
    /// Why the file could not be used (English, for the log); `None` also when there is no file
    pub problem: Option<String>,
}

/// Reads the columns `account` hides from the file at `path`. No file, or one that cannot be read,
/// shows every column.
pub fn load(path: &Path, account: &str) -> Loaded {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Loaded::default();
        }
        Err(e) => {
            return Loaded {
                problem: Some(format!("cannot be read: {e}")),
                ..Loaded::default()
            };
        }
    };
    match ColumnsFile::read(&text) {
        Ok(file) => {
            let items = file.accounts.get(account).map(Vec::as_slice).unwrap_or_default();
            let (hidden, unknown) = HiddenColumns::from_items(items.iter().map(String::as_str));
            Loaded {
                hidden,
                unknown,
                problem: None,
            }
        }
        Err(e) => Loaded {
            problem: Some(format!("is not a list of columns: {e}")),
            ..Loaded::default()
        },
    }
}

/// What a save did to the file.
#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    /// The account's list changed in the file, or the file was created
    Written,
    /// The file was not a list of columns, for this reason; it now holds only the account's list
    Replaced(String),
}

/// Keeps `hidden` as the columns `account` hides in the file at `path`, creating the file and its
/// folder when they are missing. A file that cannot be read is not written.
pub fn save(path: &Path, account: &str, hidden: &HiddenColumns) -> io::Result<Saved> {
    let (mut file, saved) = match std::fs::read_to_string(path) {
        Ok(text) => match ColumnsFile::read(&text) {
            Ok(file) => (file, Saved::Written),
            Err(e) => (ColumnsFile::default(), Saved::Replaced(e.to_string())),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (ColumnsFile::default(), Saved::Written),
        Err(e) => {
            return Err(e);
        }
    };
    file.set(account, hidden);
    cache_file::write_replacing(path, &file.text())?;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::columns::Table;

    const A: &str = "A0010000001";
    const B: &str = "A0010000002";

    fn hiding(columns: &[(Table, &str)]) -> HiddenColumns {
        let mut h = HiddenColumns::default();
        for (table, column) in columns {
            h.set(*table, column, false);
        }
        h
    }

    #[test]
    fn each_account_keeps_its_own_columns_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        assert_eq!(path, dir.path().join("cache").join("columns.json"));
        // No file yet: every column, nothing to say.
        assert_eq!(load(&path, A), Loaded::default());

        let a = hiding(&[(Table::Positions, "weight"), (Table::Orders, "market")]);
        assert_eq!(
            save(&path, A, &a).unwrap(),
            Saved::Written,
            "the folder and the file are created"
        );
        let b = hiding(&[(Table::Plan, "traded")]);
        assert_eq!(save(&path, B, &b).unwrap(), Saved::Written);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"accounts\": {\n    \"A0010000001\": [\n      \"orders.market\",\n      \"positions.weight\"\n    ],\n    \"A0010000002\": [\n      \"plan.traded\"\n    ]\n  }\n}\n"
        );
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1,
            "the temporary file is renamed"
        );
        assert_eq!(load(&path, A).hidden, a);
        assert_eq!(load(&path, B).hidden, b);
        assert_eq!(
            load(&path, "A0010000003"),
            Loaded::default(),
            "an account not named shows every column"
        );

        // Showing every column again takes the account out; the other one stays.
        save(&path, A, &HiddenColumns::default()).unwrap();
        assert_eq!(
            ColumnsFile::read(&std::fs::read_to_string(&path).unwrap())
                .unwrap()
                .accounts
                .keys()
                .collect::<Vec<_>>(),
            [B]
        );
        assert_eq!(load(&path, B).hidden, b);
    }

    #[test]
    fn a_save_keeps_what_another_app_saved_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        save(&path, A, &hiding(&[(Table::Funds, "used")])).unwrap();
        // Another App, of account B, writes the file in between.
        std::fs::write(
            &path,
            "{\"accounts\":{\"A0010000001\":[\"funds.used\"],\"A0010000002\":[\"notices.order\"]}}",
        )
        .unwrap();
        save(&path, A, &hiding(&[(Table::Funds, "limit")])).unwrap();
        assert_eq!(load(&path, B).hidden.value(), "notices.order");
        assert_eq!(load(&path, A).hidden.value(), "funds.limit");
    }

    #[test]
    fn unknown_items_and_a_broken_file_show_every_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Items an earlier version had, or written by hand, are left out; unknown fields are fine.
        std::fs::write(
            &path,
            "{\"version\":2,\"accounts\":{\"A0010000001\":[\"plan.level\",\"plan.instrument\",\"charts.x\"]}}",
        )
        .unwrap();
        let read = load(&path, A);
        assert_eq!(
            (read.hidden.value().as_str(), read.unknown.as_slice(), read.problem),
            (
                "plan.level",
                ["plan.instrument".to_string(), "charts.x".to_string()].as_slice(),
                None
            )
        );
        save(&path, A, &read.hidden).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"accounts\": {\n    \"A0010000001\": [\n      \"plan.level\"\n    ]\n  }\n}\n",
            "dropped at the save"
        );

        for broken in [
            "",
            "not json",
            "{\"accounts\":[]}",
            "{\"accounts\":{\"A0010000001\":\"plan.level\"}}",
        ] {
            std::fs::write(&path, broken).unwrap();
            let read = load(&path, A);
            assert_eq!(read.hidden, HiddenColumns::default(), "{broken:?}");
            assert!(
                read.problem
                    .as_deref()
                    .is_some_and(|p| p.starts_with("is not a list of columns")),
                "{broken:?}: {read:?}"
            );
            assert!(
                matches!(
                    save(&path, A, &hiding(&[(Table::Orders, "time")])).unwrap(),
                    Saved::Replaced(_)
                ),
                "{broken:?}"
            );
            assert_eq!(load(&path, A).hidden.value(), "orders.time", "{broken:?}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_written_stays_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        // `cache` is a file, so the folder cannot be made.
        std::fs::write(dir.path().join(cache_file::DIR), "x").unwrap();
        let path = file_in(dir.path());
        assert!(save(&path, A, &hiding(&[(Table::Orders, "time")])).is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join(cache_file::DIR)).unwrap(), "x");
        // A folder in the file's place cannot be read: it is not written either.
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path());
        std::fs::create_dir_all(&path).unwrap();
        assert!(load(&path, A).problem.is_some_and(|p| p.starts_with("cannot be read")));
        assert!(save(&path, A, &hiding(&[(Table::Orders, "time")])).is_err());
        assert!(path.is_dir());
    }
}
