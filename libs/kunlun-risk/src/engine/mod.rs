//! The engine of one shard: the [`Store`], the write-ahead log it is rebuilt from, and the API the
//! account service's shard worker calls.
//!
//! Every method takes `&mut self` and runs on the shard thread; nothing is locked. A change is
//! measured by pure functions, written to the log as a record carrying the computed values, and
//! only then applied to the state ([`crate::apply::apply`], shared with replay). A failed write
//! leaves the state and the LSN untouched and latches the engine into its error state: tracked
//! markets refuse new orders with 6000 until the engine is opened again (replay rebuilds the
//! state from the log).
//!
//! # Group commit
//!
//! Writes are not flushed one by one. A [`Decision`] says whether the call wrote a record; the
//! caller flushes once per batch ([`Engine::fsync`]) before it forwards the orders that passed,
//! so no order leaves the account service before its hold is on disk.
//!
//! # Modes
//!
//! Per market ([`RiskConfig::mode`]): `off` passes without tracking; `shadow` measures, records and
//! holds the pool like `enforce`, but lets a refused order pass and reports
//! [`Decision::shadow_would_reject`]; `enforce` refuses. A missing baseline or an engine error
//! refuses a tracked market's order with 6000 in either tracking mode.
//!
//! # Checkpoints
//!
//! [`Engine::checkpoint`] moves to the next log generation without a window in which a crash
//! loses or doubles anything:
//!
//! 1. create `risk-{k+1}.wal` with its `CheckpointMark{gen: k+1, last_lsn: L}` and flush it;
//! 2. write `snapshot.bin.tmp` (generation `k+1`, LSN `L`), flush, rename over `snapshot.bin`,
//!    flush the directory;
//! 3. move `risk-{k}.wal` into `archive/` and delete archived files older than `retain_days`.
//!
//! Opening reads `snapshot.bin`, replays `risk-{gen}.wal` after its LSN (the LSNs must follow
//! each other), deletes later generations (a crash after step 1) and archives earlier ones (a
//! crash after step 2). A torn last write is cut off; damage in the middle of the log stops the
//! engine from opening until an operator deals with it (`risk-wal`).

mod day;
mod orders;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context};
use tracing::{info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::risk::{RiskChanged, RiskDay, RiskMode, RiskPlan, RiskPlanMarket};
use kunlun_common::risk_management::AccountKey;

use crate::apply;
use crate::config::RiskConfig;
use crate::reconcile::{self, Mismatch, OrderSummary};
use crate::record::{op, CheckpointMark, WalRecord};
use crate::reject::{self, Refusal};
use crate::rules::{MarketRules, Rulebook};
use crate::snapshot;
use crate::types::Store;
use crate::wal::{self, Tail, WalWriter};

pub use day::{BaselineNeed, BaselineOutcome};

/// The verdict on a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Forward it.
    Pass,
    /// Refuse it with `code` and `text`.
    Reject {
        /// Rejection code.
        code: RejectCode,
        /// Text (see [`crate::reject`]).
        text: String,
    },
}

/// The outcome of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What to do with the request.
    pub verdict: Verdict,
    /// In shadow mode: the refusal that was let pass.
    pub shadow_would_reject: Option<Refusal>,
    /// A record was written: flush ([`Engine::fsync`]) before forwarding.
    pub wrote_wal: bool,
}

impl Decision {
    /// Pass without a record (untracked market, known order, cancel).
    pub fn untracked() -> Self {
        Self {
            verdict: Verdict::Pass,
            shadow_would_reject: None,
            wrote_wal: false,
        }
    }

    fn pass(wrote_wal: bool, shadow_would_reject: Option<Refusal>) -> Self {
        Self {
            verdict: Verdict::Pass,
            shadow_would_reject,
            wrote_wal,
        }
    }

    fn refuse(r: Refusal, wrote_wal: bool) -> Self {
        Self {
            verdict: Verdict::Reject {
                code: r.code,
                text: r.text,
            },
            shadow_would_reject: None,
            wrote_wal,
        }
    }

    /// Whether the request passes.
    pub fn is_pass(&self) -> bool {
        matches!(self.verdict, Verdict::Pass)
    }

    /// The refusal of a rejected request.
    pub fn refusal(&self) -> Option<Refusal> {
        match &self.verdict {
            Verdict::Pass => None,
            Verdict::Reject { code, text } => Some(Refusal::new(*code, text.clone())),
        }
    }
}

/// Accounts changed since the last [`Engine::take_changes`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// Accounts whose state changed (rebuild their read-only view).
    pub accounts: Vec<AccountKey>,
    /// Accounts whose settings or risk day changed (send notification kind 6).
    pub notify: Vec<AccountKey>,
}

/// Where a checkpoint stops early; a crash at that point is simulated by dropping the engine.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointStop {
    /// After the new log generation and its mark are written.
    AfterNewLog,
    /// After the temporary snapshot file is written.
    AfterSnapshotTmp,
    /// After the snapshot is renamed into place, before the old log is archived.
    AfterSnapshot,
}

/// The engine of one shard.
pub struct Engine {
    dir: PathBuf,
    config: RiskConfig,
    rules: Rulebook,
    store: Store,
    gen: u64,
    wal: WalWriter,
    pending_day: Option<RiskDay>,
    failed: Option<String>,
    unsynced: bool,
    since_checkpoint: u64,
    last_checkpoint: Instant,
    changed: BTreeSet<FullAccount>,
    notify: BTreeSet<FullAccount>,
    #[cfg(test)]
    fail_next_write: bool,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("dir", &self.dir)
            .field("gen", &self.gen)
            .field("last_lsn", &self.store.last_lsn)
            .field("day", &self.store.day)
            .field("failed", &self.failed)
            .finish()
    }
}

pub(crate) fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

impl Engine {
    /// Opens the engine in `dir` (created when missing): snapshot plus log replay. A fresh
    /// directory is checkpointed at once.
    pub fn open(dir: &Path, config: &RiskConfig) -> anyhow::Result<Engine> {
        Self::open_with(dir, config, Rulebook::new(config))
    }

    /// [`Engine::open`] with the given market rules.
    pub fn open_with(dir: &Path, config: &RiskConfig, rules: Rulebook) -> anyhow::Result<Engine> {
        config
            .validate()
            .map_err(|e| anyhow!("invalid [risk] configuration: {e}"))?;
        for m in config.tracked_markets() {
            if rules.get(m).is_none() {
                bail!("no rules for tracked market {m}");
            }
        }
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let tmp = snapshot::tmp_path(dir);
        if tmp.exists() {
            fs::remove_file(&tmp).with_context(|| format!("remove {}", tmp.display()))?;
        }
        let snap = snapshot::read(dir)?;
        let had_snapshot = snap.is_some();
        let (gen, mut store) = match snap {
            Some(s) => (s.gen, s.store),
            None => (1, Store::default()),
        };
        let base_lsn = store.last_lsn;
        let path = wal::wal_path(dir, gen);
        let mut needs_mark = true;
        let mut replayed = 0u64;
        if path.exists() {
            let scan = wal::scan(&path)?;
            if scan.gen != gen {
                bail!("{} holds generation {} instead of {gen}", path.display(), scan.gen);
            }
            if let Some(p) = &scan.problem {
                bail!(
                    "{}: {p}; inspect and repair it with risk-wal before the engine can open",
                    path.display()
                );
            }
            needs_mark = scan.records.is_empty();
            for rec in &scan.records {
                if rec.lsn <= base_lsn {
                    continue;
                }
                if rec.lsn != store.last_lsn + 1 {
                    bail!(
                        "{}: LSN {} follows {} (records are missing)",
                        path.display(),
                        rec.lsn,
                        store.last_lsn
                    );
                }
                match WalRecord::decode(rec.op, &rec.json)
                    .with_context(|| format!("{} LSN {}", path.display(), rec.lsn))?
                {
                    Some(WalRecord::Checkpoint(m)) => {
                        if m.gen != gen {
                            bail!(
                                "{}: checkpoint mark of generation {} at LSN {}",
                                path.display(),
                                m.gen,
                                rec.lsn
                            );
                        }
                        store.last_lsn = rec.lsn;
                    }
                    Some(record) => apply::apply(&mut store, &record, rec.lsn),
                    None => {
                        warn!(
                            "account.risk: wal.unknown_op op={} lsn={} file={}",
                            rec.op,
                            rec.lsn,
                            path.display()
                        );
                        store.last_lsn = rec.lsn;
                    }
                }
                replayed += 1;
            }
            if let Tail::Torn { at } = scan.tail {
                warn!(
                    "account.risk: wal.torn_tail file={} at={} len={}",
                    path.display(),
                    at,
                    scan.file_len
                );
                drop(scan);
                wal::cut_file(&path, at).with_context(|| format!("cut the torn tail of {}", path.display()))?;
            }
        }
        if store.last_lsn < base_lsn {
            bail!("{} ends before the snapshot's LSN {base_lsn}", path.display());
        }
        for g in wal::list_generations(dir)? {
            if g > gen {
                warn!("account.risk: wal.discard_unused gen={g}");
                fs::remove_file(wal::wal_path(dir, g)).with_context(|| format!("remove generation {g}"))?;
            } else if g < gen {
                wal::move_to_archive(dir, g).with_context(|| format!("archive generation {g}"))?;
            }
        }
        if let Err(e) = wal::purge_archive(dir, config.retain_days) {
            warn!("account.risk: archive.purge.failed err=\"{e}\"");
        }
        let mut writer = WalWriter::new(dir, gen, config.wal_prealloc_bytes());
        if needs_mark {
            let mark = WalRecord::Checkpoint(CheckpointMark {
                gen,
                last_lsn: base_lsn,
            });
            writer
                .append(op::CHECKPOINT, now_us().max(0) as u64, &mark.encode(base_lsn)?)
                .map_err(|e| anyhow!("{e}"))?;
            writer.fsync().map_err(|e| anyhow!("{e}"))?;
        }
        info!(
            "account.risk: engine.open dir={} gen={gen} lsn={} replayed={replayed} day={:?}",
            dir.display(),
            store.last_lsn,
            store.day
        );
        let mut engine = Engine {
            dir: dir.to_path_buf(),
            config: config.clone(),
            rules,
            store,
            gen,
            wal: writer,
            pending_day: None,
            failed: None,
            unsynced: false,
            since_checkpoint: replayed,
            last_checkpoint: Instant::now(),
            changed: BTreeSet::new(),
            notify: BTreeSet::new(),
            #[cfg(test)]
            fail_next_write: false,
        };
        if !had_snapshot {
            engine.checkpoint()?;
        }
        Ok(engine)
    }

    // ========== State ==========

    /// The state.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The configuration.
    pub fn config(&self) -> &RiskConfig {
        &self.config
    }

    /// The market rules.
    pub fn rules(&self) -> &Rulebook {
        &self.rules
    }

    /// Directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Current log generation.
    pub fn generation(&self) -> u64 {
        self.gen
    }

    /// LSN of the last record.
    pub fn last_lsn(&self) -> u64 {
        self.store.last_lsn
    }

    /// Mode of `market`.
    pub fn mode(&self, market: Market) -> RiskMode {
        self.config.mode(market)
    }

    /// Whether any market is tracked.
    pub fn any_tracked(&self) -> bool {
        !self.config.tracked_markets().is_empty()
    }

    /// The error the engine is latched in.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Current risk day.
    pub fn current_day(&self) -> Option<RiskDay> {
        self.store.day
    }

    /// Whether orders of `market` can be checked: always for an untracked market; for a tracked
    /// one, once the current risk day's baseline holds the market's positions and the engine has
    /// not failed.
    pub fn ready(&self, market: Market) -> bool {
        !self.mode(market).is_tracked() || self.not_ready(market).is_none()
    }

    /// Why a tracked market's orders are refused with 6000 now.
    pub(crate) fn not_ready(&self, market: Market) -> Option<Refusal> {
        if let Some(e) = &self.failed {
            return Some(reject::engine_error(e));
        }
        let Some(day) = self.store.day else {
            return Some(reject::baseline_pending());
        };
        if self.pending_day.is_some_and(|p| p > day) {
            return Some(reject::baseline_pending());
        }
        if !self.store.markets.contains(&market) {
            return Some(reject::market_pending(market));
        }
        None
    }

    /// Whether every tracked market is ready (the `ready` flag of the risk plan).
    pub fn all_ready(&self) -> bool {
        self.store.day.is_some()
            && self
                .config
                .tracked_markets()
                .into_iter()
                .all(|m| self.not_ready(m).is_none())
    }

    pub(crate) fn rules_of(&self, market: Market) -> Option<&dyn MarketRules> {
        self.rules.get(market)
    }

    /// The market items of the risk plan: every market the configuration lists, with its mode and
    /// whether its orders are accepted now ([`Engine::ready`]).
    pub fn plan_markets(&self) -> Vec<RiskPlanMarket> {
        crate::plan::markets(&self.config, |m| self.ready(m))
    }

    /// The risk plan of `account` (query kind 10); `None` when no market is tracked.
    pub fn plan(&self, account: &AccountKey) -> Option<RiskPlan> {
        if !self.any_tracked() {
            return None;
        }
        let fa = FullAccount::try_from(account).ok()?;
        Some(crate::plan::build(
            &self.store,
            &fa,
            &self.config,
            &self.rules,
            self.all_ready(),
            self.plan_markets(),
        ))
    }

    /// The text of notification kind 6 for `account`: the current risk day and the version of
    /// the settings applied for it (0: none); `None` before the first risk day.
    pub fn risk_changed(&self, account: &AccountKey) -> Option<RiskChanged> {
        let day = self.store.day?;
        let version = FullAccount::try_from(account)
            .ok()
            .and_then(|fa| self.store.account(&fa))
            .and_then(|s| s.applied)
            .filter(|k| k.day == day)
            .map_or(0, |k| k.version);
        Some(RiskChanged { day, version })
    }

    /// Accounts changed since the previous call.
    pub fn take_changes(&mut self) -> Changes {
        let accounts = std::mem::take(&mut self.changed).iter().map(AccountKey::from).collect();
        let notify = std::mem::take(&mut self.notify).iter().map(AccountKey::from).collect();
        Changes { accounts, notify }
    }

    /// Compares the order table with the order cache's orders (only reports, never corrects).
    pub fn reconcile(&self, orders: &[OrderSummary]) -> Vec<Mismatch> {
        reconcile::compare(&self.store, &self.config, orders)
    }

    // ========== Writing ==========

    /// Writes `record` and applies it. On failure nothing changes and the engine latches its
    /// error.
    pub(crate) fn write(&mut self, record: WalRecord) -> Result<(), String> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let lsn = self.store.last_lsn + 1;
        let payload = record
            .encode(lsn)
            .map_err(|e| format!("encode {}: {e}", record.name()))?;
        #[cfg(test)]
        {
            if std::mem::take(&mut self.fail_next_write) {
                let e = "injected write failure".to_string();
                self.failed = Some(e.clone());
                return Err(e);
            }
        }
        if let Err(e) = self.wal.append(record.op(), now_us().max(0) as u64, &payload) {
            warn!(
                "account.risk: wal.write.failed lsn={lsn} op={} err=\"{e}\"",
                record.name()
            );
            self.failed = Some(format!("write-ahead log: {e}"));
            return Err(e);
        }
        apply::apply(&mut self.store, &record, lsn);
        self.unsynced = true;
        self.since_checkpoint += 1;
        self.note(&record);
        Ok(())
    }

    fn note(&mut self, record: &WalRecord) {
        match record {
            WalRecord::DayStarted(r) => {
                for a in &r.accounts {
                    self.changed.insert(a.account);
                    self.notify.insert(a.account);
                }
            }
            WalRecord::MarketBaselineAdded(r) => {
                for a in &r.accounts {
                    self.changed.insert(a.account);
                    self.notify.insert(a.account);
                }
            }
            WalRecord::SettingsApplied(r) => {
                self.changed.insert(r.account);
                self.notify.insert(r.account);
            }
            WalRecord::OrderRejected(_) | WalRecord::QueueChecked(_) | WalRecord::Checkpoint(_) => {}
            other => {
                if let Some(a) = other.account() {
                    self.changed.insert(a);
                }
            }
        }
    }

    /// Whether records were written since the last flush.
    pub fn needs_fsync(&self) -> bool {
        self.unsynced
    }

    /// Flushes the records written since the last flush (once per batch, before forwarding).
    /// A failure latches the engine's error.
    pub fn fsync(&mut self) -> anyhow::Result<()> {
        if !self.unsynced {
            return Ok(());
        }
        if let Err(e) = self.wal.fsync() {
            self.failed = Some(format!("write-ahead log flush: {e}"));
            bail!("{e}");
        }
        self.unsynced = false;
        Ok(())
    }

    /// Checkpoints when `snapshot_every_records` records were written since the last one, or
    /// `snapshot_interval_ms` passed and anything was written; returns whether it did.
    pub fn maybe_checkpoint(&mut self, now: Instant) -> anyhow::Result<bool> {
        let interval = Duration::from_millis(self.config.snapshot_interval_ms);
        let due = self.since_checkpoint >= self.config.snapshot_every_records
            || (self.since_checkpoint > 0 && now.saturating_duration_since(self.last_checkpoint) >= interval);
        if !due {
            return Ok(false);
        }
        self.checkpoint()?;
        Ok(true)
    }

    /// Checkpoints now (see the module documentation).
    pub fn checkpoint(&mut self) -> anyhow::Result<()> {
        self.checkpoint_steps(None)
    }

    #[doc(hidden)]
    pub fn checkpoint_steps(&mut self, stop: Option<CheckpointStop>) -> anyhow::Result<()> {
        if let Some(e) = &self.failed {
            bail!("risk engine failed: {e}");
        }
        self.wal
            .fsync()
            .map_err(|e| anyhow!("flush generation {}: {e}", self.gen))?;
        let next = self.gen + 1;
        let last = self.store.last_lsn;
        let mut next_wal = WalWriter::new(&self.dir, next, self.config.wal_prealloc_bytes());
        let discard = |mut w: WalWriter, dir: &Path| {
            w.close();
            let _ = fs::remove_file(wal::wal_path(dir, next));
        };
        let mark = WalRecord::Checkpoint(CheckpointMark {
            gen: next,
            last_lsn: last,
        })
        .encode(last)?;
        if let Err(e) = next_wal
            .append(op::CHECKPOINT, now_us().max(0) as u64, &mark)
            .and_then(|_| next_wal.fsync())
        {
            discard(next_wal, &self.dir);
            bail!("start generation {next}: {e}");
        }
        if stop == Some(CheckpointStop::AfterNewLog) {
            return Ok(());
        }
        let bytes = snapshot::encode(next, last, &self.store)?;
        if let Err(e) = snapshot::write_tmp(&self.dir, &bytes) {
            discard(next_wal, &self.dir);
            bail!(e);
        }
        if stop == Some(CheckpointStop::AfterSnapshotTmp) {
            return Ok(());
        }
        if let Err(e) = snapshot::commit_tmp(&self.dir) {
            discard(next_wal, &self.dir);
            bail!(e);
        }
        let mut old = std::mem::replace(&mut self.wal, next_wal);
        old.close();
        self.gen = next;
        self.since_checkpoint = 0;
        self.last_checkpoint = Instant::now();
        self.unsynced = false;
        info!("account.risk: checkpoint gen={next} lsn={last}");
        if stop == Some(CheckpointStop::AfterSnapshot) {
            return Ok(());
        }
        if let Err(e) = wal::move_to_archive(&self.dir, next - 1) {
            warn!("account.risk: archive.move.failed gen={} err=\"{e}\"", next - 1);
        }
        if let Err(e) = wal::purge_archive(&self.dir, self.config.retain_days) {
            warn!("account.risk: archive.purge.failed err=\"{e}\"");
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn inject_write_failure(&mut self) {
        self.fail_next_write = true;
    }
}

/// The account of an API call.
pub(crate) fn full_account(account: &AccountKey) -> Result<FullAccount, Refusal> {
    FullAccount::try_from(account).map_err(|e| reject::engine_error(&format!("account {account}: {e}")))
}
