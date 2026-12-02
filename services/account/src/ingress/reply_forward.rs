//! Report ingestion: raw Ver=11 `ReplyForward` on K4 uplink -> order/report caches -> risk shard.
//!
//! ```text
//! Ver=11 -> parse_full -> (reply_seq, account, FIX)
//!        ─ dialect::decode_report ─► ExecReport | CancelReject
//!        -> deduplicate (49,56,34) by trading day; skip previously seen reports
//!        -> for 35=8, check FIX 4.4 quantities (open: 38 = 14 + 151; closed: 151 = 0 and 14 <= 38)
//!        -> apply to order cache without regressing order state
//!        -> write report cache with reply_seq and deduplication key; a write indicates application
//!        -> record in deduplication set
//!        -> send Change::Reply to the shard (risk.apply_report)
//! ```
//!
//! - The Ver=11 header defines the account; log a warning if it differs from FIX 57 + 1.
//! - Parse prices from decimal strings with `parse_scaled`, without floating point.
//! - Derive the deduplication trading day from the date in ExecID (Tag 17) when available;
//!   otherwise convert Tag 60 using the market associated with Tag 49.
//! - This function completes synchronously. The caller commits to dispatch only after it returns,
//!   completing the final at-least-once delivery leg into account.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use tracing::{debug, info, warn};

use kunlun_common::fix_protocol::dedup::{report_trading_day, ReplyDedup};
use kunlun_common::fix_protocol::dialect::{self, DecodedReport, ValidatedReport};
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::risk_management::{Change, Dispatcher, ReplyKind};
use kunlun_common::ver11_protocol;

use crate::metrics::Metrics;
use crate::order_cache::{OrderCache, ReportEffect};
use crate::reply_cache::{CachedReply, ReplyCache};
use crate::util::now_us;

/// Ingestion result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    /// Applied to the order cache and risk engine.
    Applied,
    /// Recorded without changing order state because the report was stale or its type is non-mutating.
    Recorded,
    /// No matching order; written only to the report cache.
    Orphan,
    /// Quantities violate FIX 4.4 (open: `38 = 14 + 151`; closed: `151 = 0` and `14 <= 38`); written only to the report cache.
    QtyInconsistent,
    /// Duplicate; skipped.
    Duplicate,
    /// Could not parse; skipped.
    Invalid(String),
}

/// Report ingester.
pub struct ReplyIngestor {
    cache: Arc<OrderCache>,
    replies: Arc<ReplyCache>,
    dedup: Arc<ReplyDedup>,
    dispatcher: Arc<Dispatcher>,
    metrics: Arc<Metrics>,
    markets: HashMap<Market, MarketParams>,
}

impl ReplyIngestor {
    /// Create an ingester.
    pub fn new(
        cache: Arc<OrderCache>,
        replies: Arc<ReplyCache>,
        dedup: Arc<ReplyDedup>,
        dispatcher: Arc<Dispatcher>,
        metrics: Arc<Metrics>,
        markets: HashMap<Market, MarketParams>,
    ) -> Self {
        Self {
            cache,
            replies,
            dedup,
            dispatcher,
            metrics,
            markets,
        }
    }

    /// Ingest one Ver=11 frame.
    pub fn ingest(&self, frame: &[u8]) -> IngestOutcome {
        let (reply_seq, header_account, fix) = match ver11_protocol::parse_full(frame) {
            Ok(v) => v,
            Err(e) => return self.invalid(format!("ver11: {e}")),
        };
        let (v, decoded) = match dialect::decode_report(fix) {
            Ok(v) => v,
            Err(e) => return self.invalid(format!("fix: {e} ({})", e.reason_code())),
        };
        if v.full_account != header_account {
            warn!(
                "account.reply: account.mismatch header={header_account} fix={} seq={reply_seq}",
                v.full_account
            );
        }
        let day = self.report_day(&v, &decoded);
        if self.dedup.contains(day, v.dedup_key) {
            Metrics::inc(&self.metrics.replies_duplicate);
            debug!(
                "account.reply: duplicate seq={reply_seq} sender={} msgseq={} possdup={}",
                v.sender_comp_id, v.msg_seq_num, v.poss_dup
            );
            return IngestOutcome::Duplicate;
        }
        let order_id = v.order_id_u64().unwrap_or(0);
        let record = CachedReply {
            reply_seq,
            recv_us: now_us(),
            order_id,
            dedup_key: v.dedup_key,
            day,
            full_account: header_account,
            fix: Bytes::copy_from_slice(fix),
        };

        let (outcome, change) = match decoded {
            DecodedReport::Exec(mut er) => {
                er.full_account = header_account;
                if let Err(e) = dialect::check_quantities(&er) {
                    warn!(
                        "account.reply: qty.inconsistent oid={order_id} etyp={:?} err=\"{e}\"",
                        er.exec_type
                    );
                    Metrics::inc(&self.metrics.replies_qty_inconsistent);
                    (IngestOutcome::QtyInconsistent, None)
                } else {
                    match self.cache.apply_exec_report(&er) {
                        ReportEffect::Applied { original, .. } => {
                            let kind = ReplyKind::from_exec_report(&er, Some(v.dedup_key), Some(original));
                            let change =
                                Change::from_reply(kind, Some(er.client_order_id.clone()), Some(er.exec_id.clone()));
                            (IngestOutcome::Applied, Some(change))
                        }
                        ReportEffect::Stale { .. } => {
                            info!(
                                "account.reply: not.applied oid={order_id} etyp={:?} status={:?}",
                                er.exec_type, er.ord_status
                            );
                            (IngestOutcome::Recorded, None)
                        }
                        ReportEffect::Orphan => {
                            Metrics::inc(&self.metrics.replies_orphan);
                            warn!("account.reply: orphan acct={header_account} oid={order_id}");
                            (IngestOutcome::Orphan, None)
                        }
                    }
                }
            }
            DecodedReport::CancelReject(mut cr) => {
                cr.full_account = header_account;
                let kind = ReplyKind::from_cancel_reject(&cr);
                (
                    IngestOutcome::Applied,
                    Some(Change::from_reply(kind, Some(cr.client_order_id.clone()), None)),
                )
            }
        };

        self.replies.push(record);
        self.dedup.insert(day, v.dedup_key);
        if let Some(change) = change {
            Metrics::inc(&self.metrics.replies_applied);
            if self.dispatcher.route_single(change).is_err() {
                debug!("account.reply: risk.unrouted acct={header_account} oid={order_id}");
            }
        }
        outcome
    }

    fn invalid(&self, reason: String) -> IngestOutcome {
        Metrics::inc(&self.metrics.replies_invalid);
        IngestOutcome::Invalid(reason)
    }

    /// Trading day associated with a deduplication key.
    fn report_day(&self, v: &ValidatedReport, decoded: &DecodedReport) -> u32 {
        report_trading_day(v, decoded, |m| {
            self.markets
                .get(&m)
                .cloned()
                .unwrap_or_else(|| MarketParams::default_for(m))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::{fa, sample};
    use crate::wal::{WalHandle, ORDER_WAL_MAGIC, REPLY_WAL_MAGIC};
    use kunlun_common::customer::FileClientRepository;
    use kunlun_common::engine::{cxl_rej_reason, CancelReject, CxlRejResponseTo, ExecReport, ExecType};
    use kunlun_common::fix_protocol::dialect::Header;
    use kunlun_common::market::Price;
    use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};
    use kunlun_common::risk_management::{Shard, ShardMessage};

    struct Rig {
        ing: ReplyIngestor,
        cache: Arc<OrderCache>,
        replies: Arc<ReplyCache>,
        metrics: Arc<Metrics>,
        shard: Shard,
        seq: std::cell::Cell<u64>,
    }

    fn rig() -> Rig {
        let clients =
            FileClientRepository::from_toml_str("[[client]]\nfull_account = \"A0010000001\"\nmarkets = [\"fx\"]\n")
                .unwrap();
        let (dispatcher, mut shards) = crate::risk::build_shards(&clients, 1, 64);
        let cache = Arc::new(OrderCache::new(Arc::new(WalHandle::disabled("o", ORDER_WAL_MAGIC))));
        let replies = Arc::new(ReplyCache::new(Arc::new(WalHandle::disabled("r", REPLY_WAL_MAGIC))));
        let metrics = Arc::new(Metrics::default());
        let ing = ReplyIngestor::new(
            cache.clone(),
            replies.clone(),
            Arc::new(ReplyDedup::new(3)),
            dispatcher,
            metrics.clone(),
            HashMap::new(),
        );
        let mut rec = sample(1_000, "c1");
        rec.ord_status = OrdStatus::New;
        rec.route_endpoint = 1;
        cache.insert_new(rec);
        Rig {
            ing,
            cache,
            replies,
            metrics,
            shard: shards.remove(0),
            seq: std::cell::Cell::new(0),
        }
    }

    fn er(exec_type: ExecType, status: OrdStatus, qty: u64, cum: u64, leaves: u64, last: u64) -> ExecReport {
        ExecReport {
            exec_id: "F202601050000000001".into(),
            order_id: 1_000,
            full_account: fa(1),
            client_order_id: "c1".into(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type,
            ord_status: status,
            order_qty: qty,
            price: Some(Price::new(108_345, 5).unwrap()),
            last_qty: last,
            last_px: if last > 0 {
                Some(Price::new(108_340, 5).unwrap())
            } else {
                None
            },
            cum_qty: cum,
            leaves_qty: leaves,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 1_767_600_000_000_000,
        }
    }

    impl Rig {
        fn frame_with_seq(&self, out: &kunlun_common::engine::EngineOutput, msg_seq: u64, poss_dup: bool) -> Vec<u8> {
            let h = Header::for_market(Market::Fx, "KUNLUN-ORD", msg_seq, poss_dup, 1_767_600_000_000_000);
            let fix = dialect::encode_output(out, &h);
            ver11_protocol::build_for(500 + msg_seq, &fa(1), &fix)
        }

        fn send(&self, out: kunlun_common::engine::EngineOutput) -> IngestOutcome {
            self.seq.set(self.seq.get() + 1);
            let mut out = out;
            if let kunlun_common::engine::EngineOutput::Exec(e) = &mut out {
                e.exec_id = format!("F20260105{:010}", self.seq.get());
            }
            self.ing.ingest(&self.frame_with_seq(&out, self.seq.get(), false))
        }

        fn order(&self) -> crate::order_cache::OrderRecord {
            self.cache.get(&fa(1), 1_000).unwrap()
        }

        fn risk_changes(&self) -> usize {
            let mut n = 0;
            while let Ok(ShardMessage::Change(Change::Reply { .. })) = self.shard.rx.try_recv() {
                n += 1;
            }
            n
        }
    }

    use kunlun_common::engine::EngineOutput;

    #[test]
    fn new_ack_partial_and_full_fill() {
        let r = rig();
        assert_eq!(
            r.send(EngineOutput::Exec(er(
                ExecType::New,
                OrdStatus::New,
                10_000,
                0,
                10_000,
                0
            ))),
            IngestOutcome::Applied
        );
        assert_eq!(r.order().avg_px, None, "tag 6 is zero before the first fill");
        let mut part = er(ExecType::Trade, OrdStatus::PartiallyFilled, 10_000, 4_000, 6_000, 4_000);
        part.avg_px = Some(Price::new(108_340, 5).unwrap());
        assert_eq!(r.send(EngineOutput::Exec(part)), IngestOutcome::Applied);
        let o = r.order();
        assert_eq!(
            (o.ord_status, o.cum_qty, o.leaves_qty, o.avg_px),
            (
                OrdStatus::PartiallyFilled,
                4_000,
                6_000,
                Some(Price::new(108_340, 5).unwrap())
            )
        );
        let mut full = er(ExecType::Trade, OrdStatus::Filled, 10_000, 10_000, 0, 6_000);
        full.avg_px = Some(Price::new(1_083_400, 6).unwrap());
        assert_eq!(r.send(EngineOutput::Exec(full)), IngestOutcome::Applied);
        let o = r.order();
        assert_eq!((o.ord_status, o.cum_qty, o.leaves_qty), (OrdStatus::Filled, 10_000, 0));
        assert_eq!(
            o.snapshot().avg_px,
            Some(Price::new(1_083_400, 6).unwrap()),
            "the query snapshot carries the average of the last report"
        );
        assert_eq!(r.risk_changes(), 3);
        let stored = r.replies.since_seq(&fa(1), 0);
        assert_eq!(
            stored.iter().map(|x| x.reply_seq).collect::<Vec<_>>(),
            vec![501, 502, 503]
        );
        assert_eq!(Metrics::get(&r.metrics.replies_applied), 3);
    }

    #[test]
    fn cancel_replace_and_cancel_reject() {
        let r = rig();
        let mut rep = er(ExecType::Replaced, OrdStatus::New, 5_000, 0, 5_000, 0);
        rep.client_order_id = "r1".into();
        rep.orig_client_order_id = Some("c1".into());
        rep.price = Some(Price::new(108_400, 5).unwrap());
        assert_eq!(r.send(EngineOutput::Exec(rep)), IngestOutcome::Applied);
        let o = r.order();
        assert_eq!(
            (o.qty, o.leaves_qty, o.price),
            (5_000, 5_000, Price::new(108_400, 5).unwrap())
        );

        let cr = CancelReject {
            order_id: 1_000,
            full_account: fa(1),
            client_order_id: "x1".into(),
            orig_client_order_id: "c1".into(),
            market: Market::Fx,
            ord_status: OrdStatus::New,
            response_to: CxlRejResponseTo::Cancel,
            reason: cxl_rej_reason::TOO_LATE,
            text: "too late".into(),
            transact_time_us: 1_767_600_000_000_000,
        };
        assert_eq!(r.send(EngineOutput::CancelReject(cr)), IngestOutcome::Applied);
        assert_eq!(r.order().ord_status, OrdStatus::New);

        let mut can = er(ExecType::Canceled, OrdStatus::Canceled, 5_000, 0, 0, 0);
        can.client_order_id = "x2".into();
        can.orig_client_order_id = Some("c1".into());
        assert_eq!(r.send(EngineOutput::Exec(can)), IngestOutcome::Applied);
        let o = r.order();
        assert_eq!((o.ord_status, o.leaves_qty), (OrdStatus::Canceled, 0));
        assert_eq!(r.risk_changes(), 3);
        assert_eq!(r.replies.len(), 3);
    }

    #[test]
    fn qty_invariant_violation_is_recorded_but_not_applied() {
        let r = rig();
        assert_eq!(
            r.send(EngineOutput::Exec(er(
                ExecType::Trade,
                OrdStatus::PartiallyFilled,
                10_000,
                4_000,
                5_000,
                4_000
            ))),
            IngestOutcome::QtyInconsistent
        );
        assert_eq!(r.order().cum_qty, 0);
        assert_eq!(r.replies.len(), 1);
        assert_eq!(r.risk_changes(), 0);
        assert_eq!(Metrics::get(&r.metrics.replies_qty_inconsistent), 1);
        // A closed-order report with remaining quantity violates FIX 4.4 and is not applied.
        assert_eq!(
            r.send(EngineOutput::Exec(er(
                ExecType::Canceled,
                OrdStatus::Canceled,
                10_000,
                0,
                10_000,
                0
            ))),
            IngestOutcome::QtyInconsistent
        );
        assert_eq!(r.order().ord_status, OrdStatus::New);
        // A closed-order report with 38 equal to order quantity and 151 equal to zero is applied.
        assert_eq!(
            r.send(EngineOutput::Exec(er(
                ExecType::Rejected,
                OrdStatus::Rejected,
                10_000,
                0,
                0,
                0
            ))),
            IngestOutcome::Applied
        );
        assert_eq!(r.order().ord_status, OrdStatus::Rejected);
        assert_eq!(Metrics::get(&r.metrics.replies_qty_inconsistent), 2);
    }

    #[test]
    fn partial_fill_then_cancel_is_applied_with_fix44_quantities() {
        let r = rig();
        assert_eq!(
            r.send(EngineOutput::Exec(er(
                ExecType::New,
                OrdStatus::New,
                10_000,
                0,
                10_000,
                0
            ))),
            IngestOutcome::Applied
        );
        assert_eq!(
            r.send(EngineOutput::Exec(er(
                ExecType::Trade,
                OrdStatus::PartiallyFilled,
                10_000,
                3_000,
                7_000,
                3_000
            ))),
            IngestOutcome::Applied
        );
        let mut can = er(ExecType::Canceled, OrdStatus::Canceled, 10_000, 3_000, 0, 0);
        can.client_order_id = "x1".into();
        can.orig_client_order_id = Some("c1".into());
        assert_eq!(r.send(EngineOutput::Exec(can)), IngestOutcome::Applied);
        let o = r.order();
        assert_eq!(
            (o.ord_status, o.qty, o.cum_qty, o.leaves_qty),
            (OrdStatus::Canceled, 10_000, 3_000, 0)
        );
        let mut changes = Vec::new();
        while let Ok(ShardMessage::Change(Change::Reply { reply, .. })) = r.shard.rx.try_recv() {
            changes.push(reply);
        }
        match changes.last() {
            Some(ReplyKind::CancelSuccess {
                filled_quantity,
                leaves_change: Some(lc),
                ..
            }) => {
                assert_eq!(*filled_quantity, 3_000);
                assert_eq!(lc.quantity(), 7_000, "canceled quantity = 38 - 14");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn duplicate_is_not_applied_twice() {
        let r = rig();
        let out = EngineOutput::Exec(er(
            ExecType::Trade,
            OrdStatus::PartiallyFilled,
            10_000,
            4_000,
            6_000,
            4_000,
        ));
        let first = r.frame_with_seq(&out, 7, false);
        let resend = r.frame_with_seq(&out, 7, true);
        assert_eq!(r.ing.ingest(&first), IngestOutcome::Applied);
        assert_eq!(r.ing.ingest(&first), IngestOutcome::Duplicate);
        assert_eq!(r.ing.ingest(&resend), IngestOutcome::Duplicate);
        assert_eq!(r.order().cum_qty, 4_000);
        assert_eq!(r.replies.len(), 1);
        assert_eq!(r.risk_changes(), 1);
        assert_eq!(Metrics::get(&r.metrics.replies_duplicate), 2);
    }

    #[test]
    fn orphan_and_invalid_reports() {
        let r = rig();
        let mut e = er(ExecType::New, OrdStatus::New, 10_000, 0, 10_000, 0);
        e.order_id = 9_999;
        assert_eq!(r.send(EngineOutput::Exec(e)), IngestOutcome::Orphan);
        assert_eq!(r.replies.len(), 1);
        assert!(matches!(r.ing.ingest(b"garbage"), IngestOutcome::Invalid(_)));
        let bad_fix = ver11_protocol::build_for(1, &fa(1), b"8=FIX.4.2\x019=5\x0135=8\x0110=000\x01");
        assert!(matches!(r.ing.ingest(&bad_fix), IngestOutcome::Invalid(_)));
        assert_eq!(Metrics::get(&r.metrics.replies_invalid), 2);
    }

    #[test]
    fn fix42_exec_type_is_rejected() {
        let r = rig();
        let out = EngineOutput::Exec(er(
            ExecType::Trade,
            OrdStatus::PartiallyFilled,
            10_000,
            4_000,
            6_000,
            4_000,
        ));
        let frame = r.frame_with_seq(&out, 1, false);
        let fix = String::from_utf8(frame[18..].to_vec()).unwrap();
        let body_start = fix.find("\x0135=").unwrap() + 1;
        let body_end = fix.rfind("\x0110=").unwrap() + 1;
        let body = fix[body_start..body_end].replace("\x01150=F\x01", "\x01150=1\x01");
        let rebuilt = format!("8=FIX.4.4\x019={}\x01{}", body.len(), body);
        let sum: u32 = rebuilt.bytes().map(u32::from).sum();
        let full = format!("{rebuilt}10={:03}\x01", sum % 256);
        let frame = ver11_protocol::build_for(1, &fa(1), full.as_bytes());
        assert!(matches!(r.ing.ingest(&frame), IngestOutcome::Invalid(_)));
        assert_eq!(r.order().cum_qty, 0);
    }

    #[test]
    fn same_msgseq_on_another_day_is_new() {
        let r = rig();
        let mut e1 = er(ExecType::New, OrdStatus::New, 10_000, 0, 10_000, 0);
        e1.exec_id = "F202601050000000001".into();
        let mut e2 = er(ExecType::Trade, OrdStatus::PartiallyFilled, 10_000, 1_000, 9_000, 1_000);
        e2.exec_id = "F202601060000000001".into();
        assert_eq!(
            r.ing.ingest(&r.frame_with_seq(&EngineOutput::Exec(e1), 1, false)),
            IngestOutcome::Applied
        );
        assert_eq!(
            r.ing.ingest(&r.frame_with_seq(&EngineOutput::Exec(e2), 1, false)),
            IngestOutcome::Applied
        );
        assert_eq!(r.order().cum_qty, 1_000);
    }
}
