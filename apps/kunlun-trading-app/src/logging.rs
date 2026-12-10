//! Logging: one log file per run, plus the on-screen system log.
//!
//! The log file lives in `logs/` next to the executable; when that directory cannot be
//! created or written, `logs/` in the working directory is used instead, and the choice is
//! recorded in the log. Lines use common's `PrintkFormatter` (`<time> <LEVEL> <target>
//! <module>:<line> <text>`), with timestamps in the display time zone so that the file and
//! the screen agree. Every INFO-and-above event, including the SDK's, is also copied into
//! the on-screen buffer. All log text is English.

use std::fmt::{self, Write as _};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kunlun_common::logging::PrintkFormatter;
use tracing::field::{Field, Visit};
use tracing::{Level, Subscriber};
use tracing_appender::non_blocking::{NonBlockingBuilder, WorkerGuard};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::model::log::{LogBuffer, LogLevel};
use crate::model::timefmt::{file_stamp, log_stamp, now_us};

/// On-screen log shared between the logging layer and the window.
pub type SharedLog = Arc<Mutex<LogBuffer>>;

/// Crates whose INFO output is noise for this application.
const QUIET_CRATES: &[&str] = &[
    "rustls",
    "tokio_rustls",
    "tokio_util",
    "mio",
    "winit",
    "glutin",
    "glutin_winit",
    "egui_glow",
    "egui_winit",
    "arboard",
    "sctk",
    "smithay_client_toolkit",
    "calloop",
];

/// Installed logging.
pub struct Logging {
    /// Log file of this run; `None` when no directory was writable
    pub file: Option<PathBuf>,
    /// On-screen log
    pub buffer: SharedLog,
    /// Keeps the file writer thread alive; dropping it flushes the file
    _guard: Option<WorkerGuard>,
}

/// Directories tried for the log file, in order.
pub fn log_dirs(exe_dir: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = exe_dir.map(|d| d.join("logs")).into_iter().collect();
    let fallback = cwd.join("logs");
    if !dirs.contains(&fallback) {
        dirs.push(fallback);
    }
    dirs
}

/// Creates `file_name` in the first usable directory; returns the file and one note per
/// directory that failed.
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

/// Prefix of the trading App's log file names.
const FILE_PREFIX: &str = "kunlun-trading-app";

/// Name of a log file: `<prefix>-<stamp>-<pid>.log`.
fn file_name(prefix: &str, stamp: &str, pid: u32) -> String {
    format!("{prefix}-{stamp}-{pid}.log")
}

/// Installs the global subscriber with the trading App's file name prefix.
pub fn init(tz: &str, exe_dir: Option<&Path>, cwd: &Path) -> Logging {
    init_named(FILE_PREFIX, tz, exe_dir, cwd)
}

/// Installs the global subscriber: the log file `<prefix>-<stamp>-<pid>.log` (if one can be
/// created) and the screen.
pub fn init_named(prefix: &str, tz: &str, exe_dir: Option<&Path>, cwd: &Path) -> Logging {
    let buffer: SharedLog = Arc::new(Mutex::new(LogBuffer::default()));
    let file_name = file_name(prefix, &file_stamp(now_us(), tz), std::process::id());
    let dirs = log_dirs(exe_dir, cwd);
    let (opened, failures) = open_log_file(&dirs, &file_name);

    let (file_layer, guard, file) = match opened {
        Some((path, f)) => {
            let (writer, guard) = NonBlockingBuilder::default().lossy(false).finish(f);
            let layer = tracing_subscriber::fmt::layer()
                .event_format(PrintkFormatter::new(TzTimer(tz.to_string()), false))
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
    let installed = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(ScreenLayer(buffer.clone()))
        .try_init();

    if let Err(e) = installed {
        push(
            &buffer,
            LogLevel::Warn,
            format!("gui.log: subscriber.not_installed err=\"{e}\""),
        );
    }
    for failure in &failures {
        tracing::warn!("gui.log: dir.unusable {failure}");
    }
    match &file {
        Some(path) => {
            let fallback = !failures.is_empty();
            tracing::info!(
                "gui.log: file path=\"{}\" fallback_to_working_dir={fallback}",
                path.display()
            );
        }
        None => tracing::error!("gui.log: file.none note=\"no writable log directory; logging to the screen only\""),
    }
    Logging {
        file,
        buffer,
        _guard: guard,
    }
}

fn push(buffer: &SharedLog, level: LogLevel, text: String) {
    if let Ok(mut b) = buffer.lock() {
        b.push(now_us(), level, text);
    }
}

/// Log file timestamps in the display time zone.
struct TzTimer(String);

impl FormatTime for TzTimer {
    fn format_time(&self, w: &mut Writer<'_>) -> fmt::Result {
        w.write_str(&log_stamp(now_us(), &self.0))
    }
}

/// Copies INFO-and-above events into the on-screen buffer.
struct ScreenLayer(SharedLog);

impl<S: Subscriber> Layer<S> for ScreenLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let level = match *event.metadata().level() {
            Level::ERROR => LogLevel::Error,
            Level::WARN => LogLevel::Warn,
            Level::INFO => LogLevel::Info,
            _ => {
                return;
            }
        };
        let mut text = Message::default();
        event.record(&mut text);
        push(&self.0, level, text.0);
    }
}

/// Collects the message and any structured fields of an event.
#[derive(Default)]
struct Message(String);

impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.insert_str(0, value);
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0.insert_str(0, &format!("{value:?}"));
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_the_next_directory() {
        let tmp = tempfile::tempdir().unwrap();
        // A plain file where the first directory should be makes that directory unusable.
        let blocked = tmp.path().join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let dirs = vec![blocked.join("logs"), tmp.path().join("logs")];
        let (opened, failures) = open_log_file(&dirs, "run.log");
        let (path, _f) = opened.expect("second directory works");
        assert_eq!(path, tmp.path().join("logs").join("run.log"));
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("blocked"), "{failures:?}");
    }

    #[test]
    fn the_log_file_name_starts_with_the_given_prefix() {
        assert_eq!(
            file_name("kunlun-chan", "20261207-101500", 42),
            "kunlun-chan-20261207-101500-42.log"
        );
        // `init` keeps the trading App's own prefix.
        assert!(file_name(FILE_PREFIX, "20261207-101500", 7).starts_with("kunlun-trading-app-"));
    }

    #[test]
    fn exe_directory_comes_first() {
        let dirs = log_dirs(Some(Path::new("/app")), Path::new("/work"));
        assert_eq!(dirs, vec![PathBuf::from("/app/logs"), PathBuf::from("/work/logs")]);
        assert_eq!(log_dirs(Some(Path::new("/w")), Path::new("/w")).len(), 1);
    }
}
