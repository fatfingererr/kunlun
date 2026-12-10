//! The working folder of one account: `<root>/accounts/<account>/kunlun-chan/`. Everything the
//! program keeps for an account lives there; files are written whole and renamed over the old one,
//! so a reader finds the old file or the new one.

use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use kunlun_trading_app::model::cache_file::write_replacing;

/// Name of the folder below `accounts/<account>/`.
pub const DIR: &str = "kunlun-chan";
/// Subfolders made with the working folder.
const SUBDIRS: [&str; 4] = ["persona", "journal", "sessions", EXPLAINS_DIR];
/// The subfolder of the explanation scenes, one file for each chat reply.
const EXPLAINS_DIR: &str = "explains";

/// The files of the working folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkFile {
    /// The watch list shared by the player and the character
    Watchlist,
    /// Who sent each order
    Origins,
    /// What the character decided and what came of it
    Trades,
    /// The player's open buys, the tags counted today and the tags she wrote
    Player,
    /// The character's own state between runs
    State,
    /// What the player wrote about themselves
    UserMd,
    /// The player's own style rules for her explanations
    ExplainMd,
    /// The character's working rules
    AgentsMd,
    /// The settings of the model the character thinks with
    AiToml,
    /// What the character remembers
    Memory,
    /// The journal of one day
    Journal(NaiveDate),
    /// The drawings of the chart and the trash of the deleted ones
    Drawings,
    /// The copy of the drawings file kept from before the first write of a day
    DrawingsPrev,
    /// The scene of the explanation of the chat reply written at this time (microseconds)
    Explain(u64),
}

impl WorkFile {
    /// The path of the file below the working folder.
    pub fn relative(self) -> PathBuf {
        match self {
            WorkFile::Watchlist => PathBuf::from("watchlist.json"),
            WorkFile::Origins => PathBuf::from("origins.json"),
            WorkFile::Trades => PathBuf::from("trades.json"),
            WorkFile::Player => PathBuf::from("player.json"),
            WorkFile::State => PathBuf::from("state.json"),
            WorkFile::UserMd => Path::new("persona").join("USER.md"),
            WorkFile::ExplainMd => Path::new("persona").join("EXPLAIN.md"),
            WorkFile::AgentsMd => Path::new("persona").join("AGENTS.md"),
            WorkFile::AiToml => PathBuf::from("ai.toml"),
            WorkFile::Memory => PathBuf::from("memory.jsonl"),
            WorkFile::Journal(day) => Path::new("journal").join(format!("{}.md", day.format("%Y-%m-%d"))),
            WorkFile::Drawings => PathBuf::from("drawings.json"),
            WorkFile::DrawingsPrev => PathBuf::from("drawings.prev.json"),
            WorkFile::Explain(reply_us) => Path::new(EXPLAINS_DIR).join(format!("{reply_us}.json")),
        }
    }
}

/// The folder name of an account: its ASCII letters and digits as they are, any other character
/// as `_`.
pub fn account_dir(account: &str) -> String {
    let name: String = account
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if name.is_empty() {
        "_".to_string()
    } else {
        name
    }
}

/// The working folder of one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    dir: PathBuf,
}

impl Workspace {
    /// Opens `<root>/accounts/<account_dir>/kunlun-chan`, made with its subfolders when it is
    /// missing.
    pub fn open(root: &Path, account: &str) -> io::Result<Workspace> {
        let dir = root.join("accounts").join(account_dir(account)).join(DIR);
        for sub in SUBDIRS {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        Ok(Workspace { dir })
    }

    /// The folder itself.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The path of `file`.
    pub fn path(&self, file: WorkFile) -> PathBuf {
        self.dir.join(file.relative())
    }

    /// Writes `text` as the whole of `file`.
    pub fn write(&self, file: WorkFile, text: &str) -> io::Result<()> {
        write_replacing(&self.path(file), text)
    }

    /// Keeps a copy of `file` beside it as `<name>.bad`, replacing an older copy, and returns the
    /// copy's path. For a file that could not be read, before the program writes a new one.
    pub fn keep_bad(&self, file: WorkFile) -> io::Result<PathBuf> {
        let path = self.path(file);
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".bad");
        let bad = path.with_file_name(name);
        std::fs::copy(&path, &bad)?;
        Ok(bad)
    }

    /// When `file` was last written, in microseconds since the epoch; `None` when it does not exist
    /// or the system does not say.
    pub fn modified_us(&self, file: WorkFile) -> Option<u64> {
        let time = std::fs::metadata(self.path(file)).ok()?.modified().ok()?;
        let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
        u64::try_from(since.as_micros()).ok()
    }

    /// Deletes `file`; a file that is not there is not an error.
    pub fn remove(&self, file: WorkFile) -> io::Result<()> {
        match std::fs::remove_file(self.path(file)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The reply times of the explanation scenes in the folder, ascending. A file whose name is not
    /// a time is not one of them.
    pub fn explain_ids(&self) -> io::Result<Vec<u64>> {
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(self.dir.join(EXPLAINS_DIR))? {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if let Some(id) = name.strip_suffix(".json").and_then(|n| n.parse::<u64>().ok()) {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    /// The text of `file`; `None` when it does not exist.
    pub fn read(&self, file: WorkFile) -> io::Result<Option<String>> {
        match std::fs::read_to_string(self.path(file)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_dir_keeps_letters_and_digits_and_replaces_the_rest() {
        assert_eq!(account_dir("A0010000001"), "A0010000001");
        assert_eq!(account_dir("A001/../0006 x"), "A001____0006_x");
        assert_eq!(account_dir(""), "_");
        assert_eq!(account_dir("帐户1"), "__1");
    }

    #[test]
    fn a_bad_file_is_kept_beside_the_original_and_an_older_copy_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        ws.write(WorkFile::State, "first garbage").unwrap();
        let bad = ws.keep_bad(WorkFile::State).unwrap();
        assert_eq!(bad, ws.dir().join("state.json.bad"));
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "first garbage");
        ws.write(WorkFile::State, "second garbage").unwrap();
        ws.keep_bad(WorkFile::State).unwrap();
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "second garbage");
        assert_eq!(ws.read(WorkFile::State).unwrap().as_deref(), Some("second garbage"));
        // A file in a subfolder keeps its copy there.
        ws.write(WorkFile::UserMd, "x").unwrap();
        assert_eq!(
            ws.keep_bad(WorkFile::UserMd).unwrap(),
            ws.dir().join("persona").join("USER.md.bad")
        );
        // Nothing to keep: an error, not a panic.
        assert!(ws.keep_bad(WorkFile::Origins).is_err());
    }

    #[test]
    fn explanation_files_are_listed_by_their_reply_time_and_removed_without_complaint() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        assert!(ws.explain_ids().unwrap().is_empty());
        for id in [30u64, 4, 500] {
            ws.write(WorkFile::Explain(id), "{}").unwrap();
        }
        std::fs::write(ws.dir().join("explains").join("notes.json"), "x").unwrap();
        std::fs::write(ws.dir().join("explains").join("5.txt"), "x").unwrap();
        assert_eq!(ws.explain_ids().unwrap(), [4, 30, 500]);
        ws.remove(WorkFile::Explain(30)).unwrap();
        ws.remove(WorkFile::Explain(30)).unwrap();
        assert_eq!(ws.explain_ids().unwrap(), [4, 500]);
    }

    #[test]
    fn workspace_creates_its_folders_and_writes_files_whole() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A0010000001").unwrap();
        let dir = root.path().join("accounts").join("A0010000001").join("kunlun-chan");
        assert_eq!(ws.dir(), dir);
        for sub in ["persona", "journal", "sessions", "explains"] {
            assert!(dir.join(sub).is_dir(), "{sub}");
        }
        assert_eq!(ws.read(WorkFile::Watchlist).unwrap(), None);
        ws.write(WorkFile::Watchlist, "one").unwrap();
        ws.write(WorkFile::Watchlist, "two").unwrap();
        assert_eq!(ws.read(WorkFile::Watchlist).unwrap().as_deref(), Some("two"));
        let day = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        ws.write(WorkFile::Journal(day), "notes").unwrap();
        assert!(dir.join("journal").join("2026-12-08.md").is_file());
        assert_eq!(ws.path(WorkFile::UserMd), dir.join("persona").join("USER.md"));
        assert_eq!(ws.path(WorkFile::Explain(7)), dir.join("explains").join("7.json"));
        // No temporary file is left beside what was written.
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // Another account has a folder of its own.
        let other = Workspace::open(root.path(), "A0010000002").unwrap();
        assert_eq!(other.read(WorkFile::Watchlist).unwrap(), None);
    }
}
