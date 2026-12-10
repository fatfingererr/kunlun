//! What the character keeps of her conversations in `<working folder>/sessions/`: the id of the
//! chat session and the hash of the persona it was made under, the chat history, the ledger of
//! failures and the log of what was sent.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::errors::ErrorClass;

/// Lines of the chat history kept in the file.
pub const CHAT_KEEP: usize = 500;

#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    session_id: String,
    agent: String,
    persona_sha: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredDecision {
    day: u32,
    session_id: String,
    agent: String,
    persona_sha: String,
}

/// The folder and what is in it.
#[derive(Debug, Clone)]
pub struct Sessions {
    dir: PathBuf,
}

/// What the stored session says about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reuse {
    /// There is none
    None,
    /// The persona or the agent changed; the stored one was dropped
    Dropped,
    /// It may be loaded again
    Keep,
}

impl Sessions {
    /// The files below `dir` (made when missing).
    pub fn new(dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(dir);
        Sessions { dir: dir.to_path_buf() }
    }

    /// The folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn chat_file(&self) -> PathBuf {
        self.dir.join("chat.json")
    }

    /// The stored chat session id when it was made by `agent` under the persona of `persona_sha`;
    /// a stored one made under another persona or agent is dropped.
    pub fn chat_session(&self, agent: &str, persona_sha: &str) -> (Reuse, Option<String>) {
        let Ok(text) = std::fs::read_to_string(self.chat_file()) else {
            return (Reuse::None, None);
        };
        match serde_json::from_str::<Stored>(&text) {
            Ok(s) if s.agent == agent && s.persona_sha == persona_sha => (Reuse::Keep, Some(s.session_id)),
            _ => {
                self.clear_chat_session();
                (Reuse::Dropped, None)
            }
        }
    }

    /// Stores the chat session id.
    pub fn save_chat_session(&self, id: &str, agent: &str, persona_sha: &str) {
        let stored = Stored {
            session_id: id.to_string(),
            agent: agent.to_string(),
            persona_sha: persona_sha.to_string(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&stored) {
            if let Err(e) = kunlun_trading_app::model::cache_file::write_replacing(&self.chat_file(), &text) {
                tracing::warn!("chan.brain: session.save.failed err=\"{e}\"");
            }
        }
    }

    /// Forgets the stored chat session.
    pub fn clear_chat_session(&self) {
        let _ = std::fs::remove_file(self.chat_file());
    }

    fn decision_file(&self) -> PathBuf {
        self.dir.join("decision.json")
    }

    /// The stored decision session id when it was made on `day` by `agent` under the persona of
    /// `persona_sha`; any other stored one is dropped.
    pub fn decision_session(&self, day: u32, agent: &str, persona_sha: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.decision_file()).ok()?;
        match serde_json::from_str::<StoredDecision>(&text) {
            Ok(s) if s.day == day && s.agent == agent && s.persona_sha == persona_sha => Some(s.session_id),
            _ => {
                self.clear_decision_session();
                None
            }
        }
    }

    /// Stores the decision session id of `day`.
    pub fn save_decision_session(&self, day: u32, id: &str, agent: &str, persona_sha: &str) {
        let stored = StoredDecision {
            day,
            session_id: id.to_string(),
            agent: agent.to_string(),
            persona_sha: persona_sha.to_string(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&stored) {
            if let Err(e) = kunlun_trading_app::model::cache_file::write_replacing(&self.decision_file(), &text) {
                tracing::warn!("chan.brain: session.save.failed err=\"{e}\"");
            }
        }
    }

    /// Forgets the stored decision session.
    pub fn clear_decision_session(&self) {
        let _ = std::fs::remove_file(self.decision_file());
    }

    /// Keeps a note of a session that was dropped for being corrupt.
    pub fn quarantine(&self, session_id: &str, class: ErrorClass, now_us: u64) {
        let dir = self.dir.join("quarantine");
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let note = serde_json::json!({"ts": now_us, "session_id": session_id, "class": class.name()});
        let _ = std::fs::write(dir.join(format!("{now_us}.json")), note.to_string());
    }

    /// Adds a line to the ledger of failures: when, which class, which scene, which attempt. Never
    /// what was said.
    pub fn log_error(&self, now_us: u64, class: ErrorClass, scene: &str, attempt: u32) {
        let line = serde_json::json!({"ts": now_us, "class": class.name(), "scene": scene, "attempt": attempt});
        self.append("errors.jsonl", &line.to_string());
    }

    /// Adds a line to the log of what was sent: the final text of one outgoing message.
    pub fn log_sent(&self, day: &str, now_us: u64, kind: &str, text: &str) {
        let line = serde_json::json!({"ts": now_us, "kind": kind, "text": text});
        self.append(&format!("sent-{day}.jsonl"), &line.to_string());
    }

    /// Removes the logs of what was sent older than `keep_days` days before `today` (`YYYYMMDD`).
    /// `keep_days == 0` removes them all.
    pub fn prune_sent(&self, today: chrono::NaiveDate, keep_days: u32) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(day) = name
                .strip_prefix("sent-")
                .and_then(|n| n.strip_suffix(".jsonl"))
                .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y%m%d").ok())
            else {
                continue;
            };
            let age = today.signed_duration_since(day).num_days();
            if keep_days == 0 || age >= i64::from(keep_days) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn append(&self, name: &str, line: &str) {
        let result = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(name))
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = result {
            tracing::warn!("chan.brain: sessions.write.failed file={name} err=\"{e}\"");
        }
    }

    /// Adds one line to the chat history.
    pub fn append_chat(&self, entry: &ChatEntry) {
        if let Ok(line) = serde_json::to_string(entry) {
            self.append("chat.jsonl", &line);
        }
    }

    /// The last `n` lines of the chat history, oldest first; the file is cut to [`CHAT_KEEP`]
    /// lines when it has grown past twice that.
    pub fn load_chat(&self, n: usize) -> Vec<ChatEntry> {
        let path = self.dir.join("chat.jsonl");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let all: Vec<ChatEntry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        if all.len() > 2 * CHAT_KEEP {
            let kept = &all[all.len() - CHAT_KEEP..];
            let body: String = kept
                .iter()
                .filter_map(|e| serde_json::to_string(e).ok())
                .map(|l| l + "\n")
                .collect();
            let _ = kunlun_trading_app::model::cache_file::write_replacing(&path, &body);
        }
        let from = all.len().saturating_sub(n);
        all[from..].to_vec()
    }
}

/// One line of the chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatEntry {
    /// When (unix microseconds)
    pub ts: u64,
    /// Whether the player said it (otherwise the character)
    pub player: bool,
    /// What was said
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persona_hash_changing_drops_the_stored_session() {
        let dir = tempfile::tempdir().unwrap();
        let s = Sessions::new(&dir.path().join("sessions"));
        assert_eq!(s.chat_session("kimi", "h1"), (Reuse::None, None));
        s.save_chat_session("sess-1", "kimi", "h1");
        assert_eq!(s.chat_session("kimi", "h1"), (Reuse::Keep, Some("sess-1".into())));
        // Another persona: dropped, and gone for good.
        assert_eq!(s.chat_session("kimi", "h2"), (Reuse::Dropped, None));
        assert_eq!(s.chat_session("kimi", "h1"), (Reuse::None, None));
        // Another agent: dropped too.
        s.save_chat_session("sess-2", "kimi", "h1");
        assert_eq!(s.chat_session("other", "h1").0, Reuse::Dropped);
        // A file that is not the stored shape is dropped.
        std::fs::write(s.dir().join("chat.json"), "nonsense").unwrap();
        assert_eq!(s.chat_session("kimi", "h1").0, Reuse::Dropped);
    }

    #[test]
    fn the_ledger_holds_no_text_and_old_sent_logs_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let s = Sessions::new(dir.path());
        s.log_error(5, ErrorClass::Timeout, "chat", 1);
        let ledger = std::fs::read_to_string(dir.path().join("errors.jsonl")).unwrap();
        assert!(ledger.contains("\"timeout\"") && ledger.contains("\"chat\""));
        s.log_sent("20261201", 1, "prompt", "old");
        s.log_sent("20261206", 2, "prompt", "recent");
        s.log_sent("20261207", 3, "prompt", "today");
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        s.prune_sent(today, 3);
        assert!(!dir.path().join("sent-20261201.jsonl").exists());
        assert!(dir.path().join("sent-20261206.jsonl").exists());
        s.prune_sent(today, 0);
        assert!(!dir.path().join("sent-20261207.jsonl").exists());
        s.quarantine("abc", ErrorClass::CorruptSession, 9);
        assert!(dir.path().join("quarantine").join("9.json").is_file());
    }

    #[test]
    fn the_chat_history_comes_back_newest_last() {
        let dir = tempfile::tempdir().unwrap();
        let s = Sessions::new(dir.path());
        for i in 0..7u64 {
            s.append_chat(&ChatEntry {
                ts: i,
                player: i % 2 == 0,
                text: format!("m{i}"),
            });
        }
        let last = s.load_chat(3);
        assert_eq!(
            last.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            ["m4", "m5", "m6"]
        );
        assert_eq!(s.load_chat(50).len(), 7);
    }
}
