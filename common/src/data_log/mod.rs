//! Log and audit intake of the data service (K11).
//!
//! Services send business log events and audit records to kunlun-data in [`LogBatch`] payloads
//! over a `RedundantChannel` labelled `data_log` with the cumulative ack model. kunlun-data
//! acknowledges a payload only after its rows are stored, and it stores each item at most once
//! per `(boot_id, seq)`, so a payload resent after a reconnect or a restart is harmless.
//!
//! ```text
//! service ── LogBatch [0x10][JSON] ──► kunlun-data :9110 ── rows ──► log_event / audit_event
//!         ◄── cumulative ack (after the rows are stored) ──┘
//! ```
//!
//! - [`protocol`]: [`LogLevel`], [`LogEvent`], [`AuditRecord`], [`Sequenced`], [`LogBatch`], the
//!   payload encoding, and the field limits.
//! - [`config`]: [`DataLogConfig`] (a service's `[data_log]` section) and the `data_log` channel
//!   settings ([`channel_config`]).
//! - [`reporter`]: [`DataLogReporter`], the sending side: a caller path that never blocks, and a
//!   background task that batches, numbers, splits, and delivers.
//! - [`audit_sink`]: [`DataAuditSink`], an [`crate::audit::AuditSink`] on top of the reporter.

pub mod audit_sink;
pub mod config;
pub mod protocol;
pub mod reporter;

pub use audit_sink::DataAuditSink;
pub use config::{channel_config, DataLogConfig};
pub use protocol::{
    new_boot_id, AuditRecord, DecodeError, LogBatch, LogEvent, LogLevel, Sequenced, MAX_BOOT_ID, MAX_KIND_CHARS,
    MAX_SERVICE_CHARS, MAX_SOURCE_CHARS,
};
pub use reporter::{DataLogReporter, DataLogStats, StatsSnapshot};
