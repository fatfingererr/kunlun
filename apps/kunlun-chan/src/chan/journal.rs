//! The journal of the day: `journal/YYYY-MM-DD.md` of the working folder, where the program writes
//! what she decided and what she wrote at the review. A day's file only grows.

use std::io;

use chrono::NaiveDate;

use crate::workspace::{WorkFile, Workspace};

/// The most characters of the day's journal that go into a prompt.
pub const RECAP_MAX: usize = 1500;

/// The date of the Shanghai day `day` (`YYYYMMDD`).
pub fn date_of(day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(i32::try_from(day / 10_000).ok()?, day / 100 % 100, day % 100)
}

/// One line of the journal: the time, then the text.
pub fn line(time: &str, text: &str) -> String {
    format!("- {time} {}\n", text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Adds `text` to the end of the journal of `day`.
pub fn append(ws: &Workspace, day: u32, text: &str) -> io::Result<()> {
    let date = date_of(day).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a date"))?;
    let old = ws.read(WorkFile::Journal(date))?.unwrap_or_default();
    let mut all = old;
    if all.is_empty() {
        all.push_str(&format!("# {}\n\n", date.format("%Y-%m-%d")));
    } else if !all.ends_with('\n') {
        all.push('\n');
    }
    all.push_str(text);
    if !text.ends_with('\n') {
        all.push('\n');
    }
    ws.write(WorkFile::Journal(date), &all)
}

/// The end of the journal of `day`, at most [`RECAP_MAX`] characters, from a whole line on.
pub fn recap(ws: &Workspace, day: u32) -> String {
    let Some(date) = date_of(day) else {
        return String::new();
    };
    let text = ws.read(WorkFile::Journal(date)).ok().flatten().unwrap_or_default();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= RECAP_MAX {
        return text.trim().to_string();
    }
    let tail: String = chars[chars.len() - RECAP_MAX..].iter().collect();
    match tail.find('\n') {
        Some(at) => tail[at + 1..].trim().to_string(),
        None => tail.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_of_a_day_grows_and_the_recap_is_its_end() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        assert_eq!(recap(&ws, 20_261_209), "");
        append(&ws, 20_261_209, &line("10:17", "买入  600519\n200 股")).unwrap();
        append(&ws, 20_261_209, "## 复盘\n今天不错\n").unwrap();
        let text = std::fs::read_to_string(ws.dir().join("journal").join("2026-12-09.md")).unwrap();
        assert_eq!(text, "# 2026-12-09\n\n- 10:17 买入 600519 200 股\n## 复盘\n今天不错\n");
        assert_eq!(recap(&ws, 20_261_209), text.trim());
        // Another day has its own file.
        assert_eq!(recap(&ws, 20_261_210), "");
        // A long journal is cut from a whole line.
        let long: String = (0..400)
            .map(|n| format!("- 10:00 第{n}行的内容，写得稍微长一些\n"))
            .collect();
        append(&ws, 20_261_211, &long).unwrap();
        let r = recap(&ws, 20_261_211);
        assert!(r.chars().count() <= RECAP_MAX);
        assert!(r.starts_with("- 10:00 第") && r.ends_with("内容，写得稍微长一些"));
        assert!(append(&ws, 20_261_313, "x").is_err());
    }
}
