//! kunlun-position: position and PnL service.
//!
//! kunlun-position books every execution report into positions and computes their PnL at five
//! levels: the whole book > fund > account > symbol (account × instrument × trade class) >
//! order. Cost follows FIFO lots that carry their opening fee and tax; realized PnL is net of the
//! fee and tax of both the opening and the closing fills; unrealized PnL is measured against that
//! cost without anticipating closing charges. Fees and taxes are computed for every fill from
//! per-market rules, rounded up to the currency's minor unit, and kept as two separate columns
//! at every level. Every level is reported per (market, currency); nothing is converted.
//!
//! ```text
//! reply ─K14 [0x06][Ver=11] (127.0.0.1:9120)─► intake worker: allow-list, decode
//!   ─► engine actor (single task, owns all state):
//!        (49,56,34) dedup ─► fee and tax ─► Ledger ─► ClassBook ─► FIFO lots
//!                                                ├► order rows (carry row + orders of the day)
//!                                                └► fund / total rollup (additive deltas)
//!        ─► WAL record ─► K14 commit
//!   figures of any level = f(additive quantities, mark, previous close), computed when read
//! marks: manual file → fresh quote → last trade → previous close
//! quotes: poll list (held, traded today, watchlist, instruments) = the set subscribed at the quote
//!   service ─K18 [0x15] sync / add / remove─► quote service ─[0x16] pushed bars and notices─►
//!   engine: marks move (fresh until the deadline each quote carries), holders marked for export
//!   (alternatives: K18 [0x14][JSON] queries or a quotes file, polled every poll_interval_ms)
//! state: {data_dir}/{YYYYMMDD}/position.wal + position.snapshot; {data_dir}/eod/ exports
//! export: WAL fills, dirty nodes, history, end of day ─K17 [0x13][JSON]─► kunlun-data (9110)
//! bars: kunlun-data ─K23 [0x11] cna_bars pages─► today's price ranges of the poll list, and once
//!   the daily ranges of the end-of-day history (drawdown rebase); pushed bars of the subscription too
//! missed reports: reply's FIX log {fix_log_dir}/{UTC date}/reply-fix.log ─► reconciler
//!   (startup, every interval, gaps) ─► engine (same dedup and booking path as K14)
//! order: fills of a track are applied in ExecID order; one arriving out of order, or of a kept
//!   earlier day, rebuilds the track (new FIFO revision; late fills revise the end of day)
//! client queries: dispatch ─K15 [0x12][session][Query kind 5–9] (same listener)─► answered from the
//!   engine at query time ─► QueryResponse frames as reply bytes ─► dispatch ─► the client session
//! client targets: dispatch ─K15 [0x19][session][TargetSet] (same listener)─► engine control lane:
//!   version rules ─► WAL TargetRec, synced ─► one QueryResponse row as reply bytes ─► dispatch;
//!   the rollover ends the targets of earlier days (expire, with their day's totals), a late fill
//!   revises those totals (revise)
//! target day: kunlun-quote's trading calendar over K18 (the subscription's `calendar` feature, or
//!   0x14 calendar: true) ─► PositionCalendar, cached in {data_dir}/{cache_dir}; [targets]
//!   holidays_file for the years it does not cover
//! manager-app: kunlun-system ─K27 [0x17][JSON pnl|lots|cash within a fund scope] (same
//!   listener)─► answered from the engine at query time ─► PositionAdminAnswer JSON as reply bytes
//! admin HTTP (127.0.0.1:9121): /health /ready /metrics /admin/pnl /admin/positions /admin/lots
//!                              /admin/orders /admin/marks /admin/quote/watchlist /admin/eod /admin/export
//!                              /admin/reconcile /admin/funding /admin/targets
//! funding: kunlun-system's directory ─K26 [0x06] funding view─► engine: transfers in and out of
//!   the accounts' cash and lots, once per transaction ─► [0x07] answers (txn_results)
//! ```
//!
//! Modules:
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`app`] | Startup (recovery before the listener binds), shutdown, command line, and exit codes |
//! | [`config`] | `position.toml` structure and validation |
//! | [`intake`] | K14/K15/K27 listener, allow-list, Ver=11 decoding, queries handed to [`query::client`] and [`query::system`], target changes to [`targets::server`] |
//! | [`engine`] | Position engine: FIFO with charges, books and ledger, figures, rollup, charge model, marks, the actor, rollover |
//! | [`store`] | WAL, snapshot, end-of-day export, dead-letter file |
//! | [`export`] | K17: every record to kunlun-data for the database (fills from the WAL, the latest PnL of changed nodes, history, marks, end of day) |
//! | [`quote`] | K18: the poll list, the subscription at the quote service, the quote poller, and the quote sources (subscription, quote service queries, quotes file, none) |
//! | [`bars`] | K23: kunlun-data's 5-minute A-share bars for the daily price ranges of the drawdown (today's bars of the poll list, the history for the startup rebase) |
//! | [`reconcile`] | Reading back reply's FIX log: SOH rebuild, checksum, incremental reading, the reconciler task |
//! | [`opening`] | Opening-lot and manual-mark files |
//! | [`directory`], [`funding`] | K26: the `funding` view of kunlun-system's directory, the accounts' cash and the answered transfers |
//! | [`query`] | K15 client query answers, K27 answers to kunlun-system, administration HTTP interface and its JSON views |
//! | [`targets`] | The clients' trading targets: the target book and its version rules, the target day and its trading calendar, K15 target changes |
//! | [`metrics`] | Counters |

pub mod app;
pub mod bars;
pub mod config;
pub mod directory;
pub mod engine;
pub mod export;
pub mod funding;
pub mod intake;
pub mod metrics;
pub mod opening;
pub mod query;
pub mod quote;
pub mod reconcile;
pub mod store;
pub mod targets;

/// Role label (8 characters) used by this service on envelope handshakes and system connections.
pub const ROLE: &str = "position";

/// Service name used in logs and on system connections.
pub const SERVICE_NAME: &str = "kunlun-position";
