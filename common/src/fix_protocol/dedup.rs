//! Reply deduplication: the trading day of a report and a dedup set grouped by trading day.
//!
//! A reply is identified by its (49,56,34) dedup key together with its trading day. MsgSeqNum
//! (34) restarts every trading day, so the same dedup key on a different trading day is a
//! different reply.
//!
//! - [`report_trading_day`]: 35=8 takes the date inside ExecID (Tag 17); 35=9 carries no
//!   ExecID, so TransactTime (Tag 60) is converted with the day-rollover rule of the market
//!   that owns SenderCompID (Tag 49). A resent report (43=Y) keeps Tags 17 and 60 and
//!   therefore maps to the same trading day.
//! - [`ReplyDedup`]: dedup keys grouped by trading day; only the most recent days are kept.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, MutexGuard};

#[cfg(feature = "timezone")]
use chrono::{Datelike, NaiveDate};

#[cfg(feature = "timezone")]
use super::dialect::{DecodedReport, ValidatedReport};
#[cfg(feature = "timezone")]
use crate::engine::parse_exec_id;
#[cfg(feature = "timezone")]
use crate::market::{Market, MarketParams};

/// `YYYYMMDD` key of a date.
#[cfg(feature = "timezone")]
fn date_key(d: NaiveDate) -> u32 {
    (d.year() as u32) * 10_000 + d.month() * 100 + d.day()
}

/// Trading day (`YYYYMMDD`) that the report's dedup key belongs to.
///
/// - ExecID (Tag 17) present and well-formed: the date inside it; `params` is not called.
/// - Otherwise: the market comes from Tag 49 (falling back to the decoded market), `params`
///   supplies that market's [`MarketParams`], and Tag 60 is converted with its timezone and
///   day-rollover time. A missing Tag 60 uses the current time; a timezone that cannot be
///   parsed falls back to the UTC calendar date.
#[cfg(feature = "timezone")]
pub fn report_trading_day(
    v: &ValidatedReport,
    decoded: &DecodedReport,
    params: impl FnOnce(Market) -> MarketParams,
) -> u32 {
    if let Some((_, date, _)) = v.exec_id.as_deref().and_then(parse_exec_id) {
        return date_key(date);
    }
    let (market, ts_us) = match decoded {
        DecodedReport::Exec(er) => (er.market, er.transact_time_us),
        DecodedReport::CancelReject(cr) => (cr.market, cr.transact_time_us),
    };
    let market = Market::from_fix_sender_comp_id(&v.sender_comp_id).unwrap_or(market);
    let at = Some(ts_us)
        .filter(|&us| us > 0)
        .and_then(chrono::DateTime::from_timestamp_micros)
        .unwrap_or_else(chrono::Utc::now);
    params(market)
        .trading_date(at)
        .map(date_key)
        .unwrap_or_else(|_| date_key(at.date_naive()))
}

/// Dedup set grouped by trading day.
///
/// Safe to share between threads; every operation takes one short internal lock.
#[derive(Debug)]
pub struct ReplyDedup {
    days: Mutex<BTreeMap<u32, HashSet<u64>>>,
    keep_days: usize,
}

impl ReplyDedup {
    /// Creates one; `keep_days` is the maximum number of trading days to retain (at least 1).
    pub fn new(keep_days: usize) -> Self {
        Self {
            days: Mutex::new(BTreeMap::new()),
            keep_days: keep_days.max(1),
        }
    }

    fn days(&self) -> MutexGuard<'_, BTreeMap<u32, HashSet<u64>>> {
        self.days.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the key has been seen before.
    pub fn contains(&self, day: u32, key: u64) -> bool {
        self.days().get(&day).is_some_and(|s| s.contains(&key))
    }

    /// Records the key; returns `true` if this is the first time it was seen.
    ///
    /// When more than `keep_days` trading days are held, the oldest days are dropped.
    pub fn insert(&self, day: u32, key: u64) -> bool {
        let mut g = self.days();
        let inserted = g.entry(day).or_default().insert(key);
        while g.len() > self.keep_days {
            let Some(oldest) = g.keys().next().copied() else {
                break;
            };
            g.remove(&oldest);
        }
        inserted
    }

    /// Rebuilds from `(day, key)` pairs, e.g. restored from a cache; returns the number of new keys.
    pub fn rebuild(&self, keys: impl IntoIterator<Item = (u32, u64)>) -> usize {
        let mut n = 0;
        for (day, key) in keys {
            if self.insert(day, key) {
                n += 1;
            }
        }
        n
    }

    /// Every retained `(day, key)` pair, ordered by day and then key; the input of
    /// [`ReplyDedup::rebuild`] when the set is saved and restored.
    pub fn entries(&self) -> Vec<(u32, u64)> {
        let g = self.days();
        let mut out = Vec::with_capacity(g.values().map(HashSet::len).sum());
        for (day, keys) in g.iter() {
            let mut sorted: Vec<u64> = keys.iter().copied().collect();
            sorted.sort_unstable();
            out.extend(sorted.into_iter().map(|k| (*day, k)));
        }
        out
    }

    /// Total number of dedup keys.
    pub fn len(&self) -> usize {
        self.days().values().map(HashSet::len).sum()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_key_is_duplicate_only_within_a_day() {
        let d = ReplyDedup::new(3);
        assert!(d.is_empty());
        assert!(d.insert(20_260_105, 7));
        assert!(!d.insert(20_260_105, 7));
        assert!(d.contains(20_260_105, 7));
        assert!(!d.contains(20_260_106, 7));
        assert!(d.insert(20_260_106, 7));
        assert_eq!(d.len(), 2);
    }

    #[test]
    fn keeps_only_recent_days() {
        let d = ReplyDedup::new(2);
        d.insert(20_260_105, 1);
        d.insert(20_260_106, 1);
        d.insert(20_260_107, 1);
        assert!(!d.contains(20_260_105, 1));
        assert!(d.contains(20_260_106, 1));
        assert!(d.contains(20_260_107, 1));
    }

    #[test]
    fn keeps_at_least_one_day() {
        let d = ReplyDedup::new(0);
        d.insert(20_260_105, 1);
        assert!(d.contains(20_260_105, 1));
        d.insert(20_260_106, 1);
        assert!(!d.contains(20_260_105, 1));
        assert_eq!(d.len(), 1);
    }

    #[test]
    fn rebuild_counts_unique_keys() {
        let d = ReplyDedup::new(3);
        assert_eq!(d.rebuild(vec![(1, 1), (1, 1), (1, 2), (2, 1)]), 3);
        assert!(d.contains(1, 2));
    }

    #[test]
    fn entries_round_trip_through_rebuild() {
        let d = ReplyDedup::new(2);
        d.rebuild(vec![(20_260_106, 9), (20_260_105, 3), (20_260_106, 1), (20_260_107, 5)]);
        // Only the two most recent days are retained, ordered by day and key.
        assert_eq!(d.entries(), vec![(20_260_106, 1), (20_260_106, 9), (20_260_107, 5)]);
        let copy = ReplyDedup::new(2);
        assert_eq!(copy.rebuild(d.entries()), 3);
        assert_eq!(copy.entries(), d.entries());
        assert!(ReplyDedup::new(1).entries().is_empty());
    }

    #[cfg(feature = "timezone")]
    mod trading_day {
        use super::super::*;
        use crate::account_id::FullAccount;
        use crate::engine::{cxl_rej_reason, CancelReject, CxlRejResponseTo, ExecReport, ExecType};
        use crate::fix_protocol::dialect::{decode_report, encode_cancel_reject, encode_exec_report, Header};
        use crate::market::Price;
        use crate::order_types::{OrdStatus, OrdType, Side, TimeInForce};

        fn fa() -> FullAccount {
            "A0010000001".parse().unwrap()
        }

        /// Unix microseconds of a UTC wall-clock time.
        fn utc_us(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> i64 {
            NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, min, s)
                .unwrap()
                .and_utc()
                .timestamp_micros()
        }

        fn exec(exec_id: &str, transact_time_us: i64) -> ExecReport {
            ExecReport {
                exec_id: exec_id.into(),
                order_id: 42,
                full_account: fa(),
                client_order_id: "CL-1".into(),
                orig_client_order_id: None,
                market: Market::Fx,
                exchange: None,
                symbol: "EURUSD".into(),
                side: Side::Buy,
                ord_type: OrdType::Limit,
                tif: TimeInForce::Day,
                exec_type: ExecType::New,
                ord_status: OrdStatus::New,
                order_qty: 1_000,
                price: Some(Price::new(108_345, 5).unwrap()),
                last_qty: 0,
                last_px: None,
                cum_qty: 0,
                leaves_qty: 1_000,
                avg_px: None,
                text: None,
                ord_rej_reason: None,
                transact_time_us,
            }
        }

        /// Trading day of a 35=9 for `market` at `transact_time_us`, using `params`.
        fn cancel_reject_day(
            market: Market,
            transact_time_us: i64,
            poss_dup: bool,
            params: impl FnOnce(Market) -> MarketParams,
        ) -> u32 {
            let cr = CancelReject {
                order_id: 42,
                full_account: fa(),
                client_order_id: "CX-1".into(),
                orig_client_order_id: "CL-1".into(),
                market,
                ord_status: OrdStatus::New,
                response_to: CxlRejResponseTo::Cancel,
                reason: cxl_rej_reason::TOO_LATE,
                text: "too late".into(),
                transact_time_us,
            };
            let sending_time = transact_time_us + if poss_dup { 3_600_000_000 } else { 1_000 };
            let fix = encode_cancel_reject(
                &cr,
                &Header::for_market(market, "KUNLUN-ORD", 9, poss_dup, sending_time),
            );
            let (v, decoded) = decode_report(&fix).unwrap();
            assert!(v.exec_id.is_none());
            report_trading_day(&v, &decoded, params)
        }

        #[test]
        fn date_key_is_yyyymmdd() {
            assert_eq!(date_key(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()), 20_260_105);
            assert_eq!(date_key(NaiveDate::from_ymd_opt(1999, 12, 31).unwrap()), 19_991_231);
        }

        #[test]
        fn exec_report_takes_the_exec_id_date() {
            // Tag 60 falls on the next New York trading day, but Tag 17 wins
            let er = exec("F202601050000000001", utc_us(2026, 1, 6, 23, 0, 0));
            let fix = encode_exec_report(
                &er,
                &Header::for_market(Market::Fx, "KUNLUN-ORD", 7, false, er.transact_time_us),
            );
            let (v, decoded) = decode_report(&fix).unwrap();
            let day = report_trading_day(&v, &decoded, |_| panic!("market parameters are not needed for 35=8"));
            assert_eq!(day, 20_260_105);
        }

        #[test]
        fn fx_cancel_reject_rolls_over_at_new_york_17_00() {
            let defaults = MarketParams::default_for;
            // January: New York is UTC-5, so 17:00 local is 22:00 UTC
            assert_eq!(
                cancel_reject_day(Market::Fx, utc_us(2026, 1, 5, 21, 59, 59), false, defaults),
                20_260_105
            );
            assert_eq!(
                cancel_reject_day(Market::Fx, utc_us(2026, 1, 5, 22, 0, 0), false, defaults),
                20_260_106
            );
            // A resend keeps Tag 60; only SendingTime (52) changes
            assert_eq!(
                cancel_reject_day(Market::Fx, utc_us(2026, 1, 5, 21, 59, 59), true, defaults),
                20_260_105
            );
        }

        #[test]
        fn cna_cancel_reject_uses_the_shanghai_calendar_day() {
            let defaults = MarketParams::default_for;
            // Shanghai is UTC+8: 16:00 UTC is local midnight
            assert_eq!(
                cancel_reject_day(Market::CnA, utc_us(2026, 1, 5, 15, 59, 59), false, defaults),
                20_260_105
            );
            assert_eq!(
                cancel_reject_day(Market::CnA, utc_us(2026, 1, 5, 16, 0, 0), false, defaults),
                20_260_106
            );
            // The same instant is still the previous trading day in New York
            assert_eq!(
                cancel_reject_day(Market::Fx, utc_us(2026, 1, 5, 16, 0, 0), false, defaults),
                20_260_105
            );
        }

        #[test]
        fn market_parameters_come_from_the_lookup() {
            let at = utc_us(2026, 1, 5, 12, 0, 0);
            assert_eq!(
                cancel_reject_day(Market::Fx, at, false, MarketParams::default_for),
                20_260_105
            );
            let early_cutoff = |m: Market| {
                assert_eq!(m, Market::Fx);
                let mut p = MarketParams::default_for(m);
                p.timezone = "UTC".into();
                p.day_cutoff = chrono::NaiveTime::from_hms_opt(6, 0, 0).unwrap();
                p
            };
            assert_eq!(cancel_reject_day(Market::Fx, at, false, early_cutoff), 20_260_106);
        }

        #[test]
        fn unknown_timezone_falls_back_to_the_utc_date() {
            let bad_tz = |m: Market| {
                let mut p = MarketParams::default_for(m);
                p.timezone = "Not/AZone".into();
                p
            };
            assert_eq!(
                cancel_reject_day(Market::Fx, utc_us(2026, 1, 5, 23, 30, 0), false, bad_tz),
                20_260_105
            );
        }
    }
}
