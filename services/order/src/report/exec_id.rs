//! ExecID allocation: `{F|A}{yyyymmdd}{seq:010}`, starting from 1 for each market on each
//! trading day.
//!
//! Engine output and intake-layer rejection reports for the same market are all allocated
//! centrally in the report pipeline, so sequence numbers never collide; on startup the
//! allocator is restored from the ExecIDs of the day's reports in the journal up to the
//! maximum, and allocation continues from there.

use chrono::NaiveDate;
use kunlun_common::engine::{format_exec_id, parse_exec_id};
use kunlun_common::market::Market;

/// ExecID allocator for a single market and a single trading day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecIdAllocator {
    market: Market,
    date: NaiveDate,
    last: u64,
}

impl ExecIdAllocator {
    /// Start from 0.
    pub fn new(market: Market, date: NaiveDate) -> Self {
        Self { market, date, last: 0 }
    }

    /// Trading day.
    pub fn date(&self) -> NaiveDate {
        self.date
    }

    /// The last allocated sequence number.
    pub fn last(&self) -> u64 {
        self.last
    }

    /// Restore from an existing ExecID: take the maximum sequence number when the market and
    /// trading day match; ignore everything else.
    pub fn observe(&mut self, exec_id: &str) {
        if let Some((m, d, seq)) = parse_exec_id(exec_id) {
            if m == self.market && d == self.date && seq > self.last {
                self.last = seq;
            }
        }
    }

    /// Allocate the next ExecID.
    pub fn next_id(&mut self) -> String {
        self.last += 1;
        format_exec_id(self.market, self.date, self.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_and_restores() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 7).unwrap();
        let mut a = ExecIdAllocator::new(Market::Fx, d);
        assert_eq!(a.next_id(), "F202601070000000001");
        assert_eq!(a.next_id(), "F202601070000000002");

        let mut b = ExecIdAllocator::new(Market::Fx, d);
        b.observe("F202601070000000041");
        b.observe("F202601070000000007");
        b.observe("A202601070000000099"); // another market
        b.observe("F202601060000000500"); // previous trading day
        b.observe("garbage");
        assert_eq!(b.last(), 41);
        assert_eq!(b.next_id(), "F202601070000000042");

        let mut c = ExecIdAllocator::new(Market::CnA, d);
        assert_eq!(c.next_id(), "A202601070000000001");
        assert_eq!(c.date(), d);
    }
}
