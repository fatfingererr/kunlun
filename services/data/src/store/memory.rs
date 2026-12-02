//! In-memory stores and a fault-injecting wrapper, for tests and tools.
//!
//! [`MemoryStore`] implements [`LogStore`], [`AuditStore`], and [`PositionStore`] with the same
//! contract as the SQL stores: a call is all-or-nothing, a row whose `(boot_id, seq)` is already
//! stored counts as a duplicate (or, with deduplication off, fails the call with a permanent
//! error), a purge removes the oldest rows first, and the position tables follow their natural
//! keys (insert-ignore, or replace only with a newer version for PnL nodes and marks).
//!
//! [`FaultyStore`] wraps any store and fails or delays calls on demand, so the writer's retry,
//! hold, and isolation paths run without a database:
//!
//! | Fault | Effect on each call |
//! |---|---|
//! | [`FaultMode::Transient`] | fails with a transient error, as when the database is down |
//! | [`FaultMode::Slow`] | waits, then passes the call through, as with a slow database |
//! | [`FaultyStore::poison`] | a call containing a poisoned `(boot_id, seq)` fails with a permanent error, as when the database rejects one row |
//! | [`FaultyStore::poison_position`] | a position call containing a record with that natural key fails with a permanent error |

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;

use crate::store::audit::{AuditRow, AuditStore, AUDIT_TABLE};
use crate::store::log::{LogRow, LogStore, LOG_TABLE};
use crate::store::position::{
    FillRow, HistoryRow, LotRow, MarkRow, MatchRow, PnlRow, PositionRecord, PositionRows, PositionStore, Stored,
    TargetEventRow,
};
use crate::store::{InsertOutcome, StoreError};

/// Rows of one table by key, each with its insertion number (the `id` column of the SQL tables).
type Table<R> = BTreeMap<(u64, u64), (u64, R)>;

/// Position rows of one table by natural key, each with its insertion number.
type KeyTable<R> = BTreeMap<String, (u64, R)>;

#[derive(Debug, Default)]
struct Tables {
    next_id: u64,
    logs: Table<LogRow>,
    audits: Table<AuditRow>,
    fills: KeyTable<FillRow>,
    matches: KeyTable<MatchRow>,
    pnl: KeyTable<PnlRow>,
    history: KeyTable<HistoryRow>,
    marks: KeyTable<MarkRow>,
    lots: KeyTable<LotRow>,
    target_events: KeyTable<TargetEventRow>,
}

fn rows_of<R: Clone>(t: &KeyTable<R>) -> Vec<R> {
    t.values().map(|(_, r)| r.clone()).collect()
}

/// Both tables in memory.
#[derive(Debug, Default)]
pub struct MemoryStore {
    dedup: bool,
    tables: Mutex<Tables>,
}

impl MemoryStore {
    /// Empty store; `dedup` follows `[writer] dedup`.
    pub fn new(dedup: bool) -> Self {
        Self {
            dedup,
            tables: Mutex::new(Tables::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Stored log rows in key order.
    pub fn log_rows(&self) -> Vec<LogRow> {
        self.lock().logs.values().map(|(_, r)| r.clone()).collect()
    }

    /// Stored audit rows in key order.
    pub fn audit_rows(&self) -> Vec<AuditRow> {
        self.lock().audits.values().map(|(_, r)| r.clone()).collect()
    }

    /// Number of stored log rows.
    pub fn log_count(&self) -> usize {
        self.lock().logs.len()
    }

    /// Number of stored audit rows.
    pub fn audit_count(&self) -> usize {
        self.lock().audits.len()
    }

    /// Stored position rows of every table, each table in natural-key order.
    pub fn position_rows(&self) -> PositionRows {
        let t = self.lock();
        PositionRows {
            fills: rows_of(&t.fills),
            matches: rows_of(&t.matches),
            pnl: rows_of(&t.pnl),
            history: rows_of(&t.history),
            marks: rows_of(&t.marks),
            lots: rows_of(&t.lots),
            target_events: rows_of(&t.target_events),
        }
    }

    /// Number of stored position rows of every table together.
    pub fn position_count(&self) -> usize {
        let t = self.lock();
        t.fills.len()
            + t.matches.len()
            + t.pnl.len()
            + t.history.len()
            + t.marks.len()
            + t.lots.len()
            + t.target_events.len()
    }
}

/// Insert-ignore on the natural key.
fn insert_keyed<R: PositionRecord>(
    table: &mut KeyTable<Stored<R>>,
    next_id: &mut u64,
    rows: &[Stored<R>],
) -> InsertOutcome {
    let mut inserted = 0;
    for r in rows {
        let key = r.record.natural_key();
        if table.contains_key(&key) {
            continue;
        }
        *next_id += 1;
        table.insert(key, (*next_id, r.clone()));
        inserted += 1;
    }
    InsertOutcome::of(rows.len(), inserted)
}

/// Upsert on the natural key that replaces a stored row only when `version` of the offer is
/// greater.
fn upsert_keyed<R: PositionRecord>(
    table: &mut KeyTable<Stored<R>>,
    next_id: &mut u64,
    rows: &[Stored<R>],
    version: fn(&R) -> i128,
) -> InsertOutcome {
    let mut applied = 0;
    for r in rows {
        let key = r.record.natural_key();
        match table.get_mut(&key) {
            Some((_, stored)) => {
                if version(&r.record) > version(&stored.record) {
                    *stored = r.clone();
                    applied += 1;
                }
            }
            None => {
                *next_id += 1;
                table.insert(key, (*next_id, r.clone()));
                applied += 1;
            }
        }
    }
    InsertOutcome::of(rows.len(), applied)
}

fn insert<R: Clone>(
    table: &mut Table<R>,
    next_id: &mut u64,
    rows: &[R],
    key: fn(&R) -> (u64, u64),
    dedup: bool,
    name: &str,
) -> Result<InsertOutcome, StoreError> {
    // Check everything first, so that a rejected call stores nothing.
    let mut seen = HashSet::with_capacity(rows.len());
    let mut fresh = Vec::with_capacity(rows.len());
    for r in rows {
        let k = key(r);
        if table.contains_key(&k) || !seen.insert(k) {
            if !dedup {
                return Err(StoreError::Permanent(format!(
                    "duplicate (boot_id, seq) = ({}, {}) in {name}",
                    k.0, k.1
                )));
            }
            continue;
        }
        fresh.push(r);
    }
    let inserted = fresh.len() as u64;
    for r in fresh {
        *next_id += 1;
        table.insert(key(r), (*next_id, r.clone()));
    }
    Ok(InsertOutcome::of(rows.len(), inserted))
}

fn purge<R>(table: &mut Table<R>, cutoff_us: i64, limit: u32, ts_us: fn(&R) -> i64) -> u64 {
    let mut victims: Vec<(u64, (u64, u64))> = table
        .iter()
        .filter(|(_, (_, r))| ts_us(r) < cutoff_us)
        .map(|(k, (id, _))| (*id, *k))
        .collect();
    victims.sort_unstable();
    victims.truncate(limit as usize);
    for (_, k) in &victims {
        table.remove(k);
    }
    victims.len() as u64
}

#[async_trait]
impl LogStore for MemoryStore {
    async fn insert_batch(&self, rows: &[LogRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, logs, .. } = &mut *t;
        insert(logs, next_id, rows, LogRow::key, self.dedup, LOG_TABLE)
    }

    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError> {
        Ok(purge(&mut self.lock().logs, ts_us, limit, |r| r.ts_us))
    }
}

#[async_trait]
impl AuditStore for MemoryStore {
    async fn insert_batch(&self, rows: &[AuditRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, audits, .. } = &mut *t;
        insert(audits, next_id, rows, AuditRow::key, self.dedup, AUDIT_TABLE)
    }

    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError> {
        Ok(purge(&mut self.lock().audits, ts_us, limit, |r| r.ts_us))
    }
}

#[async_trait]
impl PositionStore for MemoryStore {
    async fn insert_fills(&self, rows: &[FillRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, fills, .. } = &mut *t;
        Ok(insert_keyed(fills, next_id, rows))
    }

    async fn insert_matches(&self, rows: &[MatchRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, matches, .. } = &mut *t;
        Ok(insert_keyed(matches, next_id, rows))
    }

    async fn upsert_pnl(&self, rows: &[PnlRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, pnl, .. } = &mut *t;
        Ok(upsert_keyed(pnl, next_id, rows, |r| i128::from(r.version)))
    }

    async fn insert_history(&self, rows: &[HistoryRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, history, .. } = &mut *t;
        Ok(insert_keyed(history, next_id, rows))
    }

    async fn upsert_marks(&self, rows: &[MarkRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, marks, .. } = &mut *t;
        Ok(upsert_keyed(marks, next_id, rows, |r| i128::from(r.ts_us)))
    }

    async fn insert_lots(&self, rows: &[LotRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables { next_id, lots, .. } = &mut *t;
        Ok(insert_keyed(lots, next_id, rows))
    }

    async fn insert_target_events(&self, rows: &[TargetEventRow]) -> Result<InsertOutcome, StoreError> {
        let mut t = self.lock();
        let Tables {
            next_id, target_events, ..
        } = &mut *t;
        Ok(insert_keyed(target_events, next_id, rows))
    }

    async fn purge_history_before(&self, as_of_us: i64, limit: u32) -> Result<u64, StoreError> {
        let mut t = self.lock();
        let mut victims: Vec<(u64, String)> = t
            .history
            .iter()
            .filter(|(_, (_, r))| r.record.as_of_us < as_of_us)
            .map(|(k, (id, _))| (*id, k.clone()))
            .collect();
        victims.sort_unstable();
        victims.truncate(limit as usize);
        for (_, k) in &victims {
            t.history.remove(k);
        }
        Ok(victims.len() as u64)
    }
}

/// Behaviour of every call to a [`FaultyStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultMode {
    /// Pass calls through.
    Healthy,
    /// Fail calls with a transient error.
    Transient,
    /// Wait this long, then pass the call through.
    Slow(Duration),
}

/// Store wrapper that injects faults; see the module documentation.
#[derive(Debug)]
pub struct FaultyStore<S> {
    inner: Arc<S>,
    mode: Mutex<FaultMode>,
    poisoned: Mutex<HashSet<(u64, u64)>>,
    poisoned_keys: Mutex<HashSet<String>>,
    calls: AtomicU64,
    failures: AtomicU64,
}

impl<S> FaultyStore<S> {
    /// Healthy wrapper around `inner`.
    pub fn new(inner: Arc<S>) -> Self {
        Self {
            inner,
            mode: Mutex::new(FaultMode::Healthy),
            poisoned: Mutex::new(HashSet::new()),
            poisoned_keys: Mutex::new(HashSet::new()),
            calls: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        }
    }

    /// The wrapped store.
    pub fn inner(&self) -> &Arc<S> {
        &self.inner
    }

    /// Change the behaviour of later calls.
    pub fn set_mode(&self, mode: FaultMode) {
        *self.mode.lock().unwrap_or_else(|p| p.into_inner()) = mode;
    }

    /// Current behaviour.
    pub fn mode(&self) -> FaultMode {
        *self.mode.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Make every call that contains `(boot_id, seq)` fail with a permanent error.
    pub fn poison(&self, boot_id: u64, seq: u64) {
        self.poisoned
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((boot_id, seq));
    }

    /// Make every position call that contains a record with natural key `key` fail with a
    /// permanent error.
    pub fn poison_position(&self, key: &str) {
        self.poisoned_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key.to_string());
    }

    async fn before_position<R: PositionRecord>(&self, rows: &[Stored<R>]) -> Result<(), StoreError> {
        self.before(std::iter::empty()).await?;
        let hit = {
            let poisoned = self.poisoned_keys.lock().unwrap_or_else(|p| p.into_inner());
            if poisoned.is_empty() {
                None
            } else {
                rows.iter()
                    .map(|r| r.record.natural_key())
                    .find(|k| poisoned.contains(k))
            }
        };
        if let Some(key) = hit {
            self.failures.fetch_add(1, Ordering::Relaxed);
            return Err(StoreError::Permanent(format!(
                "injected fault: {} record {key} rejected",
                R::TABLE
            )));
        }
        Ok(())
    }

    /// Calls received.
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// Calls failed on purpose.
    pub fn failures(&self) -> u64 {
        self.failures.load(Ordering::Relaxed)
    }

    async fn before(&self, mut keys: impl Iterator<Item = (u64, u64)>) -> Result<(), StoreError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        match self.mode() {
            FaultMode::Healthy => {}
            FaultMode::Transient => {
                self.failures.fetch_add(1, Ordering::Relaxed);
                return Err(StoreError::Transient("injected fault: database unavailable".into()));
            }
            FaultMode::Slow(delay) => tokio::time::sleep(delay).await,
        }
        let hit = {
            let poisoned = self.poisoned.lock().unwrap_or_else(|p| p.into_inner());
            if poisoned.is_empty() {
                None
            } else {
                keys.find(|k| poisoned.contains(k))
            }
        };
        if let Some((boot_id, seq)) = hit {
            self.failures.fetch_add(1, Ordering::Relaxed);
            return Err(StoreError::Permanent(format!(
                "injected fault: row (boot_id, seq) = ({boot_id}, {seq}) rejected"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl<S: LogStore> LogStore for FaultyStore<S> {
    async fn insert_batch(&self, rows: &[LogRow]) -> Result<InsertOutcome, StoreError> {
        self.before(rows.iter().map(LogRow::key)).await?;
        LogStore::insert_batch(self.inner.as_ref(), rows).await
    }

    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError> {
        self.before(std::iter::empty()).await?;
        LogStore::purge_before(self.inner.as_ref(), ts_us, limit).await
    }
}

#[async_trait]
impl<S: AuditStore> AuditStore for FaultyStore<S> {
    async fn insert_batch(&self, rows: &[AuditRow]) -> Result<InsertOutcome, StoreError> {
        self.before(rows.iter().map(AuditRow::key)).await?;
        AuditStore::insert_batch(self.inner.as_ref(), rows).await
    }

    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError> {
        self.before(std::iter::empty()).await?;
        AuditStore::purge_before(self.inner.as_ref(), ts_us, limit).await
    }
}

#[async_trait]
impl<S: PositionStore> PositionStore for FaultyStore<S> {
    async fn insert_fills(&self, rows: &[FillRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.insert_fills(rows).await
    }

    async fn insert_matches(&self, rows: &[MatchRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.insert_matches(rows).await
    }

    async fn upsert_pnl(&self, rows: &[PnlRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.upsert_pnl(rows).await
    }

    async fn insert_history(&self, rows: &[HistoryRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.insert_history(rows).await
    }

    async fn upsert_marks(&self, rows: &[MarkRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.upsert_marks(rows).await
    }

    async fn insert_lots(&self, rows: &[LotRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.insert_lots(rows).await
    }

    async fn insert_target_events(&self, rows: &[TargetEventRow]) -> Result<InsertOutcome, StoreError> {
        self.before_position(rows).await?;
        self.inner.insert_target_events(rows).await
    }

    async fn purge_history_before(&self, as_of_us: i64, limit: u32) -> Result<u64, StoreError> {
        self.before(std::iter::empty()).await?;
        self.inner.purge_history_before(as_of_us, limit).await
    }
}

#[cfg(test)]
mod tests {
    use kunlun_common::data_log::LogLevel;

    use super::*;

    fn log(seq: u64, ts_us: i64) -> LogRow {
        LogRow {
            boot_id: 9,
            seq,
            ts_us,
            received_us: ts_us,
            service: "account".into(),
            instance_id: None,
            source: "account_order".into(),
            level: LogLevel::Info,
            text: format!("event {seq}"),
            context: None,
            truncated: false,
            full_account: None,
            session_id: None,
            order_id: None,
        }
    }

    fn audit(seq: u64, ts_us: i64) -> AuditRow {
        AuditRow {
            boot_id: 9,
            seq,
            ts_us,
            received_us: ts_us,
            service: "account".into(),
            kind: "login".into(),
            full_account: None,
            session_id: Some(1),
            order_id: None,
            detail_json: None,
        }
    }

    #[tokio::test]
    async fn memory_store_counts_duplicates() {
        let s = MemoryStore::new(true);
        let o = LogStore::insert_batch(&s, &[log(1, 1), log(2, 2), log(2, 2)])
            .await
            .unwrap();
        assert_eq!(
            o,
            InsertOutcome {
                inserted: 2,
                duplicates: 1
            }
        );
        let o = LogStore::insert_batch(&s, &[log(2, 2), log(3, 3)]).await.unwrap();
        assert_eq!(
            o,
            InsertOutcome {
                inserted: 1,
                duplicates: 1
            }
        );
        assert_eq!(s.log_count(), 3);
        let o = AuditStore::insert_batch(&s, &[audit(2, 2)]).await.unwrap();
        assert_eq!(o.inserted, 1, "tables have separate keys");
        assert_eq!(s.audit_rows(), vec![audit(2, 2)]);
    }

    #[tokio::test]
    async fn without_dedup_a_duplicate_rejects_the_whole_call() {
        let s = MemoryStore::new(false);
        LogStore::insert_batch(&s, &[log(1, 1)]).await.unwrap();
        let err = LogStore::insert_batch(&s, &[log(2, 2), log(1, 1)]).await.unwrap_err();
        assert!(!err.is_transient(), "{err}");
        assert_eq!(s.log_count(), 1, "nothing of the rejected call is stored");
        assert!(LogStore::insert_batch(&s, &[log(3, 3), log(3, 3)]).await.is_err());
    }

    #[tokio::test]
    async fn purge_removes_the_oldest_rows_first() {
        let s = MemoryStore::new(true);
        let rows: Vec<LogRow> = (1..=10).map(|i| log(i, i as i64 * 10)).collect();
        LogStore::insert_batch(&s, &rows).await.unwrap();
        assert_eq!(LogStore::purge_before(&s, 55, 3).await.unwrap(), 3);
        assert_eq!(LogStore::purge_before(&s, 55, 3).await.unwrap(), 2);
        assert_eq!(LogStore::purge_before(&s, 55, 3).await.unwrap(), 0);
        assert_eq!(s.log_rows().first().unwrap().seq, 6);
        AuditStore::insert_batch(&s, &[audit(1, 1), audit(2, 100)])
            .await
            .unwrap();
        assert_eq!(AuditStore::purge_before(&s, 50, 10).await.unwrap(), 1);
        assert_eq!(s.audit_count(), 1);
    }

    #[tokio::test]
    async fn faults_are_injected_on_demand() {
        let s = FaultyStore::new(Arc::new(MemoryStore::new(true)));
        LogStore::insert_batch(&s, &[log(1, 1)]).await.unwrap();

        s.set_mode(FaultMode::Transient);
        assert_eq!(s.mode(), FaultMode::Transient);
        assert!(LogStore::insert_batch(&s, &[log(2, 2)])
            .await
            .unwrap_err()
            .is_transient());
        assert!(AuditStore::purge_before(&s, 1, 1).await.unwrap_err().is_transient());

        s.set_mode(FaultMode::Slow(Duration::from_millis(30)));
        let began = std::time::Instant::now();
        LogStore::insert_batch(&s, &[log(2, 2)]).await.unwrap();
        assert!(began.elapsed() >= Duration::from_millis(30));

        s.set_mode(FaultMode::Healthy);
        s.poison(9, 4);
        let err = LogStore::insert_batch(&s, &[log(3, 3), log(4, 4)]).await.unwrap_err();
        assert!(!err.is_transient(), "{err}");
        assert!(AuditStore::insert_batch(&s, &[audit(4, 4)]).await.is_err());
        LogStore::insert_batch(&s, &[log(3, 3)]).await.unwrap();
        assert_eq!(s.inner().log_count(), 3);
        assert_eq!(s.calls(), 7);
        assert_eq!(s.failures(), 4);
    }
}
