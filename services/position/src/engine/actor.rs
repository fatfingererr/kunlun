//! The engine actor: one task that owns the ledger, the marks, the report dedup set, the WAL, the
//! poll list, and the finished orders kept for queries.
//!
//! ```text
//! intake worker ── EngineMsg::Ingest (bounded) ──┐
//! reconciler ───── ReconcileMsg (bounded) ───────┤
//! quote poller ─── QuoteUpdate (bounded) ────────┤
//! admin / K15 ───── ControlMsg::Read / Run ──────┤
//! K15 targets ───── ControlMsg::Target ──────────┤
//! directory (K26) ─ ControlMsg::Funding ─────────┼─► Engine::run (biased select)
//! shutdown ──────── ControlMsg::Shutdown ────────┘      1. reports (fills and order events), unless one is held
//!                                                       2. reports read back from reply's FIX log
//!                                                       3. trading-day check → rollover
//!                                                       4. quotes
//!                                                       5. queries
//!                                                       6. timers: snapshot, verification, manual marks,
//!                                                          export flush, history samples, quote check,
//!                                                          the deadline of a held report
//! ```
//!
//! Every state change goes through one `apply_*` method that both the live path and WAL replay
//! call, so a replayed WAL rebuilds exactly the live state. The live path appends the record right
//! after applying it; the intake worker commits the K14 sequence only after [`EngineHandle::ingest`]
//! returns, so a committed report is always in the WAL. The same `apply_*` methods mark what
//! changed for the export to kunlun-data ([`crate::export`]): the engine hands the latest figures
//! of the changed nodes to the exporter without ever waiting for it.
//!
//! One report through the engine ([`Engine::ingest`]):
//!
//! ```text
//! (49,56,34) of its trading day already seen ─► duplicate, nothing changes
//! fill:  day after the market's day   ─► roll the market first
//!        otherwise ─► fee and tax from the ChargeModel ─► Ledger::apply_fill
//!          in ExecID order ─► last-trade mark ─► WAL FillRec (with the FIFO effect and revision)
//!          out of ExecID order, or of a kept earlier day ─► the track is rebuilt
//!                     ─► WAL FillRec + RecalcRec (the rebuilt days' matches, new revisions)
//!                     ─► a late fill also revises the end of day of every rebuilt kept day
//!          of a day no longer kept ─► dead-lettered (late_fill_expired)
//! order event ─► Ledger::apply_order_event (or the kept order of an earlier day) ─► WAL OrderMetaRec
//! then ─► WAL ReportRec ─► dedup set
//! ```
//!
//! Hints that copies may have been missed — a reply_seq jump, and a fill whose Tag 14 differs
//! from the order's known cumulative quantity plus Tag 32 — are counted; with `[reconcile]`
//! enabled the report waits while the missed reports are read back from reply's FIX log
//! ([`crate::reconcile`]), so the track keeps its ExecID order.
//!
//! Quotes ([`Engine::apply_quotes`]) change only the marks: each snapshot's mark price
//! ([`mark_price_of`]) becomes the symbol's quote, its previous close fills in for a symbol
//! without a frozen one, and its official close becomes the close candidate of its trading day.
//! Symbols whose mark or previous close moved are marked for the export when anybody holds them;
//! so are quotes turning stale ([`Engine::quote_tick`]). Quotes are not written to the WAL: they
//! are kept in the snapshot, and the closes they lead to are part of the rollover record.
//!
//! Bars ([`Engine::apply_bars`]) change only the price ranges of the symbols' trading days, never
//! a mark; the holders of a symbol whose range of the current day moved are marked for the
//! export. They arrive on the quote lane ([`QuoteUpdate::bars`]): pushed by the quote
//! subscription, and read from kunlun-data for the symbols of the poll list ([`crate::bars`]).
//! Like quotes they are kept in the snapshot and not written to the WAL; the ranges of a day are
//! frozen into its rollover record, which every rebuild of the day takes them from.
//!
//! A client's target change ([`Engine::apply_target`], see [`crate::targets`]) is decided on the
//! control lane, written to the WAL as a `TargetRec`, applied to the target book, and synced to
//! disk before it is answered. The rollover ends the targets of earlier days with `expire`
//! records (`Engine::expire_targets`), and a late fill that changes the totals of an ended day
//! adds a `revise` record (`Engine::revise_targets`); both are written on the live path only, so
//! replaying the WAL applies them as recorded.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::fix_protocol::dedup::ReplyDedup;
use kunlun_common::market::{Market, MarketParams, Price};
use kunlun_common::position::wire::error_answer;
use kunlun_common::position::{Amount, Ccy, PositionTarget, SymbolKey, TargetSnapshot, TargetSource};
use kunlun_common::wire::client::{QueryBody, QueryResponse};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, error, info, warn};

use kunlun_common::position::{HistoryRecord, MarkKind, MarkRecord, PnlLevel, PnlRecord};
use kunlun_common::quote::mark_price_of;
use serde_json::json;
use tokio::sync::mpsc::error::TrySendError;

use super::backfill::{self, EodPoints};
use super::book::{
    Applied, BackfillApplied, DayLegs, Ledger, LedgerError, LedgerSettings, OrderPnL, Recomputed, SymbolPosition,
};
use super::charges::{ChargeModel, ConfigCharges};
use super::day::EodDayState;
use super::drawdown::Extremes;
use super::fifo::Lot;
use super::mark::{DayBar, MarkBoard, MarkEntry, MarkView, QuoteEntry};
use super::{day, Fill, FillSource, OrderEvent};
use crate::config::{Instruments, PositionConfig};
use crate::export::batch::{level_records, mark_record, node_records};
use crate::export::cursor::ExportCursorRec;
use crate::export::dirty::{DirtySet, Due};
use crate::export::{ExportLink, ExportMsg};
use crate::funding::FundingBook;
use crate::intake::decode::{self, DecodeCtx, FillReport, Report, ReportMsg};
use crate::metrics::PositionMetrics;
use crate::query::views::{ViewCtx, NO_LATER_FLOWS};
use crate::quote::poll_list::{PollList, PollSettings, PollTracker, WatchlistReload};
use crate::quote::{QuoteLink, QuoteUpdate};
use crate::reconcile::fixlog::{FileProgress, FixLogReader, CHUNK_BYTES};
use crate::reconcile::{decode_lines, PassStats, ReconcileLink, ReconcileMsg, LANE_CAPACITY};
use crate::store::dead_letter::{DeadLetter, DeadLetterWriter};
use crate::store::dto::{
    mark_entries, mark_map, mark_stamp_map, mark_stamps, side_str, EffectDto, EodDayDto, FillDto, LedgerDto, MarksDto,
    MatchDto, OrderDto, OrderEventDto,
};
use crate::store::eod;
use crate::store::snapshot::{self, ArchivedDayDto, DedupDto, Snapshot, SNAPSHOT_VERSION};
use crate::store::wal::{
    self, DrawdownBackfillRec, FillRec, MarkOverrideRec, OrderMetaRec, PositionWal, RecalcMatchDto, RecalcRec,
    ReconcileProgressRec, ReportRec, SeedRec, TargetChange, TargetLegs, TargetRec, WalRecord,
    RECALC_MATCHES_PER_RECORD,
};
use crate::store::{self as store_fs, day_dir, ExportFloor};
use crate::targets::{Change, Decision, TargetBook, TargetCalendar, TargetKey, TargetsSettings};

/// Source of the current time.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// The system clock.
pub fn system_clock() -> Clock {
    Arc::new(Utc::now)
}

/// Engine settings taken from the configuration.
#[derive(Clone, Debug)]
pub struct EngineSettings {
    /// `[position] data_dir`
    pub data_dir: PathBuf,
    /// Parameters of every market.
    pub markets: BTreeMap<Market, MarketParams>,
    /// `[currency_overrides]`
    pub ccy_overrides: BTreeMap<String, Ccy>,
    /// `[position] wal_day_market`
    pub wal_day_market: Market,
    /// `[rollover] grace_ms`
    pub grace: Duration,
    /// `[position] dedup_keep_days`
    pub dedup_keep_days: usize,
    /// `[position] keep_fill_days`
    pub keep_fill_days: u32,
    /// `[position] keep_order_days`
    pub keep_order_days: usize,
    /// `[position] keep_wal_days`
    pub keep_wal_days: usize,
    /// `[position] wal_initial_mb` in bytes.
    pub wal_initial_bytes: usize,
    /// `[marks] max_deviation_pct`
    pub max_deviation_pct: u32,
    /// `[data_export] enabled`: the WAL directories are also the outbox of the fill export.
    pub export_enabled: bool,
    /// `[quote] stale_ms`
    pub quote_stale_ms: u64,
    /// Poll-list settings of `[quote]`.
    pub poll: PollSettings,
    /// Instruments of `[position] instruments` (loaded at startup; none by default).
    pub instruments: Arc<Instruments>,
    /// `[targets]`
    pub targets: TargetsSettings,
    /// Calendar of the target day (`[targets] holidays_file`, loaded at startup; the trading
    /// weekdays alone by default).
    pub target_calendar: TargetCalendar,
}

impl EngineSettings {
    /// Settings of `cfg`.
    pub fn from_config(cfg: &PositionConfig) -> Self {
        Self {
            data_dir: cfg.position.data_dir.clone(),
            markets: cfg.all_market_params(),
            ccy_overrides: cfg.currency_overrides.clone(),
            wal_day_market: cfg.position.wal_day_market,
            grace: cfg.rollover.grace(),
            dedup_keep_days: cfg.position.dedup_keep_days,
            keep_fill_days: cfg.position.keep_fill_days,
            keep_order_days: cfg.position.keep_order_days,
            keep_wal_days: cfg.position.keep_wal_days,
            wal_initial_bytes: cfg.position.wal_initial_mb.saturating_mul(1024 * 1024),
            max_deviation_pct: cfg.marks.max_deviation_pct,
            export_enabled: cfg.data_export.enabled,
            quote_stale_ms: cfg.quote.stale_ms,
            poll: PollSettings {
                watchlist: cfg.watchlist_path(),
                include_instruments: cfg.quote.include_instruments,
                linger_ms: cfg.quote.poll_linger_ms,
            },
            instruments: Arc::new(Instruments::default()),
            targets: TargetsSettings::from_config(&cfg.targets),
            target_calendar: TargetCalendar::weekdays(),
        }
    }

    /// Parameters of `market`.
    pub fn params(&self, market: Market) -> MarketParams {
        self.markets
            .get(&market)
            .cloned()
            .unwrap_or_else(|| MarketParams::default_for(market))
    }

    /// Decimal places of the prices of `sym`: the instrument's price scale when it sets one, else
    /// the market parameters'.
    pub fn price_scale(&self, sym: &SymbolKey) -> u8 {
        self.instruments
            .scales
            .get(sym)
            .copied()
            .unwrap_or_else(|| self.params(sym.market).price_scale_for(&sym.symbol))
    }
}

/// What happened to one report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngestOutcome {
    /// A fill was booked.
    Filled,
    /// A fill was booked out of ExecID order or on a kept earlier day; its track was rebuilt.
    Recomputed,
    /// An order status change was booked.
    OrderEvent,
    /// Booked without a position effect (35=9, or the fill's ExecID was already booked).
    Recorded,
    /// The report's (49,56,34) key of its trading day was already booked; nothing changed.
    Duplicate,
    /// A fill of a trading day no longer kept; dead-lettered.
    Late,
    /// The ledger refused the fill; dead-lettered.
    Rejected(String),
}

/// What recovery found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Directory of the snapshot used, if any.
    pub snapshot_day: Option<u32>,
    /// WAL records replayed.
    pub replayed: u64,
    /// Replayed records the engine could not apply.
    pub replay_errors: u64,
    /// Trading day of the WAL in use afterwards.
    pub wal_day: u32,
    /// Whether the snapshot used was written at a shutdown with nothing after it.
    pub clean: bool,
    /// Recalculation records the WAL lacked after the fill that caused them, written again.
    pub recalcs_restored: u64,
    /// Target records the WAL lacked after the rollover or the late fill that called for them
    /// (expiries of targets of an earlier day, revisions of an ended day's totals), written now.
    pub targets_restored: u64,
}

impl RecoveryReport {
    /// Whether nothing was found: the first start in this data directory.
    pub fn is_fresh(&self) -> bool {
        self.snapshot_day.is_none() && self.replayed == 0
    }
}

/// A read executed inside the engine task.
pub type ReadFn = Box<dyn FnOnce(&Engine) -> Value + Send>;

/// A read executed inside the engine task that hands its result back itself.
pub type RunFn = Box<dyn FnOnce(&Engine) + Send>;

/// Messages of the report lane.
pub enum EngineMsg {
    /// Book one report and answer with the outcome once it is in the WAL.
    Ingest {
        /// The report.
        report: Box<Report>,
        /// Answer.
        reply: oneshot::Sender<IngestOutcome>,
    },
}

/// Messages of the control lane.
pub enum ControlMsg {
    /// Run a read against a consistent state.
    Read {
        /// The read.
        f: ReadFn,
        /// Answer.
        reply: oneshot::Sender<Value>,
    },
    /// Run a read against a consistent state; the read sends its own answer.
    Run(RunFn),
    /// Apply the transfers of a `funding` push of kunlun-system and answer them.
    Funding {
        /// The push.
        push: Box<kunlun_common::directory::DirectoryPush>,
        /// Answer.
        reply: oneshot::Sender<Result<Vec<kunlun_common::directory::TxnResult>, String>>,
    },
    /// Apply a client's target change and answer it once it is on disk.
    Target {
        /// The change and the dispatch session it came from.
        req: Box<PositionTarget>,
        /// Answer: one `QueryResponse`.
        reply: oneshot::Sender<QueryResponse>,
    },
    /// Write a final snapshot, flush the WAL, and stop.
    Shutdown {
        /// Answer, sent once stopped.
        reply: oneshot::Sender<()>,
    },
}

/// The engine task is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("position engine is not running")]
pub struct EngineGone;

/// Sender side of the engine's lanes.
#[derive(Clone)]
pub struct EngineHandle {
    intake: mpsc::Sender<EngineMsg>,
    reconcile: mpsc::Sender<ReconcileMsg>,
    quotes: mpsc::Sender<QuoteUpdate>,
    control: mpsc::Sender<ControlMsg>,
}

/// Receiver side of the engine's lanes, consumed by [`Engine::run`].
pub struct EngineInbox {
    intake: mpsc::Receiver<EngineMsg>,
    reconcile: mpsc::Receiver<ReconcileMsg>,
    quotes: mpsc::Receiver<QuoteUpdate>,
    control: mpsc::Receiver<ControlMsg>,
}

/// Quote updates that may wait for the engine.
pub const QUOTE_LANE_CAPACITY: usize = 16;

/// Lanes of an engine: `intake_capacity` reports, [`LANE_CAPACITY`] batches of reports read back
/// from the FIX log, [`QUOTE_LANE_CAPACITY`] quote updates, and 1024 control messages may wait.
pub fn channel(intake_capacity: usize) -> (EngineHandle, EngineInbox) {
    let (itx, irx) = mpsc::channel(intake_capacity.max(1));
    let (rtx, rrx) = mpsc::channel(LANE_CAPACITY);
    let (qtx, qrx) = mpsc::channel(QUOTE_LANE_CAPACITY);
    let (ctx, crx) = mpsc::channel(1024);
    (
        EngineHandle {
            intake: itx,
            reconcile: rtx,
            quotes: qtx,
            control: ctx,
        },
        EngineInbox {
            intake: irx,
            reconcile: rrx,
            quotes: qrx,
            control: crx,
        },
    )
}

impl EngineHandle {
    /// Sender of the quote lane, for the poller.
    pub fn quote_sink(&self) -> mpsc::Sender<QuoteUpdate> {
        self.quotes.clone()
    }

    /// Sender of the reconciliation lane, for the reconciler.
    pub fn reconcile_sink(&self) -> mpsc::Sender<ReconcileMsg> {
        self.reconcile.clone()
    }

    /// Book one report; returns once it is applied and in the WAL.
    pub async fn ingest(&self, report: Report) -> Result<IngestOutcome, EngineGone> {
        let (tx, rx) = oneshot::channel();
        self.intake
            .send(EngineMsg::Ingest {
                report: Box::new(report),
                reply: tx,
            })
            .await
            .map_err(|_| EngineGone)?;
        rx.await.map_err(|_| EngineGone)
    }

    /// Run `f` inside the engine task and return its value.
    pub async fn read<F>(&self, f: F) -> Result<Value, EngineGone>
    where
        F: FnOnce(&Engine) -> Value + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        self.control
            .send(ControlMsg::Read {
                f: Box::new(f),
                reply: tx,
            })
            .await
            .map_err(|_| EngineGone)?;
        rx.await.map_err(|_| EngineGone)
    }

    /// Run `f` inside the engine task and return its result.
    pub async fn query<T, F>(&self, f: F) -> Result<T, EngineGone>
    where
        T: Send + 'static,
        F: FnOnce(&Engine) -> T + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let run: RunFn = Box::new(move |e| {
            let _ = tx.send(f(e));
        });
        self.control.send(ControlMsg::Run(run)).await.map_err(|_| EngineGone)?;
        rx.await.map_err(|_| EngineGone)
    }

    /// Apply the transfers of a `funding` push and wait for the answers; for a thread that may
    /// block (never inside an async task).
    pub fn apply_funding_blocking(
        &self,
        push: kunlun_common::directory::DirectoryPush,
    ) -> Result<Vec<kunlun_common::directory::TxnResult>, String> {
        let (tx, rx) = oneshot::channel();
        self.control
            .blocking_send(ControlMsg::Funding {
                push: Box::new(push),
                reply: tx,
            })
            .map_err(|_| EngineGone.to_string())?;
        rx.blocking_recv().map_err(|_| EngineGone.to_string())?
    }

    /// Apply a client's target change; returns its answer once the change is on disk.
    pub async fn set_target(&self, req: PositionTarget) -> Result<QueryResponse, EngineGone> {
        let (tx, rx) = oneshot::channel();
        self.control
            .send(ControlMsg::Target {
                req: Box::new(req),
                reply: tx,
            })
            .await
            .map_err(|_| EngineGone)?;
        rx.await.map_err(|_| EngineGone)
    }

    /// Stop the engine after a final snapshot.
    pub async fn shutdown(&self) -> Result<(), EngineGone> {
        let (tx, rx) = oneshot::channel();
        self.control
            .send(ControlMsg::Shutdown { reply: tx })
            .await
            .map_err(|_| EngineGone)?;
        rx.await.map_err(|_| EngineGone)
    }
}

/// Intervals of the engine's timers.
#[derive(Clone, Copy, Debug)]
pub struct EngineTimers {
    /// Trading-day check.
    pub day_check: Duration,
    /// Snapshot.
    pub snapshot: Duration,
    /// Verification; `None` verifies only at rollovers.
    pub verify: Option<Duration>,
    /// Manual-mark file check.
    pub marks_reload: Duration,
    /// Quote check: watchlist file, linger time, quote staleness.
    pub quote: Duration,
}

impl EngineTimers {
    /// Timers of `cfg`.
    pub fn from_config(cfg: &PositionConfig) -> Self {
        Self {
            day_check: Duration::from_millis(cfg.rollover.day_check_interval_ms.max(1)),
            snapshot: Duration::from_millis(cfg.position.snapshot_interval_ms.max(1)),
            verify: (cfg.position.verify_interval_ms > 0)
                .then(|| Duration::from_millis(cfg.position.verify_interval_ms)),
            marks_reload: Duration::from_millis(cfg.marks.manual_reload_ms.max(1)),
            quote: Duration::from_millis(cfg.quote.poll_interval_ms.max(1)),
        }
    }
}

/// The engine state.
pub struct Engine {
    pub(crate) settings: EngineSettings,
    pub(crate) ledger: Ledger,
    pub(crate) marks: MarkBoard,
    pub(crate) charges: ConfigCharges,
    pub(crate) dedup: ReplyDedup,
    /// Finished orders kept for queries, per market and trading day.
    pub(crate) archive: BTreeMap<Market, BTreeMap<u32, Vec<OrderPnL>>>,
    /// Content hashes of the opening files already imported.
    pub(crate) seeded: BTreeSet<String>,
    /// Cash and answered transfers of kunlun-system's fund banks.
    pub(crate) funding: FundingBook,
    /// The clients' trading targets.
    pub(crate) targets: TargetBook,
    pub(crate) last_reply_seq: Option<u64>,
    /// Per account: the highest reply_seq of an FX fill booked (the K27 `reply_seq_hwm`).
    pub(crate) fx_fill_seq: BTreeMap<FullAccount, u64>,
    pub(crate) wal: Arc<PositionWal>,
    pub(crate) dead_letter: Arc<DeadLetterWriter>,
    pub(crate) metrics: Arc<PositionMetrics>,
    pub(crate) clock: Clock,
    /// Manual-mark file and the modification time last loaded.
    pub(crate) manual_file: Option<(PathBuf, Option<SystemTime>)>,
    /// Last version given to exported figures (`max(previous + 1, now_us)`).
    pub(crate) pnl_version: u64,
    /// What kunlun-data has acknowledged, as last written to the WAL.
    pub(crate) export_cursor: ExportCursorRec,
    /// The engine's end of the export, while it runs.
    pub(crate) export: Option<ExportLink>,
    /// The poll list.
    pub(crate) poll: PollTracker,
    /// Symbols whose quote was fresh at the last check.
    pub(crate) quote_fresh: BTreeSet<SymbolKey>,
    /// Quote polling, while it runs.
    pub(crate) quotes: Option<QuoteLink>,
    /// How far reply's FIX log files were read, as last written to the WAL.
    pub(crate) reconcile_progress: Vec<FileProgress>,
    /// The reconciliation, while it runs.
    pub(crate) reconcile: Option<ReconcileLink>,
    /// Closes, previous closes, and end-of-day revisions of the kept ended days.
    pub(crate) eod_days: BTreeMap<(Market, u32), EodDayState>,
    /// Time stamp of the last mark record sent per symbol. kunlun-data keeps the mark with the
    /// newest stamp, so a mark that falls back to an older source (a quote turning stale, a manual
    /// mark removed) is stamped one microsecond after the last one; kept across restarts.
    pub(crate) mark_stamps: BTreeMap<SymbolKey, i64>,
    /// What the drawdown windows are measured with ([`super::rebase`]): 0 the closes alone, 1 the
    /// closes and the daily price ranges.
    pub(crate) drawdown_basis: u8,
    /// During recovery: recalculation records the replayed fills call for and the WAL has not
    /// shown yet.
    recalc_expected: Vec<RecalcRec>,
    /// The K14 report held for a pass over the FIX log: its reply_seq and since when.
    holding: Option<(u64, i64)>,
}

/// A report held until the reports it shows were missed are read back from the FIX log.
struct Held {
    report: Box<Report>,
    reply: oneshot::Sender<IngestOutcome>,
    request: u64,
    deadline: tokio::time::Instant,
}

/// Microseconds since the Unix epoch of `t`.
pub fn micros(t: DateTime<Utc>) -> i64 {
    t.timestamp_micros()
}

impl Engine {
    /// Rebuild the engine from `{data_dir}`: the newest readable snapshot, then the WAL records
    /// after it and the WALs of every later daily directory, in order. Without any state the
    /// engine starts empty in the directory of the current trading day of `wal_day_market`.
    pub fn recover(
        settings: EngineSettings,
        ledger_settings: LedgerSettings,
        charges: ConfigCharges,
        dead_letter: Arc<DeadLetterWriter>,
        metrics: Arc<PositionMetrics>,
        clock: Clock,
    ) -> Result<(Engine, RecoveryReport), String> {
        std::fs::create_dir_all(&settings.data_dir).map_err(|e| format!("{}: {e}", settings.data_dir.display()))?;
        let days = store_fs::day_dirs(&settings.data_dir);
        let mut snap: Option<(u32, Snapshot)> = None;
        for d in days.iter().rev() {
            match snapshot::read(&day_dir(&settings.data_dir, *d)) {
                Ok(Some(s)) => {
                    snap = Some((*d, s));
                    break;
                }
                Ok(None) => {}
                Err(e) => error!("position.recover: snapshot.unreadable day={d} err=\"{e}\""),
            }
        }
        let now = clock();
        let placeholder = PositionWal::open(&day_dir(&settings.data_dir, 0), 0, 0, settings.wal_initial_bytes);
        let mut marks = MarkBoard::new(settings.max_deviation_pct);
        marks.set_quote_stale_ms(settings.quote_stale_ms);
        let poll = PollTracker::new(settings.poll.clone(), &settings.instruments.enabled);
        let mut engine = Engine {
            ledger: Ledger::new(ledger_settings.clone()),
            marks,
            charges,
            dedup: ReplyDedup::new(settings.dedup_keep_days),
            archive: BTreeMap::new(),
            seeded: BTreeSet::new(),
            funding: FundingBook::default(),
            targets: TargetBook::default(),
            last_reply_seq: None,
            fx_fill_seq: BTreeMap::new(),
            wal: Arc::new(placeholder),
            dead_letter,
            metrics,
            clock,
            manual_file: None,
            pnl_version: 0,
            export_cursor: ExportCursorRec::default(),
            export: None,
            poll,
            quote_fresh: BTreeSet::new(),
            quotes: None,
            reconcile_progress: Vec::new(),
            reconcile: None,
            eod_days: BTreeMap::new(),
            mark_stamps: BTreeMap::new(),
            drawdown_basis: super::rebase::BASIS_CLOSES,
            recalc_expected: Vec::new(),
            holding: None,
            settings,
        };
        let mut report = RecoveryReport::default();
        let (from_day, skip) = match snap {
            Some((d, s)) => {
                let skip = s.wal_records;
                report.clean = s.clean;
                engine.restore_snapshot(s, ledger_settings)?;
                report.snapshot_day = Some(d);
                (Some(d), skip)
            }
            None => (None, 0),
        };
        let mut last_dir: Option<(u32, u64)> = None;
        for d in days.iter().copied().filter(|d| from_day.is_none_or(|f| *d >= f)) {
            let dir = day_dir(&engine.settings.data_dir, d);
            let file = wal::read_file(&dir, d)?;
            let first = if Some(d) == from_day { skip } else { 0 };
            for (i, rec) in file.records {
                if i < first {
                    continue;
                }
                report.replayed += 1;
                if let Err(e) = engine.replay(&rec) {
                    report.replay_errors += 1;
                    warn!("position.recover: replay.failed day={d} record={i} err=\"{e}\"");
                }
            }
            last_dir = Some((d, file.total));
        }
        PositionMetrics::add(&engine.metrics.replayed_records, report.replayed);
        let (wal_day, records) = match last_dir {
            Some(x) => x,
            None => {
                let params = engine.settings.params(engine.settings.wal_day_market);
                (
                    day::effective_day(&params, now, engine.settings.grace)
                        .unwrap_or_else(|| day::date_key(now.date_naive())),
                    0,
                )
            }
        };
        engine.wal = Arc::new(PositionWal::open(
            &day_dir(&engine.settings.data_dir, wal_day),
            wal_day,
            records,
            engine.settings.wal_initial_bytes,
        ));
        report.wal_day = wal_day;
        // Recalculation records lost with a crash right after their fill record.
        for rec in std::mem::take(&mut engine.recalc_expected) {
            engine.append(&WalRecord::Recalc(Box::new(rec)));
            report.recalcs_restored += 1;
        }
        // Target records lost with a crash right after their rollover or late fill.
        report.targets_restored = engine.restore_targets();
        report.clean = report.clean && report.replayed == 0;
        if !report.clean {
            // Marks sent after the snapshot are unknown: the next mark of every symbol is
            // stamped at least now.
            let floor = micros(now).saturating_sub(1);
            let mut syms = engine.marks.symbols();
            syms.extend(engine.ledger.books().map(|(k, _, _)| k.sym));
            syms.extend(engine.mark_stamps.keys().cloned());
            for s in syms {
                let e = engine.mark_stamps.entry(s).or_insert(floor);
                *e = (*e).max(floor);
            }
        }
        // A rollover of the WAL market whose directory switch did not happen yet.
        if let Some(d) = engine.ledger.day(engine.settings.wal_day_market) {
            if d > wal_day {
                engine.rotate_wal(d);
                report.wal_day = d;
            }
        }
        let now_us = micros(now);
        if !report.is_fresh() {
            engine.prune_wal_dirs();
        }
        engine.poll.rebuild_open(&engine.ledger);
        engine.poll.seed_traded(&engine.ledger, now_us);
        engine.reload_watchlist();
        engine.quote_fresh = engine.marks.fresh_quotes(now_us);
        engine.quote_gauges();
        engine.target_gauge();
        Ok((engine, report))
    }

    fn restore_snapshot(&mut self, s: Snapshot, ledger_settings: LedgerSettings) -> Result<(), String> {
        let state = s.ledger.try_into()?;
        self.ledger = Ledger::restore(ledger_settings, state);
        self.marks = MarkBoard::restore(self.settings.max_deviation_pct, s.marks.try_into()?);
        self.marks.set_quote_stale_ms(self.settings.quote_stale_ms);
        self.dedup.rebuild(s.dedup.into_iter().map(|d| (d.day, d.key)));
        self.archive.clear();
        for a in s.archive {
            let orders = a
                .orders
                .into_iter()
                .map(OrderPnL::try_from)
                .collect::<Result<Vec<_>, _>>()?;
            self.archive.entry(a.market).or_default().insert(a.day, orders);
        }
        self.seeded = s.seeded.into_iter().collect();
        self.funding = FundingBook::restore(s.funding);
        self.targets = TargetBook::restore(s.targets);
        self.last_reply_seq = s.last_reply_seq;
        self.fx_fill_seq = s.fx_fill_seq;
        self.pnl_version = s.pnl_version;
        self.export_cursor = s.export;
        self.reconcile_progress = s.reconcile;
        self.eod_days = s.eod_days.into_iter().map(EodDayDto::state).collect::<Result<_, _>>()?;
        self.mark_stamps = mark_stamp_map(s.mark_stamps)?;
        self.drawdown_basis = s.drawdown_basis;
        Ok(())
    }

    /// Snapshot of the current state against the current WAL.
    pub fn snapshot(&self) -> Snapshot {
        let mut archive = Vec::new();
        for (m, days) in &self.archive {
            for (d, orders) in days {
                archive.push(ArchivedDayDto {
                    market: *m,
                    day: *d,
                    orders: orders.iter().map(OrderDto::from).collect(),
                });
            }
        }
        Snapshot {
            version: SNAPSHOT_VERSION,
            wal_day: self.wal.day(),
            wal_records: self.wal.records(),
            created_us: self.now_us(),
            ledger: LedgerDto::from(&self.ledger.state()),
            marks: MarksDto::from(self.marks.state()),
            dedup: self
                .dedup
                .entries()
                .into_iter()
                .map(|(day, key)| DedupDto { day, key })
                .collect(),
            archive,
            seeded: self.seeded.iter().cloned().collect(),
            last_reply_seq: self.last_reply_seq,
            fx_fill_seq: self.fx_fill_seq.clone(),
            pnl_version: self.pnl_version,
            export: self.export_cursor.clone(),
            reconcile: self.reconcile_progress.clone(),
            eod_days: self
                .eod_days
                .iter()
                .map(|((m, d), s)| EodDayDto::new(*m, *d, s))
                .collect(),
            mark_stamps: mark_stamps(&self.mark_stamps),
            funding: self.funding.dto(),
            targets: self.targets.dto(),
            drawdown_basis: self.drawdown_basis,
            clean: false,
        }
    }

    /// Write a snapshot into the current WAL directory; returns whether it was written.
    pub fn write_snapshot(&self, cause: &str) -> bool {
        self.write_snapshot_as(cause, false)
    }

    fn write_snapshot_as(&self, cause: &str, clean: bool) -> bool {
        let mut snap = self.snapshot();
        snap.clean = clean;
        let dir = self.wal.dir();
        match snapshot::write(&dir, &snap) {
            Ok(p) => {
                PositionMetrics::inc(&self.metrics.snapshots);
                debug!(
                    "position.snapshot: written cause={cause} path=\"{}\" wal.records={}",
                    p.display(),
                    snap.wal_records
                );
                true
            }
            Err(e) => {
                PositionMetrics::inc(&self.metrics.snapshot_failed);
                error!(
                    "position.snapshot: failed cause={cause} dir=\"{}\" err=\"{e}\"",
                    dir.display()
                );
                false
            }
        }
    }

    /// Continue in the daily directory of `day`: snapshot the current state there (as of no WAL
    /// record), switch the WAL to it, and remove directories beyond `keep_wal_days`.
    pub(crate) fn rotate_wal(&mut self, day: u32) {
        let dir = day_dir(&self.settings.data_dir, day);
        self.wal.fsync_if_dirty();
        let mut snap = self.snapshot();
        snap.wal_day = day;
        snap.wal_records = 0;
        let written = match snapshot::write(&dir, &snap) {
            Ok(_) => {
                PositionMetrics::inc(&self.metrics.snapshots);
                true
            }
            Err(e) => {
                PositionMetrics::inc(&self.metrics.snapshot_failed);
                error!(
                    "position.snapshot: failed cause=rotate dir=\"{}\" err=\"{e}\"",
                    dir.display()
                );
                false
            }
        };
        self.wal.rotate(&dir, day);
        info!("position.wal: rotated day={day} dir=\"{}\"", dir.display());
        if written {
            self.prune_wal_dirs();
        }
    }

    /// Daily directories the fill export still needs.
    pub(crate) fn export_floor(&self) -> ExportFloor {
        match (self.settings.export_enabled, self.export_cursor.wal_floor()) {
            (false, _) => ExportFloor::None,
            (true, None) => ExportFloor::KeepAll,
            (true, Some(day)) => ExportFloor::From(day),
        }
    }

    /// Current time.
    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// Current time in microseconds since the Unix epoch.
    pub fn now_us(&self) -> i64 {
        micros(self.now())
    }

    /// Settings.
    pub fn settings(&self) -> &EngineSettings {
        &self.settings
    }

    /// Ledger.
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// Cash and answered transfers of kunlun-system's fund banks.
    pub fn funding(&self) -> &FundingBook {
        &self.funding
    }

    /// Mark board.
    pub fn marks(&self) -> &MarkBoard {
        &self.marks
    }

    /// Marks as of now, for figures.
    pub fn mark_view(&self) -> MarkView<'_> {
        self.marks.view(self.now_us())
    }

    /// Finished orders kept, per market and trading day.
    pub fn archive(&self) -> &BTreeMap<Market, BTreeMap<u32, Vec<OrderPnL>>> {
        &self.archive
    }

    /// Trading day of the WAL in use.
    pub fn wal_day(&self) -> u32 {
        self.wal.day()
    }

    /// The WAL in use (shared with the flush task).
    pub fn wal(&self) -> Arc<PositionWal> {
        self.wal.clone()
    }

    /// Append a record to the WAL; a failure is counted and logged, the state in memory stands.
    pub(crate) fn append(&self, rec: &WalRecord) {
        let _ = self.try_append(rec);
    }

    /// Append a record to the WAL; a failure is counted, logged, and returned.
    pub(crate) fn try_append(&self, rec: &WalRecord) -> Result<(), String> {
        self.wal.append(rec, self.now_us()).inspect_err(|e| {
            PositionMetrics::inc(&self.metrics.wal_append_failed);
            error!(
                "position.wal: append.failed kind={:#04x} err=\"{e}\"",
                rec.cache_id().raw()
            );
        })
    }

    pub(crate) fn dead_letter(&self, reason: &str, detail: String, report: Option<&Report>) {
        self.metrics.record_dead_letter(reason);
        let rec = DeadLetter {
            ts_us: self.now_us(),
            reason: reason.to_string(),
            detail: detail.clone(),
            reply_seq: report.map(|r| r.reply_seq),
            fix: report.map(|r| decode::frame_text(&r.frame)),
            ..DeadLetter::default()
        };
        match self.dead_letter.append(&rec) {
            Ok(p) => warn!(
                "position.engine: dead.letter reason={reason} detail=\"{detail}\" path=\"{}\"",
                p.display()
            ),
            Err(e) => {
                error!("position.engine: dead.letter.write.failed reason={reason} detail=\"{detail}\" err=\"{e}\"")
            }
        }
    }

    // ========== State changes shared by the live path and replay ==========

    /// Changes not exported yet; `None` while nothing is exported (and during recovery).
    pub(crate) fn dirty(&mut self) -> Option<&mut DirtySet> {
        self.export.as_mut().map(|x| &mut x.dirty)
    }

    /// Apply a fill, record its price as the symbol's last trade, and keep the poll list. A late
    /// fill (of a kept earlier day) does not move the mark; it revises the end of day of every
    /// kept day it rebuilt.
    pub(crate) fn apply_fill(&mut self, fill: &Fill) -> Result<Applied, LedgerError> {
        let was_open = self.ledger.book(&fill.key).is_some_and(|b| b.qty() != 0);
        let applied = self.ledger.apply_fill(fill)?;
        let late = match &applied {
            Applied::Duplicate => {
                return Ok(applied);
            }
            Applied::Fill(_) => false,
            Applied::Recomputed(r) => {
                PositionMetrics::add(&self.metrics.fifo_recalcs, r.days.len() as u64);
                r.is_late()
            }
        };
        // The cash of a cash-settled fill moves once, whatever order its track was rebuilt in.
        self.funding.on_fill(fill);
        if late {
            self.poll.rebuild_open(&self.ledger);
        } else {
            if !self.marks.on_trade(&fill.key.sym, fill.px, fill.transact_time_us) {
                PositionMetrics::inc(&self.metrics.mark_refused);
            }
            let is_open = self.ledger.book(&fill.key).is_some_and(|b| b.qty() != 0);
            let now = self.now_us();
            self.poll.on_fill(&fill.key.sym, was_open, is_open, now);
        }
        if let Some(d) = self.dirty() {
            d.on_track(&fill.key);
            d.on_mark(&fill.key.sym);
        }
        if let Applied::Recomputed(r) = &applied {
            if r.is_late() {
                let market = fill.key.market();
                let days: Vec<u32> = r.days.iter().filter(|d| !d.current).map(|d| d.day).collect();
                self.sync_archive(market, &days);
                for d in days {
                    self.revise_eod(market, d, "late_fill");
                }
            }
        }
        Ok(applied)
    }

    /// FIFO revision of a fill's day after it was applied.
    fn fill_rev(&self, fill: &Fill, applied: &Applied) -> u32 {
        match applied {
            Applied::Recomputed(r) => r.fifo_rev(),
            _ => self.ledger.book(&fill.key).map_or(0, |b| b.fifo_rev),
        }
    }

    /// Apply an order status change: to the kept order of an earlier day when the order ID is
    /// there, else to the ledger. Returns whether it changed anything.
    pub(crate) fn apply_order_event(&mut self, ev: &OrderEvent) -> Result<bool, LedgerError> {
        if self.ledger.order(&ev.key).is_none() {
            let update = |o: &mut OrderPnL| {
                o.status = ev.status;
                o.order_qty = ev.order_qty;
                o.cum_qty = o.cum_qty.max(ev.cum_qty);
                if ev.px.is_some() {
                    o.px = ev.px;
                }
            };
            let kept = self
                .ledger
                .kept_order_mut(ev.pos.market(), ev.key.order_id)
                .map(update)
                .is_some();
            let archived = self
                .archived_order_mut(ev.pos.market(), ev.key.order_id)
                .map(update)
                .is_some();
            if kept || archived {
                return Ok(true);
            }
        }
        self.ledger.apply_order_event(ev)?;
        if let Some(d) = self.dirty() {
            d.on_track(&ev.pos);
        }
        Ok(true)
    }

    fn archived_order_mut(&mut self, market: Market, order_id: u64) -> Option<&mut OrderPnL> {
        self.archive
            .get_mut(&market)?
            .values_mut()
            .rev()
            .find_map(|orders| orders.iter_mut().find(|o| o.key.order_id == order_id))
    }

    /// Record a processed report; an FX fill raises its account's FX report sequence mark.
    pub(crate) fn apply_report(&mut self, rec: &ReportRec) {
        self.dedup.insert(rec.day, rec.dedup_key);
        self.last_reply_seq = Some(self.last_reply_seq.map_or(rec.reply_seq, |s| s.max(rec.reply_seq)));
        if let Some(account) = rec.fx_fill.filter(|_| rec.reply_seq > 0) {
            let mark = self.fx_fill_seq.entry(account).or_insert(rec.reply_seq);
            *mark = (*mark).max(rec.reply_seq);
        }
    }

    /// The highest reply_seq of an FX fill booked for `account`. Only FX fills count: the risk
    /// engine compares report sequences of one reply line, and A-share reports travel on
    /// another.
    pub fn fx_fill_seq(&self, account: &FullAccount) -> Option<u64> {
        self.fx_fill_seq.get(account).copied()
    }

    /// Replace the manual marks.
    pub(crate) fn apply_marks(&mut self, rec: &MarkOverrideRec) -> Result<(), String> {
        let manual = mark_map(rec.marks.clone())?;
        self.set_manual_marks(manual);
        Ok(())
    }

    /// Install a set of manual marks; every symbol whose manual mark appeared, changed, or went
    /// away is marked for the export, so the stored figures follow the new marks.
    fn set_manual_marks(&mut self, manual: BTreeMap<SymbolKey, MarkEntry>) {
        let mut moved: BTreeSet<SymbolKey> = self.marks.manual().keys().cloned().collect();
        moved.extend(manual.keys().cloned());
        self.marks.set_manual(manual);
        if let Some(d) = self.dirty() {
            for sym in &moved {
                d.on_mark(sym);
            }
        }
    }

    /// Book imported opening lots; the opening price of each symbol becomes its mark source
    /// until the first close.
    pub(crate) fn apply_seed(&mut self, rec: &SeedRec) -> Result<usize, String> {
        let mut booked = 0;
        let mut px_by_sym: BTreeMap<SymbolKey, (kunlun_common::position::Amount, i64)> = BTreeMap::new();
        for s in &rec.lots {
            let sym = SymbolKey::new(s.market, &s.symbol);
            let key = kunlun_common::position::PositionKey::new(s.account, sym.clone(), s.class);
            let lot = Lot::from(s.lot.clone());
            let (gross, qty) = (lot.gross(), lot.qty);
            match self.ledger.seed_lot(&key, s.ccy, lot) {
                Ok(()) => {
                    booked += 1;
                    let e = px_by_sym.entry(sym).or_default();
                    e.0 += gross;
                    e.1 = e.1.saturating_add(qty);
                }
                Err(e) => warn!("position.opening: lot.rejected err=\"{e}\""),
            }
        }
        let ts = self.now_us();
        for (sym, (gross, qty)) in px_by_sym {
            if self.marks.prev_close(&sym).is_some() {
                continue;
            }
            let scale = self
                .settings
                .price_scale(&sym)
                .saturating_add(super::calc::AVG_EXTRA_PLACES);
            if let Some(px) = gross.per_qty_trunc(qty, scale) {
                self.marks.set_seed(&sym, px, ts);
            }
        }
        self.seeded.insert(rec.file_hash.clone());
        self.poll.rebuild_open(&self.ledger);
        if let Some(d) = self.dirty() {
            d.on_everything();
        }
        Ok(booked)
    }

    /// Re-apply one WAL record during recovery.
    pub(crate) fn replay(&mut self, rec: &WalRecord) -> Result<(), String> {
        match rec {
            WalRecord::Report(r) => {
                self.apply_report(r);
                Ok(())
            }
            WalRecord::Fill(f) => {
                let fill = Fill::try_from(f.fill.clone())?;
                let applied = self.apply_fill(&fill).map_err(|e| e.to_string())?;
                let rev = self.fill_rev(&fill, &applied);
                let effect = match &applied {
                    Applied::Fill(e) => Some(EffectDto::from(&**e)),
                    Applied::Recomputed(r) => {
                        self.recalc_expected.extend(recalc_records(&fill, r));
                        Some(EffectDto::from(&r.effect))
                    }
                    Applied::Duplicate => None,
                };
                match effect {
                    Some(e) if e != f.effect || rev != f.fifo_rev => {
                        Err(format!("fill {} replays with a different FIFO effect", fill.exec_id))
                    }
                    _ => Ok(()),
                }
            }
            WalRecord::Recalc(r) => {
                let same = |x: &RecalcRec| {
                    (x.account, x.market, &x.symbol, x.class, x.day, x.fifo_rev, x.part)
                        == (r.account, r.market, &r.symbol, r.class, r.day, r.fifo_rev, r.part)
                };
                self.recalc_expected.retain(|x| !same(x));
                Ok(())
            }
            WalRecord::Adjustment(a) => self.apply_adjustment(a),
            WalRecord::ReconcileProgress(p) => {
                self.reconcile_progress = p.files.clone();
                Ok(())
            }
            WalRecord::OrderMeta(m) => {
                let ev = OrderEvent::try_from(m.event.clone())?;
                self.apply_order_event(&ev).map(|_| ()).map_err(|e| e.to_string())
            }
            WalRecord::Rollover(r) => self.apply_rollover(r).map(|_| ()).map_err(|e| e.to_string()),
            WalRecord::MarkOverride(m) => self.apply_marks(m),
            WalRecord::Seed(s) => self.apply_seed(s).map(|_| ()),
            WalRecord::ExportCursor(c) => {
                self.export_cursor = c.clone();
                Ok(())
            }
            WalRecord::Transfer(t) => self.apply_transfer(t),
            WalRecord::Target(t) => self.targets.apply(t),
            WalRecord::DrawdownBackfill(b) => self.apply_drawdown_backfill(b).map(|_| ()),
            WalRecord::DrawdownRebase(r) => self.apply_drawdown_rebase(r).map(|_| ()),
        }
    }

    /// Apply a drawdown backfill record: the ledger takes the record's closes, the drawdown its
    /// tracks carry into the oldest kept day, and the node windows before that day's close, through
    /// the kept days to the current day ([`Ledger::apply_drawdown_backfill`]); every track of the
    /// market, with its account, fund, and total, is due for the export.
    pub(crate) fn apply_drawdown_backfill(&mut self, rec: &DrawdownBackfillRec) -> Result<BackfillApplied, String> {
        let (closes, tracks, nodes) = rec.inputs()?;
        let out = self
            .ledger
            .apply_drawdown_backfill(rec.market, rec.from_day, &closes, &tracks, &nodes);
        if let Some(x) = self.export.as_mut() {
            x.dirty.on_market(&self.ledger, rec.market);
        }
        Ok(out)
    }

    // ========== Live path ==========

    /// Book one decoded report: a K14 copy, or a report read back from reply's FIX log.
    pub fn ingest(&mut self, report: Report) -> IngestOutcome {
        let from_log = report.source == FillSource::FixLog;
        if !from_log {
            PositionMetrics::inc(&self.metrics.reports_received);
            if report.fix_account != report.account {
                PositionMetrics::inc(&self.metrics.account_mismatch);
                warn!(
                    "position.engine: account.mismatch header={} fix={} seq={}",
                    report.account, report.fix_account, report.reply_seq
                );
            }
            if self.reply_seq_gap(&report) {
                PositionMetrics::inc(&self.metrics.reply_seq_gap);
                debug!(
                    "position.engine: reply.seq.gap last={:?} got={}",
                    self.last_reply_seq, report.reply_seq
                );
            }
        }
        if self.dedup.contains(report.day, report.dedup_key) {
            PositionMetrics::inc(if from_log {
                &self.metrics.reconcile_duplicates
            } else {
                &self.metrics.reports_duplicate
            });
            debug!(
                "position.engine: duplicate seq={} day={} possdup={} source={}",
                report.reply_seq,
                report.day,
                report.poss_dup,
                report.source.as_str()
            );
            return IngestOutcome::Duplicate;
        }
        let outcome = match &report.msg {
            ReportMsg::Fill(f) => self.ingest_fill(f, &report),
            ReportMsg::Order(ev) => self.ingest_order_event(ev),
            ReportMsg::None => IngestOutcome::Recorded,
        };
        let fx_fill = match (&report.msg, &outcome) {
            (ReportMsg::Fill(f), IngestOutcome::Filled | IngestOutcome::Recomputed)
                if f.key.market() == Market::Fx && report.reply_seq > 0 =>
            {
                Some(f.key.account)
            }
            _ => None,
        };
        let rec = ReportRec {
            day: report.day,
            dedup_key: report.dedup_key,
            reply_seq: report.reply_seq,
            source: report.source.as_str().to_string(),
            fx_fill,
        };
        self.apply_report(&rec);
        self.append(&WalRecord::Report(rec));
        PositionMetrics::inc(&self.metrics.reports_applied);
        if from_log {
            PositionMetrics::inc(&self.metrics.reconcile_recovered);
        }
        outcome
    }

    /// Whether a K14 report's reply_seq skips numbers after the highest one booked.
    fn reply_seq_gap(&self, report: &Report) -> bool {
        self.last_reply_seq
            .is_some_and(|last| report.reply_seq > last.saturating_add(1))
    }

    /// Whether a K14 fill's Tag 14 is not the order's known cumulative quantity plus Tag 32.
    fn cum_gap(&self, f: &FillReport) -> bool {
        let known = self.ledger.order(&f.order_key()).map_or(0, |o| o.cum_qty);
        f.cum_qty != known.saturating_add(f.qty.unsigned_abs())
    }

    /// Why a new K14 report should wait for a pass over reply's FIX log, when it should: its
    /// reply_seq skips numbers, or it is a fill of the market's current day whose cumulative
    /// quantity does not follow its order's.
    fn gap_cause(&self, report: &Report) -> Option<&'static str> {
        let link = self.reconcile.as_ref()?;
        if report.source == FillSource::FixLog || self.dedup.contains(report.day, report.dedup_key) {
            return None;
        }
        if link.settings.on_reply_seq_gap && self.reply_seq_gap(report) {
            return Some("reply_seq");
        }
        if let ReportMsg::Fill(f) = &report.msg {
            let current = self.ledger.day(f.key.market());
            if link.settings.on_cum_gap
                && current.is_none_or(|d| d == f.trading_day)
                && !self.ledger.has_exec(&f.exec_id)
                && self.cum_gap(f)
            {
                return Some("cum_qty");
            }
        }
        None
    }

    /// Bring `market` to `day` before booking an input of that day; returns the market's day
    /// afterwards.
    fn reach_day(&mut self, market: Market, day: u32) -> u32 {
        match self.ledger.day(market) {
            Some(cur) if cur >= day => cur,
            _ => {
                self.rollover(market, day, "input");
                self.ledger.day(market).unwrap_or(day)
            }
        }
    }

    fn ingest_fill(&mut self, f: &FillReport, report: &Report) -> IngestOutcome {
        let market = f.key.market();
        let current = self.reach_day(market, f.trading_day);
        let late = f.trading_day < current;
        if late {
            PositionMetrics::inc(&self.metrics.late_fills);
        } else if report.source != FillSource::FixLog && self.cum_gap(f) {
            PositionMetrics::inc(&self.metrics.cum_qty_gap);
            debug!(
                "position.engine: cum.gap oid={} last={} cum={}",
                f.order_id, f.qty, f.cum_qty
            );
        }
        let fill = decode::to_fill(f, &self.charges as &dyn ChargeModel, report.source);
        match self.apply_fill(&fill) {
            Ok(applied @ (Applied::Fill(_) | Applied::Recomputed(_))) => {
                let fifo_rev = self.fill_rev(&fill, &applied);
                let (effect, recalcs) = match &applied {
                    Applied::Recomputed(r) => (EffectDto::from(&r.effect), recalc_records(&fill, r)),
                    Applied::Fill(e) => (EffectDto::from(&**e), Vec::new()),
                    Applied::Duplicate => (EffectDto::default(), Vec::new()),
                };
                let realized = effect.realized;
                self.append(&WalRecord::Fill(Box::new(FillRec {
                    fill: FillDto::from(&fill),
                    effect,
                    fifo_rev,
                })));
                for rec in recalcs {
                    self.append(&WalRecord::Recalc(Box::new(rec)));
                }
                if let Applied::Recomputed(r) = &applied {
                    if r.is_late() {
                        let days: Vec<u32> = r.days.iter().filter(|d| !d.current).map(|d| d.day).collect();
                        self.revise_targets(&TargetKey::new(fill.key.account, market, &fill.key.sym.symbol), &days);
                    }
                }
                self.wake_export();
                PositionMetrics::inc(&self.metrics.fills_applied);
                debug!(
                    "position.engine: fill exec={} acct={} sym={} side={:?} qty={} px={} fee={} tax={} realized={realized} rev={fifo_rev}",
                    fill.exec_id,
                    fill.key.account,
                    fill.key.sym,
                    fill.side,
                    fill.qty,
                    fill.px,
                    fill.ch.fee,
                    fill.ch.tax
                );
                match applied {
                    Applied::Recomputed(r) => {
                        if r.is_late() {
                            PositionMetrics::inc(&self.metrics.late_fills_recomputed);
                        } else {
                            PositionMetrics::inc(&self.metrics.fills_out_of_order);
                        }
                        info!(
                            "position.engine: recomputed exec={} key={} days={:?} cause={}",
                            fill.exec_id,
                            fill.key,
                            r.days.iter().map(|d| (d.day, d.fifo_rev)).collect::<Vec<_>>(),
                            if r.is_late() { "late_fill" } else { "out_of_order" }
                        );
                        IngestOutcome::Recomputed
                    }
                    _ => IngestOutcome::Filled,
                }
            }
            Ok(Applied::Duplicate) => {
                PositionMetrics::inc(&self.metrics.fills_duplicate);
                IngestOutcome::Recorded
            }
            Err(LedgerError::PastDay { current, .. }) => self.late_fill_expired(f, current, report),
            Err(e) => {
                PositionMetrics::inc(&self.metrics.fills_rejected);
                let detail = e.to_string();
                self.dead_letter("fill_rejected", detail.clone(), Some(report));
                IngestOutcome::Rejected(detail)
            }
        }
    }

    /// A fill of a day whose books are no longer kept: dead-lettered.
    fn late_fill_expired(&mut self, f: &FillReport, current: u32, report: &Report) -> IngestOutcome {
        PositionMetrics::inc(&self.metrics.late_fills_expired);
        let back = day::days_between(f.trading_day, current).unwrap_or(i64::MAX);
        let detail = format!(
            "ExecID {} of {} trading day {} arrived when the market was on {current}; days kept for late fills: {} (this one is {back} back)",
            f.exec_id,
            f.key.market(),
            f.trading_day,
            self.settings.keep_fill_days
        );
        self.dead_letter("late_fill_expired", detail, Some(report));
        IngestOutcome::Late
    }

    fn ingest_order_event(&mut self, ev: &OrderEvent) -> IngestOutcome {
        let market = ev.pos.market();
        let current = self.reach_day(market, ev.key.trading_day);
        let in_archive = self.archive.get(&market).is_some_and(|d| {
            d.values()
                .any(|os| os.iter().any(|o| o.key.order_id == ev.key.order_id))
        }) || self.ledger.kept_days(market).iter().any(|d| {
            self.ledger
                .kept_day(market, *d)
                .is_some_and(|h| h.orders.values().any(|o| o.key.order_id == ev.key.order_id))
        });
        if ev.key.trading_day < current && !in_archive && self.ledger.order(&ev.key).is_none() {
            PositionMetrics::inc(&self.metrics.late_order_events);
            debug!(
                "position.engine: late.order.event oid={} day={} current={current}",
                ev.key.order_id, ev.key.trading_day
            );
            return IngestOutcome::Recorded;
        }
        match self.apply_order_event(ev) {
            Ok(_) => {
                self.append(&WalRecord::OrderMeta(OrderMetaRec {
                    event: OrderEventDto::from(ev),
                }));
                PositionMetrics::inc(&self.metrics.order_events);
                IngestOutcome::OrderEvent
            }
            Err(e) => {
                warn!(
                    "position.engine: order.event.refused oid={} err=\"{e}\"",
                    ev.key.order_id
                );
                IngestOutcome::Recorded
            }
        }
    }

    /// Load the manual-mark file when it changed since the last load and book the new set.
    pub fn reload_manual_marks(&mut self) {
        let Some((path, loaded)) = self.manual_file.clone() else {
            return;
        };
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime == loaded && loaded.is_some() {
            return;
        }
        let marks = match mtime {
            None => BTreeMap::new(),
            Some(_) => match crate::opening::load_manual_marks(&path, self.now_us()) {
                Ok(m) => m,
                Err(e) => {
                    warn!("position.marks: manual.invalid path=\"{}\" err=\"{e}\"", path.display());
                    self.manual_file = Some((path, mtime));
                    return;
                }
            },
        };
        self.manual_file = Some((path.clone(), mtime));
        if !same_prices(&marks, self.marks.manual()) {
            let rec = MarkOverrideRec {
                marks: mark_entries(&marks),
            };
            self.set_manual_marks(marks);
            self.append(&WalRecord::MarkOverride(rec));
            info!(
                "position.marks: manual.loaded path=\"{}\" n={}",
                path.display(),
                self.marks.manual().len()
            );
        }
    }

    /// Verify the rollup and the invariants against the current marks; mismatches are counted
    /// and logged.
    pub fn verify(&self) -> bool {
        let report = self.ledger.verify(&self.mark_view());
        PositionMetrics::add(&self.metrics.rollup_mismatch, report.rollup.len() as u64);
        PositionMetrics::add(&self.metrics.invariant_violations, report.violations.len() as u64);
        for m in &report.rollup {
            error!(
                "position.verify: rollup.mismatch level={:?} fund={:?} sym={} {:?} != {:?}",
                m.level, m.fund, m.sym, m.incremental, m.recomputed
            );
        }
        for v in &report.violations {
            error!("position.verify: invariant.violation {v}");
        }
        report.is_clean()
    }

    // ========== Trading targets ==========

    /// The clients' trading targets.
    pub fn targets(&self) -> &TargetBook {
        &self.targets
    }

    /// Target day (`YYYYMMDD`) of a change of `market` made now: the target-day rule on the
    /// target calendar, never before the market's trading day ([`TargetCalendar::effective_day`]).
    pub fn target_day(&self, market: Market) -> u32 {
        self.settings
            .target_calendar
            .effective_day(self.now(), &self.settings.params(market), self.ledger.day(market))
    }

    /// Whether `day` (`YYYYMMDD`) is a trading day of `market`: a trading weekday of the market's
    /// parameters that the trading calendar of the target day does not list as a holiday; `None`
    /// for a key that is not a date. The `session` of the total, fund, and account rows.
    pub fn session_of(&self, market: Market, day: u32) -> Option<bool> {
        self.settings
            .target_calendar
            .is_trading_day(&self.settings.params(market), day)
    }

    /// Apply a client's target change ([`crate::targets`]) and answer it: one `QueryResponse` with
    /// the key's row (status 0, or 5013 with the current row), or without a body (4004, 5014,
    /// 6000). An applied change is written to the WAL and synced to disk before it is answered.
    /// A record that cannot be written is not applied (6000); when the sync fails the change
    /// stands in memory and in the WAL and is answered with 6000, and the same change sent again
    /// is a replay answered once the WAL is on disk.
    pub fn apply_target(&mut self, req: &PositionTarget) -> QueryResponse {
        let set = &req.set;
        let request_id = set.request_id;
        if !self.settings.targets.enabled {
            return error_answer(request_id, RejectCode::UnsupportedMessage.as_u16());
        }
        let sym = SymbolKey::new(set.market, &set.symbol);
        let ccy = self
            .ledger
            .ccy_of(&sym)
            .or_else(|| self.ccy_for(set.market, &set.symbol))
            .unwrap_or(Ccy::CNY);
        let change = Change {
            session_id: req.session_id,
            set,
            day: self.target_day(set.market),
            market_day: self.ledger.day(set.market).unwrap_or(0),
            ccy,
            dp: self.ledger.dp(ccy),
            ts_us: self.now_us(),
        };
        let key = TargetKey::of(set);
        let unavailable = || error_answer(request_id, RejectCode::ServiceNotReady.as_u16());
        match self.targets.decide(&change, &self.settings.targets) {
            Decision::Rejected(why) => {
                PositionMetrics::inc(&self.metrics.target_rejects);
                warn!(
                    "position.targets: rejected account={} market={} symbol={} sid={} request_id={request_id} rsn=\"{why}\"",
                    set.full_account,
                    set.market.as_str(),
                    set.symbol,
                    req.session_id
                );
                error_answer(request_id, RejectCode::TargetRejected.as_u16())
            }
            Decision::Conflict => {
                PositionMetrics::inc(&self.metrics.target_conflicts);
                let row = self.target_row_of(&key);
                info!(
                    "position.targets: conflict account={} symbol={} sid={} base_rev={} rev={}",
                    set.full_account, set.symbol, req.session_id, set.base_rev, row.rev
                );
                target_answer(request_id, RejectCode::TargetConflict.as_u16(), row)
            }
            Decision::Replay | Decision::ClearNoop => {
                PositionMetrics::inc(&self.metrics.target_replays);
                debug!(
                    "position.targets: replay account={} symbol={} action={} base_rev={}",
                    set.full_account,
                    set.symbol,
                    set.action.as_str(),
                    set.base_rev
                );
                if let Err(e) = self.wal.sync() {
                    error!(
                        "position.targets: sync.failed account={} symbol={} {e}",
                        set.full_account, set.symbol
                    );
                    return unavailable();
                }
                target_answer(request_id, 0, self.target_row_of(&key))
            }
            Decision::Apply(rec) => {
                if self.try_append(&WalRecord::Target(rec.clone())).is_err() {
                    error!(
                        "position.targets: wal.failed account={} symbol={} hint=\"the change is not applied\"",
                        set.full_account, set.symbol
                    );
                    return unavailable();
                }
                self.wake_export();
                if let Err(e) = self.targets.apply(&rec) {
                    error!(
                        "position.targets: apply.failed account={} symbol={} err=\"{e}\"",
                        set.full_account, set.symbol
                    );
                }
                self.target_gauge();
                if let Err(e) = self.wal.sync() {
                    error!(
                        "position.targets: sync.failed account={} symbol={} rev={} {e} hint=\"the change stands; sent again it is answered once the WAL is on disk\"",
                        set.full_account,
                        set.symbol,
                        rec.rev
                    );
                    return unavailable();
                }
                PositionMetrics::inc(&self.metrics.target_writes);
                info!(
                    "position.targets: {} account={} symbol={} rev={} day={} side={} amount={} sid={} request_id={request_id}",
                    rec.action.as_str(),
                    set.full_account,
                    set.symbol,
                    rec.rev,
                    rec.day,
                    rec.side.map_or("-", side_str::text),
                    rec.amount.map_or_else(|| "-".to_string(), |a| a.to_string()),
                    req.session_id
                );
                target_answer(request_id, 0, self.target_row_of(&key))
            }
        }
    }

    /// Rows of query kind 8 for `account`: one per symbol the account has a position track in
    /// (any trade class, flat ones included) or an active target for, in market and symbol order.
    pub fn target_rows(&self, account: &FullAccount) -> Vec<TargetSnapshot> {
        let mut rows: BTreeMap<TargetKey, (Option<Ccy>, DayLegs)> = BTreeMap::new();
        for p in self.ledger.positions_of(account) {
            rows.insert(
                TargetKey::new(*account, p.sym.market, &p.sym.symbol),
                (Some(p.ccy), self.position_legs(p)),
            );
        }
        for (k, s) in self.targets.keys_of(account) {
            if s.active_on(self.ledger.day(k.market).unwrap_or(0)).is_some() {
                rows.entry(k.clone()).or_insert((None, DayLegs::default()));
            }
        }
        rows.into_iter()
            .map(|(k, (ccy, legs))| self.target_row(&k, ccy, legs))
            .collect()
    }

    /// The row of `key` as query kind 8 shows it.
    pub fn target_row_of(&self, key: &TargetKey) -> TargetSnapshot {
        let sym = SymbolKey::new(key.market, &key.symbol);
        let pos = self.ledger.positions_of(&key.account).find(|p| p.sym == sym);
        self.target_row(
            key,
            pos.map(|p| p.ccy),
            pos.map_or_else(DayLegs::default, |p| self.position_legs(p)),
        )
    }

    /// Buy and sell totals of a symbol position on its market's trading day, every trade class
    /// added up.
    fn position_legs(&self, p: &SymbolPosition) -> DayLegs {
        self.ledger
            .day(p.sym.market)
            .map_or_else(DayLegs::default, |day| day_legs(p, day))
    }

    /// Buy and sell totals of the symbol of `key` on trading day `day`, every trade class added
    /// up: from the current books when `day` is the market's trading day, from the books kept for
    /// `day` otherwise, and 0 when neither holds that day.
    pub fn target_legs(&self, key: &TargetKey, day: u32) -> TargetLegs {
        let sym = SymbolKey::new(key.market, &key.symbol);
        let legs = if self.ledger.day(key.market) == Some(day) {
            self.ledger
                .positions_of(&key.account)
                .find(|p| p.sym == sym)
                .map(|p| day_legs(p, day))
        } else {
            self.ledger
                .kept_day(key.market, day)
                .and_then(|h| h.positions.get(&(key.account, sym)))
                .map(|p| day_legs(p, day))
        };
        let legs = legs.unwrap_or_default();
        TargetLegs {
            day,
            buy_qty: legs.buy_qty,
            buy_amt: legs.buy_amt,
            sell_qty: legs.sell_qty,
            sell_amt: legs.sell_amt,
        }
    }

    /// The active targets of `market` that end when it moves to `to_day` (their day is before
    /// it), each with the totals of its day; taken before the books roll.
    pub(crate) fn expiring_targets(&self, market: Market, to_day: u32) -> Vec<(TargetKey, TargetLegs)> {
        self.targets
            .expired_before(market, to_day)
            .into_iter()
            .filter_map(|k| {
                let day = self.targets.get(&k)?.active.as_ref()?.day;
                let legs = self.target_legs(&k, day);
                Some((k, legs))
            })
            .collect()
    }

    /// End the targets of `expiring` as `market` moves to `to_day` (after its `Rollover` record):
    /// one `expire` record each, written to the WAL and applied to the target book. A record that
    /// cannot be written leaves its target active (of an earlier day, so no longer in force); the
    /// next rollover or restart ends it. Returns how many ended.
    pub(crate) fn expire_targets(
        &mut self,
        market: Market,
        to_day: u32,
        expiring: Vec<(TargetKey, TargetLegs)>,
    ) -> u64 {
        let ts_us = self.now_us();
        let mut days = BTreeSet::new();
        let mut n = 0;
        for (key, legs) in expiring {
            let Some((rev, active)) = self
                .targets
                .get(&key)
                .and_then(|s| s.active.clone().map(|a| (s.rev, a)))
            else {
                continue;
            };
            let rec = TargetRec {
                account: key.account,
                market: key.market,
                symbol: key.symbol.clone(),
                ccy: active.ccy,
                day: active.day,
                action: TargetChange::Expire,
                side: None,
                amount: None,
                prev_side: Some(active.side),
                prev_amount: Some(active.amount),
                rev: rev.saturating_add(1),
                revision: 0,
                base_rev: rev,
                source: TargetSource::Rollover,
                session_id: 0,
                request_id: 0,
                note: String::new(),
                ts_us,
                legs: Some(legs),
            };
            if !self.write_target(&rec) {
                continue;
            }
            debug!(
                "position.targets: expire account={} symbol={} rev={} day={} buy={}/{} sell={}/{}",
                key.account, key.symbol, rec.rev, rec.day, legs.buy_qty, legs.buy_amt, legs.sell_qty, legs.sell_amt
            );
            days.insert(rec.day);
            n += 1;
        }
        if n > 0 {
            PositionMetrics::add(&self.metrics.target_expires, n);
            self.target_gauge();
            info!(
                "position.targets: expired market={} count={n} days={days:?} to={to_day}",
                market.as_str()
            );
        }
        n
    }

    /// After a late fill rebuilt the kept days `days` of the symbol of `key`: when the target of
    /// `key` that expired last ended on one of them and the totals of that day are no longer the
    /// ones last recorded, a `revise` record with the new totals (the version of the expiry, the
    /// next revision). Returns whether one was written.
    pub(crate) fn revise_targets(&mut self, key: &TargetKey, days: &[u32]) -> bool {
        let Some(le) = self.targets.get(key).and_then(|s| s.last_expire) else {
            return false;
        };
        if !days.contains(&le.day) || self.ledger.kept_day(key.market, le.day).is_none() {
            return false;
        }
        let legs = self.target_legs(key, le.day);
        if le.legs == Some(legs) {
            return false;
        }
        let rec = TargetRec {
            account: key.account,
            market: key.market,
            symbol: key.symbol.clone(),
            ccy: le
                .ccy
                .or_else(|| self.ccy_for(key.market, &key.symbol))
                .unwrap_or(Ccy::CNY),
            day: le.day,
            action: TargetChange::Revise,
            side: None,
            amount: None,
            prev_side: le.side,
            prev_amount: le.amount,
            rev: le.rev,
            revision: le.revision.saturating_add(1),
            base_rev: le.rev.saturating_sub(1),
            source: TargetSource::Rollover,
            session_id: 0,
            request_id: 0,
            note: String::new(),
            ts_us: self.now_us(),
            legs: Some(legs),
        };
        if !self.write_target(&rec) {
            return false;
        }
        PositionMetrics::inc(&self.metrics.target_revisions);
        info!(
            "position.targets: revised account={} symbol={} rev={} revision={} day={} buy={}/{} sell={}/{}",
            key.account,
            key.symbol,
            rec.rev,
            rec.revision,
            rec.day,
            legs.buy_qty,
            legs.buy_amt,
            legs.sell_qty,
            legs.sell_amt
        );
        true
    }

    /// Write a target record the engine makes itself (an expiry or a revision) to the WAL and
    /// apply it; a record that cannot be written is not applied. Returns whether it was applied.
    fn write_target(&mut self, rec: &TargetRec) -> bool {
        if self.try_append(&WalRecord::Target(Box::new(rec.clone()))).is_err() {
            error!(
                "position.targets: wal.failed account={} symbol={} action={} rev={} hint=\"written again at the next rollover, late fill or restart\"",
                rec.account,
                rec.symbol,
                rec.action.as_str(),
                rec.rev
            );
            return false;
        }
        self.wake_export();
        if let Err(e) = self.targets.apply(rec) {
            error!(
                "position.targets: apply.failed account={} symbol={} action={} err=\"{e}\"",
                rec.account,
                rec.symbol,
                rec.action.as_str()
            );
            return false;
        }
        true
    }

    /// After recovery: write the target records a crash left out. An active target of a day
    /// before its market's trading day lost its `expire` after the `Rollover` record: it ends now,
    /// with the totals of the kept books of its day (0 when they are not kept). A key whose
    /// expired day was rebuilt by a late fill but whose totals were not revised gets its `revise`.
    /// Returns the records written.
    pub(crate) fn restore_targets(&mut self) -> u64 {
        let mut n = 0;
        for market in Market::ALL {
            let Some(day) = self.ledger.day(market) else {
                continue;
            };
            let expiring = self.expiring_targets(market, day);
            if !expiring.is_empty() {
                n += self.expire_targets(market, day, expiring);
            }
        }
        let revisable: Vec<(TargetKey, u32)> = self
            .targets
            .iter()
            .filter_map(|(k, s)| s.last_expire.map(|le| (k.clone(), le.day)))
            .filter(|(k, day)| self.ledger.kept_day(k.market, *day).is_some())
            .collect();
        for (key, day) in revisable {
            n += u64::from(self.revise_targets(&key, &[day]));
        }
        n
    }

    /// The row of `key` with the symbol's currency (when the account has a position in it) and
    /// day totals: the active target, or without one the latest change. While the target's day
    /// has not begun, the totals and their day are 0.
    fn target_row(&self, key: &TargetKey, ccy: Option<Ccy>, legs: DayLegs) -> TargetSnapshot {
        let market_day = self.ledger.day(key.market).unwrap_or(0);
        let state = self.targets.get(key);
        let active = state.and_then(|s| s.active_on(market_day));
        let ccy = ccy
            .or(active.map(|a| a.ccy))
            .or_else(|| self.ccy_for(key.market, &key.symbol))
            .unwrap_or(Ccy::CNY);
        let (legs_day, legs) = if active.is_some_and(|a| a.day > market_day) {
            (0, DayLegs::default())
        } else {
            (market_day, legs)
        };
        let row = TargetSnapshot {
            market: key.market,
            symbol: key.symbol.clone(),
            ccy,
            trading_day: market_day,
            side: None,
            amount: Amount::ZERO,
            rev: state.map_or(0, |s| s.rev),
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::None,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day,
            day_buy_qty: legs.buy_qty,
            day_buy_amt: legs.buy_amt,
            day_sell_qty: legs.sell_qty,
            day_sell_amt: legs.sell_amt,
            note: String::new(),
        };
        match (active, state.and_then(|s| s.last.as_ref())) {
            (Some(a), _) => TargetSnapshot {
                trading_day: a.day,
                side: Some(a.side),
                amount: a.amount,
                set_us: a.set_us,
                set_session_id: a.session_id,
                source: a.source,
                prev_side: a.prev_side,
                prev_amount: a.prev_amount.unwrap_or(Amount::ZERO),
                note: a.note.clone(),
                ..row
            },
            (None, Some(last)) => TargetSnapshot {
                set_us: last.ts_us,
                set_session_id: last.session_id,
                source: last.source,
                prev_side: last.prev_side,
                prev_amount: last.prev_amount.unwrap_or(Amount::ZERO),
                ..row
            },
            (None, None) => row,
        }
    }

    fn target_gauge(&self) {
        PositionMetrics::set(&self.metrics.targets_active, self.targets.active_total() as u64);
    }

    // ========== Reconciliation with reply's FIX log ==========

    /// Attach the reconciliation: from now on gaps hold reports for a pass, and passes block
    /// rollovers on the clock while they run.
    pub fn attach_reconcile(&mut self, link: ReconcileLink) {
        self.reconcile = Some(link);
    }

    /// How far reply's FIX log files were read.
    pub fn reconcile_progress(&self) -> &[FileProgress] {
        &self.reconcile_progress
    }

    /// Whether a pass over the FIX log is running.
    pub fn reconcile_running(&self) -> bool {
        self.reconcile.as_ref().is_some_and(|r| r.running.is_some())
    }

    /// Record how far the FIX log files were read (WAL record 0x08 when it moved).
    fn record_progress(&mut self, progress: Vec<FileProgress>) {
        if progress != self.reconcile_progress {
            self.reconcile_progress = progress.clone();
            self.append(&WalRecord::ReconcileProgress(ReconcileProgressRec { files: progress }));
        }
    }

    /// One pass over reply's FIX log inside this call: every complete line after `reader`'s
    /// offsets is booked in order (used at startup, before K14 binds).
    pub fn reconcile_now(&mut self, reader: &mut FixLogReader, ctx: &DecodeCtx) -> PassStats {
        let started_us = self.now_us();
        let mut stats = PassStats {
            started_us,
            ..PassStats::default()
        };
        let today = self.now().date_naive();
        reader.prune(today);
        let dates = reader.dates(today);
        loop {
            match reader.next_chunk(&dates, CHUNK_BYTES) {
                Ok(Some((_, lines))) => {
                    let reports =
                        decode_lines(&lines, ctx, &self.dead_letter, &self.metrics, self.now_us(), &mut stats);
                    for r in reports {
                        self.ingest(r);
                    }
                    self.record_progress(reader.progress());
                }
                Ok(None) => break,
                Err(e) => {
                    PositionMetrics::inc(&self.metrics.reconcile_failures);
                    warn!(
                        "position.reconcile: read.failed dir=\"{}\" err=\"{e}\"",
                        reader.dir().display()
                    );
                    stats.failed = Some(e.to_string());
                    break;
                }
            }
        }
        self.record_progress(reader.progress());
        stats.pending_bytes = reader.pending_bytes(&dates);
        stats.finished_us = self.now_us();
        PositionMetrics::inc(&self.metrics.reconcile_passes);
        PositionMetrics::set(&self.metrics.reconcile_pending_bytes, stats.pending_bytes);
        stats
    }

    /// Take one message of the reconciliation lane; returns (the highest request a finished pass
    /// answered, whether a report with the dedup key `held` was read).
    fn on_reconcile(&mut self, msg: ReconcileMsg, held: Option<(u32, u64)>) -> (Option<u64>, bool) {
        match msg {
            ReconcileMsg::Started { covers, started_us } => {
                if let Some(link) = self.reconcile.as_mut() {
                    link.running = Some((covers, started_us));
                }
                PositionMetrics::set(&self.metrics.reconcile_running, 1);
                (None, false)
            }
            ReconcileMsg::Batch { reports, progress } => {
                let mut seen = false;
                for r in reports {
                    seen |= held == Some((r.day, r.dedup_key));
                    self.ingest(r);
                }
                self.record_progress(progress);
                (None, seen)
            }
            ReconcileMsg::Finished(stats) => {
                let covers = stats.covers;
                PositionMetrics::inc(&self.metrics.reconcile_passes);
                PositionMetrics::set(&self.metrics.reconcile_running, 0);
                PositionMetrics::set(&self.metrics.reconcile_pending_bytes, stats.pending_bytes);
                if stats.reports > 0 || stats.unrecoverable > 0 || stats.rejected > 0 {
                    info!(
                        "position.reconcile: pass covers={covers} lines={} reports={} unrecoverable={} rejected={} ms={}",
                        stats.lines,
                        stats.reports,
                        stats.unrecoverable,
                        stats.rejected,
                        (stats.finished_us - stats.started_us) / 1_000
                    );
                }
                if let Some(link) = self.reconcile.as_mut() {
                    link.running = None;
                    link.passes += 1;
                    link.last = Some(stats);
                }
                (Some(covers), false)
            }
        }
    }

    /// Reconciliation state for `/admin/reconcile`.
    pub fn reconcile_status(&self) -> Value {
        let link = self.reconcile.as_ref();
        json!({
            "enabled": link.is_some(),
            "dir": link.map(|l| l.settings.dir.display().to_string()),
            "interval_ms": link.map(|l| l.settings.interval.as_millis() as u64),
            "window_days": link.map(|l| l.settings.window_days),
            "running": link.and_then(|l| l.running).map(|(covers, started_us)| json!({ "covers": covers, "started_us": started_us })),
            "requested": link.map(ReconcileLink::requested),
            "passes": link.map(|l| l.passes),
            "last": link.and_then(|l| l.last.clone()),
            "held": self.holding.map(|(seq, since_us)| json!({ "reply_seq": seq, "since_us": since_us })),
            "progress": self.reconcile_progress,
            "kept_days": Market::ALL.iter()
                .map(|m| (m.as_str().to_string(), json!(self.ledger.kept_days(*m)
                    .iter()
                    .map(|d| json!({ "day": d, "revision": self.eod_days.get(&(*m, *d)).map(|s| s.revision) }))
                    .collect::<Vec<_>>())))
                .collect::<serde_json::Map<String, Value>>(),
        })
    }

    // ========== Quotes ==========

    /// The poll list as it is published.
    pub fn poll_list(&self) -> &Arc<PollList> {
        self.poll.current()
    }

    /// Receiver of every poll list published from now on, for the poller.
    pub fn subscribe_poll_list(&self) -> tokio::sync::watch::Receiver<Arc<PollList>> {
        self.poll.subscribe()
    }

    /// Whether the last answer reported `sym` unknown.
    pub fn quote_unknown(&self, sym: &SymbolKey) -> bool {
        self.poll.is_unknown(sym)
    }

    /// Attach the running quote poller (shown by the administration interface).
    pub fn attach_quotes(&mut self, link: QuoteLink) {
        self.quotes = Some(link);
    }

    /// Quote state for the administration interface: the source, its polling statistics, and
    /// the subscription at the quote service when the source is one.
    pub fn quote_status(&self) -> Value {
        let link = self.quotes.as_ref();
        json!({
            "enabled": link.is_some(),
            "source": link.map_or("none", |l| l.source),
            "poll_interval_ms": link.and_then(|l| l.poll_interval_ms),
            "stale_ms": self.marks.quote_stale_ms(),
            "poller": link.map(|l| l.stats.snapshot()),
            "subscription": link.and_then(|l| l.subscription.as_ref()).map(|s| s.status()),
        })
    }

    /// Load the watchlist file when it changed.
    pub fn reload_watchlist(&mut self) {
        match self.poll.reload_watchlist() {
            WatchlistReload::Unchanged => {}
            WatchlistReload::Loaded(n) => {
                let path = self
                    .poll
                    .settings()
                    .watchlist
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                info!(
                    "position.quote: watchlist.loaded path=\"{path}\" n={n} list={}",
                    self.poll.current().len()
                );
            }
            WatchlistReload::Invalid(e) => {
                warn!("position.quote: watchlist.invalid err=\"{e}\" hint=\"the previous watchlist stays\"")
            }
        }
    }

    fn quote_gauges(&self) {
        PositionMetrics::set(&self.metrics.quote_poll_symbols, self.poll.current().len() as u64);
        PositionMetrics::set(&self.metrics.quote_fresh_symbols, self.quote_fresh.len() as u64);
    }

    /// Mark the holders of `moved` for the export (symbols nobody holds have no node to send).
    fn mark_quote_moves(&mut self, moved: &BTreeSet<SymbolKey>) {
        if moved.is_empty() {
            return;
        }
        PositionMetrics::add(&self.metrics.quote_marks_moved, moved.len() as u64);
        let held: Vec<SymbolKey> = moved
            .iter()
            .filter(|s| self.ledger.ccy_of(s).is_some())
            .cloned()
            .collect();
        if let Some(d) = self.dirty() {
            for s in &held {
                d.on_mark(s);
            }
        }
    }

    /// Apply quotes: the mark price of each snapshot becomes its symbol's quote, fresh until the
    /// deadline the snapshot carries (a snapshot without a live price clears it), its previous
    /// close is kept for a symbol of the market's current trading day, and its official close
    /// becomes the close candidate of its trading day; the update's bars go to the price ranges
    /// ([`Engine::apply_bars`]). Returns the symbols whose mark or previous close moved.
    pub fn apply_quotes(&mut self, update: QuoteUpdate) -> BTreeSet<SymbolKey> {
        if !update.bars.is_empty() {
            self.apply_bars(&update.bars);
        }
        let now = self.now_us();
        let mut moved = BTreeSet::new();
        for q in &update.quotes {
            let Some(sym) = q.symbol().key() else {
                continue;
            };
            let before = (
                self.marks.mark(&sym, now).map(|m| (m.price, m.kind)),
                self.marks.prev_close(&sym),
            );
            match mark_price_of(q, self.settings.price_scale(&sym)) {
                Some((price, MarkKind::Quote)) => {
                    self.marks.set_quote(
                        &sym,
                        QuoteEntry {
                            price,
                            ts_us: q.ts_us,
                            received_us: now,
                            status: q.status,
                            fresh_until_us: q.fresh_until_us,
                        },
                    );
                }
                _ => {
                    self.marks.clear_quote(&sym);
                }
            }
            if let Some(px) = q.prev_close_price() {
                if self.ledger.day(sym.market).is_none_or(|d| d == q.trading_day) {
                    self.marks.set_quote_prev_close(&sym, px, q.ts_us);
                }
            }
            if let Some(px) = q.close_price() {
                self.marks.set_quote_close(&sym, q.trading_day, px, q.ts_us);
                if self.ledger.day(sym.market).is_some_and(|d| q.trading_day < d) {
                    self.remark(&sym, q.trading_day, px);
                }
            }
            if let (Some(px), Some(today)) = (q.prev_close_price(), self.ledger.day(sym.market)) {
                let last = self.ledger.kept_days(sym.market).into_iter().rfind(|d| *d < today);
                if let Some(prev) = last.filter(|d| q.trading_day == today && day::days_between(*d, today) == Some(1)) {
                    self.remark(&sym, prev, px);
                }
            }
            self.poll.set_unknown(&sym, false);
            if self.marks.has_fresh_quote(&sym, now) {
                self.quote_fresh.insert(sym.clone());
            } else {
                self.quote_fresh.remove(&sym);
            }
            let after = (
                self.marks.mark(&sym, now).map(|m| (m.price, m.kind)),
                self.marks.prev_close(&sym),
            );
            if before != after {
                moved.insert(sym);
            }
        }
        for s in &update.unknown {
            if let Some(sym) = s.key() {
                self.poll.set_unknown(&sym, true);
            }
        }
        self.mark_quote_moves(&moved);
        self.quote_gauges();
        if !moved.is_empty() {
            debug!(
                "position.quote: applied quotes={} unknown={} moved={}",
                update.quotes.len(),
                update.unknown.len(),
                moved.len()
            );
        }
        moved
    }

    /// Apply bars of the symbols' trading days: each bar of the current trading day of its market
    /// (or of a later day) becomes part of its symbol's price range of that day
    /// ([`MarkBoard::on_bar`], the latest version of a bar replacing the earlier one); a bar of a
    /// day the market already rolled, or that is not a price range, changes nothing. The holders
    /// of every symbol whose range of the current day moved are marked for the export (their
    /// drawdown rows fold the range in). Returns those symbols.
    pub fn apply_bars(&mut self, bars: &[DayBar]) -> BTreeSet<SymbolKey> {
        let mut moved = BTreeSet::new();
        for b in bars {
            let current = self.ledger.day(b.sym.market);
            if current.is_some_and(|d| b.trading_day < d) {
                continue;
            }
            if self.marks.on_bar(&b.sym, b.trading_day, b.end_us, b.high, b.low)
                && current.is_none_or(|d| d == b.trading_day)
            {
                moved.insert(b.sym.clone());
            }
        }
        let held: Vec<SymbolKey> = moved
            .iter()
            .filter(|s| self.ledger.ccy_of(s).is_some())
            .cloned()
            .collect();
        if let Some(d) = self.dirty() {
            for s in &held {
                d.on_mark(s);
            }
        }
        moved
    }

    /// Price ranges of the current trading day of every market so far ([`MarkBoard::day_ranges`]):
    /// the adverse points that live reads fold into the drawdown.
    pub fn today_ranges(&self) -> Extremes {
        Market::ALL
            .iter()
            .filter_map(|m| self.ledger.day(*m).map(|d| self.marks.day_ranges(*m, d)))
            .flatten()
            .collect()
    }

    /// Periodic quote check: reload the watchlist file when it changed, let flat symbols leave
    /// the poll list after the linger time, and mark the holders of quotes that turned stale (or
    /// fresh) since the last check.
    pub fn quote_tick(&mut self) {
        let now = self.now_us();
        self.reload_watchlist();
        self.poll.expire(now);
        let fresh = self.marks.fresh_quotes(now);
        let changed: BTreeSet<SymbolKey> = fresh.symmetric_difference(&self.quote_fresh).cloned().collect();
        let turned_stale = self.quote_fresh.difference(&fresh).count();
        if turned_stale > 0 {
            PositionMetrics::add(&self.metrics.quote_stale, turned_stale as u64);
            info!("position.quote: stale n={turned_stale} fresh={} hint=\"these marks fall back to the last trade or the previous close\"", fresh.len());
        }
        self.quote_fresh = fresh;
        self.mark_quote_moves(&changed);
        self.quote_gauges();
    }

    // ========== Export to kunlun-data ==========

    /// Attach the engine's end of the export; every node is sent once at the first flush.
    pub fn attach_export(&mut self, mut link: ExportLink) {
        link.dirty.on_everything();
        self.export = Some(link);
    }

    /// What kunlun-data has acknowledged, as last written to the WAL.
    pub fn export_cursor(&self) -> &ExportCursorRec {
        &self.export_cursor
    }

    /// Tell the exporter that a record it reads from the WAL (a fill, a target change, the
    /// matches of a recall at a cost basis) was appended.
    pub(crate) fn wake_export(&self) {
        if let Some(x) = &self.export {
            x.shared.fill_appended();
        }
    }

    /// The next version for exported figures: greater than every earlier one and at least the
    /// current time in microseconds.
    pub(crate) fn next_pnl_version(&mut self) -> u64 {
        let now = u64::try_from(self.now_us()).unwrap_or(0);
        self.pnl_version = self.pnl_version.saturating_add(1).max(now);
        self.pnl_version
    }

    /// Write the cursor kunlun-data acknowledged to the WAL when fills, target changes, or
    /// end-of-day exports were acknowledged since it was last written (cursor records alone never
    /// cause another one).
    /// When the fill cursor reached a later daily directory, the directories no longer needed go.
    fn persist_export_cursor(&mut self, link: &mut ExportLink) {
        let acked = link.shared.acked();
        let cursor = acked.cursor;
        if cursor == self.export_cursor {
            return;
        }
        let new_day = cursor.wal_floor() != self.export_cursor.wal_floor();
        if acked.fills == link.persisted_fills && !new_day && cursor.eod == self.export_cursor.eod {
            return;
        }
        link.persisted_fills = acked.fills;
        self.export_cursor = cursor.clone();
        self.append(&WalRecord::ExportCursor(cursor));
        PositionMetrics::inc(&self.metrics.export_cursor_written);
        if new_day {
            self.prune_wal_dirs();
        }
    }

    /// Remove the daily directories beyond `[position] keep_wal_days` that the fill export no
    /// longer needs.
    pub(crate) fn prune_wal_dirs(&self) {
        match store_fs::prune_day_dirs(
            &self.settings.data_dir,
            self.wal.day(),
            self.settings.keep_wal_days,
            self.export_floor(),
        ) {
            Ok(removed) if !removed.is_empty() => info!("position.wal: pruned days={removed:?}"),
            Ok(_) => {}
            Err(e) => warn!("position.wal: prune.failed err=\"{e}\""),
        }
    }

    /// Records of what is due: the nodes (every node of the current trading days when everything
    /// is due) with one new version, and the marks that changed since they were last sent (each
    /// stamped after the last one sent for its symbol).
    fn export_records(
        &mut self,
        due: &Due,
        sent: &mut BTreeMap<SymbolKey, (Price, MarkKind, i64)>,
        stamps: &mut BTreeMap<SymbolKey, i64>,
    ) -> (Vec<PnlRecord>, Vec<MarkRecord>) {
        let version = self.next_pnl_version();
        let now = self.now_us();
        let view = self.marks.view(now);
        let mark_of = |s: &SymbolKey| self.marks.mark(s, now);
        let scale_of = |s: &SymbolKey| self.settings.price_scale(s);
        let ranges = self.today_ranges();
        let session_of = |m: Market, d: u32| self.session_of(m, d);
        let ctx = ViewCtx {
            ledger: &self.ledger,
            marks: &view,
            mark_of: &mark_of,
            scale_of: &scale_of,
            funding: &self.funding,
            ranges: &ranges,
            at_close: false,
            session_of: &session_of,
            later_flows: &NO_LATER_FLOWS,
        };
        let pnl = if due.everything {
            PnlLevel::ALL
                .iter()
                .flat_map(|l| level_records(&ctx, *l, version))
                .collect()
        } else {
            node_records(&ctx, &due.nodes(&self.ledger), version)
        };
        let syms: BTreeSet<SymbolKey> = if due.everything {
            sent.clear();
            let mut s = self.marks.symbols();
            s.extend(self.ledger.books().map(|(k, _, _)| k.sym));
            s
        } else {
            due.marks.clone()
        };
        let mut marks = Vec::new();
        for sym in syms {
            let (Some(day), Some(mk)) = (self.ledger.day(sym.market), self.marks.mark(&sym, now)) else {
                continue;
            };
            let sig = (mk.price, mk.kind, mk.ts_us);
            if sent.get(&sym) == Some(&sig) {
                continue;
            }
            if let Some(mut rec) = mark_record(&ctx, &sym, day, self.marks.prev_close(&sym)) {
                if let Some(last) = stamps.get(&sym) {
                    rec.ts_us = rec.ts_us.max(last.saturating_add(1));
                }
                stamps.insert(sym.clone(), rec.ts_us);
                sent.insert(sym, sig);
                marks.push(rec);
            }
        }
        (pnl, marks)
    }

    /// Persist the acknowledged cursor, and hand the nodes and marks that are due to the
    /// exporter; when it is not taking them, the changes stay in the dirty set for the next tick.
    pub fn export_tick(&mut self) {
        let Some(mut link) = self.export.take() else {
            return;
        };
        self.persist_export_cursor(&mut link);
        if link.shared.take_resync() {
            link.dirty.on_everything();
        }
        let mut keep = true;
        if !link.dirty.is_empty() {
            match link.tx.try_reserve() {
                Ok(permit) => {
                    let due = link.dirty.due((link.monotonic)(), &link.settings.throttle);
                    if !due.is_empty() {
                        let mut stamps = std::mem::take(&mut self.mark_stamps);
                        let (pnl, marks) = self.export_records(&due, &mut link.sent_marks, &mut stamps);
                        self.mark_stamps = stamps;
                        if !pnl.is_empty() || !marks.is_empty() {
                            permit.send(ExportMsg::Pnl { pnl, marks });
                        }
                    }
                }
                Err(TrySendError::Full(())) => PositionMetrics::inc(&self.metrics.export_engine_deferred),
                Err(TrySendError::Closed(())) => {
                    warn!("position.engine: export.stopped hint=\"the exporter task ended; nothing more is sent to kunlun-data\"");
                    keep = false;
                }
            }
        }
        if keep {
            self.export = Some(link);
        }
    }

    /// Take a history sample of the configured levels and hand it to the exporter; when it is
    /// not taking it, the sample is dropped and counted.
    pub fn history_tick(&mut self) {
        let Some(levels) = self.export.as_ref().map(|x| x.settings.history_levels.clone()) else {
            return;
        };
        if levels.is_empty() || self.ledger.books().next().is_none() {
            return;
        }
        let version = self.next_pnl_version();
        let now = self.now_us();
        let view = self.marks.view(now);
        let mark_of = |s: &SymbolKey| self.marks.mark(s, now);
        let scale_of = |s: &SymbolKey| self.settings.price_scale(s);
        let ranges = self.today_ranges();
        let session_of = |m: Market, d: u32| self.session_of(m, d);
        let ctx = ViewCtx {
            ledger: &self.ledger,
            marks: &view,
            mark_of: &mark_of,
            scale_of: &scale_of,
            funding: &self.funding,
            ranges: &ranges,
            at_close: false,
            session_of: &session_of,
            later_flows: &NO_LATER_FLOWS,
        };
        let rows: Vec<HistoryRecord> = levels
            .iter()
            .flat_map(|l| level_records(&ctx, *l, version))
            .map(|pnl| HistoryRecord { as_of_us: now, pnl })
            .collect();
        let Some(link) = self.export.as_ref() else {
            return;
        };
        match link.tx.try_send(ExportMsg::History(rows)) {
            Ok(()) => {}
            Err(TrySendError::Full(ExportMsg::History(rows))) => {
                PositionMetrics::add(&self.metrics.export_history_dropped, rows.len() as u64)
            }
            Err(_) => {}
        }
    }

    /// Export state for `/admin/export`.
    pub fn export_status(&self) -> Value {
        let link = self.export.as_ref();
        json!({
            "enabled": self.settings.export_enabled,
            "running": link.is_some(),
            "pnl_version": self.pnl_version,
            "cursor": self.export_cursor,
            "acknowledged": link.map(|x| x.shared.acked().cursor),
            "dirty": link.map(|x| x.dirty.len()),
            "full_resend_pending": link.is_some_and(|x| x.dirty.everything_pending()),
            "wal_days": store_fs::day_dirs(&self.settings.data_dir),
        })
    }

    /// Release a held report: book it now.
    fn release(&mut self, held: Held) {
        self.holding = None;
        let outcome = self.ingest(*held.report);
        let _ = held.reply.send(outcome);
    }

    /// Run until a shutdown message or until both lanes close.
    pub async fn run(mut self, inbox: EngineInbox, timers: EngineTimers) {
        let EngineInbox {
            mut intake,
            reconcile: mut recon,
            mut quotes,
            mut control,
        } = inbox;
        let start = tokio::time::Instant::now();
        let mut day_tick = tokio::time::interval_at(start + timers.day_check, timers.day_check);
        let mut snap_tick = tokio::time::interval_at(start + timers.snapshot, timers.snapshot);
        let verify_every = timers.verify.unwrap_or(Duration::from_secs(3600));
        let mut verify_tick = tokio::time::interval_at(start + verify_every, verify_every);
        let mut marks_tick = tokio::time::interval_at(start + timers.marks_reload, timers.marks_reload);
        let mut quote_tick = tokio::time::interval_at(start + timers.quote, timers.quote);
        let export_every = self.export.as_ref().map(|x| x.settings.tick);
        let history_every = self.export.as_ref().and_then(|x| x.settings.history_every);
        let idle = Duration::from_secs(3600);
        let mut export_tick = tokio::time::interval_at(start + Duration::from_millis(10), export_every.unwrap_or(idle));
        let mut history_tick =
            tokio::time::interval_at(start + history_every.unwrap_or(idle), history_every.unwrap_or(idle));
        for t in [
            &mut day_tick,
            &mut snap_tick,
            &mut verify_tick,
            &mut marks_tick,
            &mut export_tick,
            &mut history_tick,
            &mut quote_tick,
        ] {
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        }
        info!(
            "position.engine: start wal.day={} {}",
            self.wal.day(),
            self.day_summary()
        );
        let mut intake_open = true;
        let mut recon_open = true;
        let mut quotes_open = true;
        let mut held: Option<Held> = None;
        let far = tokio::time::Instant::now() + Duration::from_secs(86_400 * 365);
        loop {
            let held_until = held.as_ref().map_or(far, |h| h.deadline);
            tokio::select! {
                biased;
                m = intake.recv(), if intake_open && held.is_none() => match m {
                    Some(EngineMsg::Ingest { report, reply }) => {
                        let cause = self.gap_cause(&report);
                        match (cause, self.reconcile.as_mut()) {
                            (Some(cause), Some(link)) => {
                                let request = link.request();
                                let deadline = tokio::time::Instant::now() + link.settings.gap_wait;
                                PositionMetrics::inc(if cause == "reply_seq" { &self.metrics.reconcile_gap_triggers } else { &self.metrics.reconcile_cum_triggers });
                                debug!("position.engine: held cause={cause} seq={} request={request}", report.reply_seq);
                                self.holding = Some((report.reply_seq, self.now_us()));
                                held = Some(Held { report, reply, request, deadline });
                            }
                            _ => {
                                let outcome = self.ingest(*report);
                                let _ = reply.send(outcome);
                            }
                        }
                    }
                    None => intake_open = false,
                },
                m = recon.recv(), if recon_open => match m {
                    Some(msg) => {
                        let key = held.as_ref().map(|h| (h.report.day, h.report.dedup_key));
                        let (finished, seen) = self.on_reconcile(msg, key);
                        if seen || finished.is_some_and(|c| held.as_ref().is_some_and(|h| c >= h.request)) {
                            if let Some(h) = held.take() {
                                self.release(h);
                            }
                        }
                    }
                    None => {
                        recon_open = false;
                        if let Some(link) = self.reconcile.as_mut() {
                            link.running = None;
                        }
                        if let Some(h) = held.take() {
                            self.release(h);
                        }
                    }
                },
                _ = tokio::time::sleep_until(held_until), if held.is_some() => {
                    if let Some(h) = held.take() {
                        PositionMetrics::inc(&self.metrics.reconcile_gap_timeouts);
                        warn!("position.engine: held.timeout seq={} hint=\"booked without its pass; reports still missing are rebuilt in ExecID order when they arrive\"", h.report.reply_seq);
                        self.release(h);
                    }
                }
                _ = day_tick.tick() => self.check_days(),
                u = quotes.recv(), if quotes_open => match u {
                    Some(u) => {
                        self.apply_quotes(u);
                    }
                    None => quotes_open = false,
                },
                m = control.recv() => match m {
                    Some(ControlMsg::Read { f, reply }) => {
                        let _ = reply.send(f(&self));
                    }
                    Some(ControlMsg::Run(f)) => f(&self),
                    Some(ControlMsg::Funding { push, reply }) => {
                        let _ = reply.send(self.apply_funding(&push));
                    }
                    Some(ControlMsg::Target { req, reply }) => {
                        let _ = reply.send(self.apply_target(&req));
                    }
                    Some(ControlMsg::Shutdown { reply }) => {
                        if let Some(h) = held.take() {
                            self.release(h);
                        }
                        self.stop();
                        let _ = reply.send(());
                        return;
                    }
                    None => {
                        if let Some(h) = held.take() {
                            self.release(h);
                        }
                        self.stop();
                        return;
                    }
                },
                _ = snap_tick.tick() => {
                    self.write_snapshot("interval");
                }
                _ = verify_tick.tick(), if timers.verify.is_some() => {
                    self.verify();
                }
                _ = marks_tick.tick() => self.reload_manual_marks(),
                _ = export_tick.tick(), if export_every.is_some() => self.export_tick(),
                _ = history_tick.tick(), if history_every.is_some() => self.history_tick(),
                _ = quote_tick.tick() => self.quote_tick(),
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut link) = self.export.take() {
            self.persist_export_cursor(&mut link);
            self.export = Some(link);
        }
        self.write_snapshot_as("shutdown", true);
        self.wal.close();
        info!(
            "position.engine: stop wal.day={} {}",
            self.wal.day(),
            self.day_summary()
        );
    }

    /// `fx.day=… cna.day=…` for logs.
    pub fn day_summary(&self) -> String {
        Market::ALL
            .iter()
            .map(|m| {
                format!(
                    "{}.day={}",
                    m.as_str(),
                    self.ledger.day(*m).map_or_else(|| "-".to_string(), |d| d.to_string())
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Book the opening lots of `path` unless that content was imported before; returns the
    /// lots booked.
    pub fn import_opening(&mut self, path: &Path) -> Result<usize, String> {
        let (hash, lots) = crate::opening::load_opening(path, &self.settings)?;
        if self.seeded.contains(&hash) {
            info!(
                "position.opening: already.imported path=\"{}\" hash={hash}",
                path.display()
            );
            return Ok(0);
        }
        let rec = SeedRec {
            file_hash: hash,
            file: path.display().to_string(),
            lots,
        };
        let n = self.apply_seed(&rec)?;
        self.append(&WalRecord::Seed(rec));
        info!("position.opening: imported path=\"{}\" lots={n}", path.display());
        Ok(n)
    }

    /// Watch `path` for manual marks (loaded now and whenever its modification time changes).
    pub fn watch_manual_marks(&mut self, path: PathBuf) {
        self.manual_file = Some((path, None));
        self.reload_manual_marks();
    }

    /// Backfill the drawdown of every market that has a kept day without closes (kept by a state
    /// written before closes were kept) from its end-of-day exports ([`super::backfill`]): the
    /// newest revision of every export before the market's oldest kept day, and the summary of
    /// every kept day without closes. The inputs are applied to the ledger
    /// ([`Ledger::apply_drawdown_backfill`]), the market's tracks are marked for the export, and
    /// the inputs are written to the WAL as a `DrawdownBackfill` record, which a replay applies
    /// the same way. A market without such a day is skipped; one whose files cannot be read or
    /// parsed is left as it is, with a warning. Every kept day backfilled has its closes
    /// afterwards, so the backfill runs once. Returns the number of markets backfilled.
    pub fn backfill_drawdown(&mut self) -> usize {
        let mut done = 0;
        for market in Market::ALL {
            let missing = self.ledger.days_without_closes(market);
            if missing.is_empty() {
                info!(
                    "position.drawdown: backfill.skipped market={} rsn=\"no kept day without closes\"",
                    market.as_str()
                );
                continue;
            }
            let (rec, eod_days) = match self.backfill_record(market, &missing) {
                Ok(x) => x,
                Err(e) => {
                    warn!(
                        "position.drawdown: backfill.failed market={} kept_days={missing:?} err=\"{}\" hint=\"the drawdown of the market starts at its next close\"",
                        market.as_str(),
                        e.replace('"', "'")
                    );
                    continue;
                }
            };
            match self.apply_drawdown_backfill(&rec) {
                Ok(out) => {
                    let (from_day, tracks, nodes) = (rec.from_day, rec.tracks.len(), rec.nodes.len());
                    self.append(&WalRecord::DrawdownBackfill(Box::new(rec)));
                    info!(
                        "position.drawdown: backfill market={} from_day={from_day} eod_days={eod_days} tracks={tracks} nodes={nodes} kept_days={}",
                        market.as_str(),
                        out.closes
                    );
                    done += 1;
                }
                Err(e) => warn!(
                    "position.drawdown: backfill.failed market={} err=\"{}\"",
                    market.as_str(),
                    e.replace('"', "'")
                ),
            }
        }
        done
    }

    /// The backfill record of `market`, whose kept days `missing` have no closes, and the number
    /// of end-of-day exports read before its oldest kept day.
    fn backfill_record(&self, market: Market, missing: &[u32]) -> Result<(DrawdownBackfillRec, usize), String> {
        let from_day = self.ledger.kept_days(market).first().copied().ok_or("no kept day")?;
        let dir = &self.settings.data_dir;
        let mut days = Vec::new();
        for d in eod::days(dir, market).into_iter().filter(|d| *d < from_day) {
            if let Some(x) = eod::read_day(dir, market, d)? {
                days.push(
                    EodPoints::parse(market, d, &x.rows)
                        .map_err(|e| format!("end of day {d} revision {}: {e}", x.revision))?,
                );
            }
        }
        let mut closes = BTreeMap::new();
        for d in missing {
            let (revision, summary) =
                eod::read_summary(dir, market, *d)?.ok_or_else(|| format!("kept day {d} has no end-of-day summary"))?;
            closes.insert(
                *d,
                backfill::summary_closes(market, &summary)
                    .map_err(|e| format!("summary of {d} revision {revision}: {e}"))?,
            );
        }
        let carried = backfill::carry(market, &days);
        Ok((
            DrawdownBackfillRec::new(market, from_day, &closes, &carried.tracks, &carried.nodes),
            days.len(),
        ))
    }
}

/// The recalculation records of a rebuilt track: per rebuilt day, the matches of the day's lots
/// taken out at a basis (closing order 0) and of every fill except `fill` (whose own record
/// carries them), in parts of at most [`RECALC_MATCHES_PER_RECORD`].
pub fn recalc_records(fill: &Fill, r: &Recomputed) -> Vec<RecalcRec> {
    let cause = if r.is_late() { "late_fill" } else { "out_of_order" };
    let mut out = Vec::new();
    for d in &r.days {
        let basis = d.basis_closes.iter().flat_map(|c| {
            c.matches().into_iter().map(|m| RecalcMatchDto {
                close_exec_id: c.close_id.to_string(),
                close_order_id: 0,
                matched: MatchDto::from(&m),
            })
        });
        let fills = d
            .fills
            .iter()
            .filter(|(f, _)| f.exec_id != fill.exec_id)
            .flat_map(|(f, e)| {
                e.matches.iter().map(move |m| RecalcMatchDto {
                    close_exec_id: f.exec_id.to_string(),
                    close_order_id: f.order_id,
                    matched: MatchDto::from(m),
                })
            });
        let matches: Vec<RecalcMatchDto> = basis.chain(fills).collect();
        let parts: Vec<Vec<RecalcMatchDto>> = if matches.is_empty() {
            vec![Vec::new()]
        } else {
            matches
                .chunks(RECALC_MATCHES_PER_RECORD)
                .map(<[RecalcMatchDto]>::to_vec)
                .collect()
        };
        let n = parts.len() as u32;
        for (i, m) in parts.into_iter().enumerate() {
            out.push(RecalcRec {
                account: fill.key.account,
                market: fill.key.market(),
                symbol: fill.key.sym.symbol.to_string(),
                class: fill.key.class,
                day: d.day,
                fifo_rev: d.fifo_rev,
                cause: cause.to_string(),
                exec_id: fill.exec_id.to_string(),
                part: i as u32 + 1,
                parts: n,
                matches: m,
            });
        }
    }
    out
}

/// Buy and sell totals of `p` on trading day `day`, every trade class added up.
fn day_legs(p: &SymbolPosition, day: u32) -> DayLegs {
    let mut legs = DayLegs::default();
    for b in p.classes.values().filter(|b| b.day == day) {
        legs.buy_qty = legs.buy_qty.saturating_add(b.legs.buy_qty);
        legs.buy_amt += b.legs.buy_amt;
        legs.sell_qty = legs.sell_qty.saturating_add(b.legs.sell_qty);
        legs.sell_amt += b.legs.sell_amt;
    }
    legs
}

/// A one-part answer with `status` and one target row.
fn target_answer(request_id: u32, status: u16, row: TargetSnapshot) -> QueryResponse {
    QueryResponse {
        request_id,
        is_last: true,
        status,
        body: QueryBody::Targets(vec![row]),
    }
}

fn same_prices(a: &BTreeMap<SymbolKey, MarkEntry>, b: &BTreeMap<SymbolKey, MarkEntry>) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, ea), (kb, eb))| ka == kb && ea.price == eb.price)
}

/// A price as JSON text, or `null`.
pub fn price_json(p: Option<Price>) -> Value {
    p.map_or(Value::Null, |p| Value::String(p.to_string()))
}
