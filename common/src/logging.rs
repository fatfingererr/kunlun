//! Unified logging setup with microsecond timestamps, configurable time zone (UTC by default),
//! nonblocking output, and a `log` bridge.

use std::fmt;
use std::io::IsTerminal;
use std::sync::OnceLock;
use time::macros::format_description;
use tracing::Subscriber;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::OffsetTime;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

/// Keeps the `tracing_appender::non_blocking` background writer thread alive.
///
/// Dropping `WorkerGuard` joins and stops the thread, discarding later channel writes.
/// This static slot retains it for the process lifetime. Repeated `init_logging` calls,
/// such as in tests, may fail to set the slot again; that failure is safe to ignore.
static LOG_WORKER_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

// Custom tracing-subscriber formatter: rewrite `<module>: <flow> ...` at the start
// of a message as `<module>:<line> <flow> ...`, using the tracing metadata line number.
//
// A caller writes `info!("account.main: svc.foo k={var}");` and the output becomes
// `2026-01-05T08:00:00.000000 INFO account.main:1013 svc.foo k=...`.

/// Printk formatter that combines the `<module>` before the first `": "` with
/// tracing metadata `line()` as `<module>:<loc>`.
pub struct PrintkFormatter<T> {
    timer: T,
    with_ansi: bool,
}

impl<T> PrintkFormatter<T> {
    pub fn new(timer: T, with_ansi: bool) -> Self {
        Self { timer, with_ansi }
    }
}

impl<S, N, T> FormatEvent<S, N> for PrintkFormatter<T>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
    T: tracing_subscriber::fmt::time::FormatTime,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> fmt::Result {
        // 1) Timestamp.
        if self.timer.format_time(&mut writer).is_err() {
            writer.write_str("(time-error)")?;
        }
        writer.write_char(' ')?;

        // 2) Level as plain text without ANSI styling.
        let metadata = event.metadata();
        let level_str = match *metadata.level() {
            tracing::Level::ERROR => "ERROR",
            tracing::Level::WARN => "WARN",
            tracing::Level::INFO => "INFO",
            tracing::Level::DEBUG => "DEBUG",
            tracing::Level::TRACE => "TRACE",
        };
        writer.write_str(level_str)?;
        writer.write_char(' ')?;

        // 3) Target, retained for RUST_LOG filtering rather than displayed as a module.
        writer.write_str(metadata.target())?;
        writer.write_char(' ')?;

        // 4) Extract the message from event fields through ExtractMessageVisitor;
        //    tracing-subscriber has no direct raw-message accessor.
        let line = metadata.line();
        let mut visitor = MessageExtractor {
            message: String::new(),
            extra_fields: String::new(),
        };
        event.record(&mut visitor);

        // 5) Rewrite `<module>: <rest>` as `<module>:<line> <rest>`.
        rewrite_printk_message(&visitor.message, line, &mut writer)?;

        // 6) Output additional structured fields beyond the message.
        if !visitor.extra_fields.is_empty() {
            writer.write_char(' ')?;
            writer.write_str(&visitor.extra_fields)?;
        }

        writeln!(writer)?;
        let _ = ctx;
        let _ = self.with_ansi;
        Ok(())
    }
}

/// Extract the event's `message` and other fields.
struct MessageExtractor {
    message: String,
    extra_fields: String,
}

impl tracing::field::Visit for MessageExtractor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            // `info!("foo {x}")` stores the expanded string in the message field.
            self.message = format!("{:?}", value);
            // record_debug wraps strings in Debug formatting; remove surrounding quotes.
            if self.message.starts_with('"') && self.message.ends_with('"') && self.message.len() >= 2 {
                self.message = self.message[1..self.message.len() - 1].to_string();
                // Restore escaped characters, including `\"`, `\n`, `\t`, and `\\`.
                self.message = unescape_basic(&self.message);
            }
        } else {
            // Accumulate other structured fields in extra_fields.
            if !self.extra_fields.is_empty() {
                self.extra_fields.push(' ');
            }
            let _ = std::fmt::Write::write_fmt(&mut self.extra_fields, format_args!("{}={:?}", field.name(), value));
        }
    }
}

fn unescape_basic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('"') => {
                    out.push('"');
                    chars.next();
                }
                Some('\\') => {
                    out.push('\\');
                    chars.next();
                }
                Some('n') => {
                    out.push('\n');
                    chars.next();
                }
                Some('t') => {
                    out.push('\t');
                    chars.next();
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Rewrite `<module>: <flow> ...` as `<module>:<line> <flow> ...`.
/// If parsing fails because `: ` is absent, print the original message.
fn rewrite_printk_message(message: &str, line: Option<u32>, writer: &mut Writer<'_>) -> fmt::Result {
    // Find the first `": "`.
    if let Some(colon_pos) = message.find(": ") {
        let module = &message[..colon_pos];
        let rest = &message[colon_pos + 2..];

        // The module must contain only valid characters.
        if is_module_chars(module) {
            writer.write_str(module)?;
            writer.write_char(':')?;
            if let Some(l) = line {
                let _ = std::fmt::Write::write_fmt(writer, format_args!("{}", l));
            }
            writer.write_char(' ')?;
            writer.write_str(rest)?;
            return Ok(());
        }
    }
    // Fall back to the original message.
    writer.write_str(message)
}

fn is_module_chars(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_')
}

/// Logging configuration (`[logging]`).
///
/// ```toml
/// [logging]
/// utc_offset_hours = 0      # Timestamp time-zone offset; default 0 (UTC).
/// level = "info"            # Default level when RUST_LOG is unset.
/// ansi = false              # When omitted, infer from whether stdout is a terminal.
/// ```
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    /// Timestamp offset from UTC in hours (-23..=23).
    pub utc_offset_hours: i8,
    /// Default level; `RUST_LOG` takes precedence when set.
    pub level: String,
    /// Whether to emit ANSI colors; `None` selects automatically.
    pub ansi: Option<bool>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            utc_offset_hours: 0,
            level: "info".to_string(),
            ansi: None,
        }
    }
}

impl LoggingConfig {
    /// Convert to `time::UtcOffset`, returning `Err(original_value)` if out of range.
    pub fn utc_offset(&self) -> Result<time::UtcOffset, i8> {
        time::UtcOffset::from_hms(self.utc_offset_hours, 0, 0).map_err(|_| self.utc_offset_hours)
    }
}

/// Initialize logging with UTC and `info` defaults for tools and tests.
pub fn init_default_logging() {
    init_logging(&LoggingConfig::default());
}

/// Initialize the unified logging system.
///
/// - Timestamps have microsecond precision and use `utc_offset_hours` (UTC by default).
///   An invalid offset falls back to UTC and emits a warning on stderr.
/// - `RUST_LOG` takes precedence over `level`.
/// - Nonblocking stdout may drop a few log entries during bursts to avoid blocking services.
/// - A bridge routes `log` macros through `tracing` for consistent output.
/// - Repeated calls, common in tests, do not panic; installation failures are reported on stderr.
pub fn init_logging(cfg: &LoggingConfig) {
    let offset = cfg.utc_offset().unwrap_or_else(|bad| {
        eprintln!("[logging] invalid utc_offset_hours={bad}; using UTC");
        time::UtcOffset::UTC
    });
    crate::time_helpers::set_log_utc_offset_secs(offset.whole_seconds());
    let timer = build_microsecond_timer(offset);
    let use_ansi = cfg.ansi.unwrap_or_else(detect_ansi_enabled);
    let env_filter = build_env_filter(&cfg.level);

    let (nb_writer, guard) = build_non_blocking_stdout();
    let _ = LOG_WORKER_GUARD.set(guard);

    let subscriber = build_fmt_subscriber(env_filter, timer, use_ansi, nb_writer);
    if let Err(e) = install_global_subscriber(subscriber) {
        eprintln!("[logging] failed to set the global subscriber (possibly already initialized): {e}");
    }
    install_log_bridge();
}

/// Wrap `std::io::stdout()` in a nonblocking writer.
///
/// Design notes:
/// - **lossy = true:** A full channel drops entries and increments a counter instead
///   of blocking latency-sensitive order and reply paths during extreme bursts.
/// - **buffered_lines_limit:** Defaults to 128,000 lines, roughly 25 MB at 200 bytes
///   per line, enough for several seconds of disk I/O disruption.
/// - **Background thread:** tracing-appender manages a single serialized writer;
///   callers need not manage fsync or rotation here.
///
/// Dropping the returned `WorkerGuard` joins the background thread and loses later
/// channel writes. Keep the guard alive until the process exits.
fn build_non_blocking_stdout() -> (tracing_appender::non_blocking::NonBlocking, WorkerGuard) {
    tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(true)
        .finish(std::io::stdout())
}

/// Build a microsecond-precision timestamp formatter for `tracing_subscriber`.
///
/// A consistent format supports sorting aggregated logs and tracing latency at
/// microsecond precision. `T` separates date and time for easy parsing and reading.
///
/// # Output format
/// Example: `2025-11-05T19:55:04.256919`.
fn build_microsecond_timer(offset: time::UtcOffset) -> OffsetTime<time::format_description::OwnedFormatItem> {
    let time_format = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]");
    OffsetTime::new(offset, time_format.into())
}

/// Enable ANSI colors for an interactive terminal and disable them when stdout
/// is redirected to a file, pipe, or log collector.
fn detect_ansi_enabled() -> bool {
    std::io::stdout().is_terminal()
}

/// Build an `EnvFilter`, preferring `RUST_LOG` for deployment-level filtering.
/// Fall back to `default_level`, then `info`, for missing or invalid settings.
fn build_env_filter(default_level: &str) -> EnvFilter {
    let raw = std::env::var("RUST_LOG").unwrap_or_default();
    let mut filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(default_level))
        .unwrap_or_else(|_| EnvFilter::new("info"));

    // Third-party transport and TLS crates emit verbose debug/trace details in a
    // different format. Limit them to warn so RUST_LOG=debug highlights this system's
    // logs, unless RUST_LOG explicitly sets a level for a crate.
    const NOISY_CRATES: &[&str] = &[
        "hyper",
        "hyper_util",
        "h2",
        "want",
        "tower",
        "tower_http",
        "mio",
        "rustls",
        "tokio_util",
        "tokio_rustls",
    ];
    for crate_name in NOISY_CRATES {
        if !raw.contains(crate_name) {
            if let Ok(directive) = format!("{crate_name}=warn").parse() {
                filter = filter.add_directive(directive);
            }
        }
    }
    filter
}

/// Build a consistently formatted `tracing` subscriber, applying the `RUST_LOG`
/// filter, time zone and microsecond timestamp formatter, ANSI setting, and output fields.
///
/// # Field choices
/// - `with_target(false)` hides Rust module paths from output. Call sites identify
///   their source with a `<flow>:` prefix; `RUST_LOG` still filters by target.
/// - `with_level(true)` displays the level for quick error/warn/info scanning.
/// - Thread IDs and names are hidden by default to keep lines concise. Enable
///   them when investigating thread contention or deadlocks.
fn build_fmt_subscriber(
    env_filter: EnvFilter,
    timer: OffsetTime<time::format_description::OwnedFormatItem>,
    use_ansi: bool,
    writer: tracing_appender::non_blocking::NonBlocking,
) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_timer(timer)
        .with_ansi(use_ansi)
        .with_target(false)
        .with_level(true)
        .with_thread_ids(false)
        .with_thread_names(false)
        .with_writer(writer)
        .finish()
}

/// Install the global default subscriber.
///
/// The global `tracing` subscriber can be set only once. Repeated initialization,
/// common in tests or when multiple crates initialize logging, fails on later calls.
///
/// # Error handling
/// Return `Err` if already set or installation otherwise fails; never panic.
fn install_global_subscriber(
    subscriber: impl tracing::Subscriber + Send + Sync + 'static,
) -> Result<(), tracing::subscriber::SetGlobalDefaultError> {
    tracing::subscriber::set_global_default(subscriber)
}

/// Install the `log` to `tracing` bridge so both macro families share one output pipeline.
///
/// # Error handling
/// Ignore `LogTracer::init()` failures caused by repeat initialization or another
/// registered logger so a noncritical logging conflict does not prevent startup.
fn install_log_bridge() {
    tracing_log::LogTracer::init().ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(message: &str, line: Option<u32>) -> String {
        let mut buf = String::new();
        let mut writer = Writer::new(&mut buf);
        rewrite_printk_message(message, line, &mut writer).unwrap();
        buf
    }

    #[test]
    fn default_config_is_utc_info() {
        let cfg = LoggingConfig::default();
        assert_eq!(cfg.utc_offset_hours, 0);
        assert_eq!(cfg.level, "info");
        assert_eq!(cfg.utc_offset().unwrap(), time::UtcOffset::UTC);
    }

    #[test]
    fn config_parses_from_toml() {
        let cfg: LoggingConfig = toml::from_str("utc_offset_hours = -5\nlevel = \"debug\"\nansi = false\n").unwrap();
        assert_eq!(cfg.utc_offset().unwrap().whole_hours(), -5);
        assert_eq!(cfg.ansi, Some(false));
        let partial: LoggingConfig = toml::from_str("").unwrap();
        assert_eq!(partial, LoggingConfig::default());
        let bad = LoggingConfig {
            utc_offset_hours: 30,
            ..LoggingConfig::default()
        };
        assert_eq!(bad.utc_offset(), Err(30));
    }

    #[test]
    fn init_logging_called_twice_no_panic() {
        init_default_logging();
        init_logging(&LoggingConfig {
            utc_offset_hours: 30,
            ..LoggingConfig::default()
        });
    }

    #[test]
    fn printk_rewrite() {
        assert_eq!(
            rewrite("account.main: svc.start k=1", Some(42)),
            "account.main:42 svc.start k=1"
        );
        assert_eq!(rewrite("account.main: svc.start", None), "account.main: svc.start");
        assert_eq!(rewrite("no colon here", Some(1)), "no colon here");
        assert_eq!(rewrite("Bad Module: x", Some(1)), "Bad Module: x");
        assert_eq!(rewrite("", Some(1)), "");
        assert_eq!(rewrite("a.b.c: x", Some(7)), "a.b.c:7 x");
    }

    #[test]
    fn unescape_handles_common_sequences() {
        assert_eq!(unescape_basic(r#"a\"b\\c\nd\te"#), "a\"b\\c\nd\te");
        assert_eq!(unescape_basic(r"\x"), r"\x");
    }
}
