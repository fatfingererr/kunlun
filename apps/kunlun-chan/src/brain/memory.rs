//! What the character remembers: one line of JSON per note in `memory.jsonl`, found again by the
//! words it shares with a query, the older the weaker.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The file grows to this size before the oldest notes are dropped.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// The notes kept when the file was too big.
pub const KEEP_NOTES: usize = 2000;
/// Days in which the weight of a note halves.
pub const HALF_LIFE_DAYS: f64 = 30.0;
const DAY_US: f64 = 86_400_000_000.0;

/// One note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryItem {
    /// When it was written (unix microseconds)
    pub ts: u64,
    /// The text
    pub text: String,
    /// Tags
    #[serde(default)]
    pub tags: Vec<String>,
}

/// A note found for a query.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryHit {
    /// When the note was written (unix microseconds)
    pub ts: u64,
    /// The text
    pub text: String,
    /// Tags
    pub tags: Vec<String>,
    /// Overlap with the query times the weight of its age
    pub score: f64,
}

/// A store of notes.
pub trait MemoryStore {
    /// Keeps a note.
    fn remember(&mut self, text: &str, tags: &[String], now_us: u64) -> io::Result<()>;
    /// The `limit` best notes for `query` at `now_us`.
    fn search(&self, query: &str, limit: usize, now_us: u64) -> Vec<MemoryHit>;
}

/// The words of a text: lower-cased alphanumeric runs, and for Han text each character and each
/// pair of neighbours.
pub fn tokens(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut word = String::new();
    let mut han: Vec<char> = Vec::new();
    let flush_word = |word: &mut String, out: &mut BTreeSet<String>| {
        if !word.is_empty() {
            out.insert(std::mem::take(word));
        }
    };
    let flush_han = |han: &mut Vec<char>, out: &mut BTreeSet<String>| {
        for (i, c) in han.iter().enumerate() {
            out.insert(c.to_string());
            if let Some(n) = han.get(i + 1) {
                out.insert(format!("{c}{n}"));
            }
        }
        han.clear();
    };
    for c in text.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&c) {
            flush_word(&mut word, &mut out);
            han.push(c);
        } else if c.is_alphanumeric() {
            flush_han(&mut han, &mut out);
            word.extend(c.to_lowercase());
        } else {
            flush_word(&mut word, &mut out);
            flush_han(&mut han, &mut out);
        }
    }
    flush_word(&mut word, &mut out);
    flush_han(&mut han, &mut out);
    out
}

/// The notes of `memory.jsonl`, kept in memory too.
#[derive(Debug)]
pub struct JsonlMemory {
    path: PathBuf,
    items: Vec<MemoryItem>,
}

impl JsonlMemory {
    /// The notes of `path`; a missing file is no notes, a line that is not a note is skipped.
    pub fn open(path: &Path) -> JsonlMemory {
        let items = std::fs::read_to_string(path)
            .map(|text| {
                text.lines()
                    .filter_map(|l| serde_json::from_str::<MemoryItem>(l).ok())
                    .collect()
            })
            .unwrap_or_default();
        JsonlMemory {
            path: path.to_path_buf(),
            items,
        }
    }

    /// The notes, oldest first.
    pub fn items(&self) -> &[MemoryItem] {
        &self.items
    }

    fn rewrite(&self) -> io::Result<()> {
        let mut text = String::new();
        for item in &self.items {
            text.push_str(&serde_json::to_string(item).map_err(io::Error::other)?);
            text.push('\n');
        }
        kunlun_trading_app::model::cache_file::write_replacing(&self.path, &text)
    }
}

impl MemoryStore for JsonlMemory {
    fn remember(&mut self, text: &str, tags: &[String], now_us: u64) -> io::Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        let item = MemoryItem {
            ts: now_us,
            text: text.to_string(),
            tags: tags.to_vec(),
        };
        let line = serde_json::to_string(&item).map_err(io::Error::other)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.path)?;
            writeln!(f, "{line}")?;
        }
        self.items.push(item);
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if size > MAX_BYTES && self.items.len() > KEEP_NOTES {
            let drop = self.items.len() - KEEP_NOTES;
            self.items.drain(..drop);
            self.rewrite()?;
        }
        Ok(())
    }

    fn search(&self, query: &str, limit: usize, now_us: u64) -> Vec<MemoryHit> {
        let q = tokens(query);
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<MemoryHit> = self
            .items
            .iter()
            .filter_map(|item| {
                let mut words = tokens(&item.text);
                for t in &item.tags {
                    words.extend(tokens(t));
                }
                let shared = q.intersection(&words).count();
                if shared == 0 {
                    return None;
                }
                let overlap = shared as f64 / q.len() as f64;
                let age_days = now_us.saturating_sub(item.ts) as f64 / DAY_US;
                let score = overlap * 0.5f64.powf(age_days / HALF_LIFE_DAYS);
                Some(MemoryHit {
                    ts: item.ts,
                    text: item.text.clone(),
                    tags: item.tags.clone(),
                    score,
                })
            })
            .collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.ts.cmp(&a.ts)));
        hits.truncate(limit);
        hits
    }
}

/// The heading of the part of `USER.md` the character writes in.
pub const USER_SECTION: &str = "## 她累积";

/// `user_md` with `text` added as a line under [`USER_SECTION`], which is made when missing.
pub fn append_to_user_md(user_md: &str, text: &str) -> String {
    let line = format!("- {}", text.trim().replace('\n', " "));
    let mut lines: Vec<&str> = user_md.lines().collect();
    match lines.iter().position(|l| l.trim() == USER_SECTION) {
        Some(at) => {
            let end = lines[at + 1..]
                .iter()
                .position(|l| l.starts_with("## "))
                .map_or(lines.len(), |p| at + 1 + p);
            // After the last non-blank line of the section.
            let mut insert = end;
            while insert > at + 1 && lines[insert - 1].trim().is_empty() {
                insert -= 1;
            }
            lines.insert(insert, &line);
            let mut out = lines.join("\n");
            out.push('\n');
            out
        }
        None => {
            let mut out = user_md.trim_end().to_string();
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(USER_SECTION);
            out.push('\n');
            out.push_str(&line);
            out.push('\n');
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000_000;

    #[test]
    fn tokens_split_words_and_pair_up_han_characters() {
        let t = tokens("Buy 600519 on dip，茅台回调");
        for w in ["buy", "600519", "on", "dip", "茅", "台", "茅台", "回调", "调"] {
            assert!(t.contains(w), "{w}");
        }
        assert!(t.contains("台回"));
    }

    #[test]
    fn memory_search_ranks_by_overlap_and_decays_with_age() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.jsonl");
        let now = 100 * DAY;
        let mut m = JsonlMemory::open(&path);
        m.remember(
            "player prefers small positions in banks",
            &["style".into()],
            now - 60 * DAY,
        )
        .unwrap();
        m.remember("player prefers small positions in banks", &[], now - DAY)
            .unwrap();
        m.remember("player dislikes chasing limit-up", &[], now - DAY).unwrap();
        m.remember("unrelated note about weather", &[], now).unwrap();
        let hits = m.search("small positions", 10, now);
        assert_eq!(hits.len(), 2);
        // The same text: the newer one first, and the 60-day-old one weighs a quarter of it.
        assert_eq!(hits[0].ts, now - DAY);
        let ratio = hits[1].score / hits[0].score;
        assert!((ratio - 0.25 * 0.5f64.powf(-1.0 / 30.0)).abs() < 1e-9, "{ratio}");
        // More shared words ranks higher at the same age.
        let hits = m.search("player dislikes chasing", 10, now);
        assert_eq!(hits[0].text, "player dislikes chasing limit-up");
        // The tags are searched too; the limit cuts; no shared word, no hit; an empty query finds nothing.
        assert_eq!(m.search("style", 10, now).len(), 1);
        assert_eq!(m.search("player", 1, now).len(), 1);
        assert!(m.search("zzz", 10, now).is_empty());
        assert!(m.search("  ", 10, now).is_empty());
        // The notes come back from the file.
        let again = JsonlMemory::open(&path);
        assert_eq!(again.items().len(), 4);
        assert_eq!(again.search("small positions", 10, now).len(), 2);
    }

    #[test]
    fn a_big_file_keeps_only_the_newest_notes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.jsonl");
        let mut m = JsonlMemory::open(&path);
        let big = "x".repeat(600);
        for i in 0..(KEEP_NOTES + 1600) {
            m.remember(&format!("{big} {i}"), &[], i as u64).unwrap();
        }
        // Cut to the newest notes once the file passed its size; the ones added after stay.
        assert!(
            (KEEP_NOTES..KEEP_NOTES + 1600).contains(&m.items().len()),
            "{}",
            m.items().len()
        );
        assert!(m
            .items()
            .last()
            .unwrap()
            .text
            .ends_with(&format!("{}", KEEP_NOTES + 1599)));
        assert!(std::fs::metadata(&path).unwrap().len() < MAX_BYTES);
        assert_eq!(JsonlMemory::open(&path).items().len(), m.items().len());
    }

    #[test]
    fn memory_remember_user_scope_appends_to_user_md() {
        let base = "# USER\n\nname unknown\n\n## 她累积\n- first\n\n## other\ntext\n";
        let out = append_to_user_md(base, "likes quiet markets");
        assert_eq!(
            out,
            "# USER\n\nname unknown\n\n## 她累积\n- first\n- likes quiet markets\n\n## other\ntext\n"
        );
        // No section yet: it is made at the end.
        let out = append_to_user_md("# USER\n", "a\nb");
        assert_eq!(out, "# USER\n\n## 她累积\n- a b\n");
        assert_eq!(append_to_user_md("", "x"), "## 她累积\n- x\n");
    }
}
