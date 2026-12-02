//! `position.toml` configuration.
//!
//! Every section has defaults; missing sections or fields fall back to them. Unknown fields are
//! rejected, so a typo cannot silently apply a default. Rates are decimal strings (`"0.001"`),
//! never TOML floats.
//!
//! ```toml
//! [position]
//! data_dir = "./data/position"           # {data_dir}/{YYYYMMDD}/ state, {data_dir}/eod/ exports
//! wal_day_market = "fx"
//! snapshot_interval_ms = 60000
//! verify_interval_ms = 60000
//! dedup_keep_days = 3
//! keep_fill_days = 2
//! keep_order_days = 1
//! keep_wal_days = 3
//! instruments = "../instruments.toml"    # price scales and enabled instruments; "" = none
//!
//! [intake]                                # K14 (reply copies), K15 (dispatch queries), K27 (kunlun-system queries)
//! bind = "127.0.0.1:9120"
//! allowed_peers = ["127.0.0.1"]
//!
//! [admin]
//! bind = "127.0.0.1:9121"
//!
//! [marks]
//! manual_file = "marks.toml"              # relative to this file; "" = no manual marks
//! manual_reload_ms = 5000
//! max_deviation_pct = 0                   # 0 = trade prices are never refused as marks
//!
//! [rollover]
//! day_check_interval_ms = 1000
//! grace_ms = 300000
//!
//! [reconcile]                             # reports missed on K14, read back from reply's FIX log
//! enabled = true
//! fix_log_dir = "./logs"                  # reply's [reply] logs_dir (or [fix_log] dir)
//! interval_ms = 60000
//! on_reply_seq_gap = true
//! on_cum_gap = true
//! gap_wait_ms = 2000                      # longest wait of a report held for its pass
//!
//! [opening]
//! file = ""                               # opening lots to import; "" = every account starts flat
//!
//! [targets]                               # the clients' trading targets (TargetSet 0x14 over K15, query kind 8)
//! enabled = false                         # off: both are answered with status 4004
//! max_amount = "10000000000"              # largest target amount, in currency units
//! max_per_account = 200                   # active targets of one account and target day
//! holidays_file = ""                      # A-share holidays of the target day for the years the trading
//!                                         # calendar does not cover; "" = trading weekdays only
//!
//! [calendar]                              # trading calendar of the target day
//! source = "file"                         # file ([targets] holidays_file alone) | quote (kunlun-quote's
//!                                         # calendar over [quote], K18)
//! cache_dir = "calendar"                  # quote: the last calendar received, relative to [position] data_dir
//!
//! [quote]                                 # K18: quotes of the symbols of the poll list
//! enabled = false                         # off: no quotes, the poll list is still kept
//! source = "subscribe"                    # subscribe (pushes of the quote service at addr) |
//!                                         # service (0x14 polling of the quote service) | file (quotes file)
//! addr = "127.0.0.1:9130"
//! subscriber = "position"                 # subscribe: name on the quote service's allowlist
//! resync_ms = 60000                       # subscribe: reconciling sync (and longest retry delay)
//! file = "quotes.toml"
//! watchlist_file = "quote_watchlist.toml" # symbols always on the list; "" = none
//! include_instruments = false             # also list every enabled instrument
//! poll_interval_ms = 3000                 # service / file polls; the engine's quote check (all sources)
//! max_symbols_per_request = 500
//! request_timeout_ms = 1000               # one request (subscribe: one control request)
//! stale_ms = 30000                        # a quote without a freshness deadline that was not refreshed
//!                                         # for this long no longer is the mark
//! poll_linger_ms = 0                      # flat symbols traded today stay this long; 0 = until the rollover
//!
//! [charges]
//! source = "config"                       # fees and taxes from the per-market rules below
//! basis = "per_fill"                      # computed for every fill
//! rounding = "ceil"                       # rounded up to the currency's minor unit
//!
//! [charges.markets.cna]
//! fee = { rate = "0.001", side = "both" }
//! tax = { rate = "0", side = "sell" }
//!
//! [charges.markets.fx]
//! fee = { rate = "0.001", side = "both" }
//! tax = { rate = "0", side = "both" }
//!
//! [charges.ccy_dp]                        # minor-unit decimal places; ISO 4217 when not listed
//! JPY = 0
//!
//! [currency_overrides]                    # symbol = currency; default CNY for A-shares, the quote currency for FX
//!
//! [data_export]                           # K17: every position record to kunlun-data for the database
//! enabled = true
//! addr = "127.0.0.1:9110"
//! max_send_bytes = 4194304
//! max_batch_rows = 5000
//! pnl_flush_ms = 1000                     # changes caused by fills
//! mark_refresh_ms = { total = 1000, fund = 1000, account = 1000, symbol = 5000, order = 60000 }
//! history_interval_ms = 60000
//! history_levels = ["total", "fund", "account", "symbol"]
//! history_buffer_max = 200000
//!
//! [bars]                                  # K23: kunlun-data's 5-minute bars, the daily price ranges of the drawdown
//! enabled = true
//! data_addr = ""                          # kunlun-data's listener; "" = [data_export] addr
//! request_timeout_ms = 5000               # one page (and the wait for the link before it)
//!
//! [markets.fx]                            # same parameters as account.toml (trading-day rules)
//! [markets.cna]
//!
//! [redundant_channel.overrides.position_intake]
//! ack_batch_size = 64
//!
//! [redundant_channel.overrides.position_data]  # K17 channel; always cumulative
//! slot_count = 1
//!
//! [redundant_channel.overrides.position_quote] # K18 channel; always cumulative
//! slot_count = 1
//!
//! [redundant_channel.overrides.position_bars]  # K23 channel; always cumulative
//! slot_count = 1
//! ```
//!
//! `[bars]` reads the A-share bars kunlun-data keeps (K23 `cna_bars`): the bars of the current
//! trading day of every A-share symbol on the poll list, at startup and when a symbol joins the
//! list, and once, at the first start that finds the drawdown windows measured at the closes only,
//! the bars of the whole end-of-day history ([`crate::bars`]). The bars kunlun-quote pushes over
//! the subscription count whatever `[bars]` says.
//!
//! `[quote] source` decides where quotes come from: `subscribe` keeps the poll list subscribed at
//! the quote service, which pushes every new bar (no timed polling; a quote stays fresh until the
//! deadline the service gives with it); `service` and `file` are polled every `poll_interval_ms`
//! and a quote without a deadline turns stale `stale_ms` after it was received.
//!
//! Relative paths: `[position] instruments`, `[marks] manual_file`, `[opening] file`,
//! `[targets] holidays_file`, and `[quote] file` and `watchlist_file` are relative to the
//! directory of this file; `[position] data_dir` and `[reconcile] fix_log_dir` are relative to the
//! process working directory, like reply's `logs_dir`; `[calendar] cache_dir` is relative to
//! `[position] data_dir`.
//!
//! `[targets] holidays_file`, when set, must exist and parse; it is read at startup
//! ([`PositionConfig::load_target_calendar`]), so a bad file stops startup like a bad instrument
//! file. With `[calendar] source = "quote"` the calendar follows kunlun-quote over the `[quote]`
//! connection (a subscription declares the `calendar` feature, `0x14` queries ask for it); without
//! that connection (`[quote] enabled = false` or `source = "file"`) the cached calendar and the
//! holiday file are used and `position.calendar: no.link` is logged at startup
//! ([`PositionConfig::calendar_link`]).
//!
//! `[charges] source = "report"` (charges taken from the execution report) is refused at load
//! time: the report dialect carries no charge fields, so every fill is charged from the rules.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::logging::LoggingConfig;
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::position::{Amount, Ccy, CcyDp, PnlLevel, Ratio, SymbolKey};
use kunlun_common::product::{StaticSymbolRepository, SymbolRepository};
use kunlun_common::quote::sub::MAX_SUBSCRIBER_CHARS;
use kunlun_common::quote::MAX_QUOTE_SYMBOLS;
use kunlun_common::redundant_channel::AckModel;
use kunlun_common::redundant_channel_config::{RedundantChannelTomlRoot, ResolvedRedundantChannelConfig};
use serde::Deserialize;

use crate::engine::book::LedgerSettings;
use crate::engine::charges::{ChargeRule, ConfigCharges, MarketCharges, Rounding, SideFilter};
use crate::reconcile::ReconcileSettings;
use crate::targets::calendar::{read_holiday_file, CalendarLinkKind, PositionCalendar};
use crate::targets::{TargetCalendar, DEFAULT_MAX_AMOUNT_UNITS, DEFAULT_MAX_PER_ACCOUNT};

/// Label of the K14 inbound channel in `[redundant_channel.overrides]`.
pub const LABEL_INTAKE: &str = "position_intake";
/// Label of the K17 channel to kunlun-data in `[redundant_channel.overrides]`.
pub const LABEL_DATA_EXPORT: &str = "position_data";
/// Label of the K18 channel to the quote service in `[redundant_channel.overrides]`.
pub const LABEL_QUOTE: &str = "position_quote";
/// Label of the K23 channel to kunlun-data in `[redundant_channel.overrides]`.
pub const LABEL_BARS: &str = "position_bars";

/// Smallest `[data_export] max_send_bytes`.
pub const MIN_SEND_BYTES: usize = 16 * 1024;

/// The whole `position.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PositionConfig {
    /// Service-level settings
    pub position: PositionSection,
    /// K14 listener
    pub intake: IntakeConfig,
    /// Administration HTTP interface
    pub admin: AdminConfig,
    /// Fee and tax rules
    pub charges: ChargesConfig,
    /// Mark prices
    pub marks: MarksConfig,
    /// Trading-day rollover
    pub rollover: RolloverConfig,
    /// Opening lots
    pub opening: OpeningConfig,
    /// The clients' trading targets
    pub targets: TargetsConfig,
    /// Trading calendar of the target day
    pub calendar: CalendarConfig,
    /// Records sent to kunlun-data for the database
    pub data_export: DataExportConfig,
    /// Bars read from kunlun-data for the daily price ranges
    pub bars: BarsConfig,
    /// Quote polling and the poll list
    pub quote: QuoteConfig,
    /// Recovery of missed reports from reply's FIX log
    pub reconcile: ReconcileConfig,
    /// The `funding` view of kunlun-system's directory (K26)
    pub directory: DirectoryConfig,
    /// Trade currency per symbol, where the default does not apply
    pub currency_overrides: BTreeMap<String, Ccy>,
    /// Per-market parameters (trading-day rules), keyed `fx` and `cna`
    pub markets: BTreeMap<String, MarketParams>,
    /// Logging
    pub logging: LoggingConfig,
    /// Shutdown flow
    pub shutdown: ShutdownConfig,
    /// Reliable channel parameters (defaults + per-label overrides)
    pub redundant_channel: RedundantChannelTomlRoot,
    /// Directory of the configuration file; relative file paths resolve against it
    #[serde(skip)]
    pub base_dir: PathBuf,
}

/// `[position]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PositionSection {
    /// Root directory for local files; created at startup
    pub data_dir: PathBuf,
    /// Market whose trading day names the daily state directory
    pub wal_day_market: Market,
    /// Interval (milliseconds) between snapshots; snapshots are also written at every rollover
    /// and at shutdown
    pub snapshot_interval_ms: u64,
    /// Interval (milliseconds) between rollup and invariant verifications; 0 verifies only at
    /// rollovers
    pub verify_interval_ms: u64,
    /// Trading days per market whose ExecIDs and report keys are kept for duplicate detection
    pub dedup_keep_days: usize,
    /// Calendar days back that the books of ended days are kept, so a late fill of such a day is
    /// applied to it and carried forward (with a new end-of-day revision); a fill of an older day
    /// is dead-lettered as `late_fill_expired`. Must be less than `dedup_keep_days`
    pub keep_fill_days: u32,
    /// Trading days of finished orders kept per market for `/admin/orders`
    pub keep_order_days: usize,
    /// Daily state directories kept, the current one included
    pub keep_wal_days: usize,
    /// Initial size (MiB) of a daily WAL file; it doubles when full
    pub wal_initial_mb: usize,
    /// Interval (milliseconds) between WAL flushes to disk
    pub wal_fsync_interval_ms: u64,
    /// Interval (milliseconds) at which counters are written to the log; 0 disables output
    pub metrics_interval_ms: u64,
    /// Instrument file (`[[instrument]]` entries): price scales of the instruments that set one,
    /// and the enabled instruments `[quote] include_instruments` polls; empty means none
    pub instruments: PathBuf,
}

impl Default for PositionSection {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data/position"),
            wal_day_market: Market::Fx,
            snapshot_interval_ms: 60_000,
            verify_interval_ms: 60_000,
            dedup_keep_days: 3,
            keep_fill_days: 2,
            keep_order_days: 1,
            keep_wal_days: 3,
            wal_initial_mb: 64,
            wal_fsync_interval_ms: 200,
            metrics_interval_ms: 10_000,
            instruments: PathBuf::new(),
        }
    }
}

/// `[intake]`: listener for reply's report copies (K14), dispatch's client position queries (K15)
/// and kunlun-system's PnL queries (K27).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IntakeConfig {
    /// Listener address; keep it on loopback
    pub bind: String,
    /// Source IPs allowed to send; an empty list allows every source
    pub allowed_peers: Vec<IpAddr>,
    /// Queue capacity (payloads) between the listener and the intake worker
    pub queue_capacity: usize,
}

impl Default for IntakeConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9120".to_string(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            queue_capacity: 65_536,
        }
    }
}

/// `[marks]`: mark prices.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarksConfig {
    /// Manual marks (`[[mark]]` entries), the highest priority; empty disables them
    pub manual_file: PathBuf,
    /// Interval (milliseconds) between checks of the manual file's modification time
    pub manual_reload_ms: u64,
    /// Largest distance, in whole percent of the previous close, between a trade price and the
    /// previous close for the trade to become the mark; 0 accepts every trade price
    pub max_deviation_pct: u32,
}

impl Default for MarksConfig {
    fn default() -> Self {
        Self {
            manual_file: PathBuf::from("marks.toml"),
            manual_reload_ms: 5_000,
            max_deviation_pct: 0,
        }
    }
}

/// `[rollover]`: trading-day rollover of each market.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RolloverConfig {
    /// Interval (milliseconds) between trading-day checks
    pub day_check_interval_ms: u64,
    /// Delay (milliseconds) after a market's day cutoff before it rolls over on the clock; a fill
    /// of the next day rolls the market over at once
    pub grace_ms: u64,
}

impl Default for RolloverConfig {
    fn default() -> Self {
        Self {
            day_check_interval_ms: 1_000,
            grace_ms: 300_000,
        }
    }
}

impl RolloverConfig {
    /// Grace period after the day cutoff.
    pub fn grace(&self) -> Duration {
        Duration::from_millis(self.grace_ms)
    }
}

/// `[reconcile]`: recovery of the reports position missed on K14 from reply's FIX log.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReconcileConfig {
    /// Whether the FIX log is read back; off, missed reports stay missed
    pub enabled: bool,
    /// reply's FIX log root (`{fix_log_dir}/{UTC YYYYMMDD}/reply-fix.log`): reply's
    /// `[reply] logs_dir`, or its `[fix_log] dir` when set
    pub fix_log_dir: PathBuf,
    /// Interval (milliseconds) between periodic passes
    pub interval_ms: u64,
    /// Whether a K14 report whose reply_seq skips numbers waits for a pass
    pub on_reply_seq_gap: bool,
    /// Whether a K14 fill whose Tag 14 is not its order's known cumulative quantity plus Tag 32
    /// waits for a pass
    pub on_cum_gap: bool,
    /// Longest wait (milliseconds) of a held report for its pass
    pub gap_wait_ms: u64,
}

impl Default for ReconcileConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            fix_log_dir: PathBuf::from("./logs"),
            interval_ms: 60_000,
            on_reply_seq_gap: true,
            on_cum_gap: true,
            gap_wait_ms: 2_000,
        }
    }
}

impl ReconcileConfig {
    fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.fix_log_dir.as_os_str().is_empty() {
            return Err("[reconcile] fix_log_dir must not be empty".into());
        }
        if self.interval_ms == 0 || self.gap_wait_ms == 0 {
            return Err("[reconcile] interval_ms and gap_wait_ms must be greater than zero".into());
        }
        Ok(())
    }

    /// Settings of the reconciliation; the FIX log is read back `keep_fill_days + 1` UTC dates
    /// (a trading day spans two UTC dates).
    pub fn settings(&self, keep_fill_days: u32) -> ReconcileSettings {
        ReconcileSettings {
            dir: self.fix_log_dir.clone(),
            interval: Duration::from_millis(self.interval_ms.max(1)),
            window_days: keep_fill_days.saturating_add(1),
            gap_wait: Duration::from_millis(self.gap_wait_ms.max(1)),
            on_reply_seq_gap: self.on_reply_seq_gap,
            on_cum_gap: self.on_cum_gap,
        }
    }
}

/// `[opening]`: opening lots imported once at startup.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpeningConfig {
    /// Opening-lot file (`[[lot]]` entries); empty means every account starts flat
    pub file: PathBuf,
}

/// Largest `[targets] max_per_account`.
pub const MAX_TARGETS_PER_ACCOUNT: u32 = 10_000;

/// `[targets]`: the clients' trading targets (client `TargetSet` `0x14` forwarded by dispatch
/// over K15, client query kind 8), kept in the WAL and the snapshot.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TargetsConfig {
    /// Whether targets are kept and answered; off, a `TargetSet` and a query of kind 8 are
    /// answered with status 4004 (query kind 9 is answered either way)
    pub enabled: bool,
    /// Largest target amount, in currency units (a decimal string)
    pub max_amount: Amount,
    /// Most active targets of one account on one target day
    pub max_per_account: u32,
    /// A-share holidays of the target day (one `YYYY-MM-DD` per line), relative to this file;
    /// empty means only the trading weekdays decide
    pub holidays_file: PathBuf,
}

impl Default for TargetsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_amount: Amount::from_units(DEFAULT_MAX_AMOUNT_UNITS),
            max_per_account: DEFAULT_MAX_PER_ACCOUNT,
            holidays_file: PathBuf::new(),
        }
    }
}

impl TargetsConfig {
    fn validate(&self) -> Result<(), String> {
        let limit = Amount::from_scaled(10_i128.pow(28), 0).unwrap_or(Amount::MAX);
        if !self.max_amount.is_positive() || self.max_amount >= limit {
            return Err("[targets] max_amount must be greater than 0 and less than 10^28".into());
        }
        if !(1..=MAX_TARGETS_PER_ACCOUNT).contains(&self.max_per_account) {
            return Err(format!(
                "[targets] max_per_account must be between 1 and {MAX_TARGETS_PER_ACCOUNT}"
            ));
        }
        Ok(())
    }
}

/// `[calendar] source`: where the trading calendar of the target day comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSourceKind {
    /// `[targets] holidays_file` alone (the trading weekdays alone when it is empty)
    #[default]
    File,
    /// kunlun-quote's A-share calendar over `[quote]` (K18), the holiday file for the years it
    /// does not cover
    Quote,
}

impl CalendarSourceKind {
    /// Text form: `file`, `quote`.
    pub const fn as_str(self) -> &'static str {
        match self {
            CalendarSourceKind::File => "file",
            CalendarSourceKind::Quote => "quote",
        }
    }
}

/// `[calendar]`: the trading calendar the target day of a client's target is decided with.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CalendarConfig {
    /// `file` or `quote`
    pub source: CalendarSourceKind,
    /// Directory of the last calendar received from kunlun-quote (`cna.json` and
    /// `cna_holidays.generated.txt`), relative to `[position] data_dir`
    pub cache_dir: PathBuf,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            source: CalendarSourceKind::File,
            cache_dir: PathBuf::from("calendar"),
        }
    }
}

impl CalendarConfig {
    fn validate(&self) -> Result<(), String> {
        if self.cache_dir.as_os_str().is_empty() {
            return Err("[calendar] cache_dir must not be empty".into());
        }
        Ok(())
    }
}

/// `[data_export] mark_refresh_ms`: shortest interval (milliseconds) between two sends of a
/// node whose figures changed only because a mark moved, per level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarkRefreshConfig {
    /// Total level
    pub total: u64,
    /// Fund level
    pub fund: u64,
    /// Account level
    pub account: u64,
    /// Symbol level
    pub symbol: u64,
    /// Order level (orders and carry rows)
    pub order: u64,
}

impl Default for MarkRefreshConfig {
    fn default() -> Self {
        Self {
            total: 1_000,
            fund: 1_000,
            account: 1_000,
            symbol: 5_000,
            order: 60_000,
        }
    }
}

impl MarkRefreshConfig {
    /// Interval of `level`.
    pub fn of(&self, level: PnlLevel) -> u64 {
        match level {
            PnlLevel::Total => self.total,
            PnlLevel::Fund => self.fund,
            PnlLevel::Account => self.account,
            PnlLevel::Symbol => self.symbol,
            PnlLevel::Order => self.order,
        }
    }
}

/// `[data_export]`: K17, the records kunlun-data stores in the database (fills, FIFO matches,
/// PnL of every level, history samples, marks, end-of-day lots).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataExportConfig {
    /// Whether records are sent; off, nothing connects to kunlun-data and the WAL is kept only
    /// for `[position] keep_wal_days`
    pub enabled: bool,
    /// kunlun-data's listener (`[ingest] bind` of data.toml)
    pub addr: String,
    /// Largest encoded payload (bytes); a payload never exceeds it except for the records of one
    /// fill, which always travel together
    pub max_send_bytes: usize,
    /// Most records per payload
    pub max_batch_rows: usize,
    /// Interval (milliseconds) at which the nodes changed by fills (and the marks that moved) are
    /// sent
    pub pnl_flush_ms: u64,
    /// Interval per level at which nodes changed only by a mark are sent
    pub mark_refresh_ms: MarkRefreshConfig,
    /// Interval (milliseconds) between history samples; 0 takes none
    pub history_interval_ms: u64,
    /// Levels sampled into the history
    pub history_levels: Vec<PnlLevel>,
    /// Most history records waiting to be sent; beyond it the oldest are dropped and counted
    pub history_buffer_max: usize,
}

impl Default for DataExportConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: "127.0.0.1:9110".to_string(),
            max_send_bytes: 4 * 1024 * 1024,
            max_batch_rows: 5_000,
            pnl_flush_ms: 1_000,
            mark_refresh_ms: MarkRefreshConfig::default(),
            history_interval_ms: 60_000,
            history_levels: vec![PnlLevel::Total, PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol],
            history_buffer_max: 200_000,
        }
    }
}

impl DataExportConfig {
    fn validate(&self, channel: &ResolvedRedundantChannelConfig) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.addr.trim().is_empty() {
            return Err("[data_export] addr must not be empty".into());
        }
        if self.max_send_bytes < MIN_SEND_BYTES {
            return Err(format!(
                "[data_export] max_send_bytes must be at least {MIN_SEND_BYTES}"
            ));
        }
        if self.max_send_bytes > channel.outbox_high_water_bytes {
            return Err(format!(
                "[data_export] max_send_bytes ({}) must not exceed the position_data outbox_high_water_bytes ({})",
                self.max_send_bytes, channel.outbox_high_water_bytes
            ));
        }
        if self.max_batch_rows == 0 {
            return Err("[data_export] max_batch_rows must be greater than zero".into());
        }
        if self.pnl_flush_ms == 0 {
            return Err("[data_export] pnl_flush_ms must be greater than zero".into());
        }
        if PnlLevel::ALL.iter().any(|l| self.mark_refresh_ms.of(*l) == 0) {
            return Err("[data_export] mark_refresh_ms must be greater than zero at every level".into());
        }
        if channel.slot_count == 0 {
            return Err("[redundant_channel.overrides.position_data] slot_count must be at least 1".into());
        }
        Ok(())
    }
}

/// `[bars]`: K23, the 5-minute A-share bars of kunlun-data (`cna_bars` pages) that give the daily
/// price ranges of the drawdown's adverse points ([`crate::bars`]).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BarsConfig {
    /// Whether bars are read from kunlun-data; off, today's ranges come from the bars the quote
    /// subscription pushes alone, and the windows are not measured again with the daily ranges
    pub enabled: bool,
    /// kunlun-data's listener (`[ingest] bind` of data.toml); empty means `[data_export] addr`
    pub data_addr: String,
    /// Longest wait (milliseconds) for one page, and for the link before the first one
    pub request_timeout_ms: u64,
}

impl Default for BarsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            data_addr: String::new(),
            request_timeout_ms: 5_000,
        }
    }
}

impl BarsConfig {
    fn validate(&self, addr: &str, channel: &ResolvedRedundantChannelConfig) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if addr.trim().is_empty() {
            return Err("[bars] data_addr (or [data_export] addr when it is empty) must not be empty".into());
        }
        if self.request_timeout_ms == 0 {
            return Err("[bars] request_timeout_ms must be greater than zero".into());
        }
        if channel.slot_count == 0 {
            return Err("[redundant_channel.overrides.position_bars] slot_count must be at least 1".into());
        }
        Ok(())
    }
}

/// `[quote] source`: where quotes come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteSourceKind {
    /// Subscription at the quote service at `[quote] addr` (K18 `0x15` control, `0x16` pushes):
    /// the poll list is the subscribed set, and every new bar is pushed
    #[default]
    Subscribe,
    /// Polling of the quote service at `[quote] addr` (K18 `0x14` queries)
    Service,
    /// The quotes file `[quote] file`, reloaded when it changes (development and tests)
    File,
}

impl QuoteSourceKind {
    /// Text form: `subscribe`, `service`, `file`.
    pub const fn as_str(self) -> &'static str {
        match self {
            QuoteSourceKind::Subscribe => "subscribe",
            QuoteSourceKind::Service => "service",
            QuoteSourceKind::File => "file",
        }
    }

    /// Whether quotes are fetched every `poll_interval_ms` (`service`, `file`); a subscription
    /// receives them as they are pushed.
    pub const fn polls(self) -> bool {
        !matches!(self, QuoteSourceKind::Subscribe)
    }
}

/// `[quote]`: quotes (K18) and the poll list.
///
/// The poll list (the symbols held by any account or traded on the current day, the watchlist
/// file, and optionally every enabled instrument) is kept whether or not quotes are enabled; with
/// `source = "subscribe"` it is also the set subscribed at the quote service.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuoteConfig {
    /// Whether quotes are received; off, marks come from the manual file, trades, and closes only
    pub enabled: bool,
    /// `subscribe`, `service` or `file`
    pub source: QuoteSourceKind,
    /// The quote service's listener (`source = "subscribe"` or `"service"`)
    pub addr: String,
    /// Subscriber name on the quote service's allowlist (`source = "subscribe"`)
    pub subscriber: String,
    /// Interval (milliseconds) of the reconciling `sync` of the subscription, which also repairs
    /// lost pushes; the longest retry delay after a failed control request (`source = "subscribe"`)
    pub resync_ms: u64,
    /// Quotes file (`source = "file"`), relative to this file
    pub file: PathBuf,
    /// Symbols polled whatever the positions, relative to this file; reloaded when it changes;
    /// empty means none
    pub watchlist_file: PathBuf,
    /// Whether every enabled instrument of `[position] instruments` is on the list too
    pub include_instruments: bool,
    /// Interval (milliseconds) between two polls of the whole list (`service`, `file`); with
    /// every source, the interval of the engine's quote check (watchlist file, linger time,
    /// quotes turning stale)
    pub poll_interval_ms: u64,
    /// Most symbols per request
    pub max_symbols_per_request: usize,
    /// Longest wait (milliseconds) for the answer to one request; with `subscribe`, for the
    /// answer to one control request (a silent connection is noticed this way)
    pub request_timeout_ms: u64,
    /// Age (milliseconds since it was last received) after which a quote without a freshness
    /// deadline (`fresh_until_us`) no longer becomes the mark; it stays visible, marked stale. A
    /// quote with a deadline is fresh until that deadline
    pub stale_ms: u64,
    /// How long (milliseconds) a symbol that no account holds stays on the poll list after its
    /// last fill of the day; 0 keeps it until the market's rollover
    pub poll_linger_ms: u64,
}

impl Default for QuoteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            source: QuoteSourceKind::Subscribe,
            addr: "127.0.0.1:9130".to_string(),
            subscriber: "position".to_string(),
            resync_ms: 60_000,
            file: PathBuf::from("quotes.toml"),
            watchlist_file: PathBuf::from("quote_watchlist.toml"),
            include_instruments: false,
            poll_interval_ms: 3_000,
            max_symbols_per_request: MAX_QUOTE_SYMBOLS,
            request_timeout_ms: 1_000,
            stale_ms: 30_000,
            poll_linger_ms: 0,
        }
    }
}

impl QuoteConfig {
    fn validate(&self, channel: &ResolvedRedundantChannelConfig) -> Result<(), String> {
        if self.poll_interval_ms == 0 {
            return Err("[quote] poll_interval_ms must be greater than zero".into());
        }
        if self.max_symbols_per_request == 0 || self.max_symbols_per_request > MAX_QUOTE_SYMBOLS {
            return Err(format!(
                "[quote] max_symbols_per_request must be between 1 and {MAX_QUOTE_SYMBOLS}"
            ));
        }
        if self.request_timeout_ms == 0 {
            return Err("[quote] request_timeout_ms must be greater than zero".into());
        }
        if self.source.polls() && self.stale_ms < self.poll_interval_ms {
            return Err(
                format!(
                    "[quote] stale_ms ({}) must be at least poll_interval_ms ({}), or every quote turns stale between two polls",
                    self.stale_ms,
                    self.poll_interval_ms
                )
            );
        }
        if !self.enabled {
            return Ok(());
        }
        match self.source {
            QuoteSourceKind::Subscribe => {
                if self.addr.trim().is_empty() {
                    return Err("[quote] addr must not be empty with source = \"subscribe\"".into());
                }
                let chars = self.subscriber.chars().count();
                if chars == 0
                    || chars > MAX_SUBSCRIBER_CHARS
                    || self.subscriber.chars().any(|c| c.is_control() || c.is_whitespace())
                {
                    return Err(format!("[quote] subscriber must be 1 to {MAX_SUBSCRIBER_CHARS} characters without spaces with source = \"subscribe\""));
                }
                if self.resync_ms == 0 {
                    return Err("[quote] resync_ms must be greater than zero with source = \"subscribe\"".into());
                }
                if channel.slot_count == 0 {
                    return Err("[redundant_channel.overrides.position_quote] slot_count must be at least 1".into());
                }
            }
            QuoteSourceKind::Service => {
                if self.addr.trim().is_empty() {
                    return Err("[quote] addr must not be empty with source = \"service\"".into());
                }
                if channel.slot_count == 0 {
                    return Err("[redundant_channel.overrides.position_quote] slot_count must be at least 1".into());
                }
            }
            QuoteSourceKind::File => {
                if self.file.as_os_str().is_empty() {
                    return Err("[quote] file must not be empty with source = \"file\"".into());
                }
            }
        }
        Ok(())
    }
}

/// Instruments of `[position] instruments` the position service uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instruments {
    /// Price scale of every instrument that sets one.
    pub scales: BTreeMap<SymbolKey, u8>,
    /// Enabled instruments.
    pub enabled: BTreeSet<SymbolKey>,
}

/// `[admin]`: administration HTTP interface.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminConfig {
    /// Listener address; keep it on loopback
    pub bind: String,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9121".to_string(),
        }
    }
}

/// `[charges] source`: where the fee and tax of a fill come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargesSourceConfig {
    /// The per-market rules of this file
    #[default]
    Config,
    /// The charge fields of the execution report
    Report,
}

/// `[charges] basis`: what a charge is computed on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargesBasis {
    /// Every fill on its own
    #[default]
    PerFill,
}

/// `[charges]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChargesConfig {
    /// `config` (the only accepted value)
    pub source: ChargesSourceConfig,
    /// `per_fill`
    pub basis: ChargesBasis,
    /// `ceil`
    pub rounding: Rounding,
    /// Rules per market, keyed `fx` and `cna`; a market not listed charges a 0.1% fee on both
    /// sides and no tax
    pub markets: BTreeMap<String, MarketChargesConfig>,
    /// Minor-unit decimal places per currency code, overriding ISO 4217
    pub ccy_dp: BTreeMap<String, u8>,
}

/// `[charges.markets.<market>]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketChargesConfig {
    /// Fee rule
    pub fee: ChargeRuleConfig,
    /// Tax rule
    pub tax: ChargeRuleConfig,
}

impl Default for MarketChargesConfig {
    fn default() -> Self {
        Self {
            fee: ChargeRuleConfig {
                rate: Ratio::new(1, 3).unwrap_or(Ratio::ZERO),
                side: SideFilter::Both,
            },
            tax: ChargeRuleConfig {
                rate: Ratio::ZERO,
                side: SideFilter::Both,
            },
        }
    }
}

/// One rule: `{ rate = "0.001", side = "both" }`.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeRuleConfig {
    /// Rate as a decimal string, between 0 and 1, at most 10 decimal places
    pub rate: Ratio,
    /// `both` (default), `buy`, or `sell`
    #[serde(default)]
    pub side: SideFilter,
}

impl ChargesConfig {
    /// Minor-unit table with the configured overrides.
    pub fn ccy_dp(&self) -> Result<CcyDp, String> {
        let mut dp = CcyDp::new();
        for (code, places) in &self.ccy_dp {
            let ccy: Ccy = code.parse().map_err(|e| format!("[charges.ccy_dp] {e}"))?;
            dp.set(ccy, *places).map_err(|e| format!("[charges.ccy_dp] {e}"))?;
        }
        Ok(dp)
    }

    /// The charge model of these settings.
    pub fn model(&self) -> Result<ConfigCharges, String> {
        if self.source == ChargesSourceConfig::Report {
            return Err(
                "[charges] source = \"report\" is not supported: execution reports carry no fee or tax fields; use \"config\"".into()
            );
        }
        let mut markets = BTreeMap::new();
        for (key, rules) in &self.markets {
            let market = Market::parse(key)
                .ok_or_else(|| format!("[charges.markets.{key}] is not a known market (fx / cna)"))?;
            let rule = |name: &str, r: &ChargeRuleConfig| {
                ChargeRule::new(r.rate, r.side).map_err(|e| format!("[charges.markets.{key}] {name}: {e}"))
            };
            markets.insert(
                market,
                MarketCharges {
                    fee: rule("fee", &rules.fee)?,
                    tax: rule("tax", &rules.tax)?,
                },
            );
        }
        Ok(ConfigCharges::new(markets, self.ccy_dp()?))
    }
}

/// `[directory]`: the `funding` view of kunlun-system's daily directory (K26): the published
/// transfers to accounts. Enabled, position subscribes at kunlun-system, checks every publication
/// and acknowledges it, keeping the newest in `last_applied`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DirectoryConfig {
    /// Whether the directory is used.
    pub enabled: bool,
    /// kunlun-system's listener.
    pub system_addr: String,
    /// The last applied publication; empty for `{data_dir}/directory-funding.json`.
    pub last_applied: PathBuf,
    /// Time to wait for the answer to a subscription (milliseconds).
    pub request_timeout_ms: u64,
    /// First wait after a failed subscription (milliseconds, doubled up to 30 s).
    pub retry_interval_ms: u64,
}

impl Default for DirectoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            system_addr: "127.0.0.1:7777".into(),
            last_applied: PathBuf::new(),
            request_timeout_ms: 3_000,
            retry_interval_ms: 1_000,
        }
    }
}

impl PositionConfig {
    /// The last-applied file of the directory.
    pub fn directory_last_applied(&self) -> PathBuf {
        if self.directory.last_applied.as_os_str().is_empty() {
            self.position.data_dir.join("directory-funding.json")
        } else {
            self.directory.last_applied.clone()
        }
    }

    /// Validate configuration values and return the first error.
    pub fn validate(&self) -> Result<(), String> {
        if self.position.data_dir.as_os_str().is_empty() {
            return Err("[position] data_dir must not be empty".into());
        }
        if self.position.dedup_keep_days == 0 {
            return Err("[position] dedup_keep_days must be at least 1".into());
        }
        if usize::try_from(self.position.keep_fill_days).unwrap_or(usize::MAX) >= self.position.dedup_keep_days {
            return Err(
                format!(
                    "[position] keep_fill_days ({}) must be less than dedup_keep_days ({}): a late fill must still find the ExecIDs of its day",
                    self.position.keep_fill_days,
                    self.position.dedup_keep_days
                )
            );
        }
        if self.position.keep_order_days == 0 || self.position.keep_wal_days == 0 {
            return Err("[position] keep_order_days and keep_wal_days must be at least 1".into());
        }
        if self.position.snapshot_interval_ms == 0 || self.position.wal_fsync_interval_ms == 0 {
            return Err("[position] snapshot_interval_ms and wal_fsync_interval_ms must be greater than zero".into());
        }
        if self.position.wal_initial_mb == 0 || self.position.wal_initial_mb > 4_096 {
            return Err("[position] wal_initial_mb must be between 1 and 4096".into());
        }
        if self.intake.bind.trim().is_empty() {
            return Err("[intake] bind must not be empty".into());
        }
        if self.intake.queue_capacity == 0 {
            return Err("[intake] queue_capacity must be greater than zero".into());
        }
        if self.admin.bind.trim().is_empty() {
            return Err("[admin] bind must not be empty".into());
        }
        if self.marks.manual_reload_ms == 0 {
            return Err("[marks] manual_reload_ms must be greater than zero".into());
        }
        if self.rollover.day_check_interval_ms == 0 {
            return Err("[rollover] day_check_interval_ms must be greater than zero".into());
        }
        self.data_export.validate(&self.data_export_channel())?;
        self.bars.validate(self.bars_addr(), &self.bars_channel())?;
        self.quote.validate(&self.quote_channel())?;
        self.reconcile.validate()?;
        self.targets.validate()?;
        self.calendar.validate()?;
        if self.quote.include_instruments && self.position.instruments.as_os_str().is_empty() {
            return Err("[quote] include_instruments needs [position] instruments".into());
        }
        self.charges.model()?;
        if let Some(symbol) = self.currency_overrides.keys().find(|s| s.trim().is_empty()) {
            return Err(format!("[currency_overrides] symbol {symbol:?} must not be empty"));
        }
        for (key, params) in &self.markets {
            let expected =
                Market::parse(key).ok_or_else(|| format!("[markets.{key}] is not a known market (fx / cna)"))?;
            if params.market != expected {
                return Err(format!("[markets.{key}] market field must be {}", expected.as_str()));
            }
            params.validate().map_err(|e| format!("[markets.{key}] {e}"))?;
        }
        Ok(())
    }

    /// Resolve a relative path against the directory of the configuration file.
    pub fn resolve(&self, p: &Path) -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    /// Manual-mark file; `None` when disabled.
    pub fn manual_marks_path(&self) -> Option<PathBuf> {
        (!self.marks.manual_file.as_os_str().is_empty()).then(|| self.resolve(&self.marks.manual_file))
    }

    /// Opening-lot file; `None` when every account starts flat.
    pub fn opening_path(&self) -> Option<PathBuf> {
        (!self.opening.file.as_os_str().is_empty()).then(|| self.resolve(&self.opening.file))
    }

    /// Instrument file; `None` when not configured.
    pub fn instruments_path(&self) -> Option<PathBuf> {
        (!self.position.instruments.as_os_str().is_empty()).then(|| self.resolve(&self.position.instruments))
    }

    /// Quotes file of `[quote] source = "file"`.
    pub fn quote_file_path(&self) -> PathBuf {
        self.resolve(&self.quote.file)
    }

    /// Watchlist file; `None` when disabled.
    pub fn watchlist_path(&self) -> Option<PathBuf> {
        (!self.quote.watchlist_file.as_os_str().is_empty()).then(|| self.resolve(&self.quote.watchlist_file))
    }

    /// Holiday file of the target day; `None` when only the trading weekdays decide.
    pub fn target_holidays_path(&self) -> Option<PathBuf> {
        (!self.targets.holidays_file.as_os_str().is_empty()).then(|| self.resolve(&self.targets.holidays_file))
    }

    /// Directory of the cached trading calendar: `[calendar] cache_dir` under `[position] data_dir`.
    pub fn calendar_cache_dir(&self) -> PathBuf {
        self.position.data_dir.join(&self.calendar.cache_dir)
    }

    /// The calendar of the target day: the holidays of `[targets] holidays_file` (which must exist
    /// and parse; the trading weekdays alone when it is empty), with `[calendar] source = "quote"`
    /// under the calendar cached in [`Self::calendar_cache_dir`].
    pub fn load_target_calendar(&self) -> Result<TargetCalendar, String> {
        let fallback = match self.target_holidays_path() {
            None => None,
            Some(path) => {
                let holidays = read_holiday_file(&path).map_err(|e| format!("[targets] holidays_file {e}"))?;
                Some((path, holidays))
            }
        };
        let cache =
            (self.calendar.source == CalendarSourceKind::Quote).then(|| CalendarCache::new(self.calendar_cache_dir()));
        Ok(TargetCalendar::from(PositionCalendar::start(fallback, cache)))
    }

    /// How kunlun-quote's calendar reaches this service with `[calendar] source = "quote"`: over
    /// the subscription (`[quote] source = "subscribe"`), with the `0x14` queries (`"service"`),
    /// or not at all, with the reason. `(None, None)` with `[calendar] source = "file"`.
    pub fn calendar_link(&self) -> (CalendarLinkKind, Option<&'static str>) {
        if self.calendar.source != CalendarSourceKind::Quote {
            return (CalendarLinkKind::None, None);
        }
        if !self.quote.enabled {
            return (CalendarLinkKind::None, Some("[quote] enabled = false"));
        }
        match self.quote.source {
            QuoteSourceKind::Subscribe => (CalendarLinkKind::Subscribe, None),
            QuoteSourceKind::Service => (CalendarLinkKind::Service, None),
            QuoteSourceKind::File => (CalendarLinkKind::None, Some("[quote] source = \"file\"")),
        }
    }

    /// Instruments of `[position] instruments` (none when not configured; a missing file has
    /// none either).
    pub fn load_instruments(&self) -> Result<Instruments, String> {
        let Some(path) = self.instruments_path() else {
            return Ok(Instruments::default());
        };
        let repo = StaticSymbolRepository::load(&path)
            .map_err(|e| format!("[position] instruments {}: {e}", path.display()))?;
        let mut out = Instruments::default();
        for inst in repo.all() {
            let key = SymbolKey::new(inst.market, &inst.symbol);
            if let Some(scale) = inst.price_scale {
                out.scales.insert(key.clone(), scale);
            }
            if inst.enabled {
                out.enabled.insert(key);
            }
        }
        Ok(out)
    }

    /// Parameters of every market, configured or default.
    pub fn all_market_params(&self) -> BTreeMap<Market, MarketParams> {
        Market::ALL.into_iter().map(|m| (m, self.market_params(m))).collect()
    }

    /// Parameters of `market`; built-in defaults when not listed.
    pub fn market_params(&self, market: Market) -> MarketParams {
        self.markets
            .get(market.as_str())
            .cloned()
            .unwrap_or_else(|| MarketParams::default_for(market))
    }

    /// Trade currency of a symbol: the override, else CNY for A-shares and the quote currency for
    /// FX; `None` when neither applies.
    pub fn ccy_for(&self, market: Market, symbol: &str) -> Option<Ccy> {
        self.currency_overrides
            .get(symbol)
            .copied()
            .or_else(|| Ccy::for_symbol(market, symbol))
    }

    /// Settings of the K17 channel: `[redundant_channel.overrides.position_data]` over the
    /// defaults, with one slot unless configured, and always cumulative acknowledgments (kunlun-data
    /// acknowledges a payload once its records are stored or spooled).
    pub fn data_export_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut root = self.redundant_channel.clone();
        let entry = root.overrides.entry(LABEL_DATA_EXPORT.to_string()).or_default();
        if entry.slot_count.is_none() {
            entry.slot_count = Some(1);
        }
        let mut resolved = root.resolve(LABEL_DATA_EXPORT);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// kunlun-data's address for bars: `[bars] data_addr`, or `[data_export] addr` when it is
    /// empty.
    pub fn bars_addr(&self) -> &str {
        if self.bars.data_addr.trim().is_empty() {
            &self.data_export.addr
        } else {
            &self.bars.data_addr
        }
    }

    /// Settings of the K23 channel: `[redundant_channel.overrides.position_bars]` over the
    /// defaults, with one slot unless configured, and always cumulative acknowledgments
    /// (kunlun-data answers every query with `commit_with_reply`).
    pub fn bars_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut root = self.redundant_channel.clone();
        let entry = root.overrides.entry(LABEL_BARS.to_string()).or_default();
        if entry.slot_count.is_none() {
            entry.slot_count = Some(1);
        }
        let mut resolved = root.resolve(LABEL_BARS);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Settings of the K18 channel: `[redundant_channel.overrides.position_quote]` over the
    /// defaults, with one slot unless configured, and always cumulative acknowledgments (the quote
    /// service answers and acknowledges every request with `commit_with_reply`).
    pub fn quote_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut root = self.redundant_channel.clone();
        let entry = root.overrides.entry(LABEL_QUOTE.to_string()).or_default();
        if entry.slot_count.is_none() {
            entry.slot_count = Some(1);
        }
        let mut resolved = root.resolve(LABEL_QUOTE);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Ledger settings of this configuration.
    pub fn ledger_settings(&self) -> Result<LedgerSettings, String> {
        Ok(LedgerSettings {
            dp: self.charges.ccy_dp()?,
            exec_keep_days: self.position.dedup_keep_days,
            history_days: self.position.keep_fill_days,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use kunlun_common::market::Price;
    use kunlun_common::order_types::Side;
    use kunlun_common::position::Amount;

    use super::*;

    fn parse(text: &str) -> Result<PositionConfig, String> {
        kunlun_common::config::parse_toml(text).map_err(|e| e.to_string())
    }

    #[test]
    fn empty_file_uses_defaults() {
        let cfg = parse("").unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.position.data_dir, PathBuf::from("./data/position"));
        assert_eq!(cfg.position.wal_day_market, Market::Fx);
        assert_eq!(cfg.position.dedup_keep_days, 3);
        assert_eq!(cfg.admin.bind, "127.0.0.1:9121");
        assert_eq!(cfg.charges.source, ChargesSourceConfig::Config);
        assert_eq!(cfg.shutdown.grace_ms, 5_000);
        let model = cfg.charges.model().unwrap();
        for m in Market::ALL {
            assert_eq!(model.rules(m), MarketCharges::default());
        }
        assert_eq!(cfg.ccy_for(Market::CnA, "600519"), Some(Ccy::CNY));
        assert_eq!(cfg.ccy_for(Market::Fx, "USDJPY"), Some(Ccy::JPY));
        assert_eq!(cfg.market_params(Market::CnA).price_scale, 2);
        assert_eq!(cfg.ledger_settings().unwrap().exec_keep_days, 3);
        assert_eq!(cfg.ledger_settings().unwrap().history_days, 2);
        let r = &cfg.reconcile;
        assert!(!r.enabled, "the FIX log is read only when configured");
        assert_eq!(
            (
                r.fix_log_dir.as_path(),
                r.interval_ms,
                r.on_reply_seq_gap,
                r.on_cum_gap,
                r.gap_wait_ms
            ),
            (Path::new("./logs"), 60_000, true, true, 2_000)
        );
        assert_eq!(r.settings(2).window_days, 3);
        assert_eq!(cfg.intake.bind, "127.0.0.1:9120");
        assert_eq!(cfg.intake.allowed_peers, vec![IpAddr::from([127, 0, 0, 1])]);
        assert_eq!(
            (cfg.position.snapshot_interval_ms, cfg.position.verify_interval_ms),
            (60_000, 60_000)
        );
        assert_eq!(
            (
                cfg.position.keep_fill_days,
                cfg.position.keep_order_days,
                cfg.position.keep_wal_days
            ),
            (2, 1, 3)
        );
        assert_eq!(cfg.rollover.grace(), Duration::from_secs(300));
        assert_eq!(cfg.marks.max_deviation_pct, 0);
        assert_eq!(cfg.manual_marks_path(), Some(PathBuf::from("marks.toml")));
        assert_eq!(cfg.opening_path(), None);
        assert_eq!(
            cfg.redundant_channel.resolve(LABEL_INTAKE).slot_count,
            cfg.redundant_channel.defaults.slot_count
        );
        assert_eq!(cfg.all_market_params().len(), Market::ALL.len());
        let x = &cfg.data_export;
        assert!(!x.enabled, "nothing is sent unless configured");
        assert_eq!(x.addr, "127.0.0.1:9110");
        assert_eq!(
            (x.max_send_bytes, x.max_batch_rows, x.pnl_flush_ms),
            (4 << 20, 5_000, 1_000)
        );
        assert_eq!(
            x.mark_refresh_ms,
            MarkRefreshConfig {
                total: 1_000,
                fund: 1_000,
                account: 1_000,
                symbol: 5_000,
                order: 60_000
            }
        );
        assert_eq!(
            x.history_levels,
            vec![PnlLevel::Total, PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol]
        );
        assert_eq!((x.history_interval_ms, x.history_buffer_max), (60_000, 200_000));
        let ch = cfg.data_export_channel();
        assert_eq!(ch.label, LABEL_DATA_EXPORT);
        assert_eq!(ch.slot_count, 1);
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        let q = &cfg.quote;
        assert!(!q.enabled, "no quotes unless configured");
        assert_eq!(
            (q.source, q.addr.as_str()),
            (QuoteSourceKind::Subscribe, "127.0.0.1:9130")
        );
        assert_eq!((q.subscriber.as_str(), q.resync_ms), ("position", 60_000));
        assert!(!q.source.polls());
        assert_eq!(
            (
                q.poll_interval_ms,
                q.max_symbols_per_request,
                q.request_timeout_ms,
                q.stale_ms,
                q.poll_linger_ms
            ),
            (3_000, 500, 1_000, 30_000, 0)
        );
        assert!(!q.include_instruments);
        assert_eq!(cfg.quote_file_path(), PathBuf::from("quotes.toml"));
        assert_eq!(cfg.watchlist_path(), Some(PathBuf::from("quote_watchlist.toml")));
        assert_eq!(cfg.instruments_path(), None);
        assert_eq!(cfg.load_instruments().unwrap(), Instruments::default());
        let ch = cfg.quote_channel();
        assert_eq!((ch.label.as_str(), ch.slot_count), (LABEL_QUOTE, 1));
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        let b = &cfg.bars;
        assert!(b.enabled, "bars are read from kunlun-data unless switched off");
        assert_eq!(
            (b.data_addr.as_str(), b.request_timeout_ms, cfg.bars_addr()),
            ("", 5_000, "127.0.0.1:9110")
        );
        let ch = cfg.bars_channel();
        assert_eq!((ch.label.as_str(), ch.slot_count), (LABEL_BARS, 1));
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        let t = &cfg.targets;
        assert!(!t.enabled, "targets are answered only when configured");
        assert_eq!(
            (t.max_amount, t.max_per_account),
            (Amount::from_units(10_000_000_000), 200)
        );
        assert_eq!(cfg.target_holidays_path(), None);
        assert_eq!(
            cfg.load_target_calendar().unwrap().origin(),
            crate::targets::CalendarOrigin::Weekdays
        );
        assert_eq!(
            (cfg.calendar.source, cfg.calendar.cache_dir.as_path()),
            (CalendarSourceKind::File, Path::new("calendar"))
        );
        assert_eq!(
            cfg.calendar_cache_dir(),
            PathBuf::from("./data/position").join("calendar")
        );
        assert_eq!(
            cfg.calendar_link(),
            (CalendarLinkKind::None, None),
            "the holiday file alone by default"
        );
    }

    #[test]
    fn calendar_section_parses_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data").display().to_string().replace('\\', "/");
        let text =
            format!("[position]\ndata_dir = '{data_dir}'\n[calendar]\nsource = \"quote\"\ncache_dir = \"cal\"\n");
        let mut cfg = parse(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.calendar.source, CalendarSourceKind::Quote);
        assert_eq!(cfg.calendar_cache_dir(), dir.path().join("data").join("cal"));
        // Where kunlun-quote's calendar comes from: the [quote] connection, if any.
        assert_eq!(
            cfg.calendar_link(),
            (CalendarLinkKind::None, Some("[quote] enabled = false"))
        );
        cfg.quote.enabled = true;
        assert_eq!(cfg.calendar_link(), (CalendarLinkKind::Subscribe, None));
        cfg.quote.source = QuoteSourceKind::Service;
        assert_eq!(cfg.calendar_link(), (CalendarLinkKind::Service, None));
        cfg.quote.source = QuoteSourceKind::File;
        assert_eq!(
            cfg.calendar_link(),
            (CalendarLinkKind::None, Some("[quote] source = \"file\""))
        );
        // The cache of an earlier run is the calendar until kunlun-quote answers.
        let cal = cfg.load_target_calendar().unwrap();
        assert_eq!(
            (cal.origin(), cal.shared().source()),
            (crate::targets::CalendarOrigin::Weekdays, CalendarSourceKind::Quote)
        );
        let holidays = vec![chrono::NaiveDate::from_ymd_opt(2026, 11, 11).unwrap()];
        let snapshot = kunlun_common::market::trading_calendar::CalendarSnapshot {
            market: "cna".into(),
            version: 7,
            sha256: kunlun_common::market::trading_calendar::sha256_of(&holidays, &[]),
            years: vec![2026],
            holidays,
            provisional: vec![],
            overrides: vec![],
            as_of_us: 1,
        };
        CalendarCache::new(cfg.calendar_cache_dir()).store(&snapshot).unwrap();
        let cal = cfg.load_target_calendar().unwrap();
        assert_eq!(
            (cal.origin(), cal.shared().version()),
            (crate::targets::CalendarOrigin::Cache, Some(7))
        );
        assert!(parse("[calendar]\nsource = \"service\"\n").is_err());
        assert!(
            parse("[calendar]\nsource = \"quote\"\nquote_addr = \"127.0.0.1:9130\"\n").is_err(),
            "the [quote] connection carries it"
        );
        let err = parse("[calendar]\ncache_dir = \"\"\n").unwrap().validate().unwrap_err();
        assert!(err.contains("[calendar] cache_dir"), "{err}");
    }

    #[test]
    fn targets_section_parses_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = parse("[targets]\nenabled = true\nmax_amount = \"5000000.50\"\nmax_per_account = 10000\nholidays_file = \"h.txt\"\n").unwrap();
        cfg.validate().unwrap();
        assert!(cfg.targets.enabled);
        assert_eq!(
            (cfg.targets.max_amount, cfg.targets.max_per_account),
            ("5000000.5".parse().unwrap(), 10_000)
        );
        cfg.base_dir = dir.path().to_path_buf();
        assert_eq!(cfg.target_holidays_path(), Some(dir.path().join("h.txt")));
        // The holiday file must exist and parse.
        assert!(cfg
            .load_target_calendar()
            .unwrap_err()
            .contains("[targets] holidays_file"));
        std::fs::write(dir.path().join("h.txt"), "2026-10-01\n").unwrap();
        assert_eq!(
            cfg.load_target_calendar().unwrap().origin(),
            crate::targets::CalendarOrigin::File
        );
        std::fs::write(dir.path().join("h.txt"), "10/01/2026\n").unwrap();
        let err = cfg.load_target_calendar().unwrap_err();
        assert!(
            err.contains("[targets] holidays_file") && err.contains("line 1"),
            "{err}"
        );
        assert!(
            parse("[targets]\nmax_amount = 100\n").unwrap().validate().is_ok(),
            "a number is an amount too"
        );
        assert!(parse("[targets]\nenable = true\n").is_err());
        assert!(parse("[targets]\nmax_amount = \"x\"\n").is_err());
        let invalid = [
            ("[targets]\nmax_amount = \"0\"\n", "max_amount"),
            ("[targets]\nmax_amount = \"-1\"\n", "max_amount"),
            (
                "[targets]\nmax_amount = \"10000000000000000000000000000\"\n",
                "max_amount",
            ),
            ("[targets]\nmax_per_account = 0\n", "max_per_account"),
            ("[targets]\nmax_per_account = 10001\n", "max_per_account"),
        ];
        for (text, needle) in invalid {
            let err = parse(text).unwrap().validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
        parse("[targets]\nmax_amount = \"9999999999999999999999999999\"\n")
            .unwrap()
            .validate()
            .unwrap();
    }

    #[test]
    fn quote_section_parses_and_validates() {
        let cfg = parse(
            "[position]
instruments = \"inst.toml\"

[quote]
enabled = true
source = \"file\"
file = \"q.toml\"
watchlist_file = \"\"
include_instruments = true
poll_interval_ms = 100
max_symbols_per_request = 2
request_timeout_ms = 50
stale_ms = 100
poll_linger_ms = 60000

[redundant_channel.overrides.position_quote]
ack_model = \"resend\"
slot_count = 2
",
        )
        .unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.quote.source, QuoteSourceKind::File);
        assert_eq!(cfg.quote.source.as_str(), "file");
        assert!(cfg.quote.source.polls());
        assert_eq!(cfg.watchlist_path(), None);
        assert_eq!(cfg.quote_file_path(), PathBuf::from("q.toml"));
        let ch = cfg.quote_channel();
        assert_eq!(ch.slot_count, 2);
        assert!(
            matches!(ch.ack_model, AckModel::Cumulative),
            "the quote service acknowledges cumulatively"
        );
        assert!(parse("[quote]\nsource = \"feed\"\n").is_err());
        assert!(parse("[quote]\nintervall_ms = 1\n").is_err());
        assert!(
            parse("[quote]\nlease_ms = 180000\n").is_err(),
            "subscriptions have no lease"
        );
        let invalid = [
            ("[quote]\npoll_interval_ms = 0\n", "poll_interval_ms"),
            ("[quote]\nmax_symbols_per_request = 0\n", "max_symbols_per_request"),
            ("[quote]\nmax_symbols_per_request = 501\n", "max_symbols_per_request"),
            ("[quote]\nrequest_timeout_ms = 0\n", "request_timeout_ms"),
            ("[quote]\nsource = \"service\"\npoll_interval_ms = 5000\nstale_ms = 4000\n", "stale_ms"),
            ("[quote]\nsource = \"file\"\npoll_interval_ms = 5000\nstale_ms = 4000\n", "stale_ms"),
            ("[quote]\nenabled = true\naddr = \" \"\n", "addr"),
            ("[quote]\nenabled = true\nsource = \"service\"\naddr = \"\"\n", "addr"),
            ("[quote]\nenabled = true\nsubscriber = \"\"\n", "subscriber"),
            ("[quote]\nenabled = true\nsubscriber = \"po sition\"\n", "subscriber"),
            ("[quote]\nenabled = true\nsubscriber = \"abcdefghijklmnopqrstuvwxyz0123456\"\n", "subscriber"),
            ("[quote]\nenabled = true\nresync_ms = 0\n", "resync_ms"),
            ("[quote]\nenabled = true\nsource = \"file\"\nfile = \"\"\n", "file"),
            ("[quote]\nenabled = true\n\n[redundant_channel.overrides.position_quote]\nslot_count = 0\n", "slot_count"),
            ("[quote]\nenabled = true\nsource = \"service\"\n\n[redundant_channel.overrides.position_quote]\nslot_count = 0\n", "slot_count"),
            ("[quote]\ninclude_instruments = true\n", "include_instruments"),
        ];
        for (text, needle) in invalid {
            let err = parse(text).unwrap().validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
        // A subscription ignores the polling settings: quotes carry their own deadline.
        let cfg = parse("[quote]\nenabled = true\npoll_interval_ms = 5000\nstale_ms = 4000\nsubscriber = \"position-2\"\nresync_ms = 500\n").unwrap();
        cfg.validate().unwrap();
        assert_eq!(
            (
                cfg.quote.source.as_str(),
                cfg.quote.subscriber.as_str(),
                cfg.quote.resync_ms
            ),
            ("subscribe", "position-2", 500)
        );
        // Disabled, the source settings are not checked (the poll list is still kept).
        parse("[quote]\nenabled = false\naddr = \"\"\n")
            .unwrap()
            .validate()
            .unwrap();
        parse("[quote]\nenabled = false\nsubscriber = \"\"\nresync_ms = 0\n")
            .unwrap()
            .validate()
            .unwrap();
    }

    #[test]
    fn instruments_give_price_scales_and_the_enabled_set() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("inst.toml"),
            "[[instrument]]\nsymbol = \"EURUSD\"\nmarket = \"fx\"\nprice_scale = 4\n\n[[instrument]]\nsymbol = \"600519\"\nmarket = \"cna\"\nenabled = false\n"
        ).unwrap();
        let mut cfg = parse("[position]\ninstruments = \"inst.toml\"\n").unwrap();
        cfg.base_dir = dir.path().to_path_buf();
        let inst = cfg.load_instruments().unwrap();
        assert_eq!(inst.scales, BTreeMap::from([(SymbolKey::new(Market::Fx, "EURUSD"), 4)]));
        assert_eq!(inst.enabled, BTreeSet::from([SymbolKey::new(Market::Fx, "EURUSD")]));
        // A missing file has no instruments; an invalid one is an error.
        cfg.position.instruments = PathBuf::from("none.toml");
        assert_eq!(cfg.load_instruments().unwrap(), Instruments::default());
        std::fs::write(dir.path().join("bad.toml"), "[[instrument]]\nsymbol = \"X\"\n").unwrap();
        cfg.position.instruments = PathBuf::from("bad.toml");
        assert!(cfg.load_instruments().unwrap_err().contains("[position] instruments"));
    }

    #[test]
    fn data_export_section_parses_and_validates() {
        let cfg = parse(
            "[data_export]
enabled = true
addr = \"127.0.0.1:19110\"
max_send_bytes = 65536
max_batch_rows = 10
pnl_flush_ms = 50
             mark_refresh_ms = { total = 10, symbol = 20 }
history_interval_ms = 0
history_levels = [\"total\", \"order\"]
history_buffer_max = 5

             [redundant_channel.overrides.position_data]
ack_model = \"resend\"
slot_count = 2
",
        )
        .unwrap();
        cfg.validate().unwrap();
        let x = &cfg.data_export;
        assert_eq!(x.mark_refresh_ms.of(PnlLevel::Total), 10);
        assert_eq!(x.mark_refresh_ms.of(PnlLevel::Symbol), 20);
        assert_eq!(
            x.mark_refresh_ms.of(PnlLevel::Order),
            60_000,
            "levels not listed keep their default"
        );
        assert_eq!(x.history_levels, vec![PnlLevel::Total, PnlLevel::Order]);
        let ch = cfg.data_export_channel();
        assert_eq!(ch.slot_count, 2);
        assert!(
            matches!(ch.ack_model, AckModel::Cumulative),
            "kunlun-data acknowledges cumulatively"
        );
        assert!(parse(
            "[data_export]
mark_refresh_ms = { desk = 1 }
"
        )
        .is_err());
        assert!(parse(
            "[data_export]
history_levels = [\"desk\"]
"
        )
        .is_err());
        assert!(parse(
            "[data_export]
addres = \"x\"
"
        )
        .is_err());
        let invalid = [
            (
                "[data_export]
enabled = true
addr = \"\"
",
                "addr",
            ),
            (
                "[data_export]
enabled = true
max_send_bytes = 100
",
                "max_send_bytes",
            ),
            (
                "[data_export]
enabled = true
max_batch_rows = 0
",
                "max_batch_rows",
            ),
            (
                "[data_export]
enabled = true
pnl_flush_ms = 0
",
                "pnl_flush_ms",
            ),
            (
                "[data_export]
enabled = true
mark_refresh_ms = { order = 0 }
",
                "mark_refresh_ms",
            ),
            (
                "[data_export]
enabled = true
max_send_bytes = 1048576

[redundant_channel.overrides.position_data]
outbox_high_water_bytes = 65536
",
                "outbox_high_water_bytes",
            ),
        ];
        for (text, needle) in invalid {
            let err = parse(text).unwrap().validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
        // Disabled, the section is not checked.
        parse(
            "[data_export]
enabled = false
max_batch_rows = 0
",
        )
        .unwrap()
        .validate()
        .unwrap();
    }

    #[test]
    fn bars_section_parses_and_validates() {
        // The address of the export by default, its own when set.
        let cfg = parse("[data_export]\naddr = \"127.0.0.1:19110\"\n").unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.bars_addr(), "127.0.0.1:19110");
        let cfg = parse("[bars]\ndata_addr = \"127.0.0.1:29110\"\nrequest_timeout_ms = 200\n\n[redundant_channel.overrides.position_bars]\nack_model = \"resend\"\nslot_count = 2\n").unwrap();
        cfg.validate().unwrap();
        assert_eq!((cfg.bars_addr(), cfg.bars.request_timeout_ms), ("127.0.0.1:29110", 200));
        let ch = cfg.bars_channel();
        assert_eq!(ch.slot_count, 2);
        assert!(
            matches!(ch.ack_model, AckModel::Cumulative),
            "kunlun-data answers every query"
        );
        assert!(parse("[bars]\naddr = \"x\"\n").is_err());
        let invalid = [
            ("[bars]\nrequest_timeout_ms = 0\n", "request_timeout_ms"),
            ("[bars]\ndata_addr = \" \"\n[data_export]\naddr = \"\"\n", "data_addr"),
            (
                "[redundant_channel.overrides.position_bars]\nslot_count = 0\n",
                "position_bars",
            ),
        ];
        for (text, needle) in invalid {
            let err = parse(text).unwrap().validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
        // Switched off, nothing of the section is checked.
        let cfg = parse("[bars]\nenabled = false\nrequest_timeout_ms = 0\n").unwrap();
        cfg.validate().unwrap();
        assert!(!cfg.bars.enabled);
    }

    #[test]
    fn every_section_parses() {
        let text = r#"
[position]
data_dir = "/tmp/position"
wal_day_market = "cna"
snapshot_interval_ms = 1000
verify_interval_ms = 0
dedup_keep_days = 5
keep_fill_days = 1
keep_order_days = 2
keep_wal_days = 4
wal_initial_mb = 1
wal_fsync_interval_ms = 50
metrics_interval_ms = 0

[intake]
bind = "127.0.0.1:0"
allowed_peers = []
queue_capacity = 16

[admin]
bind = "127.0.0.1:0"

[marks]
manual_file = ""
manual_reload_ms = 100
max_deviation_pct = 10

[rollover]
day_check_interval_ms = 50
grace_ms = 0

[reconcile]
enabled = true
fix_log_dir = "/var/log/kunlun"
interval_ms = 500
on_reply_seq_gap = false
on_cum_gap = true
gap_wait_ms = 100

[opening]
file = "/opt/opening.toml"

[redundant_channel.overrides.position_intake]
ack_batch_size = 8

[charges]
source = "config"
basis = "per_fill"
rounding = "ceil"

[charges.markets.cna]
fee = { rate = "0.0003", side = "both" }
tax = { rate = "0.0005", side = "sell" }

[charges.markets.fx]
fee = { rate = "0.00002" }
tax = { rate = "0", side = "buy" }

[charges.ccy_dp]
JPY = 0
USD = 3

[currency_overrides]
XAUUSD = "USD"

[markets.fx]
market = "fx"
timezone = "America/New_York"
day_cutoff = "17:00"
price_scale = 5

[logging]
level = "debug"

[shutdown]
grace_ms = 100
drain_ms = 10
"#;
        let cfg = parse(text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.position.wal_day_market, Market::CnA);
        assert_eq!(cfg.position.dedup_keep_days, 5);
        assert_eq!(
            (
                cfg.position.keep_fill_days,
                cfg.position.keep_order_days,
                cfg.position.keep_wal_days
            ),
            (1, 2, 4)
        );
        assert!(cfg.intake.allowed_peers.is_empty());
        assert_eq!(cfg.manual_marks_path(), None);
        assert_eq!(cfg.marks.max_deviation_pct, 10);
        assert_eq!(cfg.rollover.grace(), Duration::ZERO);
        assert_eq!(cfg.opening_path(), Some(PathBuf::from("/opt/opening.toml")));
        let r = cfg.reconcile.settings(cfg.position.keep_fill_days);
        assert_eq!(
            (r.dir, r.interval, r.window_days, r.gap_wait, r.on_reply_seq_gap),
            (
                PathBuf::from("/var/log/kunlun"),
                Duration::from_millis(500),
                2,
                Duration::from_millis(100),
                false
            )
        );
        assert_eq!(cfg.redundant_channel.resolve(LABEL_INTAKE).ack_batch_size, 8);
        assert_eq!(cfg.ccy_for(Market::Fx, "XAUUSD"), Some(Ccy::USD));
        let model = cfg.charges.model().unwrap();
        let cna = model.rules(Market::CnA);
        assert_eq!(cna.tax.side(), SideFilter::Sell);
        assert_eq!(cna.tax.rate().to_string(), "0.0005");
        let fx = model.rules(Market::Fx);
        assert_eq!(fx.fee.side(), SideFilter::Both);
        assert_eq!(model.dp().dp(Ccy::USD), 3);
        // 1,000 at 110 on the A-share rules: fee ⌈33⌉ and tax ⌈55⌉ on the sell side only.
        let px: Price = "110".parse().unwrap();
        let notional = Amount::of(&px, 1000).unwrap();
        assert_eq!(cna.fee.compute(Side::Sell, notional, 2), Amount::from_units(33));
        assert_eq!(cna.tax.compute(Side::Sell, notional, 2), Amount::from_units(55));
        assert_eq!(cna.tax.compute(Side::Buy, notional, 2), Amount::ZERO);
        assert_eq!(cfg.shutdown.drain_ms, 10);
    }

    #[test]
    fn unknown_fields_and_bad_values_are_rejected() {
        assert!(parse("[positon]\n").is_err());
        assert!(parse("[position]\ndata_dri = \"x\"\n").is_err());
        assert!(parse("[charges]\nsource = \"broker\"\n").is_err());
        assert!(parse("[charges]\nbasis = \"per_order\"\n").is_err());
        assert!(parse("[charges]\nrounding = \"floor\"\n").is_err());
        assert!(
            parse("[charges.markets.cna]\nfee = { rate = 0.001 }\n").is_err(),
            "rates are strings"
        );
        assert!(
            parse("[charges.markets.cna]\nfee = { side = \"buy\" }\n").is_err(),
            "rate is required"
        );
        assert!(parse("[charges.markets.cna]\nfee = { rate = \"0.001\", sides = \"buy\" }\n").is_err());
        assert!(parse("[charges.markets.cna]\nfee = { rate = \"-0.001\" }\n").is_err());
        assert!(parse("[currency_overrides]\nXAUUSD = \"usd\"\n").is_err());
        assert!(parse("[marks]\nmax_deviation_pct = -1\n").is_err());
        assert!(parse("[intake]\nallowed_peers = [\"localhost\"]\n").is_err());
        assert!(parse("[rollover]\ngrace = 1\n").is_err());
        let invalid = [
            ("[charges]\nsource = \"report\"\n", "not supported"),
            ("[charges.markets.equity]\n", "not a known market"),
            ("[charges.markets.fx]\nfee = { rate = \"1.5\" }\n", "exceeds 1"),
            ("[charges.ccy_dp]\nusd = 2\n", "currency code"),
            ("[charges.ccy_dp]\nUSD = 11\n", "exceeds the limit"),
            ("[position]\ndedup_keep_days = 0\n", "dedup_keep_days"),
            ("[position]\ndata_dir = \"\"\n", "data_dir"),
            ("[position]\nkeep_order_days = 0\n", "keep_order_days"),
            ("[position]\nkeep_fill_days = 3\n", "keep_fill_days"),
            ("[reconcile]\nenabled = true\ninterval_ms = 0\n", "interval_ms"),
            ("[reconcile]\nenabled = true\nfix_log_dir = \"\"\n", "fix_log_dir"),
            ("[position]\nwal_initial_mb = 0\n", "wal_initial_mb"),
            ("[position]\nsnapshot_interval_ms = 0\n", "snapshot_interval_ms"),
            ("[intake]\nbind = \"\"\n", "[intake] bind"),
            ("[intake]\nqueue_capacity = 0\n", "queue_capacity"),
            ("[marks]\nmanual_reload_ms = 0\n", "manual_reload_ms"),
            ("[rollover]\nday_check_interval_ms = 0\n", "day_check_interval_ms"),
            ("[admin]\nbind = \" \"\n", "[admin] bind"),
            ("[markets.cna]\nmarket = \"fx\"\ntimezone = \"Asia/Shanghai\"\nday_cutoff = \"00:00\"\nprice_scale = 2\n", "market field"),
            ("[markets.lse]\nmarket = \"fx\"\ntimezone = \"Europe/London\"\nday_cutoff = \"00:00\"\nprice_scale = 2\n", "not a known market"),
        ];
        for (text, needle) in invalid {
            let err = parse(text).unwrap().validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
    }

    #[test]
    fn dev_config_file_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/position/position.toml");
        let raw = std::fs::read_to_string(&path).unwrap();
        let text = kunlun_common::config::expand_env_with(&raw, "position.toml", |_| None).unwrap();
        let cfg: PositionConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.admin.bind, "127.0.0.1:9121");
        assert_eq!(cfg.intake.bind, "127.0.0.1:9120");
        assert_eq!(cfg.position.wal_day_market, Market::Fx);
        assert_eq!(cfg.opening_path(), None, "every account starts flat");
        assert_eq!(cfg.redundant_channel.resolve(LABEL_INTAKE).ack_batch_size, 64);
        let model = cfg.charges.model().unwrap();
        // A-shares: commission and transfer fee 0.025% on both sides, stamp duty 0.05% on sales.
        let cna = model.rules(Market::CnA);
        assert_eq!(
            (cna.fee.rate().to_string(), cna.fee.side()),
            ("0.00025".to_string(), SideFilter::Both)
        );
        assert_eq!(
            (cna.tax.rate().to_string(), cna.tax.side()),
            ("0.0005".to_string(), SideFilter::Sell)
        );
        let fx = model.rules(Market::Fx);
        assert_eq!(
            (fx.fee.rate().to_string(), fx.fee.side()),
            ("0.001".to_string(), SideFilter::Both)
        );
        assert!(fx.tax.rate().is_zero());
        assert_eq!(model.dp().dp(Ccy::JPY), 0);
        assert!(
            cfg.data_export.enabled,
            "the dev cluster stores every record in the database"
        );
        assert!(
            cfg.reconcile.enabled,
            "missed reports are read back from reply's FIX log"
        );
        let reply =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/reply/reply.toml"))
                .unwrap();
        let reply: toml::Value = toml::from_str(&reply).unwrap();
        assert_eq!(
            reply
                .get("reply")
                .and_then(|r| r.get("logs_dir"))
                .and_then(toml::Value::as_str)
                .map(Path::new),
            Some(cfg.reconcile.fix_log_dir.as_path()),
            "the FIX log reply writes"
        );
        assert_eq!(cfg.data_export.addr, "127.0.0.1:9110", "kunlun-data's [ingest] bind");
        assert_eq!(cfg.data_export_channel().outbox_high_water_bytes, 268_435_456);
        // The daily ranges come from the same kunlun-data, on a channel of their own.
        assert!(cfg.bars.enabled);
        assert_eq!((cfg.bars_addr(), cfg.bars_channel().slot_count), ("127.0.0.1:9110", 1));
        // Same trading-day rules as the account service.
        let account = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/account/account.toml"),
        )
        .unwrap();
        let account: toml::Value = toml::from_str(&account).unwrap();
        let position: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(account.get("markets"), position.get("markets"));
        assert_eq!(cfg.manual_marks_path(), Some(PathBuf::from("marks.toml")));
        // The poll list is subscribed at the quote service on the order host (K18 across hosts:
        // two slots); the poll list files are in place.
        let q = &cfg.quote;
        assert!(q.enabled);
        assert_eq!(
            (q.source, q.addr.as_str(), q.subscriber.as_str()),
            (QuoteSourceKind::Subscribe, "127.0.0.1:9130", "position")
        );
        assert_eq!((q.resync_ms, q.request_timeout_ms), (60_000, 3_000));
        assert!(
            raw.contains("addr = \"${KUNLUN_ORDER_HOST:-127.0.0.1}:9130\""),
            "the order host as seen from the proxy host"
        );
        let ch = cfg.quote_channel();
        assert_eq!(ch.slot_count, 2);
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        // The quote service lets this subscriber in from the proxy host.
        let quote =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/quote/quote.toml"))
                .unwrap();
        assert!(
            quote.contains("allowed_peers = [\"127.0.0.1\", \"${KUNLUN_PROXY_HOST:-127.0.0.1}\""),
            "kunlun-quote's [listener] allowed_peers"
        );
        let quote: toml::Value =
            toml::from_str(&kunlun_common::config::expand_env_with(&quote, "quote.toml", |_| None).unwrap()).unwrap();
        assert!(
            quote["registry"]["subscribers"].get(q.subscriber.as_str()).is_some(),
            "position is on the quote service's allowlist"
        );
        let port = q.addr.rsplit(':').next().unwrap();
        assert!(quote["listener"]["bind"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":{port}")));
        let mut cfg = cfg;
        cfg.base_dir = path.parent().unwrap().to_path_buf();
        assert!(cfg.watchlist_path().unwrap().is_file());
        assert!(cfg.quote_file_path().is_file());
        assert!(crate::quote::poll_list::load_watchlist(&cfg.watchlist_path().unwrap())
            .unwrap()
            .is_empty());
        let inst = cfg.load_instruments().unwrap();
        assert!(
            inst.enabled.contains(&SymbolKey::new(Market::CnA, "600519")),
            "{inst:?}"
        );
        // The instrument scales are the market parameters' (the figures do not depend on the file).
        for (sym, scale) in &inst.scales {
            assert_eq!(
                *scale,
                cfg.market_params(sym.market).price_scale_for(&sym.symbol),
                "{sym}"
            );
        }
        // Targets are kept, with the A-share holidays the quote service, order and account read.
        let t = &cfg.targets;
        assert!(t.enabled);
        assert_eq!(
            (t.max_amount, t.max_per_account),
            (Amount::from_units(10_000_000_000), 200)
        );
        let holidays = cfg.target_holidays_path().unwrap();
        assert!(
            holidays.ends_with(Path::new("quote").join("cna_holidays.txt")),
            "{}",
            holidays.display()
        );
        // The target day follows kunlun-quote's calendar over the subscription, cached under
        // the data directory; until it answers, the holiday file.
        assert_eq!(
            (cfg.calendar.source, cfg.calendar.cache_dir.as_path()),
            (CalendarSourceKind::Quote, Path::new("calendar"))
        );
        assert_eq!(cfg.calendar_link(), (CalendarLinkKind::Subscribe, None));
        let tmp = tempfile::tempdir().unwrap();
        cfg.position.data_dir = tmp.path().join("position");
        let cal = cfg.load_target_calendar().unwrap();
        assert_eq!(
            (cal.origin(), cal.shared().source()),
            (crate::targets::CalendarOrigin::File, CalendarSourceKind::Quote)
        );
        assert!(cal.calendar().load().holiday_count(Market::CnA) > 0);
    }

    #[test]
    fn compose_config_file_matches_the_dev_file() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |rel: &str| {
            let raw = std::fs::read_to_string(root.join(rel)).unwrap();
            kunlun_common::config::expand_env_with(&raw, rel, |_| None).unwrap()
        };
        let compose_text = read("deploy/compose/position/position.toml");
        let compose: PositionConfig = kunlun_common::config::parse_toml(&compose_text).unwrap();
        compose.validate().unwrap();
        // The manual-mark file of the compose setup is the dev one, relative to the compose file.
        let mut cfg = compose.clone();
        cfg.base_dir = root.join("deploy/compose/position");
        let marks = cfg.manual_marks_path().unwrap();
        assert!(
            marks.ends_with(Path::new("dev").join("position").join("marks.toml")),
            "{}",
            marks.display()
        );
        assert!(root.join("configs/dev/position/marks.toml").is_file());
        // So are the instrument, quotes, watchlist, and holiday files.
        for (path, dev) in [
            (cfg.instruments_path().unwrap(), "instruments.toml"),
            (cfg.quote_file_path(), "position/quotes.toml"),
            (cfg.watchlist_path().unwrap(), "position/quote_watchlist.toml"),
            (cfg.target_holidays_path().unwrap(), "quote/cna_holidays.txt"),
        ] {
            assert!(path.ends_with(Path::new("dev").join(dev)), "{}", path.display());
            assert!(root.join("configs/dev").join(dev).is_file(), "{dev}");
        }
        // The quote service runs on kunlun-c (203.0.113.30), whose quote.toml lets kunlun-b in.
        assert_eq!(cfg.quote.addr, "203.0.113.30:9130");
        let quote: toml::Value = toml::from_str(&read("deploy/compose/quote/quote.toml")).unwrap();
        let peers: Vec<&str> = quote["listener"]["allowed_peers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(toml::Value::as_str)
            .collect();
        assert!(peers.contains(&"203.0.113.20"), "{peers:?}");
        assert!(quote["registry"]["subscribers"]
            .get(cfg.quote.subscriber.as_str())
            .is_some());
        // Everything else is the dev configuration.
        let mut dev: toml::Value = toml::from_str(&read("configs/dev/position/position.toml")).unwrap();
        let mut compose: toml::Value = toml::from_str(&compose_text).unwrap();
        for v in [&mut dev, &mut compose] {
            v.get_mut("marks")
                .and_then(toml::Value::as_table_mut)
                .unwrap()
                .remove("manual_file");
            v.get_mut("position")
                .and_then(toml::Value::as_table_mut)
                .unwrap()
                .remove("instruments");
            let q = v.get_mut("quote").and_then(toml::Value::as_table_mut).unwrap();
            q.remove("file");
            q.remove("watchlist_file");
            q.remove("addr");
            v.get_mut("targets")
                .and_then(toml::Value::as_table_mut)
                .unwrap()
                .remove("holidays_file");
        }
        assert_eq!(dev, compose);
    }
}
