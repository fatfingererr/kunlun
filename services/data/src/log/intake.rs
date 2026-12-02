//! K11 and K17 intake worker: allow-list, decoding, validation, and hand-off to the writer.
//!
//! The `redundant_tcp_server` listener (started by [`crate::log::LogPipeline`]) handles
//! envelopes, handshakes, sequencing, and cumulative acknowledgments, and passes every payload to
//! this one worker, which processes payloads in arrival order:
//!
//! 0. **Data queries and the system store:** a `0x11` payload goes to
//!    [`crate::query::QueryService`] at once, which checks its source and answers it in a task of
//!    its own (an error reply, not a dead-letter record, for a source outside the allow-list), so
//!    a query never waits behind log records and never holds them up; it forwards the `system_*`
//!    kinds to the system store. A `0x18` payload (K28) goes to [`crate::system_store`]'s task,
//!    which answers it after its commit.
//! 1. **Allow-list:** a payload from a source IP outside `[ingest] allowed_peers` (an empty list
//!    allows every source) is written to the dead-letter file as `peer_not_allowed`, undecoded.
//! 2. **Route and decode** by the first byte: `0x13` is a K17 `[0x13][JSON PositionBatch]`
//!    ([`PositionBatch::decode`]); anything else is decoded as a K11 `[0x10][JSON LogBatch]`
//!    ([`LogBatch::decode`]), so an unknown kind is rejected there. A failure is written to the
//!    dead-letter file with its reason: `empty_payload`, `unsupported_payload_kind`, `bad_json`,
//!    or `invalid_batch`.
//! 3. **Validate items:** an event, audit record, or position record that breaks its rules is
//!    written to the dead-letter file (`invalid_event`, `invalid_audit`, `invalid_position_row`);
//!    the others become rows. A `text` or `context` longer than `[ingest] max_text_bytes` is cut
//!    on a character boundary and the row is flagged `truncated`.
//! 4. **Queue:** the rows and the payload's acknowledgment go to the writer queue as one unit.
//!    When the queue is full the worker waits, the listener stops reading, and the senders see
//!    backpressure.
//!
//! | Case | Acknowledged |
//! |---|---|
//! | Rejected payload | by the writer in queue order, after every earlier unit is stored; its dead-letter record is written first |
//! | Decoded payload | by the writer, once all its rows are stored (or isolated into the dead-letter file) |
//! | Stop while waiting for queue room | never; the sender resends after reconnecting |

use std::net::IpAddr;
use std::sync::Arc;

use kunlun_common::data_log::{AuditRecord, LogBatch, LogEvent, Sequenced};
use kunlun_common::payload_kind::PayloadKind;
use kunlun_common::position::data::REASON_INVALID_ROW;
use kunlun_common::position::PositionBatch;
use kunlun_common::redundant_tcp_server::InboundPayload;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use crate::db::pool::now_us;
use crate::log::dead_letter::{DeadLetterKind, DeadLetterRecord, DeadLetterWriter};
use crate::log::stopped;
use crate::log::writer::{Ack, QueueSender, Unit};
use crate::metrics::DataMetrics;
use crate::query::QueryService;
use crate::store::audit::AuditRow;
use crate::store::log::LogRow;
use crate::store::position::{PositionRecord, PositionRows, Stored};
use crate::system_store::SystemStore;

/// Dead-letter reason of a payload from a source outside `[ingest] allowed_peers`.
pub const REASON_PEER_NOT_ALLOWED: &str = "peer_not_allowed";
/// Dead-letter reason of an event that breaks the item rules.
pub const REASON_INVALID_EVENT: &str = "invalid_event";
/// Dead-letter reason of an audit record that breaks the item rules.
pub const REASON_INVALID_AUDIT: &str = "invalid_audit";

/// The worker gave up on the current payload because of a stop signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

/// Whether `peer` may send; an empty list allows every source. IPv4-mapped IPv6 addresses
/// compare as IPv4.
pub fn peer_allowed(allowed: &[IpAddr], peer: IpAddr) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let peer = peer.to_canonical();
    allowed.iter().any(|a| a.to_canonical() == peer)
}

/// Cut `s` to at most `max` bytes on a character boundary; returns whether anything was removed.
pub fn truncate_utf8(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    true
}

/// Rows and rejections produced by one decoded batch.
#[derive(Debug, Default)]
pub struct BatchRows {
    /// Valid events as `log_event` rows.
    pub logs: Vec<LogRow>,
    /// Valid audit records as `audit_event` rows.
    pub audits: Vec<AuditRow>,
    /// Items that break the item rules, as dead-letter records.
    pub rejected: Vec<DeadLetterRecord>,
    /// Rows whose `text` or `context` was cut.
    pub truncated: u64,
}

/// Turn a decoded batch into rows received at `received_us`, cutting long text to
/// `max_text_bytes`.
pub fn rows_from_batch(batch: LogBatch, received_us: i64, max_text_bytes: usize) -> BatchRows {
    let LogBatch {
        boot_id,
        service,
        events,
        audits,
    } = batch;
    let mut out = BatchRows {
        logs: Vec::with_capacity(events.len()),
        audits: Vec::with_capacity(audits.len()),
        ..BatchRows::default()
    };
    for ev in events {
        if let Err(detail) = ev.item.validate() {
            out.rejected.push(DeadLetterRecord::item(
                received_us,
                REASON_INVALID_EVENT,
                detail,
                DeadLetterKind::LogEvent,
                boot_id,
                &service,
                &ev,
            ));
            continue;
        }
        let Sequenced { seq, item } = ev;
        let LogEvent {
            level,
            source,
            mut text,
            ts_us,
            mut context,
            instance_id,
            full_account,
            session_id,
            order_id,
        } = item;
        let mut truncated = truncate_utf8(&mut text, max_text_bytes);
        if let Some(c) = context.as_mut() {
            truncated |= truncate_utf8(c, max_text_bytes);
        }
        out.truncated += u64::from(truncated);
        out.logs.push(LogRow {
            boot_id,
            seq,
            ts_us,
            received_us,
            service: service.clone(),
            instance_id,
            source,
            level,
            text,
            context,
            truncated,
            full_account,
            session_id,
            order_id,
        });
    }
    for au in audits {
        if let Err(detail) = au.item.validate() {
            out.rejected.push(DeadLetterRecord::item(
                received_us,
                REASON_INVALID_AUDIT,
                detail,
                DeadLetterKind::AuditEvent,
                boot_id,
                &service,
                &au,
            ));
            continue;
        }
        let Sequenced { seq, item } = au;
        let AuditRecord {
            ts_us,
            service,
            kind,
            full_account,
            session_id,
            order_id,
            detail,
        } = item;
        out.audits.push(AuditRow {
            boot_id,
            seq,
            ts_us,
            received_us,
            service,
            kind,
            full_account,
            session_id,
            order_id,
            detail_json: (!detail.is_null()).then(|| detail.to_string()),
        });
    }
    out
}

/// Rows and rejections produced by one decoded position batch.
#[derive(Debug, Default)]
pub struct PositionBatchRows {
    /// Valid records as rows of their tables.
    pub rows: PositionRows,
    /// Records that break the record rules, as dead-letter records.
    pub rejected: Vec<DeadLetterRecord>,
}

fn stored<R: PositionRecord>(
    records: Vec<R>,
    kind: DeadLetterKind,
    boot_id: u64,
    service: &str,
    batch_seq: u64,
    received_us: i64,
    rejected: &mut Vec<DeadLetterRecord>,
) -> Vec<Stored<R>> {
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        if let Err(detail) = record.check() {
            rejected.push(DeadLetterRecord::item(
                received_us,
                REASON_INVALID_ROW,
                detail,
                kind,
                boot_id,
                service,
                &record,
            ));
            continue;
        }
        out.push(Stored {
            boot_id,
            service: service.to_string(),
            batch_seq,
            received_us,
            record,
        });
    }
    out
}

/// Turn a decoded position batch into rows received at `received_us`; records that break the
/// record rules are rejected one by one.
pub fn rows_from_position_batch(batch: PositionBatch, received_us: i64) -> PositionBatchRows {
    let PositionBatch {
        boot_id,
        service,
        batch_seq,
        fills,
        matches,
        pnl,
        history,
        marks,
        lots,
        target_events,
    } = batch;
    let mut rejected = Vec::new();
    let mut rows = PositionRows::default();
    let s = service.as_str();
    rows.fills = stored(
        fills,
        DeadLetterKind::PositionFill,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    rows.matches = stored(
        matches,
        DeadLetterKind::PositionMatch,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    rows.pnl = stored(
        pnl,
        DeadLetterKind::PositionPnl,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    rows.history = stored(
        history,
        DeadLetterKind::PositionPnlHistory,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    rows.marks = stored(
        marks,
        DeadLetterKind::PositionMark,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    rows.lots = stored(
        lots,
        DeadLetterKind::PositionLotEod,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    rows.target_events = stored(
        target_events,
        DeadLetterKind::PositionTargetEvent,
        boot_id,
        s,
        batch_seq,
        received_us,
        &mut rejected,
    );
    PositionBatchRows { rows, rejected }
}

/// The single worker that turns K11 and K17 payloads into writer units.
pub struct IntakeWorker {
    /// Source allow-list; empty allows every source.
    pub allowed_peers: Vec<IpAddr>,
    /// `[ingest] max_text_bytes`
    pub max_text_bytes: usize,
    /// Dead-letter file.
    pub dead_letter: Arc<DeadLetterWriter>,
    /// Writer queue.
    pub queue: QueueSender,
    /// Counters.
    pub metrics: Arc<DataMetrics>,
    /// Data queries (`0x11`); without it they are rejected like any unknown payload kind.
    pub queries: Option<Arc<QueryService>>,
    /// The system store (`0x18`); without it K28 payloads are rejected like any unknown payload
    /// kind.
    pub system_store: Option<SystemStore>,
}

impl IntakeWorker {
    /// Process payloads until stopped or the listener closes. A payload in progress at the stop
    /// is not acknowledged; its sender resends it.
    ///
    /// Returns the receiver: shutdown keeps it while the last acknowledgments go out, because the
    /// listener ends a connection once the receiver is gone.
    pub async fn run(
        self,
        mut rx: mpsc::Receiver<InboundPayload>,
        mut stop: watch::Receiver<bool>,
    ) -> mpsc::Receiver<InboundPayload> {
        info!(
            "data.intake: worker.start peers={:?} max.text.bytes={}",
            self.allowed_peers, self.max_text_bytes
        );
        loop {
            let inbound = tokio::select! {
                biased;
                _ = stopped(&mut stop) => break,
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
            };
            if self.handle(inbound, &mut stop).await.is_err() {
                break;
            }
        }
        info!("data.intake: worker.stop {}", self.metrics.ingest_summary());
        rx
    }

    async fn handle(&self, inbound: InboundPayload, stop: &mut watch::Receiver<bool>) -> Result<(), Stopped> {
        if let Some(queries) = self
            .queries
            .as_ref()
            .filter(|_| inbound.payload.first() == Some(&PayloadKind::DataQuery.as_u8()))
        {
            queries.submit(inbound);
            return Ok(());
        }
        if let Some(store) = self
            .system_store
            .as_ref()
            .filter(|_| inbound.payload.first() == Some(&PayloadKind::SystemStore.as_u8()))
        {
            store.submit(inbound);
            return Ok(());
        }
        let received_us = now_us();
        let peer = inbound.peer_addr;
        let seq = inbound.seq;
        let ack = Ack::Channel {
            committer: inbound.committer.clone(),
            seq,
        };
        if !peer_allowed(&self.allowed_peers, peer.ip()) {
            DataMetrics::inc(&self.metrics.ingest_rejected_peer);
            let detail = format!("peer {peer} is not in [ingest] allowed_peers");
            let rec = DeadLetterRecord::payload(
                received_us,
                REASON_PEER_NOT_ALLOWED,
                detail,
                peer,
                seq,
                &inbound.payload,
            );
            self.dead_letter(vec![rec], seq).await;
            return self.enqueue(Unit::empty(ack), stop).await;
        }
        DataMetrics::inc(&self.metrics.ingest_payloads);
        if inbound.payload.first() == Some(&PayloadKind::PositionBatch.as_u8()) {
            return self.handle_position(inbound, received_us, ack, stop).await;
        }
        let batch = match LogBatch::decode(&inbound.payload) {
            Ok(b) => b,
            Err(e) => {
                let rec =
                    DeadLetterRecord::payload(received_us, e.reason(), e.to_string(), peer, seq, &inbound.payload);
                self.dead_letter(vec![rec], seq).await;
                return self.enqueue(Unit::empty(ack), stop).await;
            }
        };
        DataMetrics::add(&self.metrics.ingest_received, batch.len() as u64);
        let rows = rows_from_batch(batch, received_us, self.max_text_bytes);
        DataMetrics::add(&self.metrics.ingest_truncated, rows.truncated);
        if !rows.rejected.is_empty() {
            let rejected = rows.rejected.into_iter().map(|r| r.from_payload(peer, seq)).collect();
            self.dead_letter(rejected, seq).await;
        }
        self.enqueue(Unit::new(rows.logs, rows.audits, ack), stop).await
    }

    async fn handle_position(
        &self,
        inbound: InboundPayload,
        received_us: i64,
        ack: Ack,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), Stopped> {
        let (peer, seq) = (inbound.peer_addr, inbound.seq);
        let batch = match PositionBatch::decode(&inbound.payload) {
            Ok(b) => b,
            Err(e) => {
                DataMetrics::inc(&self.metrics.position_dead_letter);
                let rec =
                    DeadLetterRecord::payload(received_us, e.reason(), e.to_string(), peer, seq, &inbound.payload);
                self.dead_letter(vec![rec], seq).await;
                return self.enqueue(Unit::empty(ack), stop).await;
            }
        };
        DataMetrics::inc(&self.metrics.position_payloads);
        DataMetrics::add(&self.metrics.position_received, batch.len() as u64);
        let rows = rows_from_position_batch(batch, received_us);
        if !rows.rejected.is_empty() {
            DataMetrics::add(&self.metrics.position_dead_letter, rows.rejected.len() as u64);
            let rejected = rows.rejected.into_iter().map(|r| r.from_payload(peer, seq)).collect();
            self.dead_letter(rejected, seq).await;
        }
        self.enqueue(Unit::position(rows.rows, ack), stop).await
    }

    /// Queue a unit, waiting for room; abandon it without acknowledgment on stop.
    async fn enqueue(&self, unit: Unit, stop: &mut watch::Receiver<bool>) -> Result<(), Stopped> {
        tokio::select! {
            r = self.queue.push(unit) => match r {
                Ok(()) => Ok(()),
                Err(_) => {
                    error!("data.intake: writer.gone");
                    Err(Stopped)
                }
            },
            _ = stopped(stop) => Err(Stopped),
        }
    }

    async fn dead_letter(&self, records: Vec<DeadLetterRecord>, intake_seq: u64) {
        let n = records.len();
        let reason = records[0].reason.clone();
        let detail = records[0].detail.clone();
        for r in &records {
            self.metrics.record_dead_letter(&r.reason);
        }
        match self.dead_letter.append(records).await {
            Ok(path) => {
                warn!(
                    "data.intake: dead.letter seq={intake_seq} n={n} reason={reason} detail=\"{detail}\" path=\"{}\"",
                    path.display()
                );
            }
            Err(e) => {
                DataMetrics::inc(&self.metrics.dead_letter_write_failed);
                error!("data.intake: dead.letter.write.failed seq={intake_seq} n={n} reason={reason} detail=\"{detail}\" err=\"{e}\"");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::audit::{kind, AuditEvent};
    use kunlun_common::data_log::LogLevel;

    use super::*;

    #[test]
    fn peer_allow_list() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let other: IpAddr = "10.0.0.9".parse().unwrap();
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(peer_allowed(&[], other));
        assert!(peer_allowed(&[lo], lo));
        assert!(peer_allowed(&[lo], mapped));
        assert!(!peer_allowed(&[lo], other));
    }

    #[test]
    fn truncation_keeps_whole_characters() {
        let mut s = "abc".to_string();
        assert!(!truncate_utf8(&mut s, 3));
        assert_eq!(s, "abc");
        assert!(truncate_utf8(&mut s, 2));
        assert_eq!(s, "ab");
        // U+59D4 takes three bytes; a cut inside it backs off to the previous boundary.
        let mut s = "a\u{59d4}\u{8a17}".to_string();
        assert_eq!(s.len(), 7);
        assert!(truncate_utf8(&mut s, 5));
        assert_eq!(s, "a\u{59d4}");
        let mut s = "\u{1f680}".to_string();
        assert!(truncate_utf8(&mut s, 3));
        assert_eq!(s, "");
    }

    #[test]
    fn batches_become_rows_and_bad_items_are_rejected() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let mut batch = LogBatch::new(77, "account");
        batch.push_event(
            1,
            LogEvent::new(LogLevel::Error, "account_order", "x".repeat(20))
                .at(10)
                .with_context("y".repeat(5))
                .with_instance(2)
                .with_account(fa)
                .with_session(u64::MAX)
                .with_order(9),
        );
        batch.push_event(2, LogEvent::new(LogLevel::Info, "", "no source").at(11));
        batch.push_event(3, LogEvent::new(LogLevel::Debug, "account_rm", "short").at(12));
        batch.push_audit(
            4,
            AuditEvent::now("account", kind::ORDER_ACCEPTED)
                .account(fa)
                .order(9)
                .detail(serde_json::json!({ "qty": 1 }))
                .into(),
        );
        batch.push_audit(5, AuditEvent::now("account", "").into());
        batch.push_audit(6, AuditEvent::now("dispatch", kind::LOGIN).session(3).into());

        let rows = rows_from_batch(batch, 99, 8);
        assert_eq!(rows.logs.len(), 2);
        assert_eq!(rows.audits.len(), 2);
        assert_eq!(rows.rejected.len(), 2);
        assert_eq!(rows.truncated, 1);

        let first = &rows.logs[0];
        assert_eq!(
            (first.boot_id, first.seq, first.ts_us, first.received_us),
            (77, 1, 10, 99)
        );
        assert_eq!(first.service, "account");
        assert_eq!(first.level, LogLevel::Error);
        assert_eq!(first.text, "x".repeat(8));
        assert_eq!(first.context.as_deref(), Some("yyyyy"));
        assert!(first.truncated);
        assert_eq!(first.instance_id, Some(2));
        assert_eq!(first.full_account, Some(fa));
        assert_eq!(first.session_id, Some(u64::MAX));
        assert!(!rows.logs[1].truncated);

        assert_eq!(rows.audits[0].detail_json.as_deref(), Some("{\"qty\":1}"));
        assert_eq!(rows.audits[0].order_id, Some(9));
        assert_eq!(rows.audits[1].service, "dispatch");
        assert_eq!(rows.audits[1].detail_json, None);

        let bad_event = &rows.rejected[0];
        assert_eq!(bad_event.reason, REASON_INVALID_EVENT);
        assert_eq!(bad_event.kind, DeadLetterKind::LogEvent);
        assert_eq!(bad_event.boot_id, Some(77));
        assert_eq!(bad_event.item.as_ref().unwrap()["seq"], 2);
        assert!(bad_event.detail.contains("source"), "{}", bad_event.detail);
        assert_eq!(rows.rejected[1].reason, REASON_INVALID_AUDIT);
        assert_eq!(rows.rejected[1].item.as_ref().unwrap()["seq"], 5);
    }

    #[test]
    fn position_batches_become_rows_and_bad_records_are_rejected() {
        let rows = crate::store::position::test_rows(31, 8);
        let mut batch = PositionBatch::new(31, "position", 8);
        batch.fills = rows.fills.iter().map(|r| r.record.clone()).collect();
        batch.matches = rows.matches.iter().map(|r| r.record.clone()).collect();
        batch.pnl = rows.pnl.iter().map(|r| r.record.clone()).collect();
        batch.history = rows.history.iter().map(|r| r.record.clone()).collect();
        batch.marks = rows.marks.iter().map(|r| r.record.clone()).collect();
        batch.lots = rows.lots.iter().map(|r| r.record.clone()).collect();
        batch.target_events = rows.target_events.iter().map(|r| r.record.clone()).collect();
        let mut bad_fill = batch.fills[0].clone();
        bad_fill.exec_id = String::new();
        batch.fills.push(bad_fill);
        let mut bad_mark = batch.marks[0].clone();
        bad_mark.market = 9;
        batch.marks.insert(0, bad_mark);
        let mut bad_target = batch.target_events[0].clone();
        bad_target.rev = 2;
        bad_target.revision = 1;
        batch.target_events.push(bad_target);

        let out = rows_from_position_batch(batch, 100);
        assert_eq!(
            out.rows, rows,
            "valid records keep the batch identity and the receive time"
        );
        assert_eq!(out.rejected.len(), 3);
        assert!(out.rejected.iter().all(|r| r.reason == REASON_INVALID_ROW));
        assert_eq!(out.rejected[0].kind, DeadLetterKind::PositionFill);
        assert!(
            out.rejected[0].detail.starts_with("exec_id"),
            "{}",
            out.rejected[0].detail
        );
        assert_eq!(out.rejected[1].kind, DeadLetterKind::PositionMark);
        assert_eq!(out.rejected[1].item.as_ref().unwrap()["market"], 9);
        assert_eq!(out.rejected[1].boot_id, Some(31));
        assert_eq!(out.rejected[1].service.as_deref(), Some("position"));
        assert_eq!(out.rejected[2].kind, DeadLetterKind::PositionTargetEvent);
        assert!(
            out.rejected[2].detail.starts_with("revision"),
            "{}",
            out.rejected[2].detail
        );
        assert_eq!(out.rejected[2].item.as_ref().unwrap()["rev"], 2);
    }
}
