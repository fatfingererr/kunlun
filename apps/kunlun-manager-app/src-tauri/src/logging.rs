//! Logging: one log file per run.
//!
//! The file lives in `logs/` next to the executable; when that folder cannot be created or
//! written, `logs/` in the app's local data folder (`%LOCALAPPDATA%\kunlun-manager-app\logs`) is
//! used, then `logs/` in the working directory, and the choice is recorded in the log. Lines use
//! common's `PrintkFormatter` (`<time> <LEVEL> <target> <module>:<line> <text>`) with timestamps
//! in the display time zone. The SDK's events go to the same file, and so do the window's own
//! messages (the `log_write` command). All log text is English; passwords and resume tokens are
//! never logged (the SDK redacts them in `Debug`).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use chrono::Utc;
use chrono_tz::Tz;
use kunlun_common::logging::PrintkFormatter;
use tracing_appender::non_blocking::{NonBlockingBuilder, WorkerGuard};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// Crates whose INFO output is noise for this application.
const QUIET_CRATES: &[&str] = &[
    "rustls",
    "tokio_rustls",
    "tokio_util",
    "mio",
    "tao",
    "wry",
    "tauri",
    "tracing",
];

/// Installed logging.
pub struct Logging {
    /// Log file of this run; `None` when no folder was writable.
    pub file: Option<PathBuf>,
    /// Folders that could not be used, for the log.
    pub failures: Vec<String>,
    /// Keeps the writer thread alive; dropping it flushes the file.
    _guard: Option<WorkerGuard>,
}

/// Folders tried for the log file, in order.
pub fn log_dirs(exe_dir: Option<&Path>, local_data: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in [
        exe_dir.map(|d| d.join("logs")),
        local_data.map(|d| d.join("logs")),
        Some(cwd.join("logs")),
    ]
    .into_iter()
    .flatten()
    {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// Creates `file_name` in the first usable folder; returns the file and one note per folder that
/// failed.
pub fn open_log_file(dirs: &[PathBuf], file_name: &str) -> (Option<(PathBuf, File)>, Vec<String>) {
    let mut failures = Vec::new();
    for dir in dirs {
        let path = dir.join(file_name);
        let opened =
            std::fs::create_dir_all(dir).and_then(|_| OpenOptions::new().write(true).create_new(true).open(&path));
        match opened {
            Ok(f) => {
                return (Some((path, f)), failures);
            }
            Err(e) => failures.push(format!("dir=\"{}\" err=\"{e}\"", dir.display())),
        }
    }
    (None, failures)
}

/// File name of this run's log: `kunlun-manager-app-<local time>-<pid>.log`.
pub fn file_name(tz: &str) -> String {
    let zone: Tz = tz.parse().unwrap_or(chrono_tz::UTC);
    format!(
        "kunlun-manager-app-{}-{}.log",
        Utc::now().with_timezone(&zone).format("%Y%m%d-%H%M%S"),
        std::process::id()
    )
}

/// Installs the global subscriber writing to the log file (when one can be created).
pub fn init(tz: &str, dirs: &[PathBuf]) -> Logging {
    let (opened, failures) = open_log_file(dirs, &file_name(tz));
    let (layer, guard, file) = match opened {
        Some((path, f)) => {
            let (writer, guard) = NonBlockingBuilder::default().lossy(false).finish(f);
            let layer = tracing_subscriber::fmt::layer()
                .event_format(PrintkFormatter::new(
                    TzTimer(tz.parse().unwrap_or(chrono_tz::UTC)),
                    false,
                ))
                .with_ansi(false)
                .with_writer(writer);
            (Some(layer), Some(guard), Some(path))
        }
        None => (None, None, None),
    };
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let rust_log = std::env::var("RUST_LOG").unwrap_or_default();
    for name in QUIET_CRATES.iter().filter(|n| !rust_log.contains(**n)) {
        if let Ok(d) = format!("{name}=warn").parse() {
            filter = filter.add_directive(d);
        }
    }
    let _ = tracing_subscriber::registry().with(filter).with(layer).try_init();
    Logging {
        file,
        failures,
        _guard: guard,
    }
}

/// Log timestamps in the display time zone.
struct TzTimer(Tz);

impl FormatTime for TzTimer {
    fn format_time(&self, w: &mut Writer<'_>) -> fmt::Result {
        write!(
            w,
            "{}",
            Utc::now().with_timezone(&self.0).format("%Y-%m-%dT%H:%M:%S%.6f%:z")
        )
    }
}

/// Most bytes read from the end of the log file for the window's log view.
pub const TAIL_BYTES: u64 = 256 * 1024;

/// The last `lines` complete lines of `path` (at most [`TAIL_BYTES`] are read).
pub fn tail(path: &Path, lines: usize) -> std::io::Result<Vec<String>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut all: Vec<&str> = text.lines().collect();
    if start > 0 && !all.is_empty() {
        // The first line read may start in the middle of a line.
        all.remove(0);
    }
    let skip = all.len().saturating_sub(lines);
    Ok(all[skip..].iter().map(|s| s.to_string()).collect())
}

/// One line of the window's own log (`log_write`), with a level the window chose.
pub fn write_from_window(level: &str, message: &str) {
    // Control characters would break the one-event-per-line format of the file.
    let text: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(4_000)
        .collect();
    match level {
        "error" => tracing::error!("manager.app: window {text}"),
        "warn" => tracing::warn!("manager.app: window {text}"),
        _ => tracing::info!("manager.app: window {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn falls_back_to_the_next_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let blocked = tmp.path().join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let dirs = vec![blocked.join("logs"), tmp.path().join("ok")];
        let (opened, failures) = open_log_file(&dirs, "a.log");
        let (path, _) = opened.unwrap();
        assert_eq!(path, tmp.path().join("ok").join("a.log"));
        assert_eq!(failures.len(), 1);
    }

    #[test]
    fn folders_are_tried_in_order_without_repeats() {
        let cwd = Path::new("/w");
        let d = log_dirs(Some(Path::new("/w")), Some(Path::new("/l")), cwd);
        assert_eq!(d, vec![PathBuf::from("/w/logs"), PathBuf::from("/l/logs")]);
        assert!(file_name("Asia/Shanghai").starts_with("kunlun-manager-app-"));
        assert!(file_name("Bad/Zone").ends_with(".log"));
    }

    #[test]
    fn the_tail_returns_the_last_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("x.log");
        let mut f = File::create(&p).unwrap();
        for i in 0..10 {
            writeln!(f, "line {i}").unwrap();
        }
        drop(f);
        assert_eq!(tail(&p, 3).unwrap(), vec!["line 7", "line 8", "line 9"]);
        assert_eq!(tail(&p, 100).unwrap().len(), 10);
        assert!(tail(&tmp.path().join("missing.log"), 3).is_err());
    }
}
