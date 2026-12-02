//! In-memory book of the off-hours queue.
//!
//! ```text
//! Queued ──► Releasing ──► Released
//!   │ ▲          ├───────► Rejected
//!   │ └ amend    └───────► Expired
//!   ├──► Canceled
//!   └──► Expired
//! ```
//!
//! - **Live entries** (`Queued`, `Releasing`) are indexed by the FIFO key
//!   `(release_at_us, seq)` and by order ID, and counted per account. An entry leaves the book on
//!   its terminal transition; its history stays in the audit records.
//! - **FIFO**: `release_at_us` is the release of the entry's direct interval and `seq` its
//!   arrival sequence number, so the entries of one release leave in arrival order.
//! - **One state machine**: every change, at run time and in a store replay, goes through
//!   [`QueueBook::apply`]. A record the state machine does not allow is refused and changes
//!   nothing, so a replay rebuilds exactly the state the accepted records describe.
//! - **Sequence numbers** never go back: the next one follows the highest seen in a `QUEUED`,
//!   `AMENDED`, or `SEQ` record or handed out by [`QueueBook::alloc_seq`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::risk_management::QueuedExposure;

use super::store::{QueueRecord, QueuedRecord, ReleasingRecord, SeqMark};

/// State of a queue entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryState {
    /// Waiting for its release.
    Queued,
    /// Release started, not yet forwarded.
    Releasing,
    /// Forwarded to the order service.
    Released,
    /// Release rejected.
    Rejected,
    /// Canceled while queued.
    Canceled,
    /// Not released within its window.
    Expired,
}

impl EntryState {
    /// Whether the entry is still in the book.
    pub fn is_live(self) -> bool {
        matches!(self, EntryState::Queued | EntryState::Releasing)
    }

    /// Name used in the summary and the logs.
    pub fn as_str(self) -> &'static str {
        match self {
            EntryState::Queued => "queued",
            EntryState::Releasing => "releasing",
            EntryState::Released => "released",
            EntryState::Rejected => "rejected",
            EntryState::Canceled => "canceled",
            EntryState::Expired => "expired",
        }
    }
}

impl fmt::Display for EntryState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One queued order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    /// The order and its queue fields, kept current with amendments and releases.
    pub queued: QueuedRecord,
    /// State.
    pub state: EntryState,
    /// Time of the latest state change (Unix microseconds).
    pub state_us: u64,
}

impl QueueEntry {
    /// Order ID.
    pub fn order_id(&self) -> u64 {
        self.queued.order.order_id
    }

    /// Account.
    pub fn full_account(&self) -> FullAccount {
        self.queued.order.full_account
    }

    /// Market.
    pub fn market(&self) -> Option<Market> {
        self.queued.order.market
    }

    fn key(&self) -> (u64, u64) {
        (self.queued.release_at_us, self.queued.seq)
    }
}

/// A record the book refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookError {
    /// `QUEUED` for an order already in the book.
    Duplicate(u64),
    /// A record for an order not in the book.
    Unknown(u64),
    /// A record the entry's state does not allow.
    Transition {
        /// Order ID.
        order_id: u64,
        /// Current state.
        from: EntryState,
        /// Record name.
        record: &'static str,
    },
}

impl fmt::Display for BookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BookError::Duplicate(id) => write!(f, "order {id} is already queued"),
            BookError::Unknown(id) => write!(f, "order {id} is not in the queue"),
            BookError::Transition { order_id, from, record } => {
                write!(f, "order {order_id}: {record} is not allowed while {from}")
            }
        }
    }
}

impl std::error::Error for BookError {}

/// Outcome of a store replay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookRestore {
    /// Records applied.
    pub applied: usize,
    /// Records refused by the state machine.
    pub refused: usize,
    /// Entries that reached a terminal state during the replay, with that state.
    pub closed: Vec<QueueEntry>,
}

/// The book.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueBook {
    fifo: BTreeMap<(u64, u64), QueueEntry>,
    index: HashMap<u64, (u64, u64)>,
    per_account: HashMap<u64, usize>,
    next_seq: u64,
}

/// States an entry must be in for a record about it; `None` for records about no order.
fn allowed_from(rec: &QueueRecord) -> Option<(u64, &'static [EntryState])> {
    use EntryState::{Queued, Releasing};
    match rec {
        QueueRecord::Queued(_) | QueueRecord::Seq(_) => None,
        QueueRecord::Amended(r) => Some((r.order_id, &[Queued])),
        QueueRecord::Canceled(r) => Some((r.order_id, &[Queued])),
        QueueRecord::Expired(r) => Some((r.order_id, &[Queued, Releasing])),
        QueueRecord::Releasing(r) => Some((r.order_id, &[Queued])),
        QueueRecord::Released(r) => Some((r.order_id, &[Releasing])),
        QueueRecord::Rejected(r) => Some((r.order_id, &[Releasing])),
    }
}

impl QueueBook {
    /// Empty book.
    pub fn new() -> Self {
        Self::default()
    }

    /// Book rebuilt from store records in file order.
    pub fn restore<'a>(records: impl IntoIterator<Item = &'a QueueRecord>) -> (Self, BookRestore) {
        let mut book = Self::new();
        let mut out = BookRestore::default();
        for rec in records {
            match book.apply(rec) {
                Ok(closed) => {
                    out.applied += 1;
                    out.closed.extend(closed);
                }
                Err(_) => {
                    out.refused += 1;
                }
            }
        }
        (book, out)
    }

    /// Whether the state machine allows `rec` in the book's current state.
    pub fn check(&self, rec: &QueueRecord) -> Result<(), BookError> {
        if let QueueRecord::Queued(q) = rec {
            let id = q.order.order_id;
            return if self.index.contains_key(&id) {
                Err(BookError::Duplicate(id))
            } else {
                Ok(())
            };
        }
        let Some((id, from)) = allowed_from(rec) else {
            return Ok(());
        };
        let state = self.state_of(id).ok_or(BookError::Unknown(id))?;
        if from.contains(&state) {
            Ok(())
        } else {
            Err(BookError::Transition {
                order_id: id,
                from: state,
                record: rec.name(),
            })
        }
    }

    /// Apply a record; return the entry, with its final state, when it left the book.
    pub fn apply(&mut self, rec: &QueueRecord) -> Result<Option<QueueEntry>, BookError> {
        self.check(rec)?;
        match rec {
            QueueRecord::Queued(q) => {
                self.bump_seq(q.seq);
                self.insert(QueueEntry {
                    queued: q.clone(),
                    state: EntryState::Queued,
                    state_us: q.arrival_us,
                });
                Ok(None)
            }
            QueueRecord::Amended(a) => {
                let mut e = self.take(a.order_id)?;
                let order = &mut e.queued.order;
                if let Some(price) = a.price {
                    order.price = price;
                }
                if let Some(qty) = a.qty {
                    order.qty = qty;
                    order.leaves_qty = qty.saturating_sub(order.cum_qty);
                }
                order.updated_us = a.updated_us;
                if let Some(seq) = a.seq {
                    e.queued.seq = seq;
                    self.bump_seq(seq);
                }
                if let Some(at) = a.release_at_us {
                    e.queued.release_at_us = at;
                }
                if let Some(day) = a.target_day {
                    e.queued.target_day = day;
                }
                self.insert(e);
                Ok(None)
            }
            QueueRecord::Canceled(c) => self.close(c.order_id, EntryState::Canceled, c.at_us).map(Some),
            QueueRecord::Expired(c) => self.close(c.order_id, EntryState::Expired, c.at_us).map(Some),
            QueueRecord::Releasing(r) => {
                let mut e = self.take(r.order_id)?;
                e.state = EntryState::Releasing;
                e.state_us = r.at_us;
                if let Some(cl) = &r.clordid {
                    e.queued.order.client_order_id = cl.clone();
                }
                if let Some(day) = r.clordid_day {
                    e.queued.clordid_day = day;
                }
                if let Some(fp) = r.key_fp {
                    e.queued.key_fp = fp;
                }
                self.insert(e);
                Ok(None)
            }
            QueueRecord::Released(r) => {
                let mut e = self.close(r.order_id, EntryState::Released, r.at_us)?;
                e.queued.order.route_endpoint = r.endpoint;
                Ok(Some(e))
            }
            QueueRecord::Rejected(r) => {
                let mut e = self.close(r.order_id, EntryState::Rejected, r.at_us)?;
                e.queued.order.reject_code = r.code;
                Ok(Some(e))
            }
            QueueRecord::Seq(m) => {
                self.next_seq = self.next_seq.max(m.next_seq);
                Ok(None)
            }
        }
    }

    fn bump_seq(&mut self, seq: u64) {
        self.next_seq = self.next_seq.max(seq.saturating_add(1));
    }

    fn insert(&mut self, e: QueueEntry) {
        let key = e.key();
        *self.per_account.entry(e.full_account().pack_u64()).or_default() += 1;
        self.index.insert(e.order_id(), key);
        self.fifo.insert(key, e);
    }

    fn take(&mut self, order_id: u64) -> Result<QueueEntry, BookError> {
        let key = self.index.remove(&order_id).ok_or(BookError::Unknown(order_id))?;
        let e = self.fifo.remove(&key).ok_or(BookError::Unknown(order_id))?;
        let acct = e.full_account().pack_u64();
        if let Some(n) = self.per_account.get_mut(&acct) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.per_account.remove(&acct);
            }
        }
        Ok(e)
    }

    fn close(&mut self, order_id: u64, state: EntryState, at_us: u64) -> Result<QueueEntry, BookError> {
        let mut e = self.take(order_id)?;
        e.state = state;
        e.state_us = at_us;
        Ok(e)
    }

    /// Next arrival sequence number, reserved for the caller.
    pub fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq.max(1);
        self.next_seq = seq + 1;
        seq
    }

    /// Entry of an order.
    pub fn get(&self, order_id: u64) -> Option<&QueueEntry> {
        self.index.get(&order_id).and_then(|k| self.fifo.get(k))
    }

    /// State of an order's entry.
    pub fn state_of(&self, order_id: u64) -> Option<EntryState> {
        self.get(order_id).map(|e| e.state)
    }

    /// Live entries.
    pub fn len(&self) -> usize {
        self.fifo.len()
    }

    /// Whether the book holds no entry.
    pub fn is_empty(&self) -> bool {
        self.fifo.is_empty()
    }

    /// Live entries of an account.
    pub fn account_depth(&self, fa: &FullAccount) -> usize {
        self.per_account.get(&fa.pack_u64()).copied().unwrap_or(0)
    }

    /// Live entries of an account summed per side, without the order `except`.
    pub fn exposure(&self, fa: &FullAccount, except: Option<u64>) -> QueuedExposure {
        let mut out = QueuedExposure::default();
        for e in self
            .fifo
            .values()
            .filter(|e| e.full_account() == *fa && Some(e.order_id()) != except)
        {
            let o = &e.queued.order;
            out.add(o.side, &o.price, o.leaves_qty);
        }
        out
    }

    /// Live entries of a market.
    pub fn depth(&self, market: Market) -> usize {
        self.fifo.values().filter(|e| e.market() == Some(market)).count()
    }

    /// Order IDs of a market's `Queued` entries whose release is due at `now_us`, in FIFO order.
    pub fn due(&self, market: Market, now_us: u64) -> Vec<u64> {
        self.fifo
            .range(..=(now_us, u64::MAX))
            .filter(|(_, e)| e.state == EntryState::Queued && e.market() == Some(market))
            .map(|(_, e)| e.order_id())
            .collect()
    }

    /// Order IDs of a market's `Releasing` entries, in FIFO order.
    pub fn releasing(&self, market: Market) -> Vec<u64> {
        self.of_market(market)
            .filter(|e| e.state == EntryState::Releasing)
            .map(QueueEntry::order_id)
            .collect()
    }

    /// Live entries of a market whose release is due at `now_us`, `Releasing` ones included.
    pub fn waiting(&self, market: Market, now_us: u64) -> usize {
        self.fifo
            .range(..=(now_us, u64::MAX))
            .filter(|(_, e)| e.market() == Some(market))
            .count()
    }

    /// Earliest release of a `Queued` entry after `now_us`.
    pub fn next_release_after(&self, now_us: u64) -> Option<u64> {
        self.fifo
            .range((now_us.saturating_add(1), 0)..)
            .find(|(_, e)| e.state == EntryState::Queued)
            .map(|(k, _)| k.0)
    }

    /// Live entries of a market in FIFO order.
    pub fn of_market(&self, market: Market) -> impl Iterator<Item = &QueueEntry> {
        self.fifo.values().filter(move |e| e.market() == Some(market))
    }

    /// Live entries in FIFO order.
    pub fn entries(&self) -> impl Iterator<Item = &QueueEntry> {
        self.fifo.values()
    }

    /// Highest order ID in the book (0 when empty).
    pub fn max_order_id(&self) -> u64 {
        self.index.keys().copied().max().unwrap_or(0)
    }

    /// Records that rebuild exactly this book: the sequence mark, then every live entry in FIFO
    /// order with its `RELEASING` record when its release has started.
    pub fn live_records(&self) -> Vec<QueueRecord> {
        let mut out = Vec::with_capacity(self.fifo.len() + 1);
        if self.next_seq > 1 {
            out.push(QueueRecord::Seq(SeqMark {
                next_seq: self.next_seq,
            }));
        }
        for e in self.fifo.values() {
            out.push(QueueRecord::Queued(e.queued.clone()));
            if e.state == EntryState::Releasing {
                out.push(QueueRecord::Releasing(ReleasingRecord {
                    order_id: e.order_id(),
                    at_us: e.state_us,
                    ..ReleasingRecord::default()
                }));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::fa;
    use crate::queue::store::tests::queued;
    use crate::queue::store::{AmendedRecord, ClosedRecord, RejectedRecord, ReleasedRecord};
    use kunlun_common::market::Price;

    fn q(order_id: u64, seq: u64, release_at_us: u64) -> QueueRecord {
        QueueRecord::Queued(queued(order_id, seq, release_at_us))
    }

    fn of_account(order_id: u64, seq: u64, n: u32) -> QueueRecord {
        let mut r = queued(order_id, seq, 100);
        r.order.full_account = fa(n);
        QueueRecord::Queued(r)
    }

    fn releasing(order_id: u64) -> QueueRecord {
        QueueRecord::Releasing(ReleasingRecord {
            order_id,
            at_us: 50,
            ..ReleasingRecord::default()
        })
    }

    fn released(order_id: u64, endpoint: u32) -> QueueRecord {
        QueueRecord::Released(ReleasedRecord {
            order_id,
            endpoint,
            at_us: 60,
        })
    }

    fn canceled(order_id: u64) -> QueueRecord {
        QueueRecord::Canceled(ClosedRecord {
            order_id,
            reason: "client".to_string(),
            at_us: 70,
        })
    }

    fn amended(order_id: u64, f: impl FnOnce(&mut AmendedRecord)) -> QueueRecord {
        let mut a = AmendedRecord {
            order_id,
            updated_us: 80,
            ..AmendedRecord::default()
        };
        f(&mut a);
        QueueRecord::Amended(a)
    }

    #[test]
    fn due_entries_leave_by_release_then_arrival() {
        let mut b = QueueBook::new();
        for rec in [q(1, 3, 200), q(2, 1, 200), q(3, 2, 100), q(4, 4, 300)] {
            b.apply(&rec).unwrap();
        }
        let mut fx = queued(5, 5, 100);
        fx.order.market = Some(Market::Fx);
        b.apply(&QueueRecord::Queued(fx)).unwrap();
        assert_eq!(b.due(Market::CnA, 99), Vec::<u64>::new());
        assert_eq!(b.due(Market::CnA, 100), [3]);
        assert_eq!(b.due(Market::CnA, 250), [3, 2, 1]);
        assert_eq!(b.due(Market::Fx, 250), [5]);
        // A releasing entry is not due, yet live and waiting.
        b.apply(&releasing(3)).unwrap();
        assert_eq!(b.due(Market::CnA, 250), [2, 1]);
        assert_eq!(b.releasing(Market::CnA), [3]);
        assert_eq!(
            (
                b.waiting(Market::CnA, 99),
                b.waiting(Market::CnA, 100),
                b.waiting(Market::CnA, 250)
            ),
            (0, 1, 3)
        );
        assert_eq!(
            (
                b.next_release_after(99),
                b.next_release_after(100),
                b.next_release_after(300)
            ),
            (Some(100), Some(200), None),
            "any market"
        );
        assert_eq!(
            b.of_market(Market::Fx).map(QueueEntry::order_id).collect::<Vec<_>>(),
            [5]
        );
        assert_eq!((b.depth(Market::CnA), b.depth(Market::Fx), b.len()), (4, 1, 5));
        let order: Vec<u64> = b.entries().map(QueueEntry::order_id).collect();
        assert_eq!(order, [3, 5, 2, 1, 4]);
        assert_eq!(b.max_order_id(), 5);
    }

    #[test]
    fn the_state_machine_refuses_what_it_does_not_allow() {
        let mut b = QueueBook::new();
        b.apply(&q(1, 1, 100)).unwrap();
        assert_eq!(b.apply(&q(1, 2, 100)), Err(BookError::Duplicate(1)));
        assert_eq!(
            b.apply(&released(1, 3)),
            Err(BookError::Transition {
                order_id: 1,
                from: EntryState::Queued,
                record: "RELEASED"
            })
        );
        assert_eq!(b.apply(&canceled(9)), Err(BookError::Unknown(9)));
        b.apply(&releasing(1)).unwrap();
        assert_eq!(b.state_of(1), Some(EntryState::Releasing));
        for rec in [canceled(1), amended(1, |a| a.qty = Some(1)), releasing(1)] {
            assert!(
                matches!(
                    b.apply(&rec),
                    Err(BookError::Transition {
                        from: EntryState::Releasing,
                        ..
                    })
                ),
                "{}",
                rec.name()
            );
        }
        let done = b.apply(&released(1, 3)).unwrap().unwrap();
        assert_eq!(
            (done.state, done.queued.order.route_endpoint, done.state_us),
            (EntryState::Released, 3, 60)
        );
        assert!(b.is_empty());
        assert_eq!(b.state_of(1), None);
        // A refused record changes nothing.
        let before = b.clone();
        assert!(b.apply(&released(1, 3)).is_err());
        assert_eq!(b, before);
        assert!(
            b.check(&q(1, 9, 100)).is_ok(),
            "an order that left the book may be queued again"
        );
        assert_eq!(
            BookError::Transition {
                order_id: 1,
                from: EntryState::Queued,
                record: "RELEASED"
            }
            .to_string(),
            "order 1: RELEASED is not allowed while queued"
        );
    }

    #[test]
    fn terminal_records_close_entries_with_their_state() {
        let mut b = QueueBook::new();
        for rec in [q(1, 1, 100), q(2, 2, 100), q(3, 3, 100)] {
            b.apply(&rec).unwrap();
        }
        assert_eq!(b.apply(&canceled(1)).unwrap().unwrap().state, EntryState::Canceled);
        b.apply(&releasing(2)).unwrap();
        let rej = QueueRecord::Rejected(RejectedRecord {
            order_id: 2,
            code: 5010,
            text: "release: risk".to_string(),
            at_us: 90,
        });
        let closed = b.apply(&rej).unwrap().unwrap();
        assert_eq!(
            (closed.state, closed.queued.order.reject_code),
            (EntryState::Rejected, 5010)
        );
        let exp = QueueRecord::Expired(ClosedRecord {
            order_id: 3,
            reason: "not_released_in_window".to_string(),
            at_us: 91,
        });
        assert_eq!(b.apply(&exp).unwrap().unwrap().state, EntryState::Expired);
        assert!(b.is_empty());
        assert!(!EntryState::Expired.is_live() && EntryState::Releasing.is_live());
    }

    #[test]
    fn amendments_keep_or_lose_priority_by_their_sequence_number() {
        let mut b = QueueBook::new();
        for rec in [q(1, 1, 100), q(2, 2, 100), q(3, 3, 100)] {
            b.apply(&rec).unwrap();
        }
        // A smaller quantity keeps the sequence number.
        b.apply(&amended(1, |a| a.qty = Some(400))).unwrap();
        assert_eq!(b.due(Market::CnA, 100), [1, 2, 3]);
        let e = b.get(1).unwrap();
        assert_eq!(
            (e.queued.order.qty, e.queued.order.leaves_qty, e.queued.order.updated_us),
            (400, 400, 80)
        );
        // An amended price comes with a later sequence number: to the tail.
        let seq = b.alloc_seq();
        assert_eq!(seq, 4);
        let px = Price::new(170_000, 2).unwrap();
        b.apply(&amended(1, |a| {
            a.price = Some(px);
            a.seq = Some(seq);
        }))
        .unwrap();
        assert_eq!(b.due(Market::CnA, 100), [2, 3, 1]);
        assert_eq!(b.get(1).unwrap().queued.order.price, px);
        // A later release moves the entry out of the due set.
        b.apply(&amended(2, |a| {
            a.release_at_us = Some(500);
            a.target_day = Some(20_261_106);
        }))
        .unwrap();
        assert_eq!(b.due(Market::CnA, 100), [3, 1]);
        assert_eq!(b.get(2).unwrap().queued.target_day, 20_261_106);
        assert_eq!(b.alloc_seq(), 5);
    }

    #[test]
    fn per_account_counts_follow_the_live_entries_and_survive_a_replay() {
        let records = vec![
            of_account(1, 1, 1),
            of_account(2, 2, 1),
            of_account(3, 3, 1),
            of_account(4, 4, 2),
            canceled(2),
            releasing(3),
        ];
        let (b, out) = QueueBook::restore(&records);
        assert_eq!((out.applied, out.refused, out.closed.len()), (6, 0, 1));
        assert_eq!(
            (
                b.account_depth(&fa(1)),
                b.account_depth(&fa(2)),
                b.account_depth(&fa(3)),
                b.len()
            ),
            (2, 1, 0, 3)
        );
        let one = b.exposure(&fa(1), None);
        let sample = &b.get(1).unwrap().queued.order;
        assert_eq!((one.orders, one.buy_qty + one.sell_qty), (2, 2 * sample.leaves_qty));
        assert_eq!(b.exposure(&fa(1), Some(1)).orders, 1, "without the order checked");
        assert_eq!(b.exposure(&fa(3), None), QueuedExposure::default());
        // Compaction records rebuild the same book, counts and sequence numbers included.
        let (again, out) = QueueBook::restore(&b.live_records());
        assert_eq!(out.refused, 0);
        assert!(out.closed.is_empty());
        assert_eq!(again, b);
        assert_eq!(again.state_of(3), Some(EntryState::Releasing));
        let mut again = again;
        assert_eq!(again.alloc_seq(), 5);
    }

    #[test]
    fn sequence_numbers_never_go_back_after_compaction() {
        let records = vec![q(1, 1, 100), q(2, 2, 100), canceled(2)];
        let (b, _) = QueueBook::restore(&records);
        let live = b.live_records();
        assert_eq!(live[0], QueueRecord::Seq(SeqMark { next_seq: 3 }));
        let (mut again, _) = QueueBook::restore(&live);
        assert_eq!(again.alloc_seq(), 3, "the canceled entry's number is not reused");
        assert_eq!(
            QueueBook::new().live_records(),
            Vec::new(),
            "an unused book compacts to nothing"
        );
    }

    #[test]
    fn replays_are_idempotent() {
        let records = vec![
            q(1, 1, 100),
            q(2, 2, 100),
            releasing(1),
            released(1, 4),
            canceled(2),
            q(3, 3, 100),
        ];
        let (first, _) = QueueBook::restore(&records);
        let (second, _) = QueueBook::restore(&records);
        assert_eq!(first, second);
        // Records stored twice change nothing.
        let doubled: Vec<QueueRecord> = records.iter().chain(records.iter()).cloned().collect();
        let (twice, out) = QueueBook::restore(&doubled);
        assert_eq!(twice.entries().collect::<Vec<_>>(), first.entries().collect::<Vec<_>>());
        assert!(out.refused > 0);
    }
}
