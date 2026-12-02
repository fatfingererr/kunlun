//! Bounded in-memory log shown in the system tab.
//!
//! Lines are English, like the log file they mirror, and are shown in the line format of the
//! kunlun services ([`LogLine::display`]). The buffer keeps the newest [`LOG_CAPACITY`]
//! lines and counts the ones it had to drop.

use std::collections::VecDeque;

use super::timefmt::log_stamp;

/// Lines kept on screen.
pub const LOG_CAPACITY: usize = 2_000;

/// Severity of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// Something failed
    Error,
    /// Something unusual
    Warn,
    /// Normal progress
    Info,
}

impl LogLevel {
    /// Level name as the service logs print it.
    pub const fn label(self) -> &'static str {
        match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
        }
    }
}

/// One line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Time (unix microseconds)
    pub ts_us: u64,
    /// Severity
    pub level: LogLevel,
    /// Text
    pub text: String,
}

impl LogLine {
    /// The line as the kunlun services write it: date and time to the microsecond in `tz`,
    /// the level right-aligned to five characters, then the text, such as
    /// `2026-10-30T14:46:45.130443  INFO gui.app: logout`.
    pub fn display(&self, tz: &str) -> String {
        format!("{} {:>5} {}", log_stamp(self.ts_us, tz), self.level.label(), self.text)
    }
}

/// Ring buffer of log lines, oldest first.
#[derive(Debug)]
pub struct LogBuffer {
    lines: VecDeque<LogLine>,
    capacity: usize,
    dropped: u64,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::with_capacity(LOG_CAPACITY)
    }
}

impl LogBuffer {
    /// Buffer keeping at most `capacity` lines (at least one).
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            lines: VecDeque::with_capacity(capacity.min(4096)),
            capacity,
            dropped: 0,
        }
    }

    /// Appends a line, dropping the oldest when full.
    pub fn push(&mut self, ts_us: u64, level: LogLevel, text: impl Into<String>) {
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(LogLine {
            ts_us,
            level,
            text: text.into(),
        });
    }

    /// Number of lines held.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Line `i`, oldest first.
    pub fn get(&self, i: usize) -> Option<&LogLine> {
        self.lines.get(i)
    }

    /// Lines dropped because the buffer was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_lines() {
        let mut b = LogBuffer::with_capacity(3);
        for i in 0..5 {
            b.push(i, LogLevel::Info, format!("line {i}"));
        }
        assert_eq!(b.len(), 3);
        assert_eq!(b.dropped(), 2);
        assert_eq!(b.get(0).unwrap().text, "line 2");
        assert_eq!(b.get(2).unwrap().text, "line 4");
    }

    #[test]
    fn lines_follow_the_service_log_format() {
        // 2026-10-29 12:00:00.123456 UTC
        let line = |level| LogLine {
            ts_us: 1_793_275_200_123_456,
            level,
            text: "gui.app: logout".into(),
        };
        assert_eq!(
            line(LogLevel::Info).display("UTC"),
            "2026-10-29T12:00:00.123456  INFO gui.app: logout"
        );
        assert_eq!(
            line(LogLevel::Warn).display("Asia/Shanghai"),
            "2026-10-29T20:00:00.123456  WARN gui.app: logout"
        );
        assert_eq!(
            line(LogLevel::Error).display("UTC"),
            "2026-10-29T12:00:00.123456 ERROR gui.app: logout"
        );
    }
}
