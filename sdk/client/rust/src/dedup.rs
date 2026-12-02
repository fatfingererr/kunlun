//! Execution report decoding and deduplication.
//!
//! A report is identified by its FIX `(49, 56, 34)` dedup key plus its trading day: Tag 34
//! restarts every trading day, so the same key on another day is another report. The trading
//! day comes from the shared [`report_trading_day`] (the ExecID date for 35=8, Tag 60 under
//! the owning market's day-rollover rule for 35=9), with the default market parameters.
//! A `43=Y` resend keeps Tags 34, 17, and 60, so it maps to the same key and day as the
//! original and is caught as a duplicate when the original was seen.
//!
//! `reply_seq` is not used for dedup (it changes when a report is resent); the highest value
//! seen is tracked only as the starting point of the next backfill.

use std::sync::atomic::{AtomicU64, Ordering};

use kunlun_common::fix_protocol::dedup::{report_trading_day, ReplyDedup};
use kunlun_common::fix_protocol::dialect::{decode_report, DecodedReport, DialectError, ValidatedReport};
use kunlun_common::market::MarketParams;

use crate::config::DedupMode;

/// A decoded report and its dedup verdict.
#[derive(Debug)]
pub(crate) struct Classified {
    pub(crate) meta: ValidatedReport,
    pub(crate) report: DecodedReport,
    pub(crate) trading_day: u32,
    /// The report was seen before
    pub(crate) duplicate: bool,
}

impl Classified {
    /// Whether the report should reach the caller under `mode`.
    pub(crate) fn deliver(&self, mode: DedupMode) -> bool {
        !self.duplicate || mode == DedupMode::Flag
    }
}

/// Dedup state of one client, shared by live delivery and backfill.
#[derive(Debug)]
pub(crate) struct ReportDedup {
    seen: ReplyDedup,
    /// Highest `reply_seq` seen plus one; 0 when none has been seen
    max_seq_plus_one: AtomicU64,
}

impl ReportDedup {
    pub(crate) fn new(keep_days: usize) -> Self {
        Self {
            seen: ReplyDedup::new(keep_days),
            max_seq_plus_one: AtomicU64::new(0),
        }
    }

    /// Highest `reply_seq` seen so far.
    pub(crate) fn max_reply_seq(&self) -> Option<u64> {
        self.max_seq_plus_one.load(Ordering::Acquire).checked_sub(1)
    }

    /// Records a `reply_seq` as seen.
    pub(crate) fn observe_seq(&self, reply_seq: u64) {
        self.max_seq_plus_one
            .fetch_max(reply_seq.saturating_add(1), Ordering::AcqRel);
    }

    /// Decodes `fix` and records its dedup key.
    pub(crate) fn classify(&self, fix: &[u8]) -> Result<Classified, DialectError> {
        let (meta, report) = decode_report(fix)?;
        let trading_day = report_trading_day(&meta, &report, MarketParams::default_for);
        let duplicate = !self.seen.insert(trading_day, meta.dedup_key);
        Ok(Classified {
            meta,
            report,
            trading_day,
            duplicate,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::engine::{CancelReject, CxlRejResponseTo, ExecReport, ExecType};
    use kunlun_common::fix_protocol::dialect::{encode_cancel_reject, encode_exec_report, Header};
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    /// 35=8 with MsgSeqNum `seq`; `poss_dup` adds `43=Y` with a later SendingTime.
    pub(crate) fn exec_fix(seq: u64, poss_dup: bool) -> Vec<u8> {
        let transact = 1_793_000_000_000_000;
        let er = ExecReport {
            exec_id: format!("F20261029{seq:010}"),
            order_id: 1_000 + seq,
            full_account: fa(),
            client_order_id: format!("N{seq:011}"),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::New,
            ord_status: OrdStatus::New,
            order_qty: 100_000,
            price: Some(Price::new(108_345, 5).unwrap()),
            last_qty: 0,
            last_px: None,
            cum_qty: 0,
            leaves_qty: 100_000,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: transact,
        };
        let sending = transact + if poss_dup { 60_000_000 } else { 1_000 };
        encode_exec_report(
            &er,
            &Header::for_market(Market::Fx, "KUNLUN-ORD", seq, poss_dup, sending),
        )
    }

    fn cancel_reject_fix(seq: u64, transact_time_us: i64) -> Vec<u8> {
        let cr = CancelReject {
            order_id: 42,
            full_account: fa(),
            client_order_id: "C00000000002".into(),
            orig_client_order_id: "N00000000001".into(),
            market: Market::CnA,
            ord_status: OrdStatus::New,
            response_to: CxlRejResponseTo::Cancel,
            reason: 0,
            text: "too late".into(),
            transact_time_us,
        };
        encode_cancel_reject(
            &cr,
            &Header::for_market(Market::CnA, "KUNLUN-ORD", seq, false, transact_time_us),
        )
    }

    #[test]
    fn resend_is_a_duplicate_of_the_original() {
        let d = ReportDedup::new(3);
        let first = d.classify(&exec_fix(7, false)).unwrap();
        assert!(!first.duplicate);
        assert_eq!(first.trading_day, 20_261_029);
        let resend = d.classify(&exec_fix(7, true)).unwrap();
        assert!(resend.duplicate);
        assert!(resend.meta.poss_dup);
        assert!(resend.deliver(DedupMode::Flag));
        assert!(!resend.deliver(DedupMode::Drop));
        assert!(!d.classify(&exec_fix(8, false)).unwrap().duplicate);
    }

    #[test]
    fn same_seq_on_another_trading_day_is_new() {
        let d = ReportDedup::new(3);
        // 2026-10-29 10:00 and 2026-10-30 10:00 Shanghai time
        let day1 = 1_793_239_200_000_000;
        let day2 = day1 + 86_400_000_000;
        let a = d.classify(&cancel_reject_fix(1, day1)).unwrap();
        let b = d.classify(&cancel_reject_fix(1, day2)).unwrap();
        assert_ne!(a.trading_day, b.trading_day);
        assert!(!b.duplicate);
        assert!(d.classify(&cancel_reject_fix(1, day2)).unwrap().duplicate);
    }

    #[test]
    fn max_reply_seq_tracks_the_highest_value() {
        let d = ReportDedup::new(1);
        assert_eq!(d.max_reply_seq(), None);
        d.observe_seq(0);
        assert_eq!(d.max_reply_seq(), Some(0));
        d.observe_seq(9);
        d.observe_seq(4);
        assert_eq!(d.max_reply_seq(), Some(9));
    }

    #[test]
    fn malformed_fix_is_an_error() {
        assert!(ReportDedup::new(1).classify(b"8=FIX.4.2\x01").is_err());
    }
}
