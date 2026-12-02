//! `system.toml` configuration.
//!
//! Every section has defaults; unknown fields are rejected as errors.
//!
//! ```toml
//! [system]
//! bind = "127.0.0.1:7777"
//! data_dir = "./data/system"
//!
//! [launcher]
//! enabled = true
//! [launcher.data]
//! binary = "kunlun-data"
//! config = "configs/dev/data/data.toml"
//! probe_addr = "127.0.0.1:9110"
//! restart = "on-failure"          # never (default) | on-failure
//! restart_prevent_exit = [0, 2, 6]
//! restart_initial_ms = 2000
//! restart_max_ms = 60000
//! restart_burst = 5
//! restart_window_ms = 600000
//! [launcher.account]
//! binary = "kunlun-account"
//! config = "configs/dev/account/account.toml"
//! probe_addr = "127.0.0.1:9101"
//!
//! [ranges.order_id]
//! block_size = 1_000_000
//! [ranges.reply_seq]
//! block_size = 1_000_000
//!
//! [order_heartbeat]
//! addr = "127.0.0.1:9999"
//!
//! [markets.fx]
//! schedule_enabled = true
//! timezone = "America/New_York"
//! trading_weekdays = [1, 2, 3, 4, 5, 6, 7]
//! sessions = []
//!
//! [shutdown_grace]
//! ready_timeout_ms = 5000
//! children_ms = 5000
//!
//! [store]                       # users, funds, accounts through kunlun-data (K28, K12)
//! enabled = true
//! data_addr = "127.0.0.1:9110"
//! request_timeout_ms = 5000
//! in_doubt_retry_ms = 2000
//!
//! [store.emergency]             # emergency suspensions while kunlun-data is unavailable
//! enabled = true
//! journal = "./data/system/emergency.jsonl"
//! archive_keep_days = 30
//!
//! [manager]                     # K24
//! enabled = true
//! bind = "0.0.0.0:7778"
//! allowed_peers = ["127.0.0.1"]
//!
//! [bootstrap]
//! admin_username = "admin"
//! admin_password_hash = "${KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH:-}"
//! import_clients = "configs/dev/clients.toml"
//!
//! [directory]                   # daily publication to dispatch, account, position
//! enabled = true
//! timezone = "Asia/Shanghai"
//! publish_times = ["08:00"]
//! catchup_on_start = true
//! shrink_guard_pct = 20
//! resend_unacked_ms = 30000
//!
//! [position_query]              # K27: PnL from kunlun-position
//! enabled = true
//! addr = "127.0.0.1:9120"
//! timeout_ms = 5000
//!
//! [admin_http]
//! enabled = true
//! bind = "127.0.0.1:7779"
//!
//! [client_update]               # K29: trading-App releases
//! enabled = true
//! bind = "0.0.0.0:7780"
//! allowed_peers = ["127.0.0.1"]
//! root = "./updates/trading-app"
//! platforms = ["windows", "macos"]
//! max_connections = 32
//! max_downloads = 4
//! max_bytes_per_sec = 4194304
//! handshake_timeout_ms = 10000
//! idle_timeout_ms = 60000
//! rescan_ms = 10000
//! require_signature = true
//!
//! [quote_admin]                 # K31: trading calendar and fetch status from kunlun-quote
//! enabled = true
//! addr = "127.0.0.1:9130"
//! timeout_ms = 3000
//! retry_after_ms = 2000
//!
//! [risk]                        # risk settings, the daily baseline, risk publications
//! baseline_ack_timeout_ms = 30000
//! baseline_retry_after_ms = 5000
//! baseline_write_rows = 1000
//! publish_merge_ms = 1000
//! funding_check_ms = 30000
//!
//! [risk.estimate.fx]            # the FX margin rate of the manager-app's estimates
//! margin_bp = 500
//! [risk.estimate.fx.margin_overrides]
//! USDJPY = 300
//!
//! [tasks]                       # tasks of the funds (task.*), the daily evaluation, task publications
//! enabled = false
//! evaluate_at = "08:00"         # [directory] timezone, every day
//! catchup_on_start = true
//! retry_ms = 60000
//! publish_merge_ms = 1000
//! max_open_per_fund = 500
//! max_accounts_per_task = 64
//! max_per_account_view = 50
//! show_closed_days = 7
//! keep_closed_days = 90
//! markets = ["cna"]
//!
//! [announcements]               # system announcements, created on this host only (kunlun-system announce)
//! enabled = true
//! journal = "./data/system/announcements.jsonl"
//! max_active = 20
//! max_per_hour = 30
//! max_flash_per_sec = 1
//! keep_days = 30
//! max_text_chars = 300
//! max_text_lines = 3
//! default_audience = "all"      # clients | managers | all
//! ack_wait_ms = 3000
//! ```
//!
//! `[store]`, `[manager]`, `[directory]`, `[position_query]`, `[admin_http]`, `[client_update]`,
//! `[quote_admin]`, `[tasks]` and `[announcements]` are off unless enabled, so a configuration
//! without them runs only the range allocation, the halt control and the launcher.
//! `[client_update]` needs none of the others; `[position_query]` opens with the store and
//! `[quote_admin]` with the manager listener; `[tasks]` needs the store, the directory and
//! `[position_query]`; `[announcements]` needs `[admin_http]` on a loopback address, the only way
//! to create or end one, and uses `[directory] timezone` (also while the directory is off). `[risk]` has no switch: its
//! keys take their defaults when the section is absent, and it acts with the store, the directory
//! and `[position_query]`.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use kunlun_common::logging::LoggingConfig;
use kunlun_common::market::params::hhmm;
use kunlun_common::market::{Market, MarketParams, SessionWindow};
use kunlun_common::redundant_channel::AckModel;
use kunlun_common::redundant_channel_config::{RedundantChannelTomlRoot, ResolvedRedundantChannelConfig};
use kunlun_common::ver11_protocol::MAX_REPLY_SEQ;
use serde::Deserialize;

use crate::protocol::RangeKind;

/// Label of the inbound channel in `[redundant_channel.overrides]` (selects the ack batching parameters).
pub const LABEL_SYSTEM: &str = "system";

/// Label of the K28/K12 channel to kunlun-data in `[redundant_channel.overrides]`; always one
/// slot with cumulative acknowledgments, so at most one write set is in flight.
pub const LABEL_SYSTEM_STORE: &str = "system_store";

/// Label of the K27 channel to kunlun-position in `[redundant_channel.overrides]`; always one
/// slot with cumulative acknowledgments (kunlun-position answers every query with
/// `commit_with_reply`).
pub const LABEL_POSITION_ADMIN: &str = "position_admin";

/// Label of the K31 channel to kunlun-quote in `[redundant_channel.overrides]`; always cumulative
/// acknowledgments (kunlun-quote answers every query with `commit_with_reply`), two slots unless
/// configured (kunlun-quote runs on another host).
pub const LABEL_QUOTE_ADMIN: &str = "quote_admin";

/// The whole `system.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SystemConfig {
    /// Service-level settings
    pub system: SystemSection,
    /// Logging
    pub logging: LoggingConfig,
    /// Local child-service launcher
    pub launcher: LauncherConfig,
    /// Number ranges
    pub ranges: RangesConfig,
    /// order heartbeat
    pub order_heartbeat: OrderHeartbeatConfig,
    /// Per-market session schedules
    pub markets: MarketsConfig,
    /// Wait limits for halting order flow and shutting down
    pub shutdown_grace: ShutdownGraceConfig,
    /// The system store: state kept in memory, persisted through kunlun-data (K28, K12)
    pub store: StoreConfig,
    /// The manager listener (K24)
    pub manager: ManagerConfig,
    /// The first admin and the one-time `clients.toml` import
    pub bootstrap: BootstrapConfig,
    /// The daily directory publication (K25, K7, K26)
    pub directory: DirectoryConfig,
    /// The PnL link to kunlun-position (K27)
    pub position_query: PositionQueryConfig,
    /// The trading calendar and fetch status link to kunlun-quote (K31)
    pub quote_admin: QuoteAdminConfig,
    /// The loopback administration interface
    pub admin_http: AdminHttpConfig,
    /// The client-update listener (K29)
    pub client_update: ClientUpdateConfig,
    /// Risk settings, the daily risk baseline and risk publications
    pub risk: RiskSection,
    /// Tasks of the funds, their daily evaluation and task publications
    pub tasks: TasksSection,
    /// System announcements to every client and manager-app session
    pub announcements: AnnouncementsConfig,
    /// Reliable channel parameters
    pub redundant_channel: RedundantChannelTomlRoot,
}

/// `[system]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SystemSection {
    /// Inbound listener address, bound to loopback only.
    pub bind: String,
    /// Data directory containing range distribution logs under `{data_dir}/ranges/`.
    pub data_dir: PathBuf,
    /// Warn when clock synchronization offset exceeds this many milliseconds.
    pub max_clock_offset_ms: u64,
    /// Trading-schedule check interval in milliseconds.
    pub schedule_check_interval_ms: u64,
}

impl Default for SystemSection {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7777".to_string(),
            data_dir: PathBuf::from("./data/system"),
            max_clock_offset_ms: 500,
            schedule_check_interval_ms: 1_000,
        }
    }
}

/// Child-service kinds in startup order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChildKind {
    /// kunlun-data
    Data,
    /// kunlun-position
    Position,
    /// kunlun-account
    Account,
    /// kunlun-dispatch
    Dispatch,
    /// kunlun-reply
    Reply,
}

impl ChildKind {
    /// Startup order. data comes first so the others find its log intake when they start;
    /// position comes before reply so it is ready for the report copies; shutdown runs in
    /// reverse, so reply stops before position and data stops last, storing what the others
    /// flush.
    pub const START_ORDER: [ChildKind; 5] = [
        ChildKind::Data,
        ChildKind::Position,
        ChildKind::Account,
        ChildKind::Dispatch,
        ChildKind::Reply,
    ];

    /// Name for logging.
    pub const fn name(self) -> &'static str {
        match self {
            ChildKind::Data => "data",
            ChildKind::Position => "position",
            ChildKind::Account => "account",
            ChildKind::Dispatch => "dispatch",
            ChildKind::Reply => "reply",
        }
    }

    const fn default_binary(self) -> &'static str {
        match self {
            ChildKind::Data => "kunlun-data",
            ChildKind::Position => "kunlun-position",
            ChildKind::Account => "kunlun-account",
            ChildKind::Dispatch => "kunlun-dispatch",
            ChildKind::Reply => "kunlun-reply",
        }
    }

    const fn default_config(self) -> &'static str {
        match self {
            ChildKind::Data => "configs/dev/data/data.toml",
            ChildKind::Position => "configs/dev/position/position.toml",
            ChildKind::Account => "configs/dev/account/account.toml",
            ChildKind::Dispatch => "configs/dev/dispatch/dispatch.toml",
            ChildKind::Reply => "configs/dev/reply/reply.toml",
        }
    }

    /// Default readiness probe. data is probed on its K11 intake listener, which it binds before
    /// connecting to the database, so an unreachable database never delays the launcher.
    /// position is probed on its K14 listener, which it binds only after recovering its state.
    const fn default_probe(self) -> &'static str {
        match self {
            ChildKind::Data => "127.0.0.1:9110",
            ChildKind::Position => "127.0.0.1:9120",
            ChildKind::Account => "127.0.0.1:9101",
            ChildKind::Dispatch => "127.0.0.1:9102",
            ChildKind::Reply => "127.0.0.1:4880",
        }
    }
}

/// When the launcher starts a child again after it exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartMode {
    /// Never: an exit is logged and the child stays down.
    #[default]
    Never,
    /// After an exit with a code outside `restart_prevent_exit` or a termination by a signal.
    OnFailure,
}

/// `[launcher.<child>]`; empty string fields use child-service defaults.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChildConfig {
    /// Whether to launch.
    pub enabled: bool,
    /// Binary name or path.
    pub binary: String,
    /// `--config` value passed to the child.
    pub config: String,
    /// Readiness probe address; a successful TCP connection means ready.
    pub probe_addr: String,
    /// Whether an exited child is started again.
    pub restart: RestartMode,
    /// Exit codes that are never restarted (they need an operator).
    pub restart_prevent_exit: Vec<i32>,
    /// Wait before the first restart in milliseconds; each further restart doubles it.
    pub restart_initial_ms: u64,
    /// Longest wait before a restart in milliseconds.
    pub restart_max_ms: u64,
    /// Failures (restarted exits and readiness timeouts after a restart) allowed inside
    /// `restart_window_ms`; one more exit gives up.
    pub restart_burst: u32,
    /// Window of the failure count in milliseconds; a child running this long without a
    /// failure starts from zero again.
    pub restart_window_ms: u64,
}

impl Default for ChildConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            binary: String::new(),
            config: String::new(),
            probe_addr: String::new(),
            restart: RestartMode::Never,
            restart_prevent_exit: vec![0, 2, 6],
            restart_initial_ms: 2_000,
            restart_max_ms: 60_000,
            restart_burst: 5,
            restart_window_ms: 600_000,
        }
    }
}

/// Restart rules of one child after applying defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartSpec {
    /// Whether an exited child is started again.
    pub mode: RestartMode,
    /// Exit codes that are never restarted.
    pub prevent_exit: Vec<i32>,
    /// Wait before the first restart.
    pub initial: Duration,
    /// Longest wait before a restart.
    pub max: Duration,
    /// Failures allowed inside the window.
    pub burst: u32,
    /// Window of the failure count.
    pub window: Duration,
}

/// Child-service configuration after applying defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSpec {
    /// Service kind.
    pub kind: ChildKind,
    /// Whether to launch.
    pub enabled: bool,
    /// Binary name or path.
    pub binary: String,
    /// Configuration file path.
    pub config: PathBuf,
    /// Readiness probe address.
    pub probe_addr: String,
    /// Restart rules.
    pub restart: RestartSpec,
}

/// `[launcher]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LauncherConfig {
    /// Whether system launches children; otherwise an external manager such as systemd does.
    pub enabled: bool,
    /// Per-child readiness timeout in milliseconds; warn and continue on timeout.
    pub probe_timeout_ms: u64,
    /// Readiness probe retry interval in milliseconds.
    pub probe_interval_ms: u64,
    /// Interval of the exit checks of the children in milliseconds.
    pub monitor_interval_ms: u64,
    /// kunlun-data
    pub data: ChildConfig,
    /// kunlun-position
    pub position: ChildConfig,
    /// kunlun-account
    pub account: ChildConfig,
    /// kunlun-dispatch
    pub dispatch: ChildConfig,
    /// kunlun-reply
    pub reply: ChildConfig,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            probe_timeout_ms: 15_000,
            probe_interval_ms: 200,
            monitor_interval_ms: 1_000,
            data: ChildConfig::default(),
            position: ChildConfig::default(),
            account: ChildConfig::default(),
            dispatch: ChildConfig::default(),
            reply: ChildConfig::default(),
        }
    }
}

impl LauncherConfig {
    /// Configuration for one child after applying defaults.
    pub fn spec(&self, kind: ChildKind) -> ChildSpec {
        let raw = match kind {
            ChildKind::Data => &self.data,
            ChildKind::Position => &self.position,
            ChildKind::Account => &self.account,
            ChildKind::Dispatch => &self.dispatch,
            ChildKind::Reply => &self.reply,
        };
        let pick = |v: &str, d: &str| {
            if v.trim().is_empty() {
                d.to_string()
            } else {
                v.trim().to_string()
            }
        };
        ChildSpec {
            kind,
            enabled: raw.enabled,
            binary: pick(&raw.binary, kind.default_binary()),
            config: PathBuf::from(pick(&raw.config, kind.default_config())),
            probe_addr: pick(&raw.probe_addr, kind.default_probe()),
            restart: RestartSpec {
                mode: raw.restart,
                prevent_exit: raw.restart_prevent_exit.clone(),
                initial: Duration::from_millis(raw.restart_initial_ms),
                max: Duration::from_millis(raw.restart_max_ms.max(raw.restart_initial_ms)),
                burst: raw.restart_burst,
                window: Duration::from_millis(raw.restart_window_ms),
            },
        }
    }

    /// List all children in startup order.
    pub fn specs(&self) -> Vec<ChildSpec> {
        ChildKind::START_ORDER.iter().map(|k| self.spec(*k)).collect()
    }

    /// Probe timeout.
    pub fn probe_timeout(&self) -> Duration {
        Duration::from_millis(self.probe_timeout_ms)
    }

    /// Probe interval.
    pub fn probe_interval(&self) -> Duration {
        Duration::from_millis(self.probe_interval_ms.max(10))
    }

    /// Interval of the exit checks.
    pub fn monitor_interval(&self) -> Duration {
        Duration::from_millis(self.monitor_interval_ms.max(10))
    }

    /// Checks the restart rules of the children that restart.
    pub fn validate(&self) -> Result<(), String> {
        for kind in ChildKind::START_ORDER {
            let s = self.spec(kind);
            if s.restart.mode == RestartMode::Never {
                continue;
            }
            let name = kind.name();
            if s.restart.initial.is_zero() || s.restart.window.is_zero() {
                return Err(format!(
                    "[launcher.{name}] restart_initial_ms and restart_window_ms must be greater than zero"
                ));
            }
            if s.restart.burst == 0 {
                return Err(format!("[launcher.{name}] restart_burst must be at least 1"));
            }
        }
        Ok(())
    }
}

/// `[ranges.<kind>]`; omitted fields use defaults for that kind.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RangeConfig {
    /// Inclusive global start.
    pub start: Option<u64>,
    /// Inclusive global end.
    pub end: Option<u64>,
    /// Range size per grant.
    pub block_size: Option<u64>,
}

/// Range configuration after applying defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeSpec {
    /// Inclusive global start.
    pub start: u64,
    /// Inclusive global end.
    pub end: u64,
    /// Range size per grant.
    pub block_size: u64,
}

/// `[ranges]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RangesConfig {
    /// Order ID.
    pub order_id: RangeConfig,
    /// Report sequence.
    pub reply_seq: RangeConfig,
}

impl RangesConfig {
    /// Configuration for one range kind after applying defaults.
    pub fn spec(&self, kind: RangeKind) -> RangeSpec {
        let (raw, max) = match kind {
            // TOML integers are i64, so cap the default at i64::MAX for representable configuration.
            RangeKind::OrderId => (&self.order_id, i64::MAX as u64),
            RangeKind::ReplySeq => (&self.reply_seq, MAX_REPLY_SEQ),
        };
        RangeSpec {
            start: raw.start.unwrap_or(1),
            end: raw.end.unwrap_or(max),
            block_size: raw.block_size.unwrap_or(1_000_000),
        }
    }

    /// Validate each range configuration.
    pub fn validate(&self) -> Result<(), String> {
        for kind in RangeKind::ALL {
            let s = self.spec(kind);
            let name = kind.as_str();
            if s.start == 0 {
                return Err(format!("[ranges.{name}] start must be at least 1"));
            }
            if s.start > s.end {
                return Err(format!(
                    "[ranges.{name}] start ({}) must not exceed end ({})",
                    s.start, s.end
                ));
            }
            if s.block_size == 0 {
                return Err(format!("[ranges.{name}] block_size must be at least 1"));
            }
            if kind == RangeKind::ReplySeq && s.end > MAX_REPLY_SEQ {
                return Err(format!(
                    "[ranges.reply_seq] end must not exceed u48 limit {MAX_REPLY_SEQ}"
                ));
            }
        }
        Ok(())
    }
}

/// `[order_heartbeat]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OrderHeartbeatConfig {
    /// Whether enabled.
    pub enabled: bool,
    /// Order heartbeat address.
    pub addr: String,
    /// Alive interval in milliseconds.
    pub interval_ms: u64,
    /// Fixed reconnect interval after failure or disconnect, in milliseconds.
    pub reconnect_backoff_ms: u64,
    /// Per-connection timeout in milliseconds.
    pub connect_timeout_ms: u64,
    /// Whether Alive or Start after Stop from order clears the trading halt.
    pub resume_on_alive: bool,
}

impl Default for OrderHeartbeatConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            addr: "127.0.0.1:9999".to_string(),
            interval_ms: 25_000,
            reconnect_backoff_ms: 2_000,
            connect_timeout_ms: 3_000,
            resume_on_alive: true,
        }
    }
}

/// `[markets.<market>]`: trigger per-market stop and resume from trading schedules.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketScheduleConfig {
    /// Whether the schedule is enforced.
    pub schedule_enabled: bool,
    /// IANA time zone; defaults to `America/New_York` for FX and `Asia/Shanghai` for A-shares.
    pub timezone: Option<String>,
    /// Trading-day rollover time in `HH:MM`; defaults by market.
    pub day_cutoff: Option<String>,
    /// Trading weekdays (ISO 1=Monday through 7=Sunday); default is every day.
    pub trading_weekdays: Vec<u8>,
    /// Trading sessions in local time as `[start, end)`; an empty array means all day.
    pub sessions: Vec<SessionWindow>,
}

impl Default for MarketScheduleConfig {
    fn default() -> Self {
        Self {
            schedule_enabled: true,
            timezone: None,
            day_cutoff: None,
            trading_weekdays: vec![1, 2, 3, 4, 5, 6, 7],
            sessions: Vec::new(),
        }
    }
}

impl MarketScheduleConfig {
    /// Convert to `MarketParams` using time zone, rollover, trading weekdays, and sessions.
    pub fn to_params(&self, market: Market) -> Result<MarketParams, String> {
        let mut p = MarketParams::default_for(market);
        if let Some(tz) = &self.timezone {
            p.timezone = tz.clone();
        }
        if let Some(c) = &self.day_cutoff {
            p.day_cutoff = hhmm::parse(c)?;
        }
        p.trading_weekdays = self.trading_weekdays.clone();
        p.sessions = self.sessions.clone();
        p.validate()?;
        Ok(p)
    }

    /// Whether the schedule is always open on every day and hour.
    pub fn is_always_open(&self) -> bool {
        self.sessions.is_empty() && (1..=7).all(|d| self.trading_weekdays.contains(&d))
    }
}

/// `[markets]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketsConfig {
    /// Foreign exchange.
    pub fx: MarketScheduleConfig,
    /// A-shares.
    pub cna: MarketScheduleConfig,
}

impl MarketsConfig {
    /// Configuration for a market.
    pub fn get(&self, market: Market) -> &MarketScheduleConfig {
        match market {
            Market::Fx => &self.fx,
            Market::CnA => &self.cna,
        }
    }
}

/// `[shutdown_grace]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShutdownGraceConfig {
    /// Maximum wait in milliseconds for subscriber ready after broadcasting stop_sending.
    pub ready_timeout_ms: u64,
    /// Maximum wait in milliseconds for each child during shutdown before force termination.
    pub children_ms: u64,
}

impl Default for ShutdownGraceConfig {
    fn default() -> Self {
        Self {
            ready_timeout_ms: 5_000,
            children_ms: 5_000,
        }
    }
}

impl ShutdownGraceConfig {
    /// Ready wait limit.
    pub fn ready_timeout(&self) -> Duration {
        Duration::from_millis(self.ready_timeout_ms)
    }

    /// Child shutdown wait limit.
    pub fn children(&self) -> Duration {
        Duration::from_millis(self.children_ms)
    }
}

/// `[store]`: kunlun-system's store of users, funds and accounts. The state lives in memory;
/// every change is a write set sent over K28 to kunlun-data, and the state is loaded at start
/// through K12 `system_state` pages. Disabled, kunlun-system keeps only its range allocation,
/// halt control and launcher, and the manager listener cannot run.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StoreConfig {
    /// Whether the store runs.
    pub enabled: bool,
    /// kunlun-data's listener (K28 and K12 share it).
    pub data_addr: String,
    /// Time to wait for kunlun-data's answer; a write set without an answer by then is in doubt.
    pub request_timeout_ms: u64,
    /// Interval between resends of a write set in doubt (same `write_set_uid`).
    pub in_doubt_retry_ms: u64,
    /// Interval between `open` attempts while kunlun-data is unavailable or starting.
    pub open_retry_ms: u64,
    /// Interval between load attempts while the complete state cannot be loaded.
    pub load_retry_ms: u64,
    /// Interval between K28 `status` polls (kunlun-data's storage mode and storage check).
    pub status_poll_ms: u64,
    /// One error log after kunlun-data has been unavailable this long.
    pub data_unavailable_alert_ms: u64,
    /// Rows per `system_state` page of the load (at most 5000).
    pub load_page_rows: u32,
    /// `retry_after_ms` of an E6100 while kunlun-data is unavailable or a write set is in doubt.
    pub retry_after_ms: u64,
    /// `retry_after_ms` of an E6100 while kunlun-data's system store is starting.
    pub retry_after_starting_ms: u64,
    /// How long the answer of a write is kept for a repeated `request_id`; answers of this
    /// window are also reloaded from the audit trail at start.
    pub idempotency_window_ms: u64,
    /// Local time (`HH:MM`, in `[directory] timezone`) of the daily business reconciliation: the
    /// ledger projections in memory are compared with the totals kunlun-data recomputes from the
    /// ledger tables (K12 `system_digest`); a difference blocks the store (E9200). Empty turns
    /// the daily run off; a reconciliation also runs after kunlun-data reports a finished replay
    /// of its buffer.
    pub reconcile_at: String,
    /// The emergency suspension channel.
    pub emergency: EmergencyConfig,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            data_addr: "127.0.0.1:9110".to_string(),
            request_timeout_ms: 5_000,
            in_doubt_retry_ms: 2_000,
            open_retry_ms: 1_000,
            load_retry_ms: 5_000,
            status_poll_ms: 5_000,
            data_unavailable_alert_ms: 60_000,
            load_page_rows: 1_000,
            retry_after_ms: 1_000,
            retry_after_starting_ms: 500,
            idempotency_window_ms: 900_000,
            reconcile_at: String::new(),
            emergency: EmergencyConfig::default(),
        }
    }
}

/// `[store.emergency]`: suspending an account while kunlun-data is unavailable or a write set is
/// in doubt. The suspension is written to a local journal (each line synced before anything is
/// pushed or answered), pushed to dispatch and account at once, and written to kunlun-data as
/// the first write set once it is back. Needs `[directory] enabled`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmergencyConfig {
    /// Whether the channel is served.
    pub enabled: bool,
    /// The journal; empty means `{[system] data_dir}/emergency.jsonl`.
    pub journal: String,
    /// Days a persisted journal is kept as `emergency-<UTC>.persisted.jsonl`.
    pub archive_keep_days: u32,
}

impl Default for EmergencyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            journal: String::new(),
            archive_keep_days: 30,
        }
    }
}

/// `[manager]`: the manager listener (K24). The gateway relays manager-app connections to it,
/// each starting with the relay header; a connection from a loopback address may also speak
/// the manager frames directly (tools on the host, tests).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagerConfig {
    /// Whether the listener runs (needs `[store] enabled`).
    pub enabled: bool,
    /// Listener address.
    pub bind: String,
    /// Addresses allowed to relay connections (the gateway hosts); loopback addresses may also
    /// connect directly.
    pub allowed_peers: Vec<IpAddr>,
    /// Most open connections.
    pub max_connections: usize,
    /// Time for the relay header and the login frame.
    pub handshake_timeout_ms: u64,
    /// A connection without any frame for this long is closed; clients send heartbeats.
    pub idle_timeout_ms: u64,
    /// Failed password logins of one username from one source address before the username is
    /// locked for that address (other addresses still log in).
    pub max_failed_logins: u32,
    /// How long a username stays locked for that address; also the longest wait of an address
    /// and how long a failure count without a new failure lasts.
    pub lockout_ms: u64,
    /// Failed password logins from one source address, whatever the usernames, after which the
    /// address waits between attempts; 0 never makes it wait.
    pub source_backoff_after: u32,
    /// The first wait of such an address; each further failure doubles it, up to `lockout_ms`.
    pub source_backoff_ms: u64,
    /// How long a resume token stays valid after its connection closed.
    pub resume_token_ttl_ms: u64,
    /// Requests of one connection handled at the same time.
    pub max_inflight_per_session: usize,
    /// Argon2id memory cost (KiB) of the password hashes kunlun-system creates.
    pub password_hash_memory_kib: u32,
    /// Argon2id iterations of the password hashes kunlun-system creates.
    pub password_hash_iterations: u32,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "0.0.0.0:7778".to_string(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            max_connections: 64,
            handshake_timeout_ms: 10_000,
            idle_timeout_ms: 60_000,
            max_failed_logins: 5,
            lockout_ms: 900_000,
            source_backoff_after: 10,
            source_backoff_ms: 1_000,
            resume_token_ttl_ms: 300_000,
            max_inflight_per_session: 16,
            password_hash_memory_kib: 19_456,
            password_hash_iterations: 2,
        }
    }
}

/// `[bootstrap]`: the first admin, created when the loaded state has no admin, and the one-time
/// import of a `clients.toml` into a store without accounts.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BootstrapConfig {
    /// Username of the first admin.
    pub admin_username: String,
    /// Argon2id PHC hash of its password (`kunlun-secret hash-password`); empty creates no admin.
    pub admin_password_hash: String,
    /// `clients.toml` imported (funds and accounts) when the loaded state has no account;
    /// empty imports nothing. Relative to the working directory.
    pub import_clients: String,
}

impl Default for BootstrapConfig {
    fn default() -> Self {
        Self {
            admin_username: "admin".to_string(),
            admin_password_hash: String::new(),
            import_clients: String::new(),
        }
    }
}

/// `[directory]`: the daily publication of the accounts (and pending transfers) to dispatch
/// (`auth`), account (`trading`) and position (`funding`) over the system listener.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DirectoryConfig {
    /// Whether publications are made and served (needs `[store] enabled`).
    pub enabled: bool,
    /// IANA time zone of `publish_times`.
    pub timezone: String,
    /// Local publish times (`HH:MM`), every day.
    pub publish_times: Vec<String>,
    /// Publish at start when a time of the day passed without a publication.
    pub catchup_on_start: bool,
    /// A full publication with this share fewer accounts than the previous one (or none at all)
    /// needs an admin's confirmation (E4104); a scheduled one waits.
    pub shrink_guard_pct: u32,
    /// Interval of the pushes to consumers that have not acknowledged the current publication.
    pub resend_unacked_ms: u64,
    /// Local time (`HH:MM`, in `timezone`) after which a publication no longer carries share
    /// allocations and recalls: shares move only before the A-share market opens, so a pending
    /// share transfer waits for the next publication before this time. Cash transfers go with
    /// every full publication.
    pub stock_transfer_cutoff: String,
}

impl Default for DirectoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            timezone: "Asia/Shanghai".to_string(),
            publish_times: vec!["08:00".to_string()],
            catchup_on_start: true,
            shrink_guard_pct: 20,
            resend_unacked_ms: 30_000,
            stock_transfer_cutoff: "09:00".to_string(),
        }
    }
}

/// A local `HH:MM` time of the configuration.
pub fn parse_hhmm(what: &str, s: &str) -> Result<chrono::NaiveTime, String> {
    chrono::NaiveTime::parse_from_str(s.trim(), "%H:%M").map_err(|_| format!("{what} {s:?} is not a time HH:MM"))
}

impl DirectoryConfig {
    /// Checks the time zone, the times and the guard.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        crate::directory::schedule::Schedule::new(&self.timezone, &self.publish_times)
            .map_err(|e| format!("[directory] {e}"))?;
        if self.shrink_guard_pct > 100 {
            return Err(format!(
                "[directory] shrink_guard_pct must be 0-100, got {}",
                self.shrink_guard_pct
            ));
        }
        if self.resend_unacked_ms == 0 {
            return Err("[directory] resend_unacked_ms must be greater than zero".into());
        }
        parse_hhmm("[directory] stock_transfer_cutoff", &self.stock_transfer_cutoff)?;
        Ok(())
    }
}

/// `[position_query]`: the link to kunlun-position (K27) for the `pnl.*` operations and the
/// holdings check of `account.close`. Disabled, `pnl.*` answer E4004 (`not_available`) and
/// `account.close` checks the ledger only.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PositionQueryConfig {
    /// Whether the link runs.
    pub enabled: bool,
    /// kunlun-position's K14 listener (K27 shares it).
    pub addr: String,
    /// Time to wait for an answer; a query without one fails with E6102.
    pub timeout_ms: u64,
    /// `retry_after_ms` of an E6102.
    pub retry_after_ms: u64,
}

impl Default for PositionQueryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: "127.0.0.1:9120".to_string(),
            timeout_ms: 5_000,
            retry_after_ms: 1_000,
        }
    }
}

impl PositionQueryConfig {
    /// Checks the link settings.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.addr.trim().is_empty() {
            return Err("[position_query] addr must not be empty".into());
        }
        if self.timeout_ms == 0 {
            return Err("[position_query] timeout_ms must be greater than zero".into());
        }
        Ok(())
    }

    /// The answer timeout.
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

/// `[quote_admin]`: the link to kunlun-quote (K31) for `calendar.status`, the read-only status of
/// its A-share trading calendar, and `quote.fetch_status`, how it fetches the bars. Disabled, both
/// answer E4004 (`not_available`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuoteAdminConfig {
    /// Whether the link runs.
    pub enabled: bool,
    /// kunlun-quote's listener (K31 shares it with K18, K19, K22 and K30).
    pub addr: String,
    /// Time to wait for an answer; a query without one fails with E6103.
    pub timeout_ms: u64,
    /// `retry_after_ms` of an E6103.
    pub retry_after_ms: u64,
}

impl Default for QuoteAdminConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: "127.0.0.1:9130".to_string(),
            timeout_ms: 3_000,
            retry_after_ms: 2_000,
        }
    }
}

impl QuoteAdminConfig {
    /// Checks the link settings.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.addr.trim().is_empty() {
            return Err("[quote_admin] addr must not be empty".into());
        }
        if self.timeout_ms == 0 {
            return Err("[quote_admin] timeout_ms must be greater than zero".into());
        }
        Ok(())
    }

    /// The answer timeout.
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

/// `[risk]`: kunlun-system's part of the account risk control: the `risk.*` operations, the
/// `risk_baseline` answers to the account service (K7) and the `risk` publications of the
/// `trading` view.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RiskSection {
    /// Longest wait of a `risk_baseline` request for the position service to acknowledge the
    /// `funding` view of the request's publication; then `not_ready`.
    pub baseline_ack_timeout_ms: u64,
    /// `retry_after_ms` of a `not_ready` or `unavailable` answer.
    pub baseline_retry_after_ms: u64,
    /// Accounts per write set of a baseline (a day's baseline is one write set up to this many
    /// accounts).
    pub baseline_write_rows: usize,
    /// Risk changes within this window go out in one `risk` publication.
    pub publish_merge_ms: u64,
    /// Interval of the check of the intraday funding adjustments (transfers answered by the
    /// position service also start one).
    pub funding_check_ms: u64,
    /// `[risk.estimate]`: parameters of the use estimates the manager-app shows.
    pub estimate: RiskEstimateConfig,
}

impl Default for RiskSection {
    fn default() -> Self {
        Self {
            baseline_ack_timeout_ms: 30_000,
            baseline_retry_after_ms: 5_000,
            baseline_write_rows: 1_000,
            publish_merge_ms: 1_000,
            funding_check_ms: 30_000,
            estimate: RiskEstimateConfig::default(),
        }
    }
}

/// `[risk.estimate]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RiskEstimateConfig {
    /// `[risk.estimate.fx]`.
    pub fx: FxEstimateConfig,
}

/// `[risk.estimate.fx]`: kunlun-system's copy of the FX margin rate; the account service's
/// `[risk.markets.fx]` is the one its checks use.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FxEstimateConfig {
    /// Margin rate in basis points of the notional (1–10000).
    pub margin_bp: u32,
    /// Margin rate per currency pair, overriding `margin_bp`.
    pub margin_overrides: BTreeMap<String, u32>,
}

impl Default for FxEstimateConfig {
    fn default() -> Self {
        Self {
            margin_bp: kunlun_risk::config::DEFAULT_MARGIN_BP,
            margin_overrides: BTreeMap::new(),
        }
    }
}

impl RiskSection {
    /// Checks the values.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [
            ("baseline_ack_timeout_ms", self.baseline_ack_timeout_ms),
            ("baseline_retry_after_ms", self.baseline_retry_after_ms),
            ("publish_merge_ms", self.publish_merge_ms),
            ("funding_check_ms", self.funding_check_ms),
        ] {
            if v == 0 {
                return Err(format!("[risk] {name} must be greater than zero"));
            }
        }
        if self.baseline_write_rows == 0 || self.baseline_write_rows > 5_000 {
            return Err(format!(
                "[risk] baseline_write_rows must be 1-5000, got {}",
                self.baseline_write_rows
            ));
        }
        self.engine_config()
            .validate()
            .map_err(|e| format!("[risk.estimate.fx] {}", e.trim_start_matches("risk.markets.fx: ")))
    }

    /// The market parameters of the estimates and the checks, as the risk crate takes them.
    pub fn engine_config(&self) -> kunlun_risk::RiskConfig {
        let fx = kunlun_risk::MarketConfig {
            margin_bp: Some(self.estimate.fx.margin_bp),
            margin_overrides: self.estimate.fx.margin_overrides.clone(),
            ..kunlun_risk::MarketConfig::default()
        };
        let mut cfg = kunlun_risk::RiskConfig::default();
        cfg.markets.insert(Market::Fx, fx);
        cfg
    }
}

/// `[tasks]`: the `task.*` operations, the daily evaluation of the assignments and the `task`
/// publications of the `trading` view. Disabled, every `task.*` operation answers E4004
/// (`not_available`), nothing is evaluated and no publication carries `tasks`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TasksSection {
    /// Whether tasks are served (needs `[store]`, `[directory]` and `[position_query]` enabled).
    pub enabled: bool,
    /// Local time (`HH:MM`, in `[directory] timezone`) of the daily evaluation, every day.
    pub evaluate_at: String,
    /// At start, evaluate the day at once when its evaluation time has passed (only the
    /// assignments the day has not judged yet).
    pub catchup_on_start: bool,
    /// Interval of the retries of the groups an evaluation could not read or write, until they
    /// succeed or the day ends.
    pub retry_ms: u64,
    /// Task changes within this window go out in one `task` publication.
    pub publish_merge_ms: u64,
    /// Most open tasks of one fund.
    pub max_open_per_fund: usize,
    /// Most accounts of one task (at most 64).
    pub max_accounts_per_task: usize,
    /// Most tasks of one account in its `trading` entry (open ones first, nearest deadline first).
    pub max_per_account_view: usize,
    /// Days a final assignment stays in the `trading` entry of its account.
    pub show_closed_days: u32,
    /// Days a closed or removed task keeps its last revision's details in memory (`task.list`,
    /// `task.get`).
    pub keep_closed_days: u32,
    /// Markets tasks may be created in.
    pub markets: Vec<Market>,
}

impl Default for TasksSection {
    fn default() -> Self {
        Self {
            enabled: false,
            evaluate_at: "08:00".to_string(),
            catchup_on_start: true,
            retry_ms: 60_000,
            publish_merge_ms: 1_000,
            max_open_per_fund: 500,
            max_accounts_per_task: kunlun_common::task::MAX_TASK_ACCOUNTS,
            max_per_account_view: 50,
            show_closed_days: 7,
            keep_closed_days: 90,
            markets: vec![Market::CnA],
        }
    }
}

impl TasksSection {
    /// Checks the values.
    pub fn validate(&self) -> Result<(), String> {
        parse_hhmm("[tasks] evaluate_at", &self.evaluate_at)?;
        for (name, v) in [
            ("retry_ms", self.retry_ms),
            ("publish_merge_ms", self.publish_merge_ms),
            ("max_open_per_fund", self.max_open_per_fund as u64),
            ("max_per_account_view", self.max_per_account_view as u64),
        ] {
            if v == 0 {
                return Err(format!("[tasks] {name} must be greater than zero"));
            }
        }
        if self.max_accounts_per_task == 0 || self.max_accounts_per_task > kunlun_common::task::MAX_TASK_ACCOUNTS {
            return Err(format!(
                "[tasks] max_accounts_per_task must be 1-{}, got {}",
                kunlun_common::task::MAX_TASK_ACCOUNTS,
                self.max_accounts_per_task
            ));
        }
        if self.markets.is_empty() {
            return Err("[tasks] markets must name at least one market".into());
        }
        for (i, m) in self.markets.iter().enumerate() {
            if self.markets[..i].contains(m) {
                return Err(format!("[tasks] market {} is listed twice", m.as_str()));
            }
        }
        Ok(())
    }

    /// The evaluation time.
    pub fn evaluate_time(&self) -> chrono::NaiveTime {
        parse_hhmm("[tasks] evaluate_at", &self.evaluate_at).unwrap_or(chrono::NaiveTime::MIN)
    }
}

/// `[announcements]`: system announcements, created and ended only through the loopback
/// administration interface (`kunlun-system announce`), kept in a local journal, pushed to
/// kunlun-dispatch over the system listener (K25) and to the manager-app sessions. Disabled, the
/// administration endpoints answer E4004 (`not_available`), subscriptions are refused and
/// `announcement.list` answers E4004.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnnouncementsConfig {
    /// Whether announcements are served (needs `[admin_http]` enabled on a loopback address).
    pub enabled: bool,
    /// The journal; empty means `{[system] data_dir}/announcements.jsonl`.
    pub journal: String,
    /// Most scheduled and active announcements at once (1–100); one more is refused (E4005
    /// `too_many_active`).
    pub max_active: usize,
    /// Most creations per hour (1–600); one more is refused (E6001).
    pub max_per_hour: usize,
    /// Most instant creations per second (1–10); one more is refused (E6001).
    pub max_flash_per_sec: usize,
    /// Days an ended or expired announcement stays in the journal and the lists (1–366).
    pub keep_days: u32,
    /// Most characters of the text of one language (1–1000).
    pub max_text_chars: usize,
    /// Most lines of the text of one language (1–10).
    pub max_text_lines: usize,
    /// Audience of a request that names none.
    pub default_audience: kunlun_common::announce::Audience,
    /// Longest wait of a request for kunlun-dispatch's acknowledgment, and the interval of the
    /// repushes of an unacknowledged set (0–10000).
    pub ack_wait_ms: u64,
}

impl Default for AnnouncementsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            journal: String::new(),
            max_active: 20,
            max_per_hour: 30,
            max_flash_per_sec: 1,
            keep_days: 30,
            max_text_chars: kunlun_common::announce::MAX_TEXT_CHARS,
            max_text_lines: kunlun_common::announce::MAX_TEXT_LINES,
            default_audience: kunlun_common::announce::Audience::All,
            ack_wait_ms: 3_000,
        }
    }
}

impl AnnouncementsConfig {
    /// Checks the ranges of the values.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        for (name, v, lo, hi) in [
            ("max_active", self.max_active as u64, 1, 100),
            ("max_per_hour", self.max_per_hour as u64, 1, 600),
            ("max_flash_per_sec", self.max_flash_per_sec as u64, 1, 10),
            ("keep_days", u64::from(self.keep_days), 1, 366),
            ("max_text_chars", self.max_text_chars as u64, 1, 1_000),
            ("max_text_lines", self.max_text_lines as u64, 1, 10),
            ("ack_wait_ms", self.ack_wait_ms, 0, 10_000),
        ] {
            if v < lo || v > hi {
                return Err(format!("[announcements] {name} must be {lo}-{hi}, got {v}"));
            }
        }
        Ok(())
    }
}

/// `[admin_http]`: loopback HTTP with `/health`, `/ready`, `/metrics` and `/admin/store`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminHttpConfig {
    /// Whether the interface runs.
    pub enabled: bool,
    /// Listener address (loopback).
    pub bind: String,
}

impl Default for AdminHttpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1:7779".to_string(),
        }
    }
}

/// `[client_update]`: the client-update listener (K29) serving trading-App releases from `root`.
/// The gateway relays update connections to it, each starting with the relay header; a
/// connection from a loopback address may also speak the update frames directly. It needs no
/// database and none of the other sections.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientUpdateConfig {
    /// Whether the listener runs.
    pub enabled: bool,
    /// Listener address.
    pub bind: String,
    /// Addresses allowed to relay connections (the gateway hosts); loopback addresses may also
    /// connect directly.
    pub allowed_peers: Vec<IpAddr>,
    /// Release root: `<root>/<platform>/<MAJOR.MINOR.PATCH>/`, relative to the working directory.
    /// A missing root is not an error; nothing is offered until it exists.
    pub root: PathBuf,
    /// Platform directories served (`[a-z0-9-]{1,32}` each).
    pub platforms: Vec<String>,
    /// Most open connections.
    pub max_connections: usize,
    /// Files streamed at the same time over all connections; a `file` request beyond it is
    /// answered E6001 with `retry_after_ms`.
    pub max_downloads: usize,
    /// Bytes per second one connection streams; 0 is unlimited.
    pub max_bytes_per_sec: u64,
    /// Time for the relay header and the hello frame.
    pub handshake_timeout_ms: u64,
    /// A connection without a request for this long, and not streaming a file, is closed.
    pub idle_timeout_ms: u64,
    /// A hello rescans the root when the last scan is older than this; 0 rescans on every hello.
    pub rescan_ms: u64,
    /// Refuse version directories without `update-manifest.json.minisig`. kunlun-system holds no
    /// public key: it checks that the signature is present and names the release, the App
    /// verifies it.
    pub require_signature: bool,
}

impl Default for ClientUpdateConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "0.0.0.0:7780".to_string(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            root: PathBuf::from("./updates/trading-app"),
            platforms: vec!["windows".to_string(), "macos".to_string()],
            max_connections: 32,
            max_downloads: 4,
            max_bytes_per_sec: 4 * 1024 * 1024,
            handshake_timeout_ms: 10_000,
            idle_timeout_ms: 60_000,
            rescan_ms: 10_000,
            require_signature: true,
        }
    }
}

impl ClientUpdateConfig {
    /// Checks the listener settings.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.bind.trim().is_empty() {
            return Err("[client_update] bind must not be empty".into());
        }
        if self.root.as_os_str().is_empty() {
            return Err("[client_update] root must not be empty".into());
        }
        if self.platforms.is_empty() {
            return Err("[client_update] platforms must name at least one platform".into());
        }
        for (i, p) in self.platforms.iter().enumerate() {
            if !kunlun_common::client_update::is_valid_platform(p) {
                return Err(format!("[client_update] platform {p:?} must be 1-32 of a-z 0-9 -"));
            }
            if self.platforms[..i].contains(p) {
                return Err(format!("[client_update] platform {p:?} is listed twice"));
            }
        }
        for (name, v) in [
            ("max_connections", self.max_connections as u64),
            ("max_downloads", self.max_downloads as u64),
            ("handshake_timeout_ms", self.handshake_timeout_ms),
            ("idle_timeout_ms", self.idle_timeout_ms),
        ] {
            if v == 0 {
                return Err(format!("[client_update] {name} must be greater than zero"));
            }
        }
        Ok(())
    }
}

impl StoreConfig {
    /// Checks the store settings.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.data_addr.trim().is_empty() {
            return Err("[store] data_addr must not be empty".into());
        }
        for (name, v) in [
            ("request_timeout_ms", self.request_timeout_ms),
            ("in_doubt_retry_ms", self.in_doubt_retry_ms),
            ("open_retry_ms", self.open_retry_ms),
            ("load_retry_ms", self.load_retry_ms),
            ("status_poll_ms", self.status_poll_ms),
            ("idempotency_window_ms", self.idempotency_window_ms),
        ] {
            if v == 0 {
                return Err(format!("[store] {name} must be greater than zero"));
            }
        }
        if self.load_page_rows == 0 || self.load_page_rows > kunlun_common::data_query::system::STATE_MAX_LIMIT {
            return Err(format!(
                "[store] load_page_rows must be 1-{}",
                kunlun_common::data_query::system::STATE_MAX_LIMIT
            ));
        }
        if self.emergency.enabled && self.emergency.archive_keep_days == 0 {
            return Err("[store.emergency] archive_keep_days must be at least 1".into());
        }
        if !self.reconcile_at.trim().is_empty() {
            parse_hhmm("[store] reconcile_at", &self.reconcile_at)?;
        }
        Ok(())
    }

    /// K28/K12 answer timeout.
    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms)
    }
}

impl ManagerConfig {
    /// Checks the listener settings.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.bind.trim().is_empty() {
            return Err("[manager] bind must not be empty".into());
        }
        for (name, v) in [
            ("max_connections", self.max_connections as u64),
            ("handshake_timeout_ms", self.handshake_timeout_ms),
            ("idle_timeout_ms", self.idle_timeout_ms),
            ("max_failed_logins", u64::from(self.max_failed_logins)),
            ("lockout_ms", self.lockout_ms),
            ("resume_token_ttl_ms", self.resume_token_ttl_ms),
            ("max_inflight_per_session", self.max_inflight_per_session as u64),
            ("password_hash_iterations", u64::from(self.password_hash_iterations)),
        ] {
            if v == 0 {
                return Err(format!("[manager] {name} must be greater than zero"));
            }
        }
        if self.source_backoff_after > 0 && self.source_backoff_ms == 0 {
            return Err(
                "[manager] source_backoff_ms must be greater than zero when source_backoff_after is set".into(),
            );
        }
        argon2::Params::new(self.password_hash_memory_kib, self.password_hash_iterations, 1, None)
            .map_err(|e| format!("[manager] password hash cost is not valid for argon2id: {e}"))?;
        Ok(())
    }
}

impl BootstrapConfig {
    /// Checks the username and that a configured hash is an argon2 PHC string.
    pub fn validate(&self) -> Result<(), String> {
        kunlun_common::manager::check::check_username(&self.admin_username)
            .map_err(|e| format!("[bootstrap] admin_username: {e}"))?;
        let hash = self.admin_password_hash.trim();
        if !hash.is_empty() {
            let parsed = argon2::PasswordHash::new(hash)
                .map_err(|e| format!("[bootstrap] admin_password_hash is not a PHC string: {e}"))?;
            if !parsed.algorithm.as_str().starts_with("argon2") {
                return Err(format!(
                    "[bootstrap] admin_password_hash uses {}, not argon2id",
                    parsed.algorithm
                ));
            }
        }
        Ok(())
    }
}

impl SystemConfig {
    /// Validate configuration and return the first error.
    pub fn validate(&self) -> Result<(), String> {
        if self.system.bind.trim().is_empty() {
            return Err("[system] bind must not be empty".into());
        }
        self.ranges.validate()?;
        self.launcher.validate()?;
        self.store.validate()?;
        self.manager.validate()?;
        self.bootstrap.validate()?;
        self.directory.validate()?;
        self.position_query.validate()?;
        self.quote_admin.validate()?;
        if self.quote_admin.enabled && self.quote_admin_channel().slot_count == 0 {
            return Err(format!(
                "[redundant_channel.overrides.{LABEL_QUOTE_ADMIN}] slot_count must be at least 1"
            ));
        }
        self.client_update.validate()?;
        self.risk.validate()?;
        self.tasks.validate()?;
        if self.tasks.enabled && !(self.store.enabled && self.directory.enabled && self.position_query.enabled) {
            return Err("[tasks] enabled needs [store], [directory] and [position_query] enabled".into());
        }
        if self.manager.enabled && !self.store.enabled {
            return Err("[manager] enabled needs [store] enabled".into());
        }
        if self.directory.enabled && !self.store.enabled {
            return Err("[directory] enabled needs [store] enabled".into());
        }
        if self.store.enabled && !self.store.reconcile_at.trim().is_empty() {
            self.directory.timezone.parse::<chrono_tz::Tz>().map_err(|_| {
                format!(
                    "[directory] timezone {:?} is not an IANA time zone ([store] reconcile_at uses it)",
                    self.directory.timezone
                )
            })?;
        }
        if self.store.enabled && self.store.emergency.enabled && !self.directory.enabled {
            return Err(
                "[store.emergency] enabled needs [directory] enabled (the suspension is pushed as a publication)"
                    .into(),
            );
        }
        if self.admin_http.enabled && self.admin_http.bind.trim().is_empty() {
            return Err("[admin_http] bind must not be empty".into());
        }
        self.announcements.validate()?;
        if self.announcements.enabled {
            if !self.admin_http.enabled {
                return Err(
                    "[announcements] enabled needs [admin_http] enabled (announcements are created only through it)"
                        .into(),
                );
            }
            let loopback = self
                .admin_http
                .bind
                .trim()
                .parse::<std::net::SocketAddr>()
                .is_ok_and(|a| a.ip().is_loopback());
            if !loopback {
                return Err(format!("[announcements] enabled needs [admin_http] bind on a loopback address such as 127.0.0.1:7779, got {:?}", self.admin_http.bind));
            }
            self.directory.timezone.parse::<chrono_tz::Tz>().map_err(|_| {
                format!(
                    "[directory] timezone {:?} is not an IANA time zone ([announcements] uses it)",
                    self.directory.timezone
                )
            })?;
        }
        if self.order_heartbeat.enabled {
            if self.order_heartbeat.addr.trim().is_empty() {
                return Err("[order_heartbeat] addr must not be empty".into());
            }
            if self.order_heartbeat.interval_ms == 0 {
                return Err("[order_heartbeat] interval_ms must be greater than zero".into());
            }
        }
        for m in Market::ALL {
            let s = self.markets.get(m);
            s.to_params(m).map_err(|e| format!("[markets.{}] {e}", m.as_str()))?;
        }
        Ok(())
    }

    /// The emergency journal: `[store.emergency] journal`, or `emergency.jsonl` in `[system]
    /// data_dir`.
    pub fn emergency_journal(&self) -> PathBuf {
        let j = self.store.emergency.journal.trim();
        if j.is_empty() {
            self.system.data_dir.join("emergency.jsonl")
        } else {
            PathBuf::from(j)
        }
    }

    /// The announcement journal: `[announcements] journal`, or `announcements.jsonl` in
    /// `[system] data_dir`.
    pub fn announcements_journal(&self) -> PathBuf {
        let j = self.announcements.journal.trim();
        if j.is_empty() {
            self.system.data_dir.join("announcements.jsonl")
        } else {
            PathBuf::from(j)
        }
    }

    /// Settings of the K28/K12 channel: `[redundant_channel.overrides.system_store]` over the
    /// defaults, always one slot with cumulative acknowledgments (one write set in flight).
    pub fn store_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut resolved = self.redundant_channel.resolve(LABEL_SYSTEM_STORE);
        resolved.slot_count = 1;
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Settings of the K27 channel: `[redundant_channel.overrides.position_admin]` over the
    /// defaults, always one slot with cumulative acknowledgments.
    pub fn position_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut resolved = self.redundant_channel.resolve(LABEL_POSITION_ADMIN);
        resolved.slot_count = 1;
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Settings of the K31 channel: `[redundant_channel.overrides.quote_admin]` over the defaults
    /// (two slots unless configured), always with cumulative acknowledgments.
    pub fn quote_admin_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut resolved = self.redundant_channel.resolve(LABEL_QUOTE_ADMIN);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_sections_default_off_and_check_their_values() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        assert!(!cfg.store.enabled && !cfg.manager.enabled && !cfg.admin_http.enabled);
        assert_eq!(cfg.store.data_addr, "127.0.0.1:9110");
        assert_eq!(cfg.manager.bind, "0.0.0.0:7778");
        assert_eq!(cfg.admin_http.bind, "127.0.0.1:7779");
        assert_eq!(cfg.bootstrap.admin_username, "admin");
        let ch = cfg.store_channel();
        assert_eq!(ch.slot_count, 1);
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        assert!(
            matches!(bad("[manager]\nenabled = true\n"), Ok(Err(_))),
            "the listener needs the store"
        );
        assert!(matches!(
            bad("[store]\nenabled = true\n[manager]\nenabled = true\n"),
            Ok(Ok(()))
        ));
        assert!(matches!(
            bad("[store]\nenabled = true\nload_page_rows = 6000\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[store]\nenabled = true\nrequest_timeout_ms = 0\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[bootstrap]\nadmin_password_hash = \"plain\"\n"),
            Ok(Err(_))
        ));
        assert!(matches!(bad("[bootstrap]\nadmin_username = \"a\"\n"), Ok(Err(_))));
        assert!(!cfg.directory.enabled && cfg.bootstrap.import_clients.is_empty());
        assert_eq!(
            (
                cfg.directory.timezone.as_str(),
                cfg.directory.publish_times.clone(),
                cfg.directory.shrink_guard_pct
            ),
            ("Asia/Shanghai", vec!["08:00".to_string()], 20)
        );
        assert!(
            matches!(bad("[directory]\nenabled = true\n"), Ok(Err(_))),
            "the directory needs the store"
        );
        assert!(matches!(
            bad("[store]\nenabled = true\n[directory]\nenabled = true\n"),
            Ok(Ok(()))
        ));
        assert!(matches!(
            bad("[store]\nenabled = true\n[directory]\nenabled = true\ntimezone = \"Nowhere\"\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[store]\nenabled = true\n[directory]\nenabled = true\npublish_times = []\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[store]\nenabled = true\n[directory]\nenabled = true\nshrink_guard_pct = 101\n"),
            Ok(Err(_))
        ));
        assert!(bad("[directory]\nstock_cutoff = \"09:00\"\n").is_err());
        assert!(bad("[manager]\nallowed_peers = [\"gateway\"]\n").is_err());
        assert_eq!((cfg.manager.max_failed_logins, cfg.manager.lockout_ms), (5, 900_000));
        assert_eq!(
            (cfg.manager.source_backoff_after, cfg.manager.source_backoff_ms),
            (10, 1_000)
        );
        assert!(matches!(
            bad("[store]\nenabled = true\n[manager]\nenabled = true\nsource_backoff_ms = 0\n"),
            Ok(Err(_))
        ));
        assert!(matches!(bad("[store]\nenabled = true\n[manager]\nenabled = true\nsource_backoff_after = 0\nsource_backoff_ms = 0\n"), Ok(Ok(()))), "0 switches the wait off");
        assert!(bad("[store]\nreconcile = 1\n").is_err());
        let hash = kunlun_common::customer::hash_password_with(
            "admin-password",
            argon2::Params::new(256, 1, 1, None).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            bad(&format!("[bootstrap]\nadmin_password_hash = \"{hash}\"\n")),
            Ok(Ok(()))
        ));
    }

    #[test]
    fn the_risk_section_has_defaults_and_checks_its_values() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        let r = &cfg.risk;
        assert_eq!(
            (
                r.baseline_ack_timeout_ms,
                r.baseline_retry_after_ms,
                r.baseline_write_rows,
                r.publish_merge_ms,
                r.funding_check_ms
            ),
            (30_000, 5_000, 1_000, 1_000, 30_000)
        );
        assert_eq!(
            (r.estimate.fx.margin_bp, r.estimate.fx.margin_overrides.len()),
            (500, 0)
        );
        assert!(cfg.validate().is_ok());
        let cfg: SystemConfig = kunlun_common::config::parse_toml("[risk]\npublish_merge_ms = 500\n[risk.estimate.fx]\nmargin_bp = 400\n[risk.estimate.fx.margin_overrides]\nUSDJPY = 300\n").unwrap();
        cfg.validate().unwrap();
        let engine = cfg.risk.engine_config();
        let fx = engine.market(Market::Fx);
        assert_eq!(
            (
                fx.margin_bp_for("EURUSD"),
                fx.margin_bp_for("USDJPY"),
                engine.mode(Market::Fx)
            ),
            (400, 300, kunlun_common::risk::RiskMode::Off)
        );
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        for t in [
            "[risk]\nbaseline_ack_timeout_ms = 0\n",
            "[risk]\nbaseline_write_rows = 0\n",
            "[risk]\npublish_merge_ms = 0\n",
            "[risk.estimate.fx]\nmargin_bp = 0\n",
            "[risk.estimate.fx.margin_overrides]\nusdjpy = 300\n",
        ] {
            assert!(matches!(bad(t), Ok(Err(_))), "{t}");
        }
        assert!(bad("[risk]\nmode = \"enforce\"\n").is_err(), "unknown keys are refused");
    }

    #[test]
    fn the_tasks_section_defaults_off_and_needs_the_store_the_directory_and_the_position_link() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        let t = &cfg.tasks;
        assert!(!t.enabled);
        assert_eq!(
            (
                t.evaluate_at.as_str(),
                t.catchup_on_start,
                t.retry_ms,
                t.publish_merge_ms
            ),
            ("08:00", true, 60_000, 1_000)
        );
        assert_eq!(
            (
                t.max_open_per_fund,
                t.max_accounts_per_task,
                t.max_per_account_view,
                t.show_closed_days,
                t.keep_closed_days
            ),
            (500, 64, 50, 7, 90)
        );
        assert_eq!(t.markets, vec![Market::CnA]);
        assert_eq!(t.evaluate_time(), chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap());
        let bad = |s: &str| kunlun_common::config::parse_toml::<SystemConfig>(s).map(|c| c.validate());
        let on = "[store]\nenabled = true\n[directory]\nenabled = true\n[position_query]\nenabled = true\n[tasks]\nenabled = true\n";
        assert!(matches!(bad(on), Ok(Ok(()))));
        assert!(
            matches!(
                bad("[store]\nenabled = true\n[directory]\nenabled = true\n[tasks]\nenabled = true\n"),
                Ok(Err(_))
            ),
            "the evaluation reads kunlun-position"
        );
        for extra in [
            "evaluate_at = \"8h\"\n",
            "retry_ms = 0\n",
            "max_accounts_per_task = 65\n",
            "markets = []\n",
            "markets = [\"cna\", \"cna\"]\n",
        ] {
            assert!(matches!(bad(&format!("{on}{extra}")), Ok(Err(_))), "{extra}");
        }
        assert!(
            bad("[tasks]\nevaluate = \"08:00\"\n").is_err(),
            "unknown keys are refused"
        );
    }

    #[test]
    fn announcements_default_off_and_need_a_loopback_administration_interface() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        let a = &cfg.announcements;
        assert!(!a.enabled);
        assert_eq!(
            (
                a.max_active,
                a.max_per_hour,
                a.max_flash_per_sec,
                a.keep_days,
                a.max_text_chars,
                a.max_text_lines,
                a.ack_wait_ms
            ),
            (20, 30, 1, 30, 300, 3, 3_000)
        );
        assert_eq!(a.default_audience, kunlun_common::announce::Audience::All);
        assert_eq!(
            cfg.announcements_journal(),
            PathBuf::from("./data/system").join("announcements.jsonl"),
            "{{data_dir}}/announcements.jsonl by default"
        );
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        let on = "[admin_http]\nenabled = true\nbind = \"127.0.0.1:7779\"\n[announcements]\nenabled = true\n";
        assert!(
            matches!(bad(on), Ok(Ok(()))),
            "needs neither the store nor the directory"
        );
        assert!(
            matches!(bad("[announcements]\nenabled = true\n"), Ok(Err(_))),
            "without the administration interface"
        );
        assert!(
            matches!(
                bad("[admin_http]\nenabled = true\nbind = \"0.0.0.0:7779\"\n[announcements]\nenabled = true\n"),
                Ok(Err(_))
            ),
            "not loopback"
        );
        assert!(
            matches!(
                bad("[admin_http]\nenabled = true\nbind = \"192.0.2.7:7779\"\n[announcements]\nenabled = true\n"),
                Ok(Err(_))
            ),
            "not loopback"
        );
        assert!(
            matches!(
                bad("[admin_http]\nenabled = true\nbind = \"localhost:7779\"\n[announcements]\nenabled = true\n"),
                Ok(Err(_))
            ),
            "a loopback address, not a name"
        );
        assert!(matches!(
            bad("[admin_http]\nenabled = true\nbind = \"[::1]:7779\"\n[announcements]\nenabled = true\n"),
            Ok(Ok(()))
        ));
        assert!(
            matches!(bad(&format!("{on}[directory]\ntimezone = \"Nowhere\"\n")), Ok(Err(_))),
            "the time zone of the rules"
        );
        for wrong in [
            "max_active = 0",
            "max_active = 101",
            "max_per_hour = 601",
            "max_flash_per_sec = 11",
            "keep_days = 0",
            "max_text_chars = 1001",
            "max_text_lines = 11",
            "ack_wait_ms = 10001",
        ] {
            assert!(matches!(bad(&format!("{on}{wrong}\n")), Ok(Err(_))), "{wrong}");
            assert!(
                matches!(bad(&format!("[announcements]\n{wrong}\n")), Ok(Ok(()))),
                "unchecked while off: {wrong}"
            );
        }
        assert!(matches!(
            bad(&format!(
                "{on}ack_wait_ms = 0\ndefault_audience = \"clients\"\njournal = \"/var/k/a.jsonl\"\n"
            )),
            Ok(Ok(()))
        ));
        assert!(bad("[announcements]\ndefault_audience = \"everyone\"\n").is_err());
        assert!(bad("[announcements]\nmax = 1\n").is_err(), "unknown keys are refused");
    }

    #[test]
    fn the_position_link_defaults_off_and_checks_its_values() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        assert!(!cfg.position_query.enabled);
        assert_eq!(
            (
                cfg.position_query.addr.as_str(),
                cfg.position_query.timeout(),
                cfg.position_query.retry_after_ms
            ),
            ("127.0.0.1:9120", Duration::from_secs(5), 1_000)
        );
        let ch = cfg.position_channel();
        assert_eq!((ch.label.as_str(), ch.slot_count), (LABEL_POSITION_ADMIN, 1));
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        let forced: SystemConfig = kunlun_common::config::parse_toml(
            "[redundant_channel.overrides.position_admin]\nslot_count = 3\nack_model = \"resend\"\n",
        )
        .unwrap();
        let ch = forced.position_channel();
        assert!(
            ch.slot_count == 1 && matches!(ch.ack_model, AckModel::Cumulative),
            "one slot, cumulative"
        );
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        assert!(matches!(bad("[position_query]\nenabled = true\n"), Ok(Ok(()))));
        assert!(matches!(
            bad("[position_query]\nenabled = true\naddr = \" \"\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[position_query]\nenabled = true\ntimeout_ms = 0\n"),
            Ok(Err(_))
        ));
        assert!(
            matches!(bad("[position_query]\ntimeout_ms = 0\n"), Ok(Ok(()))),
            "unchecked while off"
        );
        assert!(bad("[position_query]\ntimeout = 1\n").is_err());
    }

    #[test]
    fn the_quote_admin_link_defaults_off_and_checks_its_values() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        let q = &cfg.quote_admin;
        assert!(!q.enabled);
        assert_eq!(
            (q.addr.as_str(), q.timeout(), q.retry_after_ms),
            ("127.0.0.1:9130", Duration::from_secs(3), 2_000)
        );
        let ch = cfg.quote_admin_channel();
        assert_eq!(
            (ch.label.as_str(), ch.slot_count),
            (LABEL_QUOTE_ADMIN, 2),
            "cross-host by default"
        );
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
        let forced: SystemConfig = kunlun_common::config::parse_toml(
            "[redundant_channel.overrides.quote_admin]\nslot_count = 1\nack_model = \"resend\"\n",
        )
        .unwrap();
        let ch = forced.quote_admin_channel();
        assert!(
            ch.slot_count == 1 && matches!(ch.ack_model, AckModel::Cumulative),
            "the slots follow the override, the ack model stays cumulative"
        );
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        assert!(
            matches!(bad("[quote_admin]\nenabled = true\n"), Ok(Ok(()))),
            "needs neither the store nor the manager listener to validate"
        );
        assert!(matches!(
            bad("[quote_admin]\nenabled = true\naddr = \" \"\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[quote_admin]\nenabled = true\ntimeout_ms = 0\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[quote_admin]\nenabled = true\n[redundant_channel.overrides.quote_admin]\nslot_count = 0\n"),
            Ok(Err(_))
        ));
        assert!(
            matches!(
                bad("[quote_admin]\ntimeout_ms = 0\n[redundant_channel.overrides.quote_admin]\nslot_count = 0\n"),
                Ok(Ok(()))
            ),
            "unchecked while off"
        );
        assert!(bad("[quote_admin]\ntimeout = 1\n").is_err());
    }

    #[test]
    fn defaults_are_valid_and_always_open() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.system.bind, "127.0.0.1:7777");
        assert!(cfg.markets.fx.is_always_open());
        assert!(cfg.markets.cna.is_always_open());
        assert_eq!(cfg.ranges.spec(RangeKind::ReplySeq).end, MAX_REPLY_SEQ);
        assert_eq!(cfg.ranges.spec(RangeKind::OrderId).block_size, 1_000_000);
        let specs = cfg.launcher.specs();
        assert_eq!(specs.len(), 5);
        assert_eq!(specs[0].kind, ChildKind::Data);
        assert_eq!(specs[0].binary, "kunlun-data");
        assert_eq!(specs[0].config, PathBuf::from("configs/dev/data/data.toml"));
        assert_eq!(specs[0].probe_addr, "127.0.0.1:9110");
        assert_eq!(specs[1].kind, ChildKind::Position);
        assert_eq!(specs[1].binary, "kunlun-position");
        assert_eq!(specs[1].config, PathBuf::from("configs/dev/position/position.toml"));
        assert_eq!(specs[1].probe_addr, "127.0.0.1:9120");
        assert_eq!(specs[2].binary, "kunlun-account");
        assert_eq!(specs[3].probe_addr, "127.0.0.1:9102");
        assert_eq!(specs[4].config, PathBuf::from("configs/dev/reply/reply.toml"));
    }

    #[test]
    fn data_starts_first_and_stops_last() {
        let order: Vec<&str> = ChildKind::START_ORDER.iter().map(|k| k.name()).collect();
        assert_eq!(order, ["data", "position", "account", "dispatch", "reply"]);
        // The launcher stops children by popping them, so the stop order is the reverse.
        let stop: Vec<&str> = order.iter().rev().copied().collect();
        assert_eq!(stop, ["reply", "dispatch", "account", "position", "data"]);
    }

    #[test]
    fn position_table_overrides_and_can_be_disabled() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml(
            "[launcher.position]\nenabled = false\nprobe_addr = \"127.0.0.1:19120\"\n",
        )
        .unwrap();
        let p = cfg.launcher.spec(ChildKind::Position);
        assert!(!p.enabled);
        assert_eq!(p.binary, "kunlun-position");
        assert_eq!(p.probe_addr, "127.0.0.1:19120");
        assert!(kunlun_common::config::parse_toml::<SystemConfig>("[launcher.position]\nprobe = \"x\"\n").is_err());
    }

    #[test]
    fn data_table_overrides_and_can_be_disabled() {
        let text = r#"
[launcher.data]
enabled = false
binary = "/opt/kunlun/bin/kunlun-data"
config = "configs/compose/data/data.toml"
"#;
        let cfg: SystemConfig = kunlun_common::config::parse_toml(text).unwrap();
        let data = cfg.launcher.spec(ChildKind::Data);
        assert!(!data.enabled);
        assert_eq!(data.binary, "/opt/kunlun/bin/kunlun-data");
        assert_eq!(data.config, PathBuf::from("configs/compose/data/data.toml"));
        // Omitted fields keep the per-kind default.
        assert_eq!(data.probe_addr, "127.0.0.1:9110");
        assert!(cfg.launcher.spec(ChildKind::Account).enabled);
        assert!(kunlun_common::config::parse_toml::<SystemConfig>("[launcher.data]\nprobe = \"x\"\n").is_err());
    }

    #[test]
    fn partial_tables_fall_back_per_kind() {
        let text = r#"
[launcher.reply]
probe_addr = "127.0.0.1:14880"

[ranges.reply_seq]
block_size = 10

[markets.cna]
trading_weekdays = [1, 2, 3, 4, 5]
sessions = [
  { start = "09:30", end = "11:30", kind = "continuous" },
  { start = "13:00", end = "15:00", kind = "continuous" },
]
"#;
        let cfg: SystemConfig = kunlun_common::config::parse_toml(text).unwrap();
        cfg.validate().unwrap();
        let reply = cfg.launcher.spec(ChildKind::Reply);
        assert_eq!(reply.binary, "kunlun-reply");
        assert_eq!(reply.probe_addr, "127.0.0.1:14880");
        let rs = cfg.ranges.spec(RangeKind::ReplySeq);
        assert_eq!((rs.start, rs.end, rs.block_size), (1, MAX_REPLY_SEQ, 10));
        assert!(!cfg.markets.cna.is_always_open());
        let p = cfg.markets.cna.to_params(Market::CnA).unwrap();
        assert_eq!(p.timezone, "Asia/Shanghai");
        assert_eq!(p.sessions.len(), 2);
    }

    #[test]
    fn dev_config_file_is_valid() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/system/system.toml");
        // Expanded without any variables: the order host falls back to loopback.
        let raw = std::fs::read_to_string(&path).unwrap();
        let text = kunlun_common::config::expand_env_with(&raw, "system.toml", |_| None).unwrap();
        let cfg: SystemConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.system.bind, "127.0.0.1:7777");
        assert_eq!(cfg.order_heartbeat.addr, "127.0.0.1:9999");
        assert!(cfg.markets.fx.is_always_open() && cfg.markets.cna.is_always_open());
        let probes: Vec<String> = cfg.launcher.specs().into_iter().map(|s| s.probe_addr).collect();
        assert_eq!(
            probes,
            [
                "127.0.0.1:9110",
                "127.0.0.1:9120",
                "127.0.0.1:9101",
                "127.0.0.1:9102",
                "127.0.0.1:4880"
            ]
        );
        let position = cfg.launcher.spec(ChildKind::Position);
        assert!(position.enabled);
        assert_eq!(position.config, PathBuf::from("configs/dev/position/position.toml"));
        let data = cfg.launcher.spec(ChildKind::Data);
        assert!(data.enabled);
        assert_eq!(data.config, PathBuf::from("configs/dev/data/data.toml"));
        assert_eq!(cfg.redundant_channel.resolve(LABEL_SYSTEM).slot_count, 1);
        assert!(cfg.store.enabled && cfg.manager.enabled && cfg.admin_http.enabled);
        assert_eq!(
            (
                cfg.store.data_addr.as_str(),
                cfg.manager.bind.as_str(),
                cfg.admin_http.bind.as_str()
            ),
            ("127.0.0.1:9110", "0.0.0.0:7778", "127.0.0.1:7779")
        );
        assert_eq!(
            cfg.manager.allowed_peers,
            vec![IpAddr::from([127, 0, 0, 1]); 2],
            "the gateway host falls back to loopback"
        );
        assert!(
            cfg.bootstrap.admin_password_hash.is_empty(),
            "without the variable no first admin is created"
        );
        assert_eq!(cfg.redundant_channel.resolve(LABEL_SYSTEM_STORE).slot_count, 1);
        assert!(cfg.directory.enabled);
        assert_eq!(
            (cfg.directory.publish_times.clone(), cfg.directory.resend_unacked_ms),
            (vec!["08:00".to_string()], 30_000)
        );
        assert_eq!(cfg.bootstrap.import_clients, "configs/dev/clients.toml");
        // Only kunlun-data restarts after a crash.
        assert_eq!(data.restart.mode, RestartMode::OnFailure);
        assert_eq!(
            (
                data.restart.prevent_exit.clone(),
                data.restart.initial,
                data.restart.max,
                data.restart.burst,
                data.restart.window
            ),
            (
                vec![0, 2, 6],
                Duration::from_secs(2),
                Duration::from_secs(60),
                5,
                Duration::from_secs(600)
            )
        );
        assert!(cfg.launcher.specs()[1..]
            .iter()
            .all(|s| s.restart.mode == RestartMode::Never));
        assert!(cfg.store.emergency.enabled);
        assert_eq!(
            (cfg.emergency_journal(), cfg.store.emergency.archive_keep_days),
            (PathBuf::from("./data/system/emergency.jsonl"), 30)
        );
        assert_eq!(
            (
                cfg.store.reconcile_at.as_str(),
                cfg.directory.stock_transfer_cutoff.as_str()
            ),
            ("07:55", "09:00")
        );
        assert!(cfg.position_query.enabled);
        assert_eq!(
            (cfg.position_query.addr.as_str(), cfg.position_query.timeout_ms),
            ("127.0.0.1:9120", 5_000),
            "the K14 listener of the launched position"
        );
        assert_eq!(cfg.position_channel().slot_count, 1);
        let cu = &cfg.client_update;
        assert!(cu.enabled && cu.require_signature);
        assert_eq!(
            (cu.bind.as_str(), cu.root.as_path()),
            ("0.0.0.0:7780", std::path::Path::new("./updates/trading-app"))
        );
        assert_eq!(
            cu.allowed_peers,
            vec![IpAddr::from([127, 0, 0, 1]); 2],
            "the gateway host falls back to loopback"
        );
        assert_eq!(
            (cu.max_downloads, cu.max_bytes_per_sec, cu.rescan_ms),
            (4, 4 * 1024 * 1024, 10_000)
        );
        let q = &cfg.quote_admin;
        assert!(q.enabled);
        assert_eq!(
            (q.addr.as_str(), q.timeout_ms, q.retry_after_ms),
            ("127.0.0.1:9130", 3_000, 2_000),
            "kunlun-quote's listener on the order host"
        );
        let ch = cfg.quote_admin_channel();
        assert!(ch.slot_count == 2 && matches!(ch.ack_model, AckModel::Cumulative));
        let a = &cfg.announcements;
        assert!(a.enabled, "the dev cluster serves announcements");
        assert_eq!(
            (cfg.announcements_journal(), a.max_active, a.ack_wait_ms),
            (PathBuf::from("./data/system/announcements.jsonl"), 20, 3_000)
        );
        let vars = |name: &str| match name {
            "KUNLUN_GATEWAY_HOST" => Some("192.0.2.10".to_string()),
            "KUNLUN_ORDER_HOST" => Some("203.0.113.30".to_string()),
            _ => None,
        };
        let text = kunlun_common::config::expand_env_with(&raw, "system.toml", vars).unwrap();
        let cfg: SystemConfig = kunlun_common::config::parse_toml(&text).unwrap();
        assert!(
            cfg.client_update.allowed_peers.contains(&IpAddr::from([192, 0, 2, 10])),
            "the gateway host relays update connections"
        );
        assert_eq!(
            (cfg.order_heartbeat.addr.as_str(), cfg.quote_admin.addr.as_str()),
            ("203.0.113.30:9999", "203.0.113.30:9130"),
            "order and kunlun-quote share the order host"
        );
    }

    #[test]
    fn client_updates_default_off_and_check_their_values() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        let cu = &cfg.client_update;
        assert!(!cu.enabled);
        assert_eq!(
            (cu.bind.as_str(), cu.root.clone(), cu.platforms.clone()),
            (
                "0.0.0.0:7780",
                PathBuf::from("./updates/trading-app"),
                vec!["windows".to_string(), "macos".to_string()]
            )
        );
        assert_eq!(
            (cu.max_connections, cu.max_downloads, cu.max_bytes_per_sec),
            (32, 4, 4_194_304)
        );
        assert_eq!(
            (
                cu.handshake_timeout_ms,
                cu.idle_timeout_ms,
                cu.rescan_ms,
                cu.require_signature
            ),
            (10_000, 60_000, 10_000, true)
        );
        assert_eq!(cu.allowed_peers, vec![IpAddr::from([127, 0, 0, 1])]);
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        assert!(
            matches!(bad("[client_update]\nenabled = true\n"), Ok(Ok(()))),
            "needs neither the store nor the manager listener"
        );
        for wrong in [
            "bind = \" \"",
            "root = \"\"",
            "platforms = []",
            "platforms = [\"Windows\"]",
            "platforms = [\"windows\", \"windows\"]",
            "max_connections = 0",
            "max_downloads = 0",
            "handshake_timeout_ms = 0",
            "idle_timeout_ms = 0",
        ] {
            assert!(
                matches!(bad(&format!("[client_update]\nenabled = true\n{wrong}\n")), Ok(Err(_))),
                "{wrong}"
            );
            assert!(
                matches!(bad(&format!("[client_update]\n{wrong}\n")), Ok(Ok(()))),
                "unchecked while off: {wrong}"
            );
        }
        assert!(matches!(bad("[client_update]\nenabled = true\nmax_bytes_per_sec = 0\nrescan_ms = 0\nrequire_signature = false\nplatforms = [\"linux\"]\n"), Ok(Ok(()))));
        assert!(bad("[client_update]\nallowed_peers = [\"gateway\"]\n").is_err());
        assert!(bad("[client_update]\nroot_dir = \"x\"\n").is_err());
    }

    #[test]
    fn restart_rules_and_the_emergency_channel_have_defaults_and_checks() {
        let cfg: SystemConfig = kunlun_common::config::parse_toml("").unwrap();
        let data = cfg.launcher.spec(ChildKind::Data);
        assert_eq!(
            (data.restart.mode, data.restart.prevent_exit.clone(), data.restart.burst),
            (RestartMode::Never, vec![0, 2, 6], 5)
        );
        assert_eq!(cfg.launcher.monitor_interval(), Duration::from_secs(1));
        assert!(!cfg.store.emergency.enabled);
        assert_eq!(
            cfg.emergency_journal(),
            PathBuf::from("./data/system").join("emergency.jsonl"),
            "{{data_dir}}/emergency.jsonl by default"
        );
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        assert!(matches!(bad("[launcher.data]\nrestart = \"on-failure\"\n"), Ok(Ok(()))));
        assert!(
            bad("[launcher.data]\nrestart = \"always\"\n").is_err(),
            "only never and on-failure"
        );
        assert!(matches!(
            bad("[launcher.data]\nrestart = \"on-failure\"\nrestart_burst = 0\n"),
            Ok(Err(_))
        ));
        assert!(matches!(
            bad("[launcher.data]\nrestart = \"on-failure\"\nrestart_initial_ms = 0\n"),
            Ok(Err(_))
        ));
        assert!(
            matches!(bad("[launcher.data]\nrestart_burst = 0\n"), Ok(Ok(()))),
            "unchecked without restarts"
        );
        let max_below = kunlun_common::config::parse_toml::<SystemConfig>(
            "[launcher.data]\nrestart_initial_ms = 5000\nrestart_max_ms = 1000\n",
        )
        .unwrap();
        assert_eq!(
            max_below.launcher.spec(ChildKind::Data).restart.max,
            Duration::from_secs(5),
            "the cap is never below the first wait"
        );
        assert!(
            matches!(
                bad("[store]\nenabled = true\n[store.emergency]\nenabled = true\n"),
                Ok(Err(_))
            ),
            "the emergency channel needs the directory"
        );
        assert!(matches!(bad("[store]\nenabled = true\n[directory]\nenabled = true\n[store.emergency]\nenabled = true\njournal = \"/var/k/e.jsonl\"\n"), Ok(Ok(()))));
        assert!(matches!(bad("[store]\nenabled = true\n[directory]\nenabled = true\n[store.emergency]\nenabled = true\narchive_keep_days = 0\n"), Ok(Err(_))));
        assert!(bad("[store.emergency]\nkeep = 1\n").is_err());
    }

    #[test]
    fn compose_config_file_launches_every_child_from_the_compose_overrides() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/compose/system/system.toml");
        let raw = std::fs::read_to_string(&path).unwrap();
        let text = kunlun_common::config::expand_env_with(&raw, "system.toml", |_| None).unwrap();
        let cfg: SystemConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        let specs = cfg.launcher.specs();
        let names: Vec<&str> = specs.iter().map(|s| s.kind.name()).collect();
        assert_eq!(names, ["data", "position", "account", "dispatch", "reply"]);
        for s in &specs {
            assert!(s.enabled, "{}", s.kind.name());
            let name = s.kind.name();
            assert_eq!(s.config, PathBuf::from(format!("configs/compose/{name}/{name}.toml")));
            // Every compose override the launcher points at exists in the repository.
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../deploy/compose/{name}/{name}.toml"));
            assert!(file.is_file(), "{}", file.display());
        }
        assert_eq!(specs[0].probe_addr, "127.0.0.1:9110");
        assert!(cfg.store.enabled && cfg.manager.enabled && cfg.admin_http.enabled && cfg.directory.enabled);
        assert!(
            cfg.manager.allowed_peers.contains(&IpAddr::from([192, 0, 2, 10])),
            "host A relays manager-app connections"
        );
        assert_eq!(specs[0].restart.mode, RestartMode::OnFailure);
        assert!(specs[1..].iter().all(|s| s.restart.mode == RestartMode::Never));
        assert!(cfg.store.emergency.enabled);
        assert_eq!(
            (
                cfg.store.reconcile_at.as_str(),
                cfg.directory.stock_transfer_cutoff.as_str()
            ),
            ("07:55", "09:00")
        );
        assert!(cfg.position_query.enabled);
        assert_eq!(
            cfg.position_query.addr, specs[1].probe_addr,
            "the K14 listener of the launched position"
        );
        assert!(
            !cfg.client_update.enabled,
            "the template serves no releases until switched on"
        );
        assert!(cfg.client_update.require_signature);
        assert!(
            cfg.client_update.allowed_peers.contains(&IpAddr::from([192, 0, 2, 10])),
            "host A relays update connections"
        );
        assert!(cfg.quote_admin.enabled);
        assert_eq!(cfg.quote_admin.addr, "203.0.113.30:9130", "kunlun-quote on host C");
        assert_eq!(
            cfg.quote_admin.addr.split(':').next(),
            cfg.order_heartbeat.addr.split(':').next(),
            "the order host"
        );
        assert_eq!(cfg.quote_admin_channel().slot_count, 2);
        assert!(cfg.announcements.enabled, "the template serves announcements");
        assert_eq!(
            cfg.announcements.default_audience,
            kunlun_common::announce::Audience::All
        );
    }

    #[test]
    fn invalid_values_are_rejected() {
        let bad = |t: &str| kunlun_common::config::parse_toml::<SystemConfig>(t).map(|c| c.validate());
        assert!(matches!(bad("[ranges.reply_seq]\nend = 281474976710656\n"), Ok(Err(_))));
        assert!(matches!(bad("[ranges.order_id]\nstart = 0\n"), Ok(Err(_))));
        assert!(matches!(bad("[ranges.order_id]\nblock_size = 0\n"), Ok(Err(_))));
        assert!(matches!(bad("[markets.fx]\ntimezone = \"Nowhere/City\"\n"), Ok(Err(_))));
        assert!(bad("[system]\nbnid = \"x\"\n").is_err());
    }
}
