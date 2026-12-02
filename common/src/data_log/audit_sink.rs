//! [`DataAuditSink`]: an [`AuditSink`] that stores audit events in kunlun-data (`audit_event`)
//! through a [`DataLogReporter`].
//!
//! - [`AuditSink::record`] converts the event into an [`AuditRecord`] (same fields, same JSON as
//!   the audit file lines) and queues it like any reporter item: it never blocks, and a full
//!   queue drops and counts the record.
//! - [`AuditSink::flush`] keeps the shutdown meaning of the trait: it sends the queued records
//!   and waits, at most `[data_log] flush_timeout_ms`, until kunlun-data has stored them (see
//!   [`DataLogReporter::flush_blocking`] for the runtime rules).
//!
//! To write audit files at the same time, combine it with a
//! [`crate::audit::FileAuditSink`] through [`crate::audit::TeeAuditSink`].

use crate::audit::{AuditEvent, AuditSink};

use super::protocol::AuditRecord;
use super::reporter::DataLogReporter;

/// Audit sink backed by kunlun-data.
#[derive(Debug, Clone)]
pub struct DataAuditSink {
    reporter: DataLogReporter,
}

impl DataAuditSink {
    /// Sink that records through `reporter` (usually a clone of the service's reporter).
    pub fn new(reporter: DataLogReporter) -> Self {
        Self { reporter }
    }

    /// The reporter behind this sink.
    pub fn reporter(&self) -> &DataLogReporter {
        &self.reporter
    }
}

impl AuditSink for DataAuditSink {
    fn record(&self, event: AuditEvent) {
        self.reporter.record_audit(AuditRecord::from(event));
    }

    fn flush(&self) {
        let _ = self.reporter.flush_blocking();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{kind, NoopAuditSink, TeeAuditSink};
    use crate::data_log::config::{channel_config, DataLogConfig};
    use crate::redundant_channel_config::RedundantChannelTomlRoot;
    use std::sync::Arc;

    fn unreachable() -> DataLogReporter {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg = DataLogConfig {
            enabled: true,
            addr: format!("127.0.0.1:{port}"),
            flush_timeout_ms: 100,
            stats_interval_ms: 0,
            ..DataLogConfig::default()
        };
        DataLogReporter::start(
            &cfg,
            "dispatch",
            "dispatch",
            &channel_config(&RedundantChannelTomlRoot::default()),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn records_go_to_the_reporter() {
        let reporter = unreachable();
        let sink = DataAuditSink::new(reporter.clone());
        let fa = "A0010000001".parse().unwrap();
        sink.record(AuditEvent::now("dispatch", kind::LOGIN).account(fa).session(7));
        sink.record(AuditEvent::now("dispatch", kind::SESSION_CLOSED).account(fa).session(7));
        assert_eq!(sink.reporter().stats().submitted, 2);
        assert_eq!(reporter.stats().lost(), 0);
        // kunlun-data is down: the flush is bounded and loses nothing.
        assert!(!reporter.flush().await);
        assert_eq!(reporter.stats().pending(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flush_is_bounded_when_kunlun_data_is_down() {
        let sink = DataAuditSink::new(unreachable());
        sink.record(AuditEvent::now("dispatch", kind::LOGIN_FAILED));
        let began = std::time::Instant::now();
        sink.flush();
        assert!(
            began.elapsed() < std::time::Duration::from_secs(3),
            "{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn disabled_reporter_makes_a_silent_sink() {
        let sink = DataAuditSink::new(DataLogReporter::disabled());
        sink.record(AuditEvent::now("account", kind::ORDER_ACCEPTED).order(1));
        sink.flush();
        assert_eq!(sink.reporter().stats().submitted, 0);
        let as_dyn: Arc<dyn AuditSink> = Arc::new(sink);
        let tee = TeeAuditSink::new(as_dyn, Arc::new(NoopAuditSink));
        tee.record(AuditEvent::now("account", kind::ADMIN));
        tee.flush();
    }
}
