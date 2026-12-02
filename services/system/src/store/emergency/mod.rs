//! The emergency suspension channel (`[store.emergency]`): suspending an account while
//! kunlun-data is unavailable or a write set is in doubt.
//!
//! ```text
//! account.emergency_suspend (admin) / kunlun-system emergency suspend (host)
//!   store mode normal                 → one write set: the suspension plus a security publication
//!   data_unavailable / data_starting / in_doubt (the actor does not wait for the write in doubt):
//!     1. the account exists and is active in effect; the state was loaded once
//!     2. base = the newest publication pushed; the account set to suspended in its auth and
//!        trading views, nothing else (no change that is not in the database, no pending one)
//!     3. generation = max(database head, newest pushed, journal, a publication in doubt) + 1,
//!        reason emergency, base_generation
//!     4. journal: append the suspend line → sync_all (→ directory sync when created)
//!     5. push 0x06 to dispatch (auth) and account (trading); answer pending_persist = true;
//!        the state marks the account suspended (pending_persist), account.emergency pending
//!     6. acknowledgments of the generation are kept for the write below
//! kunlun-data back: open → the write set in doubt resolved → the first write set W-e
//!   (every suspension not yet persisted: sys_account suspended unless already, the
//!   directory_publication row, the audit row with audit_uid = record_uid and
//!   detail.emergency = true, the kept directory_ack rows; write_set_uid from the first and last
//!   record_uid) → committed / duplicate → persisted line → sync_all → archive
//!   → only then normal writes (6100 data_starting until then), retries and catch-up
//! ```
//!
//! | Found at start | Done |
//! |---|---|
//! | a damaged last line | dropped with a warning (it was never pushed nor answered) |
//! | a damaged middle line | blocked, E9204, until `kunlun-system emergency inspect` / `repair --drop <seq>` |
//! | suspensions not persisted, kunlun-data down | the newest emergency publication answers subscribers (degraded otherwise; generations never go back) |
//! | suspensions not persisted, kunlun-data up | the state is loaded, the suspensions laid over it, then written as above |
//! | suspensions whose generation kunlun-data already holds | their write set committed before a restart: a persisted line, nothing sent again |
//! | a journal that cannot be written | E9204, logged, nothing pushed or answered as done |

pub mod journal;
pub mod record;

use std::path::PathBuf;
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{AuthEntry, DirectoryView, PublishReason, TradingEntry};
use kunlun_common::manager::model::EmergencyStatus;
use kunlun_common::manager::ops::EmergencySuspended;
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::system_store::{Row, TableRows, WriteSet, MAX_WRITE_SET_BYTES};
use kunlun_system_schema::check_write_set;
use serde_json::{json, Value};
use tracing::{error, warn};

use super::model::T_AUDIT;
use super::state::{Change, EmergencyMark, State};
use super::ulid::new_ulid;
use super::write::{audit_row, build_write_set, Audit, Caller, PrepareFn, Prepared, WriteCtx};
use crate::directory::publication::{tightened_views, Publication, PublicationMeta, T_ACK};
pub use journal::{Inspection, Journal, JournalError, SyncHook};
pub use record::{write_set_uid, StatusVersion, SuspendRecord, LINE_VERSION};

/// Operation name of the suspension (write op, audit `op`).
pub const OP: &str = "account.emergency_suspend";

/// Settings of `[store.emergency]`.
#[derive(Clone)]
pub struct EmergencySettings {
    /// The journal.
    pub journal: PathBuf,
    /// Days archives are kept.
    pub archive_keep_days: u32,
    /// Called between writing a line and syncing it (tests delay or fail the sync).
    pub before_sync: Option<SyncHook>,
}

impl std::fmt::Debug for EmergencySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmergencySettings")
            .field("journal", &self.journal)
            .field("archive_keep_days", &self.archive_keep_days)
            .finish_non_exhaustive()
    }
}

impl EmergencySettings {
    /// `[store.emergency]` of `cfg`; `None` when disabled.
    pub fn from_config(cfg: &crate::config::SystemConfig) -> Option<Self> {
        let e = &cfg.store.emergency;
        e.enabled.then(|| Self {
            journal: cfg.emergency_journal(),
            archive_keep_days: e.archive_keep_days,
            before_sync: None,
        })
    }
}

/// E9204.
pub fn journal_error(msg: impl Into<String>) -> ManagerError {
    ManagerError::new(ManagerErrorCode::EmergencyJournalCorrupt, msg)
}

fn invalid(reason: &str, msg: impl Into<String>) -> ManagerError {
    ManagerError::from_code(4005, msg).with_reason(reason)
}

fn internal(e: impl std::fmt::Display) -> ManagerError {
    ManagerError::from_code(9000, format!("cannot build the emergency publication: {e}"))
}

/// The suspension of `full` on `state` as it is in effect: the account, its suspended record.
fn suspend_target(
    state: &State,
    full: &FullAccount,
) -> Result<(super::model::Account, super::model::Account), ManagerError> {
    let a = state
        .account(full)
        .ok_or_else(|| ManagerError::from_code(9002, format!("account {full} does not exist")))?;
    let current = state.effective_account(a).into_owned();
    if current.status != AccountStatus::Active {
        return Err(invalid(
            "not_active",
            format!(
                "account {full} is {:?}, not active; only an active account can be suspended",
                current.status
            ),
        ));
    }
    let mut next = current.clone();
    next.status = AccountStatus::Suspended;
    next.version += 1;
    Ok((current, next))
}

/// A suspension the actor writes: the journal record, the emergency publication, the answer.
pub struct Planned {
    /// The journal record.
    pub record: SuspendRecord,
    /// The publication to push.
    pub publication: Arc<Publication>,
}

/// What a write set of journal records carries besides its rows.
#[derive(Debug, Clone)]
pub struct Batch {
    /// Last record written by it.
    pub through_seq: u64,
    /// Records written, with their generation and `record_uid`.
    pub records: Vec<(FullAccount, u64, String)>,
}

/// A write set of journal records.
pub struct BatchWrite {
    /// The write set.
    pub ws: WriteSet,
    /// Its changes and rows.
    pub prepared: Prepared,
    /// What it persists.
    pub batch: Batch,
    /// Acknowledgments it carries (put back when it is not sent).
    pub acks: Vec<(u64, Row)>,
}

/// The channel as the store actor holds it.
pub struct Channel {
    settings: EmergencySettings,
    journal: Option<Journal>,
    corrupt: Option<String>,
    publications: Vec<(u64, Arc<Publication>)>,
}

impl std::fmt::Debug for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channel")
            .field("journal", &self.settings.journal)
            .field("corrupt", &self.corrupt)
            .finish_non_exhaustive()
    }
}

impl Channel {
    /// Reads the journal of `settings`.
    pub fn open(settings: EmergencySettings) -> Self {
        let mut ch = Self {
            settings,
            journal: None,
            corrupt: None,
            publications: Vec::new(),
        };
        ch.reload();
        ch
    }

    /// Reads the journal again (after a repair).
    pub fn reload(&mut self) {
        self.journal = None;
        self.corrupt = None;
        self.publications.clear();
        match Journal::open(
            &self.settings.journal,
            self.settings.archive_keep_days,
            self.settings.before_sync.clone(),
        ) {
            Ok((j, _dropped)) => {
                let mut pubs = Vec::new();
                for r in j.pending() {
                    match r.publication() {
                        Ok(p) => pubs.push((r.seq, Arc::new(p))),
                        Err(e) => {
                            let why = format!(
                                "emergency journal {}: suspension seq {} cannot be published again: {e}",
                                self.settings.journal.display(),
                                r.seq
                            );
                            error!("system.store: emergency.journal.corrupt reason=\"{why}\"");
                            self.corrupt = Some(why);
                            return;
                        }
                    }
                }
                self.publications = pubs;
                self.journal = Some(j);
            }
            Err(e) => {
                error!("system.store: emergency.journal.corrupt reason=\"{e}\"");
                self.corrupt = Some(e.to_string());
            }
        }
    }

    /// The journal file.
    pub fn path(&self) -> &std::path::Path {
        &self.settings.journal
    }

    /// Why the journal cannot be used (E9204).
    pub fn corrupt(&self) -> Option<&str> {
        self.corrupt.as_deref()
    }

    /// Suspensions not yet in the database.
    pub fn pending(&self) -> &[SuspendRecord] {
        self.journal.as_ref().map_or(&[], Journal::pending)
    }

    /// Highest generation of the journal.
    pub fn max_generation(&self) -> u64 {
        self.journal.as_ref().map_or(0, Journal::max_generation)
    }

    /// The emergency part of `store.status`.
    pub fn status(&self) -> EmergencyStatus {
        let p = self.pending();
        EmergencyStatus {
            pending_records: p.len() as u32,
            last_generation: (self.max_generation() > 0).then(|| self.max_generation()),
            oldest_pending_us: p.first().map(|r| r.ts_us),
        }
    }

    /// Lays the pending suspensions over `state` (after a load, at start).
    pub fn overlay(&self, state: &mut State) {
        for r in self.pending() {
            if let Some((_, p)) = self.publications.iter().find(|(s, _)| *s == r.seq) {
                state.overlay_emergency(r.full_account, mark(r), p.clone());
            }
        }
    }

    /// The newest emergency publication of the journal.
    pub fn newest_publication(&self) -> Option<Arc<Publication>> {
        self.publications.last().map(|(_, p)| p.clone())
    }

    /// Plans the emergency suspension of `full` by `caller` on `state`; `floor` is a generation
    /// the new one must exceed (a publication in doubt).
    #[allow(clippy::too_many_arguments)]
    pub fn plan(
        &self,
        state: &State,
        caller: &Caller,
        request_id: Option<&str>,
        full: FullAccount,
        reason: &str,
        floor: u64,
        now_us: i64,
    ) -> Result<Planned, ManagerError> {
        let Some(j) = &self.journal else {
            return Err(journal_error(
                self.corrupt
                    .clone()
                    .unwrap_or_else(|| "the emergency journal cannot be used".into()),
            ));
        };
        let (current, _) = suspend_target(state, &full)?;
        let d = state.directory();
        let base = d.last().cloned().ok_or_else(|| {
            invalid(
                "no_publication",
                "nothing was published yet; the trading services do not know the account",
            )
        })?;
        let generation = d
            .publication_head()
            .max(base.generation())
            .max(j.max_generation())
            .max(floor)
            + 1;
        let suspend = |s: AccountStatus| {
            if s == AccountStatus::Active {
                AccountStatus::Suspended
            } else {
                s
            }
        };
        let auth: Vec<AuthEntry> = base
            .auth_entries()
            .map(|e| {
                let mut e = e.clone();
                if e.full_account == full {
                    e.status = suspend(e.status);
                }
                e
            })
            .collect();
        let trading: Vec<TradingEntry> = base
            .trading_entries()
            .map(|e| {
                let mut e = e.clone();
                if e.full_account == full {
                    e.status = suspend(e.status);
                }
                e
            })
            .collect();
        let meta = PublicationMeta {
            generation,
            published_us: now_us,
            reason: PublishReason::Emergency,
            base_generation: Some(base.generation()),
            actor_user_id: caller.user_id,
            ledger_hwm: base.meta().ledger_hwm,
            effective_days: base.meta().effective_days.clone(),
        };
        let publication = Publication::build(meta, auth, trading, base.funding().to_vec()).map_err(internal)?;
        let record = SuspendRecord {
            v: LINE_VERSION,
            seq: j.next_seq(),
            record_uid: new_ulid(),
            ts_us: now_us,
            actor_user_id: caller.user_id,
            actor_username: caller.username.clone(),
            actor_role: caller.role,
            peer_ip: caller.peer_ip.clone(),
            session_id: caller.session_id,
            request_id: request_id.map(str::to_string),
            full_account: full,
            before: StatusVersion {
                status: current.status,
                version: current.version,
            },
            after: StatusVersion {
                status: AccountStatus::Suspended,
                version: current.version + 1,
            },
            reason: reason.to_string(),
            generation,
            base_generation: base.generation(),
            published_us: now_us,
            auth: publication.push(DirectoryView::Auth).clone(),
            trading: publication.push(DirectoryView::Trading).clone(),
            funding: publication.push(DirectoryView::Funding).clone(),
            digests: publication.digests(),
        };
        Ok(Planned {
            record,
            publication: Arc::new(publication),
        })
    }

    /// Appends and syncs `planned`'s record; E9204 when the journal cannot be written.
    pub fn append(&mut self, planned: &Planned) -> Result<(), ManagerError> {
        let path = self.settings.journal.display().to_string();
        let Some(j) = self.journal.as_mut() else {
            return Err(journal_error(self.corrupt.clone().unwrap_or_default()));
        };
        j.append_suspend(planned.record.clone()).map_err(|e| {
            error!("system.store: emergency.journal.unwritable path=\"{path}\" err=\"{e}\"");
            journal_error(format!(
                "the emergency journal {path} cannot be written: {e}; nothing was suspended"
            ))
        })?;
        self.publications
            .push((planned.record.seq, planned.publication.clone()));
        Ok(())
    }

    /// Pending suspensions whose generation kunlun-data already holds (`db_head`): their write
    /// set committed before (a restart came between the commit and the persisted line). Writes
    /// the persisted line and returns them.
    pub fn mark_stored(&mut self, db_head: u64) -> std::io::Result<Vec<SuspendRecord>> {
        let stored: Vec<SuspendRecord> = self
            .pending()
            .iter()
            .take_while(|r| r.generation <= db_head)
            .cloned()
            .collect();
        let (Some(first), Some(last)) = (stored.first(), stored.last()) else {
            return Ok(Vec::new());
        };
        let uid = write_set_uid(&first.record_uid, &last.record_uid);
        if let Some(j) = self.journal.as_mut() {
            j.append_persisted(last.seq, &uid)?;
        }
        self.forget_published(last.seq);
        Ok(stored)
    }

    fn forget_published(&mut self, through_seq: u64) {
        self.publications.retain(|(s, _)| *s > through_seq);
    }

    /// The suspensions up to `through_seq` were written by `write_set_uid`: the persisted line,
    /// then the archive once nothing is pending.
    pub fn persisted(
        &mut self,
        through_seq: u64,
        write_set_uid: &str,
        now_us: i64,
    ) -> std::io::Result<Option<PathBuf>> {
        let Some(j) = self.journal.as_mut() else {
            return Ok(None);
        };
        j.append_persisted(through_seq, write_set_uid)?;
        self.forget_published(through_seq);
        self.archive(now_us)
    }

    /// Archives a journal without pending suspensions.
    pub fn archive(&mut self, now_us: i64) -> std::io::Result<Option<PathBuf>> {
        match self.journal.as_mut() {
            Some(j) if j.pending().is_empty() => j.archive(now_us),
            _ => Ok(None),
        }
    }

    /// The write set of the pending suspensions on `state` (loaded, the suspensions laid over
    /// it), under `epoch`; takes the acknowledgments of their generations from `acks`. Fewer
    /// records go into it when all of them would pass the write-set size limit.
    pub fn batch(
        &self,
        state: &State,
        epoch: u64,
        acks: &mut Vec<(u64, Row)>,
        now_us: i64,
    ) -> Result<Option<BatchWrite>, ManagerError> {
        let pending = self.pending();
        if pending.is_empty() {
            return Ok(None);
        }
        let mut n = pending.len();
        loop {
            let b = build_batch(&pending[..n], state, epoch, acks, now_us)?;
            let size = serde_json::to_vec(&b.ws).map(|v| v.len()).unwrap_or(usize::MAX);
            if size <= MAX_WRITE_SET_BYTES || n == 1 {
                let gens: Vec<u64> = b.batch.records.iter().map(|r| r.1).collect();
                let (taken, kept): (Vec<_>, Vec<_>) =
                    std::mem::take(acks).into_iter().partition(|(g, _)| gens.contains(g));
                *acks = kept;
                debug_assert_eq!(taken.len(), b.acks.len());
                if size > MAX_WRITE_SET_BYTES {
                    warn!("system.store: emergency.batch.large bytes={size} limit={MAX_WRITE_SET_BYTES}");
                }
                return Ok(Some(b));
            }
            n = n.div_ceil(2).min(n - 1);
        }
    }
}

fn mark(r: &SuspendRecord) -> EmergencyMark {
    EmergencyMark {
        version: r.after.version,
        generation: r.generation,
        record_uid: r.record_uid.clone(),
        ts_us: r.ts_us,
    }
}

fn build_batch(
    records: &[SuspendRecord],
    state: &State,
    epoch: u64,
    acks: &[(u64, Row)],
    now_us: i64,
) -> Result<BatchWrite, ManagerError> {
    let head = state.head_seq();
    let mut ctx = WriteCtx::new(now_us, head);
    let mut changes = Vec::new();
    let mut inserts = TableRows::new();
    let mut taken = Vec::new();
    for r in records {
        // The database's record; already suspended or closed (the write set committed before,
        // or a change in doubt did it) needs no row.
        if let Some(a) = state
            .account(&r.full_account)
            .filter(|a| a.status == AccountStatus::Active)
        {
            let mut s = a.clone();
            s.status = AccountStatus::Suspended;
            s.version = r.after.version.max(a.version + 1);
            s.updated_us = r.ts_us;
            changes.push(Change::Account(s));
        }
        let p = r.publication().map_err(internal)?;
        ctx.seq();
        changes.push(Change::Publication(Arc::new(p)));
        let audit = Audit::new(OP, format!("account:{}", r.full_account))
            .fund(r.full_account.fund_str())
            .before(r.before)
            .after(r.after)
            .uid(r.record_uid.clone())
            .detail("emergency", true)
            .detail("reason", &r.reason)
            .detail("generation", r.generation);
        let reply = serde_json::to_value(r.result(true)).unwrap_or(Value::Null);
        let seq = ctx.seq();
        inserts.entry(T_AUDIT.to_string()).or_default().push(audit_row(
            &audit,
            &r.caller(),
            r.request_id.as_deref(),
            seq,
            r.ts_us,
            &reply,
        ));
        for (g, row) in acks.iter().filter(|(g, _)| *g == r.generation) {
            ctx.seq();
            inserts.entry(T_ACK.to_string()).or_default().push(row.clone());
            taken.push((*g, row.clone()));
        }
    }
    let (Some(first), Some(last)) = (records.first(), records.last()) else {
        return Err(internal("no record"));
    };
    let mut prepared = Prepared::rows(inserts, json!({ "through_seq": last.seq, "records": records.len() }));
    prepared.changes = changes;
    let mut ws = build_write_set(epoch, head, ctx, &prepared, &Caller::system(), None);
    ws.write_set_uid = write_set_uid(&first.record_uid, &last.record_uid);
    ws.validate().and_then(|()| check_write_set(&ws)).map_err(|e| {
        ManagerError::new(
            ManagerErrorCode::StoreRejected,
            format!("the emergency write set breaks the table catalog: {e}"),
        )
    })?;
    let batch = Batch {
        through_seq: last.seq,
        records: records
            .iter()
            .map(|r| (r.full_account, r.generation, r.record_uid.clone()))
            .collect(),
    };
    Ok(BatchWrite {
        ws,
        prepared,
        batch,
        acks: taken,
    })
}

/// The suspension while kunlun-data is available: one write set with the account suspended and
/// a security publication carrying it (and any other change that takes effect at once), so the
/// answer names the generation that went out.
pub fn normal_prepare(full: FullAccount, reason: String) -> PrepareFn {
    Box::new(move |state, w| {
        let (before, mut next) = suspend_target(state, &full)?;
        let base = state.directory().last().cloned().ok_or_else(|| {
            invalid(
                "no_publication",
                "nothing was published yet; the trading services do not know the account",
            )
        })?;
        next.updated_us = w.now_us;
        let mut after_state = state.clone();
        after_state.apply(&[Change::Account(next.clone())], state.head_seq());
        let uid = new_ulid();
        let before_view = state.account_view(&before);
        let after_view = after_state.account_view(&next);
        let audit = Audit::new(OP, format!("account:{full}"))
            .fund(full.fund_str())
            .before(&before_view)
            .after(&after_view)
            .uid(uid.clone())
            .detail("emergency", false)
            .detail("reason", &reason);
        let mut changes = vec![Change::Account(next)];
        let generation = match tightened_views(&base, &after_state) {
            Some((auth, trading)) => {
                let meta = PublicationMeta {
                    generation: state.directory().next_generation(),
                    published_us: w.now_us,
                    reason: PublishReason::Security,
                    base_generation: None,
                    actor_user_id: None,
                    ledger_hwm: base.meta().ledger_hwm,
                    effective_days: base.meta().effective_days.clone(),
                };
                let p = Publication::build(meta, auth, trading, base.funding().to_vec()).map_err(internal)?;
                let g = p.generation();
                changes.push(Change::Publication(Arc::new(p)));
                g
            }
            // The account is not in the newest publication: the trading services do not know it.
            None => base.generation(),
        };
        let result = EmergencySuspended {
            full_account: full,
            generation,
            record_uid: uid,
            pending_persist: false,
        };
        Ok(Prepared::new(changes, audit, result))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kunlun_common::directory::DirectoryPush;
    use kunlun_common::market::Market;

    use crate::directory::publication::full_views;
    use crate::store::model::Account;

    pub(crate) fn account(full: &str, version: u64) -> Account {
        let full: FullAccount = full.parse().unwrap();
        Account {
            full_account: full,
            fund_code: full.fund_str().to_string(),
            seq: full.account_number(),
            name: format!("client {full}"),
            status: AccountStatus::Active,
            markets: vec![Market::Fx],
            password_hash: Some("h".into()),
            must_change_password: false,
            dma: None,
            risk: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            closed_us: None,
            version,
        }
    }

    /// A state of two active accounts with publication `generation` of both.
    pub(crate) fn published_state(generation: u64) -> State {
        let s = State::from_parts(
            vec![],
            vec![],
            vec![],
            vec![account("B0010000001", 1), account("B0010000002", 7)],
            vec![],
            230,
        );
        let (auth, trading) = full_views(&s, None);
        let meta = PublicationMeta {
            generation,
            published_us: 1_762_300_800_000_000,
            reason: PublishReason::Scheduled,
            base_generation: None,
            actor_user_id: None,
            ledger_hwm: 0,
            effective_days: Default::default(),
        };
        let p = Publication::build(meta, auth, trading, vec![]).unwrap();
        s.with_directory(crate::store::DirectoryState::new(
            generation,
            Some(Arc::new(p)),
            Some(1),
        ))
    }

    /// A valid suspension record (journal tests).
    pub(crate) fn record(seq: u64, generation: u64) -> SuspendRecord {
        let state = published_state(generation - 1);
        let dir = tempfile::tempdir().unwrap();
        let mut r = channel(dir.path())
            .plan(
                &state,
                &Caller::system(),
                None,
                "B0010000002".parse().unwrap(),
                "test",
                0,
                1_762_308_001_000_000,
            )
            .unwrap()
            .record;
        r.seq = seq;
        r
    }

    fn channel(dir: &std::path::Path) -> Channel {
        Channel::open(EmergencySettings {
            journal: dir.join("emergency.jsonl"),
            archive_keep_days: 30,
            before_sync: None,
        })
    }

    #[test]
    fn the_emergency_publication_is_the_base_plus_the_suspension() {
        let dir = tempfile::tempdir().unwrap();
        let mut ch = channel(dir.path());
        let mut state = published_state(9);
        let admin = Caller {
            user_id: Some(1),
            username: "admin".into(),
            role: Some(kunlun_common::manager::model::Role::Admin),
            peer_ip: Some("203.0.113.13".into()),
            session_id: Some(17),
            client_version: None,
        };
        let full: FullAccount = "B0010000002".parse().unwrap();
        // An account created but not yet published stays out of the emergency publication.
        state.apply(&[Change::Account(account("B0010000003", 1))], 231);
        let p = ch
            .plan(
                &state,
                &admin,
                Some("r-1"),
                full,
                "compromised password",
                0,
                1_762_308_001_000_000,
            )
            .unwrap();
        let r = &p.record;
        assert_eq!(
            (r.seq, r.generation, r.base_generation, r.before, r.after.version),
            (
                1,
                10,
                9,
                StatusVersion {
                    status: AccountStatus::Active,
                    version: 7
                },
                8
            )
        );
        assert_eq!(p.publication.reason(), PublishReason::Emergency);
        assert_eq!(
            p.publication.pushed_views(),
            &[DirectoryView::Auth, DirectoryView::Trading]
        );
        let entries: Vec<(String, AccountStatus)> = p
            .publication
            .auth_entries()
            .map(|e| (e.full_account.to_string(), e.status))
            .collect();
        assert_eq!(
            entries,
            [
                ("B0010000001".to_string(), AccountStatus::Active),
                ("B0010000002".to_string(), AccountStatus::Suspended)
            ]
        );
        assert_eq!(
            r.publication().unwrap(),
            *p.publication,
            "the record rebuilds the same publication"
        );
        ch.append(&p).unwrap();
        state.overlay_emergency(full, mark(r), p.publication.clone());
        assert_eq!(ch.status().pending_records, 1);
        // In effect the account is suspended; a second suspension is refused.
        let view = state.account_view(state.account(&full).unwrap());
        assert_eq!(
            (
                view.status,
                view.version,
                view.pending_persist,
                view.published_generation
            ),
            (AccountStatus::Suspended, 8, true, Some(10))
        );
        let again = ch.plan(&state, &admin, None, full, "again", 0, 2).err().unwrap();
        assert_eq!((again.code, again.reason.as_deref()), (4005, Some("not_active")));
        // The next one builds on generation 10 and exceeds a publication in doubt (12).
        let next = ch
            .plan(&state, &admin, None, "B0010000001".parse().unwrap(), "x", 12, 3)
            .unwrap();
        assert_eq!(
            (next.record.seq, next.record.generation, next.record.base_generation),
            (2, 13, 10)
        );
        assert!(next
            .publication
            .auth_entries()
            .all(|e| e.status == AccountStatus::Suspended));
        let none = State::default();
        assert_eq!(ch.plan(&none, &admin, None, full, "x", 0, 1).err().unwrap().code, 9002);
    }

    #[test]
    fn the_write_set_persists_every_pending_record_with_a_stable_uid() {
        let dir = tempfile::tempdir().unwrap();
        let mut ch = channel(dir.path());
        let mut state = published_state(9);
        let full: FullAccount = "B0010000002".parse().unwrap();
        let p = ch
            .plan(&state, &Caller::system(), None, full, "x", 0, 1_762_308_001_000_000)
            .unwrap();
        ch.append(&p).unwrap();
        ch.overlay(&mut state);
        let ack = |g: u64| -> (u64, Row) {
            let v = json!({"ack_uid": new_ulid(), "generation": g, "consumer": "kunlun-dispatch", "view": "auth", "status": "applied", "digest": "sha256:x", "detail": null, "ts_us": 5});
            (g, v.as_object().cloned().unwrap())
        };
        let mut acks = vec![ack(10), ack(10), ack(99)];
        let b = ch.batch(&state, 44, &mut acks, 7).unwrap().unwrap();
        assert_eq!(acks.len(), 1, "the other generation's acknowledgment stays");
        assert_eq!(
            (b.ws.prev_seq, b.ws.seq_from, b.ws.seq_to),
            (230, 231, 234),
            "publication, audit and two acknowledgments"
        );
        assert_eq!(b.ws.upserts["sys_account"][0]["status"], "suspended");
        assert_eq!(b.ws.upserts["sys_account"][0]["version"], 8);
        assert_eq!(b.ws.inserts["directory_publication"][0]["reason"], "emergency");
        let audit = &b.ws.inserts["audit_log"][0];
        assert_eq!(
            (
                audit["audit_uid"].as_str(),
                audit["op"].as_str(),
                audit["detail"]["emergency"].as_bool()
            ),
            (Some(p.record.record_uid.as_str()), Some(OP), Some(true))
        );
        assert_eq!(b.ws.inserts["directory_ack"].len(), 2);
        assert_eq!(
            b.ws.write_set_uid,
            write_set_uid(&p.record.record_uid, &p.record.record_uid)
        );
        let again = ch.batch(&state, 45, &mut Vec::new(), 8).unwrap().unwrap();
        assert_eq!(
            again.ws.write_set_uid, b.ws.write_set_uid,
            "a resend, also after a restart, has the same uid"
        );
        // Committed: the account is suspended in the database; the record is persisted.
        state.apply(&b.prepared.changes, b.ws.seq_to);
        state.clear_emergency(&full);
        assert_eq!(state.account(&full).unwrap().status, AccountStatus::Suspended);
        let archived = ch
            .persisted(b.batch.through_seq, &b.ws.write_set_uid, 1_793_757_605_000_000)
            .unwrap();
        assert!(archived.is_some() && ch.pending().is_empty());
        assert!(!dir.path().join("emergency.jsonl").exists());
    }

    #[test]
    fn records_the_database_already_holds_are_marked_persisted_without_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut ch = channel(dir.path());
        let state = published_state(9);
        let p = ch
            .plan(
                &state,
                &Caller::system(),
                None,
                "B0010000002".parse().unwrap(),
                "x",
                0,
                1,
            )
            .unwrap();
        ch.append(&p).unwrap();
        assert!(ch.mark_stored(9).unwrap().is_empty());
        assert_eq!(ch.mark_stored(10).unwrap().len(), 1);
        assert!(ch.pending().is_empty());
        let reopened = channel(dir.path());
        assert!(reopened.pending().is_empty() && reopened.corrupt().is_none());
        let _: Option<DirectoryPush> = None;
    }

    #[test]
    fn the_normal_suspension_publishes_at_once() {
        let state = published_state(9);
        let mut ctx = WriteCtx::new(5, state.head_seq());
        let p = normal_prepare("B0010000002".parse().unwrap(), "lost phone".into())(&state, &mut ctx).unwrap();
        let r: EmergencySuspended = serde_json::from_value(p.result.clone()).unwrap();
        assert_eq!((r.generation, r.pending_persist), (10, false));
        assert_eq!(p.audit.as_ref().unwrap().uid.as_deref(), Some(r.record_uid.as_str()));
        let Change::Publication(pubn) = &p.changes[1] else {
            panic!("{:?}", p.changes)
        };
        assert_eq!(pubn.reason(), PublishReason::Security);
        let mut ctx = WriteCtx::new(5, 0);
        let e = normal_prepare("B0010000009".parse().unwrap(), "x".into())(&state, &mut ctx)
            .err()
            .unwrap();
        assert_eq!(e.code, 9002);
    }
}
