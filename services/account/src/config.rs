//! Structure and loading of the account config file (`account.toml`).
//!
//! ```toml
//! [account]          # data directory, admin interface, shared data files, and routing table locations
//! [account_link]     # K4: dispatch <-> account
//! [order_link]       # K5 downstream link monitoring
//! [shards]           # shard workers
//! [wal]              # WAL for the order / report caches
//! [limits]           # basic sanity checks and query paging
//! [system]           # K7: ID ranges and control channel
//! [clordid]          # ClOrdID master key (`key = "${KUNLUN_CLORDID_KEY}"`); required, no default
//! [markets.fx]       # per-market parameters (optional; built-in defaults when omitted)
//! [markets.cna]
//! [offhours_queue]   # off-hours order queue: store and limits; disabled by default
//! [offhours_queue.markets.cna]   # per-market direct windows, release lead, and holiday file
//! [calendar]         # A-share holidays of the queue: the holiday file alone, or kunlun-quote's trading calendar over K30
//! [risk]             # risk engine (kunlun-risk); absent: every order passes untracked (`engine = "passthrough"`)
//! [risk.markets.cna] # per-market risk mode and rules; a market without a table is `off`
//! [data_log]         # business log events and audit records to kunlun-data (K11); disabled by default
//! [logging]
//! [shutdown]
//! [redundant_channel]
//! ```
//!
//! Audit destinations follow `[account] audit` (JSON Lines files) and `[data_log] enabled`
//! (kunlun-data): both on write to both, one on writes to that one, both off write nothing.
//!
//! Relative path resolution: `routes`, `clients`, `instruments`, and the queue's
//! `holidays_file` are relative to the directory containing the config file; `data_dir` is
//! relative to the process working directory, and `[offhours_queue] store_dir` and
//! `[calendar] cache_dir` to `data_dir`.
//!
//! [`AccountConfig::load`] also parses the holiday file of every market that enables the queue,
//! so a malformed file is a configuration error (exit code 2); a missing file is accepted.
//!
//! All of these files are read through `kunlun_common::config::read_config_file`, so they
//! may reference environment variables (`${NAME}`, `${NAME:-default}`) that come from the
//! process environment or the local `.env` file.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{NaiveTime, Timelike};
use serde::Deserialize;

use kunlun_common::clordid::ClOrdIdKey;
use kunlun_common::config::ShutdownConfig;
use kunlun_common::data_log::DataLogConfig;
use kunlun_common::logging::LoggingConfig;
use kunlun_common::market::params::hhmm;
use kunlun_common::market::{HolidayCalendar, Market, MarketParams};
use kunlun_common::quote::sub::MAX_SUBSCRIBER_CHARS;
use kunlun_common::redundant_channel::AckModel;
use kunlun_common::redundant_channel_config::{RedundantChannelTomlRoot, ResolvedRedundantChannelConfig};
use kunlun_risk::{EngineKind, RiskConfig};

use crate::queue::store::QUEUE_WAL_FILE;

/// Default config file location (relative to the working directory).
pub const DEFAULT_CONFIG_PATH: &str = "configs/dev/account/account.toml";

/// Service name: used when requesting ID ranges from system and subscribing to the control channel.
pub const SERVICE_NAME: &str = "kunlun-account";

/// The 8-byte role label for the RedundantChannel.
pub const ROLE_LABEL: &str = "account ";

/// `.env` variable that holds the ClOrdID master key.
pub const CLORDID_KEY_VAR: &str = "KUNLUN_CLORDID_KEY";

/// RedundantChannel label of K30 (account -> quote).
pub const LABEL_QUOTE: &str = "account_quote";

/// The complete configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountConfig {
    /// Service core
    #[serde(default)]
    pub account: AccountSection,
    /// K4 listener
    #[serde(default)]
    pub account_link: AccountLinkSection,
    /// K5 link monitoring
    #[serde(default)]
    pub order_link: OrderLinkSection,
    /// Shards
    #[serde(default)]
    pub shards: ShardsSection,
    /// WAL
    #[serde(default)]
    pub wal: WalSection,
    /// Sanity checks and queries
    #[serde(default)]
    pub limits: LimitsSection,
    /// system connection
    #[serde(default)]
    pub system: SystemSection,
    /// The `trading` view of kunlun-system's directory (K7)
    #[serde(default)]
    pub directory: DirectorySection,
    /// ClOrdID master key
    #[serde(default)]
    pub clordid: ClOrdIdSection,
    /// Per-market parameters
    #[serde(default)]
    pub markets: BTreeMap<String, MarketParams>,
    /// Off-hours order queue
    #[serde(default)]
    pub offhours_queue: OffHoursQueueSection,
    /// Trading calendar of the off-hours queue
    #[serde(default)]
    pub calendar: CalendarSection,
    /// Risk engine; absent, every order passes untracked
    #[serde(default)]
    pub risk: Option<RiskConfig>,
    /// Reporting to kunlun-data
    #[serde(default)]
    pub data_log: DataLogConfig,
    /// Logging
    #[serde(default)]
    pub logging: LoggingConfig,
    /// Shutdown grace period
    #[serde(default)]
    pub shutdown: ShutdownConfig,
    /// Reliable channel parameters
    #[serde(default)]
    pub redundant_channel: RedundantChannelTomlRoot,

    /// Directory containing the config file (filled in after loading; not present in the TOML)
    #[serde(skip)]
    pub base_dir: PathBuf,
}

/// `[account]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AccountSection {
    /// Root directory for the WAL and audit files
    pub data_dir: PathBuf,
    /// Bind address for the admin interface (`/healthz`, `/ready`, `/admin/query`)
    pub http_bind: String,
    /// Routing table
    pub routes: PathBuf,
    /// Client data
    pub clients: PathBuf,
    /// Instrument file
    pub instruments: PathBuf,
    /// Market that determines the service trading day (WAL day rollover)
    pub trading_day_market: Market,
    /// Whether to write audit files (`{data_dir}/audit`); independent of `[data_log] enabled`,
    /// which stores audit records in kunlun-data
    pub audit: bool,
}

impl Default for AccountSection {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data/account"),
            http_bind: "127.0.0.1:9100".to_string(),
            routes: PathBuf::from("routes.toml"),
            clients: PathBuf::from("../clients.toml"),
            instruments: PathBuf::from("../instruments.toml"),
            trading_day_market: Market::Fx,
            audit: true,
        }
    }
}

/// `[account_link]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AccountLinkSection {
    /// listener address
    pub bind: String,
    /// Source IPs allowed to connect; an empty list means unrestricted
    pub allowed_peers: Vec<std::net::IpAddr>,
    /// Cumulative ack batching size
    pub ack_batch_size: u32,
    /// Cumulative ack batching interval (milliseconds)
    pub ack_batch_interval_ms: u64,
    /// Downlink pending-send queue capacity (messages)
    pub downlink_queue: usize,
}

impl Default for AccountLinkSection {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9101".to_string(),
            allowed_peers: vec!["127.0.0.1".parse().expect("valid IP literal")],
            ack_batch_size: 16,
            ack_batch_interval_ms: 5,
            downlink_queue: 65_536,
        }
    }
}

/// `[order_link]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct OrderLinkSection {
    /// Connection status polling interval (milliseconds)
    pub poll_interval_ms: u64,
    /// Consecutive failed observations required to declare the link down
    pub down_threshold: u32,
    /// Forward queue capacity (messages)
    pub forward_queue: usize,
}

impl Default for OrderLinkSection {
    fn default() -> Self {
        Self {
            poll_interval_ms: 500,
            down_threshold: 2,
            forward_queue: 65_536,
        }
    }
}

/// `[shards]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ShardsSection {
    /// Number of shards
    pub count: usize,
    /// Queue capacity per shard
    pub channel_capacity: usize,
    /// Risk engine checkpoint interval (milliseconds)
    pub checkpoint_interval_ms: u64,
}

impl Default for ShardsSection {
    fn default() -> Self {
        Self {
            count: 2,
            channel_capacity: 10_000,
            checkpoint_interval_ms: 1_000,
        }
    }
}

/// `[wal]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WalSection {
    /// When disabled, only the in-memory cache is kept and nothing is restored on restart
    pub enabled: bool,
    /// fsync interval (milliseconds)
    pub fsync_interval_ms: u64,
}

impl Default for WalSection {
    fn default() -> Self {
        Self {
            enabled: true,
            fsync_interval_ms: 1_000,
        }
    }
}

/// `[limits]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LimitsSection {
    /// Maximum quantity per order; 0 means no check
    pub max_order_qty: u64,
    /// Maximum notional per order (price x quantity, in the price's own units); 0 means no check
    pub max_order_notional: u64,
    /// Maximum number of items per query response chunk
    pub query_batch_items: usize,
    /// Byte budget per query response chunk (client frame limit is 64 KiB)
    pub query_batch_bytes: usize,
    /// Maximum time a new order may wait for ID replenishment when the ID range is exhausted (milliseconds)
    pub id_wait_ms: u64,
}

impl Default for LimitsSection {
    fn default() -> Self {
        Self {
            max_order_qty: 100_000_000,
            max_order_notional: 0,
            query_batch_items: 200,
            query_batch_bytes: 48 * 1024,
            id_wait_ms: 2_000,
        }
    }
}

/// `[system]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SystemSection {
    /// system address
    pub addr: String,
    /// Total time limit for waiting for the first ID range at boot (milliseconds); on timeout boot continues and retries in the background
    pub boot_wait_ms: u64,
    /// Single request timeout (milliseconds)
    pub request_timeout_ms: u64,
    /// Retry interval after failure (milliseconds)
    pub retry_interval_ms: u64,
    /// Prefetch a new ID range when the remaining ratio drops below this value
    pub prefetch_ratio: f64,
    /// Accepted but unused: resubscription after a reconnect is driven by `SystemClient` connection-established events
    pub control_poll_ms: u64,
    /// Time limit for waiting for shard acknowledgements during halt-and-drain (milliseconds)
    pub drain_timeout_ms: u64,
}

/// `[directory]`: the `trading` view of kunlun-system's daily directory over the `[system]`
/// connection (K7). Enabled, every applied publication replaces the client data of the order
/// gate while running, unknown accounts are routed to their shard by hash, and the shards' risk
/// engines receive it (`on_directory`); `clients.toml` is used only until the first publication.
/// Disabled, `clients.toml` is read once at start.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DirectorySection {
    /// Whether the directory is used.
    pub enabled: bool,
    /// The last applied publication; empty for `{data_dir}/directory-trading.json`.
    pub last_applied: PathBuf,
}

impl Default for SystemSection {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:7777".to_string(),
            boot_wait_ms: 30_000,
            request_timeout_ms: 3_000,
            retry_interval_ms: 1_000,
            prefetch_ratio: 0.1,
            control_poll_ms: 200,
            drain_timeout_ms: 2_500,
        }
    }
}

/// `[clordid]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ClOrdIdSection {
    /// Master key of the ClOrdID permutation: 64 hex characters, referenced as
    /// `"${KUNLUN_CLORDID_KEY}"`. Must stay the same for a whole trading day.
    pub key: SecretText,
}

impl ClOrdIdSection {
    /// The parsed master key.
    pub fn master_key(&self) -> Result<ClOrdIdKey> {
        ClOrdIdKey::from_hex(self.key.expose())
            .map_err(|e| anyhow::anyhow!("[clordid] key ({CLORDID_KEY_VAR} in .env) {e}"))
    }
}

/// Secret configuration text. `Debug` never prints the value.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct SecretText(String);

impl SecretText {
    /// Wrap a value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself, for parsing only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("\"***\"")
        }
    }
}

/// `[offhours_queue]`: off-hours order queue shared by all markets.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct OffHoursQueueSection {
    /// Master switch: off keeps no store and queues nothing
    pub enabled: bool,
    /// Store directory relative to `[account] data_dir`: `{data_dir}/{store_dir}/offhours.wal`
    pub store_dir: PathBuf,
    /// Sync the store before replying to queue, cancel, and amend requests
    pub fsync_on_append: bool,
    /// Queued orders per account
    pub max_per_account: usize,
    /// Queued orders in total
    pub max_total: usize,
    /// Release throttle (orders per second)
    pub release_rate_per_sec: u32,
    /// Interval of schedule recomputation and blocked-release retries (milliseconds)
    pub tick_ms: u64,
    /// Compact the store once its records exceed this many bytes
    pub compact_bytes: u64,
    /// Per-market schedules, keyed by market (`fx` / `cna`)
    pub markets: BTreeMap<String, MarketQueueSection>,
}

impl Default for OffHoursQueueSection {
    fn default() -> Self {
        Self {
            enabled: false,
            store_dir: PathBuf::from("queue"),
            fsync_on_append: true,
            max_per_account: 200,
            max_total: 20_000,
            release_rate_per_sec: 500,
            tick_ms: 1_000,
            compact_bytes: 8 * 1024 * 1024,
            markets: BTreeMap::new(),
        }
    }
}

/// `[offhours_queue.markets.<market>]`: when one market queues and releases. The defaults are
/// the A-share schedule.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MarketQueueSection {
    /// Whether the market uses the queue
    pub enabled: bool,
    /// Holiday file (one `YYYY-MM-DD` per line) relative to the config file directory; empty
    /// means none, a missing file means no holidays
    pub holidays_file: PathBuf,
    /// Seconds between a window's release and its open
    pub release_lead_s: u32,
    /// Direct windows in market local time
    pub windows: Vec<QueueWindow>,
    /// Whether day market orders may be queued (IOC and FOK never are)
    pub accept_market_orders: bool,
    /// Replace requests for queued orders
    pub replace: ReplacePolicy,
    /// Farthest release from the order's arrival (calendar days)
    pub max_wait_days: u32,
}

impl Default for MarketQueueSection {
    fn default() -> Self {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN);
        Self {
            enabled: true,
            holidays_file: PathBuf::new(),
            release_lead_s: 60,
            windows: vec![QueueWindow {
                open: t(9, 30),
                until: t(14, 55),
            }],
            accept_market_orders: false,
            replace: ReplacePolicy::FollowMarket,
            max_wait_days: 15,
        }
    }
}

impl MarketQueueSection {
    /// Windows sorted by open time.
    pub fn sorted_windows(&self) -> Vec<QueueWindow> {
        let mut windows = self.windows.clone();
        windows.sort_by_key(|w| w.open);
        windows
    }

    /// Check the windows, the release lead, and the horizon.
    ///
    /// Each window opens before it ends; sorted by open time, the release of a window
    /// (`open - release_lead_s`) falls on the same local day and strictly after the end of the
    /// window before it, so direct intervals never overlap or touch.
    pub fn validate(&self, key: &str) -> Result<()> {
        let at = || format!("[offhours_queue.markets.{key}]");
        if self.enabled && self.windows.is_empty() {
            bail!("{} windows must not be empty", at());
        }
        if self.max_wait_days == 0 {
            bail!("{} max_wait_days must be greater than 0", at());
        }
        let lead = self.release_lead_s;
        let mut prev_until: Option<NaiveTime> = None;
        for w in self.sorted_windows() {
            if w.open >= w.until {
                bail!(
                    "{} window {}-{} must open before it ends",
                    at(),
                    w.open.format("%H:%M:%S"),
                    w.until.format("%H:%M:%S")
                );
            }
            if lead > w.open.num_seconds_from_midnight() {
                bail!(
                    "{} release_lead_s {lead} would release window {} before midnight",
                    at(),
                    w.open.format("%H:%M:%S")
                );
            }
            if let Some(prev) = prev_until {
                if w.open <= prev {
                    bail!(
                        "{} window {} overlaps or touches the window ending {}",
                        at(),
                        w.open.format("%H:%M:%S"),
                        prev.format("%H:%M:%S")
                    );
                }
                let gap = w.open.num_seconds_from_midnight() - prev.num_seconds_from_midnight();
                if lead >= gap {
                    bail!(
                        "{} release_lead_s {lead} must be less than the {gap} s between {} and the window ending {}",
                        at(),
                        w.open.format("%H:%M:%S"),
                        prev.format("%H:%M:%S")
                    );
                }
            }
            prev_until = Some(w.until);
        }
        Ok(())
    }
}

/// One direct window of a market (local time, `[open - release_lead_s, until)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueWindow {
    /// Open of the venue's trading for this window
    #[serde(with = "hhmm")]
    pub open: NaiveTime,
    /// End of the direct interval (exclusive)
    #[serde(with = "hhmm")]
    pub until: NaiveTime,
}

/// Replace requests for queued orders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplacePolicy {
    /// As the market parameters' `replace_supported`
    #[default]
    FollowMarket,
    /// Amend the queued order in place
    Allow,
    /// Refuse
    Reject,
}

impl ReplacePolicy {
    /// Config spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ReplacePolicy::FollowMarket => "follow_market",
            ReplacePolicy::Allow => "allow",
            ReplacePolicy::Reject => "reject",
        }
    }
}

/// Where the off-hours queue's A-share holidays come from (`[calendar] source`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSourceKind {
    /// `[offhours_queue.markets.cna] holidays_file` alone, read at startup and at each reload
    #[default]
    File,
    /// kunlun-quote's trading calendar over K30, swapped in while running and cached; the holiday
    /// file only covers the years the calendar does not
    Quote,
}

impl CalendarSourceKind {
    /// Literal of the configuration and the logs: `file`, `quote`.
    pub const fn as_str(self) -> &'static str {
        match self {
            CalendarSourceKind::File => "file",
            CalendarSourceKind::Quote => "quote",
        }
    }
}

/// `[calendar]`: the A-share holidays of the off-hours queue.
///
/// With `source = "quote"`, while the queue is on and schedules the A-share market, K30 subscribes
/// at kunlun-quote as `subscriber` with no symbol and the `calendar` feature: the service answers
/// with its trading calendar and pushes every change, the queue's schedule takes it at once, and
/// the snapshot is kept in `cache_dir` for the next start. Otherwise the holiday file alone is
/// used and nothing connects to kunlun-quote.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CalendarSection {
    /// `file` or `quote`
    pub source: CalendarSourceKind,
    /// Address of kunlun-quote's listener (`host:port`)
    pub quote_addr: String,
    /// Subscriber name on kunlun-quote's allowlist
    pub subscriber: String,
    /// Interval (milliseconds) of the reconciling `sync`; also the longest retry delay
    pub resync_ms: u64,
    /// Timeout (milliseconds) of one control request; also exposes half-open connections
    pub request_timeout_ms: u64,
    /// Directory of the cached calendar, relative to `[account] data_dir`
    pub cache_dir: PathBuf,
}

impl Default for CalendarSection {
    fn default() -> Self {
        Self {
            source: CalendarSourceKind::File,
            quote_addr: "127.0.0.1:9130".to_string(),
            subscriber: "account".to_string(),
            resync_ms: 60_000,
            request_timeout_ms: 3_000,
            cache_dir: PathBuf::from("calendar"),
        }
    }
}

impl CalendarSection {
    /// Check the section; the link keys only with `source = "quote"`.
    pub fn validate(&self) -> Result<()> {
        if self.cache_dir.as_os_str().is_empty() {
            bail!("[calendar] cache_dir must not be empty");
        }
        if self.source != CalendarSourceKind::Quote {
            return Ok(());
        }
        if self.quote_addr.trim().is_empty() {
            bail!("[calendar] quote_addr must not be empty with source = \"quote\"");
        }
        let n = self.subscriber.chars().count();
        if n == 0 || n > MAX_SUBSCRIBER_CHARS || self.subscriber.chars().any(|c| c.is_control() || c.is_whitespace()) {
            bail!("[calendar] subscriber must be 1 to {MAX_SUBSCRIBER_CHARS} characters without spaces with source = \"quote\"");
        }
        if self.resync_ms == 0 || self.request_timeout_ms == 0 {
            bail!("[calendar] resync_ms and request_timeout_ms must be greater than 0");
        }
        Ok(())
    }
}

impl AccountConfig {
    /// Load from a file and validate.
    pub fn load(path: &Path) -> Result<Self> {
        let text = kunlun_common::config::read_config_file(path)?;
        let mut cfg =
            Self::from_toml_str(&text).with_context(|| format!("failed to parse config file {}", path.display()))?;
        cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        cfg.check_queue_holidays()?;
        Ok(cfg)
    }

    /// Build from a TOML string and validate; relative paths resolve against the working directory.
    pub fn from_toml_str(text: &str) -> Result<Self> {
        let cfg: AccountConfig = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        if self.shards.count == 0 {
            bail!("[shards] count must be greater than 0");
        }
        if self.shards.channel_capacity == 0 {
            bail!("[shards] channel_capacity must be greater than 0");
        }
        if !(0.0..1.0).contains(&self.system.prefetch_ratio) {
            bail!("[system] prefetch_ratio must be between 0 and 1");
        }
        if self.limits.query_batch_items == 0 || self.limits.query_batch_bytes < 1024 {
            bail!("[limits] query_batch_items must be greater than 0, and query_batch_bytes must be at least 1024");
        }
        if self.limits.query_batch_bytes > kunlun_common::wire::client::MAX_FRAME_LEN - 1024 {
            bail!("[limits] query_batch_bytes must be below the client frame limit");
        }
        for (key, params) in &self.markets {
            let expected =
                Market::parse(key).with_context(|| format!("[markets.{key}] is not a known market (fx / cna)"))?;
            if params.market != expected {
                bail!("[markets.{key}] market field must be {}", expected.as_str());
            }
            params.validate().map_err(|e| anyhow::anyhow!("[markets.{key}] {e}"))?;
        }
        self.validate_offhours_queue()?;
        self.calendar.validate()?;
        if self.calendar.source == CalendarSourceKind::Quote && self.quote_channel().slot_count == 0 {
            bail!("[redundant_channel.overrides.{LABEL_QUOTE}] slot_count must be at least 1");
        }
        self.data_log.validate().map_err(anyhow::Error::msg)?;
        if let Some(risk) = &self.risk {
            risk.validate().map_err(|e| anyhow!("[risk] {e}"))?;
            if !risk.tracked_markets().is_empty() && !self.directory.enabled {
                bail!("[risk] tracks markets, which needs [directory] enabled = true: risk days start with the trading view of kunlun-system's directory");
            }
        }
        self.clordid.master_key()?;
        Ok(())
    }

    /// The `[risk]` section in force: the configured one, or without it every market `off`
    /// (`engine = "passthrough"`).
    pub fn risk_config(&self) -> RiskConfig {
        self.risk.clone().unwrap_or_else(|| RiskConfig {
            engine: EngineKind::Passthrough,
            ..RiskConfig::default()
        })
    }

    /// Directory of the risk engines' write-ahead logs and snapshots: `{data_dir}/risk`, one
    /// `shard-{n}` directory per shard.
    pub fn risk_dir(&self) -> PathBuf {
        self.account.data_dir.join("risk")
    }

    fn validate_offhours_queue(&self) -> Result<()> {
        let q = &self.offhours_queue;
        if q.store_dir.as_os_str().is_empty() {
            bail!("[offhours_queue] store_dir must not be empty");
        }
        if q.max_per_account == 0 || q.max_total == 0 {
            bail!("[offhours_queue] max_per_account and max_total must be greater than 0");
        }
        if q.release_rate_per_sec == 0 {
            bail!("[offhours_queue] release_rate_per_sec must be greater than 0");
        }
        if q.tick_ms < 10 {
            bail!("[offhours_queue] tick_ms must be at least 10");
        }
        for (key, section) in &q.markets {
            let market = queue_market_key(key)
                .with_context(|| format!("[offhours_queue.markets.{key}] is not a known market (fx / cna)"))?;
            section.validate(key)?;
            let cutoff = self.market_params(market).day_cutoff;
            if section.enabled && cutoff != NaiveTime::MIN {
                bail!(
                    "[offhours_queue.markets.{key}] needs a market whose trading day is the calendar day ([markets.{key}] day_cutoff = \"00:00\"), got {}",
                    cutoff.format("%H:%M")
                );
            }
        }
        Ok(())
    }

    /// Parse the holiday file of every market that enables the queue; a missing file passes.
    fn check_queue_holidays(&self) -> Result<()> {
        for (market, section) in self.queue_markets() {
            if let Some(path) = self.queue_holidays_path(section) {
                HolidayCalendar::new()
                    .load_file(market, &path)
                    .map_err(|e| anyhow!("[offhours_queue.markets.{market}] holidays_file: {e}"))?;
            }
        }
        Ok(())
    }

    /// Markets that enable the queue, with their sections.
    pub fn queue_markets(&self) -> Vec<(Market, &MarketQueueSection)> {
        self.offhours_queue
            .markets
            .iter()
            .filter(|(_, s)| s.enabled)
            .filter_map(|(k, s)| queue_market_key(k).map(|m| (m, s)))
            .collect()
    }

    /// Holiday file of a queue market section, resolved against the config file directory;
    /// `None` when the section names none.
    pub fn queue_holidays_path(&self, section: &MarketQueueSection) -> Option<PathBuf> {
        (!section.holidays_file.as_os_str().is_empty()).then(|| self.resolve(&section.holidays_file))
    }

    /// Queue store file: `{data_dir}/{store_dir}/offhours.wal`.
    pub fn queue_store_path(&self) -> PathBuf {
        self.account
            .data_dir
            .join(&self.offhours_queue.store_dir)
            .join(QUEUE_WAL_FILE)
    }

    /// Directory of the cached trading calendar: `[calendar] cache_dir` under `[account] data_dir`.
    pub fn calendar_cache_dir(&self) -> PathBuf {
        self.account.data_dir.join(&self.calendar.cache_dir)
    }

    /// Why kunlun-quote's calendar is not followed although `[calendar] source = "quote"`; `None`
    /// when it is followed or when the source is the holiday file.
    pub fn quote_calendar_unused(&self) -> Option<&'static str> {
        if self.calendar.source != CalendarSourceKind::Quote {
            return None;
        }
        if !self.offhours_queue.enabled {
            return Some("[offhours_queue] enabled = false");
        }
        if !self.queue_markets().iter().any(|(m, _)| *m == Market::CnA) {
            return Some("[offhours_queue.markets.cna] is not enabled");
        }
        None
    }

    /// Whether the off-hours queue follows kunlun-quote's trading calendar: `[calendar] source =
    /// "quote"` with the queue on and an A-share schedule.
    pub fn queue_follows_quote(&self) -> bool {
        self.calendar.source == CalendarSourceKind::Quote && self.quote_calendar_unused().is_none()
    }

    /// Settings of the K30 channel: `[redundant_channel.overrides.account_quote]` over the
    /// defaults, always with cumulative acknowledgments (kunlun-quote answers and acknowledges
    /// every request with `commit_with_reply`).
    pub fn quote_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut resolved = self.redundant_channel.resolve(LABEL_QUOTE);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Parameters for the given market; built-in defaults are used when not listed in the config file.
    pub fn market_params(&self, market: Market) -> MarketParams {
        self.markets
            .get(market.as_str())
            .cloned()
            .unwrap_or_else(|| MarketParams::default_for(market))
    }

    /// Resolve a path against the config file directory.
    pub fn resolve(&self, p: &Path) -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    /// Routing table path.
    pub fn routes_path(&self) -> PathBuf {
        self.resolve(&self.account.routes)
    }

    /// Client data path.
    pub fn clients_path(&self) -> PathBuf {
        self.resolve(&self.account.clients)
    }

    /// The last-applied file of the directory: `[directory] last_applied`, or
    /// `{data_dir}/directory-trading.json`.
    pub fn directory_last_applied(&self) -> PathBuf {
        if self.directory.last_applied.as_os_str().is_empty() {
            self.account.data_dir.join("directory-trading.json")
        } else {
            self.directory.last_applied.clone()
        }
    }

    /// Instrument file path.
    pub fn instruments_path(&self) -> PathBuf {
        self.resolve(&self.account.instruments)
    }
}

/// Market of an `[offhours_queue.markets.<key>]` table; only the lowercase names are accepted.
fn queue_market_key(key: &str) -> Option<Market> {
    Market::parse(key).filter(|m| m.as_str() == key)
}

/// Resolve the config file path: command line > `KUNLUN_CONFIG_DIR` > default location.
pub fn resolve_config_path(cli: Option<PathBuf>) -> PathBuf {
    if let Some(p) = cli {
        return p;
    }
    if std::env::var_os(kunlun_common::config::CONFIG_DIR_ENV).is_some() {
        return kunlun_common::config::service_config_path("account");
    }
    PathBuf::from(DEFAULT_CONFIG_PATH)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Fixed ClOrdID master key of the unit tests.
    pub(crate) const TEST_CLORDID_KEY: &str = "6b756e6c756e2d6163636f756e742d756e69742d746573742d6b65792d303031";

    /// `[clordid]` section with [`TEST_CLORDID_KEY`], for configs built in tests.
    pub(crate) fn key_section() -> String {
        format!("[clordid]\nkey = \"{TEST_CLORDID_KEY}\"\n")
    }

    /// Parse `text` with the test key section appended.
    fn parse(text: &str) -> Result<AccountConfig> {
        AccountConfig::from_toml_str(&format!("{text}\n{}", key_section()))
    }

    /// Load a repository config file with [`CLORDID_KEY_VAR`] set to the test key.
    fn load_repo_config(path: &Path) -> AccountConfig {
        let raw = std::fs::read_to_string(path).unwrap();
        let text = kunlun_common::config::expand_env_with(&raw, "account.toml", |n| {
            (n == CLORDID_KEY_VAR).then(|| TEST_CLORDID_KEY.to_string())
        })
        .unwrap();
        let mut cfg = AccountConfig::from_toml_str(&text).unwrap();
        cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        cfg
    }

    #[test]
    fn empty_file_uses_defaults() {
        let cfg = parse("").unwrap();
        assert_eq!(cfg.account_link.bind, "127.0.0.1:9101");
        assert_eq!(cfg.account.http_bind, "127.0.0.1:9100");
        assert_eq!(cfg.shards.count, 2);
        assert_eq!(cfg.system.addr, "127.0.0.1:7777");
        assert_eq!(cfg.market_params(Market::CnA).buy_lot_size, 100);
    }

    #[test]
    fn unknown_key_is_rejected() {
        assert!(parse("[account]\nfoo = 1\n").is_err());
        assert!(AccountConfig::from_toml_str(&format!("{}other = 1\n", key_section())).is_err());
    }

    #[test]
    fn clordid_key_is_required_and_validated() {
        let check = |text: &str, expected: &str| {
            let err = AccountConfig::from_toml_str(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{err}");
            assert!(err.contains(CLORDID_KEY_VAR), "{err}");
            assert!(
                !err.contains("6b756e6c"),
                "the message must not echo key material: {err}"
            );
        };
        check("", "is empty");
        check("[clordid]\nkey = \"\"\n", "is empty");
        check(
            "[clordid]\nkey = \"6b756e6c\"\n",
            "must be exactly 64 hex characters, got 8",
        );
        check(
            &format!("[clordid]\nkey = \"{}zz\"\n", &TEST_CLORDID_KEY[..62]),
            "only hex characters",
        );
        let cfg = parse("").unwrap();
        assert_eq!(
            cfg.clordid.master_key().unwrap(),
            ClOrdIdKey::from_hex(TEST_CLORDID_KEY).unwrap()
        );
    }

    #[test]
    fn clordid_key_is_never_printed() {
        let cfg = parse("").unwrap();
        let text = format!("{cfg:?}");
        assert!(!text.contains(TEST_CLORDID_KEY), "{text}");
        assert!(text.contains("key: \"***\""), "{text}");
        assert_eq!(format!("{:?}", SecretText::default()), "\"\"");
    }

    #[test]
    fn data_log_is_off_by_default_and_validated() {
        let cfg = parse("").unwrap();
        assert!(!cfg.data_log.enabled);
        assert!(cfg.account.audit);
        let cfg = parse("[data_log]\nenabled = true\naddr = \"127.0.0.1:9110\"\n").unwrap();
        assert!(cfg.data_log.enabled);
        let err = parse("[data_log]\nqueue_capacity = 0\n").unwrap_err();
        assert!(err.to_string().contains("[data_log] queue_capacity"), "{err}");
        assert!(parse("[data_log]\nenable = true\n").is_err());
    }

    #[test]
    fn market_section_must_match_key() {
        let text = r#"
[markets.fx]
market = "cna"
timezone = "Asia/Shanghai"
day_cutoff = "00:00"
price_scale = 2
"#;
        assert!(parse(text).is_err());
    }

    #[test]
    fn relative_paths_follow_config_dir() {
        let mut cfg = parse("").unwrap();
        cfg.base_dir = PathBuf::from("cfg").join("account");
        assert_eq!(
            cfg.routes_path(),
            PathBuf::from("cfg").join("account").join("routes.toml")
        );
        assert_eq!(
            cfg.clients_path(),
            PathBuf::from("cfg").join("account").join("../clients.toml")
        );
    }

    #[test]
    fn repo_configs_take_the_key_from_the_environment_only() {
        // The dev template also names the order host (it runs kunlun-quote), with a default.
        let order_host = ("KUNLUN_ORDER_HOST".to_string(), Some("127.0.0.1".to_string()));
        for (rel, others) in [
            ("../../configs/dev/account/account.toml", vec![order_host]),
            ("../../deploy/compose/account/account.toml", vec![]),
        ] {
            let raw = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap();
            let mut expected = vec![(CLORDID_KEY_VAR.to_string(), None)];
            expected.extend(others);
            assert_eq!(kunlun_common::config::env::referenced_vars(&raw), expected, "{rel}");
            match kunlun_common::config::expand_env_with(&raw, "account.toml", |_| None) {
                Err(kunlun_common::config::EnvError::Missing { names, .. }) => {
                    assert_eq!(names, [CLORDID_KEY_VAR], "{rel}")
                }
                other => panic!("{rel}: expected the missing key, got {other:?}"),
            }
            let cfg = load_repo_config(&Path::new(env!("CARGO_MANIFEST_DIR")).join(rel));
            assert!(cfg.clordid.master_key().is_ok(), "{rel}");
        }
    }

    #[test]
    fn dev_config_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/account/account.toml");
        let cfg = load_repo_config(&path);
        assert_eq!(cfg.account_link.bind, "127.0.0.1:9101");
        // Audit goes to both destinations: the JSON Lines files and kunlun-data, which the
        // launcher starts before account.
        assert!(cfg.account.audit);
        assert!(cfg.data_log.enabled);
        assert_eq!(cfg.data_log.addr, "127.0.0.1:9110");
        let channel = kunlun_common::data_log::channel_config(&cfg.redundant_channel);
        assert_eq!(channel.slot_count, 1);
        assert!(matches!(
            channel.ack_model,
            kunlun_common::redundant_channel::AckModel::Cumulative
        ));
        // Expanded without any variables: the order host falls back to loopback.
        let raw = std::fs::read_to_string(cfg.routes_path()).unwrap();
        let routes = kunlun_common::config::expand_env_with(&raw, "routes.toml", |_| None).unwrap();
        assert!(routes.contains("addr = \"127.0.0.1:9999\""), "{routes}");
        let table = kunlun_common::order_routing::load_from_str(&routes).unwrap();
        assert_eq!(table.endpoint_count(), 1);
        // The off-hours queue is on; the A-share schedule reads the holiday file shared with
        // order and quote and otherwise keeps the defaults.
        assert!(cfg.offhours_queue.enabled);
        let markets = cfg.queue_markets();
        assert_eq!(markets.len(), 1);
        let (market, cna) = markets[0];
        assert_eq!(market, Market::CnA);
        assert!(cfg.queue_holidays_path(cna).unwrap().exists());
        assert_eq!(
            cna,
            &MarketQueueSection {
                holidays_file: PathBuf::from("../quote/cna_holidays.txt"),
                ..MarketQueueSection::default()
            }
        );
        // The queue follows kunlun-quote's calendar over K30; without KUNLUN_ORDER_HOST quote is local.
        assert_eq!(
            cfg.calendar,
            CalendarSection {
                source: CalendarSourceKind::Quote,
                quote_addr: "127.0.0.1:9130".to_string(),
                ..CalendarSection::default()
            }
        );
        assert!(cfg.queue_follows_quote());
        assert_eq!(cfg.calendar_cache_dir(), PathBuf::from("data/account").join("calendar"));
        let k30 = cfg.quote_channel();
        assert_eq!((k30.label.as_str(), k30.slot_count), (LABEL_QUOTE, 2));
        assert!(matches!(k30.ack_model, AckModel::Cumulative));
        // kunlun-quote lets this subscriber in on the port it listens on.
        let quote =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/quote/quote.toml"))
                .unwrap();
        let quote: toml::Value =
            toml::from_str(&kunlun_common::config::expand_env_with(&quote, "quote.toml", |_| None).unwrap()).unwrap();
        assert!(
            quote["registry"]["subscribers"]
                .get(cfg.calendar.subscriber.as_str())
                .is_some(),
            "account is on kunlun-quote's allowlist"
        );
        let port = cfg.calendar.quote_addr.rsplit(':').next().unwrap();
        assert!(quote["listener"]["bind"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":{port}")));
    }

    #[test]
    fn without_risk_every_market_is_off() {
        let cfg = parse("").unwrap();
        assert!(cfg.risk.is_none());
        let risk = cfg.risk_config();
        assert_eq!(risk.engine, EngineKind::Passthrough);
        assert!(risk.tracked_markets().is_empty());
        assert_eq!(cfg.risk_dir(), PathBuf::from("data/account").join("risk"));
        // A section without keys runs the engine, with every market off.
        let cfg = parse("[risk]\n").unwrap();
        assert_eq!(cfg.risk_config().engine, EngineKind::Plan);
        assert!(cfg.risk_config().tracked_markets().is_empty());
    }

    #[test]
    fn invalid_risk_sections_are_rejected() {
        let check = |text: &str, expected: &str| {
            let err = format!("{:#}", parse(text).unwrap_err());
            assert!(err.contains(expected), "{text}\n{err}");
        };
        let directory = "[directory]\nenabled = true\n";
        check(&format!("{directory}[risk]\nengine = \"other\"\n"), "unknown variant");
        check(
            &format!("{directory}[risk]\nsnapshot_intervall_ms = 5\n"),
            "unknown field",
        );
        check(
            &format!("{directory}[risk.markets.cna]\nmode = \"on\"\n"),
            "unknown variant",
        );
        check(
            &format!("{directory}[risk.markets.cna]\nmode = \"shadow\"\nmargin_bp = 500\n"),
            "[risk] risk.markets.cna: margin_bp does not apply to A-shares",
        );
        check(&format!("{directory}[risk]\nwal_prealloc_mb = 0\n"), "wal_prealloc_mb");
        check("[risk.markets.cna]\nmode = \"enforce\"\n", "[directory] enabled = true");
        // Every market off needs no directory.
        assert!(parse("[risk.markets.cna]\nmode = \"off\"\n").is_ok());
        assert!(parse(&format!("{directory}[risk.markets.cna]\nmode = \"enforce\"\n")).is_ok());
    }

    #[test]
    fn repo_configs_track_a_shares_in_shadow_mode() {
        use kunlun_common::risk::RiskMode;
        for rel in [
            "../../configs/dev/account/account.toml",
            "../../deploy/compose/account/account.toml",
        ] {
            let cfg = load_repo_config(&Path::new(env!("CARGO_MANIFEST_DIR")).join(rel));
            let risk = cfg.risk_config();
            assert_eq!(risk.engine, EngineKind::Plan, "{rel}");
            assert_eq!(
                (risk.mode(Market::CnA), risk.mode(Market::Fx)),
                (RiskMode::Shadow, RiskMode::Off),
                "{rel}"
            );
            assert_eq!(risk.tracked_markets(), vec![Market::CnA], "{rel}");
            assert!(risk.fsync_before_forward, "{rel}");
            assert_eq!(
                (
                    risk.snapshot_interval_ms,
                    risk.snapshot_every_records,
                    risk.wal_prealloc_mb,
                    risk.retain_days,
                    risk.baseline_retry_ms
                ),
                (60_000, 5_000, 16, 10, 5_000),
                "{rel}"
            );
            let cna = risk.market(Market::CnA);
            assert!(cna.sellable_check() && cna.fee_reserve_bp() == 0, "{rel}");
            assert_eq!(
                cna.market_order_for(Market::CnA),
                kunlun_risk::MarketOrderPolicy::RejectBuy,
                "{rel}"
            );
            let fx = risk.market(Market::Fx);
            assert_eq!((fx.margin_bp(), fx.deduct_unrealized_loss()), (500, true), "{rel}");
            assert!(cfg.directory.enabled, "{rel}");
        }
    }

    #[test]
    fn compose_config_parses_with_data_log_on() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/compose/account/account.toml");
        let cfg = load_repo_config(&path);
        assert!(cfg.account.audit);
        assert!(cfg.data_log.enabled);
        assert_eq!(
            cfg.data_log,
            load_repo_config(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/account/account.toml"))
                .data_log
        );
        assert_eq!(
            kunlun_common::data_log::channel_config(&cfg.redundant_channel).slot_count,
            1
        );
        // The queue matches the dev template except for the path of the shared holiday file.
        let dev =
            load_repo_config(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/account/account.toml"));
        assert!(cfg.offhours_queue.enabled);
        let cna = &cfg.offhours_queue.markets["cna"];
        assert_eq!(cna.holidays_file, PathBuf::from("../../dev/quote/cna_holidays.txt"));
        assert_eq!(
            cna,
            &MarketQueueSection {
                holidays_file: cna.holidays_file.clone(),
                ..dev.offhours_queue.markets["cna"].clone()
            }
        );
        // The calendar matches the dev template except for kunlun-quote on host C.
        assert_eq!(
            cfg.calendar,
            CalendarSection {
                quote_addr: "203.0.113.30:9130".to_string(),
                ..dev.calendar.clone()
            }
        );
        assert!(cfg.queue_follows_quote());
        assert_eq!(cfg.quote_channel().slot_count, dev.quote_channel().slot_count);
        // kunlun-quote on host C lets this subscriber in from host B (203.0.113.20).
        let quote = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/compose/quote/quote.toml"),
        )
        .unwrap();
        let quote: toml::Value =
            toml::from_str(&kunlun_common::config::expand_env_with(&quote, "quote.toml", |_| None).unwrap()).unwrap();
        assert!(
            quote["registry"]["subscribers"]
                .get(cfg.calendar.subscriber.as_str())
                .is_some(),
            "account is on kunlun-quote's allowlist"
        );
        let peers = quote["listener"]["allowed_peers"].as_array().unwrap();
        assert!(peers.iter().any(|p| p.as_str() == Some("203.0.113.20")), "{peers:?}");
        let port = cfg.calendar.quote_addr.rsplit(':').next().unwrap();
        assert!(quote["listener"]["bind"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":{port}")));
    }

    #[test]
    fn the_calendar_is_the_holiday_file_by_default() {
        let cfg = parse("").unwrap();
        assert_eq!(
            cfg.calendar,
            CalendarSection {
                source: CalendarSourceKind::File,
                quote_addr: "127.0.0.1:9130".to_string(),
                subscriber: "account".to_string(),
                resync_ms: 60_000,
                request_timeout_ms: 3_000,
                cache_dir: PathBuf::from("calendar"),
            }
        );
        assert_eq!(
            (CalendarSourceKind::File.as_str(), CalendarSourceKind::Quote.as_str()),
            ("file", "quote")
        );
        assert!(!cfg.queue_follows_quote());
        assert_eq!(cfg.quote_calendar_unused(), None);
        assert_eq!(cfg.calendar_cache_dir(), PathBuf::from("data/account").join("calendar"));
        let k30 = cfg.quote_channel();
        assert_eq!(
            (k30.label.as_str(), k30.slot_count),
            ("account_quote", 2),
            "cross-host by default"
        );
        assert!(matches!(k30.ack_model, AckModel::Cumulative));
    }

    #[test]
    fn the_calendar_follows_quote_only_with_an_a_share_queue() {
        let quote = "[calendar]\nsource = \"quote\"\nquote_addr = \"10.0.0.3:9130\"\ncache_dir = \"cal\"\n";
        let cfg = parse(&format!("[account]\ndata_dir = \"/var/lib/kunlun/account\"\n{quote}\n[offhours_queue]\nenabled = true\n\n[offhours_queue.markets.cna]\n")).unwrap();
        assert!(cfg.queue_follows_quote());
        assert_eq!(
            cfg.calendar_cache_dir(),
            PathBuf::from("/var/lib/kunlun/account").join("cal")
        );
        assert_eq!(cfg.calendar.quote_addr, "10.0.0.3:9130");
        // Accepted, but not followed: the reason is logged at startup.
        let cfg = parse(quote).unwrap();
        assert_eq!(cfg.quote_calendar_unused(), Some("[offhours_queue] enabled = false"));
        assert!(!cfg.queue_follows_quote());
        let cfg = parse(&format!(
            "{quote}\n[offhours_queue]\nenabled = true\n\n[offhours_queue.markets.cna]\nenabled = false\n"
        ))
        .unwrap();
        assert_eq!(
            cfg.quote_calendar_unused(),
            Some("[offhours_queue.markets.cna] is not enabled")
        );
        // The channel follows its override.
        let cfg = parse(&format!(
            "{quote}\n[redundant_channel.overrides.account_quote]\nack_model = \"resend\"\nslot_count = 1\n"
        ))
        .unwrap();
        let k30 = cfg.quote_channel();
        assert_eq!(k30.slot_count, 1);
        assert!(matches!(k30.ack_model, AckModel::Cumulative), "always cumulative");
    }

    #[test]
    fn invalid_calendar_sections_are_rejected() {
        let check = |text: &str, expected: &str| {
            let err = format!("{:#}", parse(text).unwrap_err());
            assert!(err.contains(expected), "{text}\n{err}");
        };
        check("[calendar]\nsource = \"database\"\n", "unknown variant");
        check("[calendar]\nholidays_file = \"x.txt\"\n", "unknown field");
        check("[calendar]\ncache_dir = \"\"\n", "cache_dir must not be empty");
        check("[calendar]\nsource = \"quote\"\nquote_addr = \" \"\n", "quote_addr");
        check("[calendar]\nsource = \"quote\"\nsubscriber = \"\"\n", "subscriber");
        check(
            "[calendar]\nsource = \"quote\"\nsubscriber = \"my account\"\n",
            "subscriber",
        );
        check(
            &format!("[calendar]\nsource = \"quote\"\nsubscriber = \"{}\"\n", "a".repeat(33)),
            "subscriber",
        );
        check("[calendar]\nsource = \"quote\"\nresync_ms = 0\n", "resync_ms");
        check(
            "[calendar]\nsource = \"quote\"\nrequest_timeout_ms = 0\n",
            "request_timeout_ms",
        );
        check(
            "[calendar]\nsource = \"quote\"\n\n[redundant_channel.overrides.account_quote]\nslot_count = 0\n",
            "slot_count",
        );
        // The link keys are only checked when the link is used.
        assert!(parse("[calendar]\nsource = \"file\"\nsubscriber = \"\"\nresync_ms = 0\n").is_ok());
    }

    fn hm(s: &str) -> NaiveTime {
        hhmm::parse(s).unwrap()
    }

    #[test]
    fn offhours_queue_is_off_by_default() {
        let cfg = parse("").unwrap();
        let q = &cfg.offhours_queue;
        assert!(!q.enabled && q.fsync_on_append);
        assert!(q.markets.is_empty() && cfg.queue_markets().is_empty());
        assert_eq!(
            (
                q.max_per_account,
                q.max_total,
                q.release_rate_per_sec,
                q.tick_ms,
                q.compact_bytes
            ),
            (200, 20_000, 500, 1_000, 8_388_608)
        );
        assert_eq!(
            cfg.queue_store_path(),
            PathBuf::from("data/account").join("queue").join("offhours.wal")
        );
    }

    #[test]
    fn a_queue_market_section_defaults_to_the_a_share_schedule() {
        let cfg =
            parse("[offhours_queue]\nenabled = true\nstore_dir = \"q\"\n\n[offhours_queue.markets.cna]\n").unwrap();
        assert_eq!(
            cfg.queue_store_path(),
            PathBuf::from("data/account").join("q").join("offhours.wal")
        );
        let (market, cna) = cfg.queue_markets()[0];
        assert_eq!(market, Market::CnA);
        assert!(cna.enabled && !cna.accept_market_orders);
        assert_eq!(
            cna.windows,
            [QueueWindow {
                open: hm("09:30"),
                until: hm("14:55")
            }]
        );
        assert_eq!(
            (cna.release_lead_s, cna.max_wait_days, cna.replace),
            (60, 15, ReplacePolicy::FollowMarket)
        );
        assert_eq!(cfg.queue_holidays_path(cna), None);
        let text = r#"
[offhours_queue.markets.cna]
enabled = false
replace = "allow"
holidays_file = "../quote/cna_holidays.txt"
windows = [{ open = "13:00:00", until = "14:55" }, { open = "09:30", until = "11:30" }]
"#;
        let mut cfg = parse(text).unwrap();
        cfg.base_dir = PathBuf::from("cfg").join("account");
        assert!(cfg.queue_markets().is_empty(), "a disabled market is not scheduled");
        let cna = &cfg.offhours_queue.markets["cna"];
        assert_eq!((cna.replace, cna.replace.as_str()), (ReplacePolicy::Allow, "allow"));
        assert_eq!(cna.sorted_windows()[0].open, hm("09:30"));
        assert_eq!(
            cfg.queue_holidays_path(cna),
            Some(PathBuf::from("cfg").join("account").join("../quote/cna_holidays.txt"))
        );
    }

    #[test]
    fn invalid_queue_sections_are_rejected() {
        let check = |text: &str, expected: &str| {
            let err = format!("{:#}", parse(text).unwrap_err());
            assert!(err.contains(expected), "{text}\n{err}");
        };
        let cna = |body: &str| format!("[offhours_queue.markets.cna]\n{body}\n");
        check(
            &cna(r#"windows = [{ open = "09:30", until = "11:30" }, { open = "11:00", until = "14:55" }]"#),
            "overlaps",
        );
        check(
            &cna(r#"windows = [{ open = "09:30", until = "11:30" }, { open = "11:30", until = "14:55" }]"#),
            "overlaps or touches",
        );
        check(
            &cna(r#"windows = [{ open = "14:55", until = "09:30" }]"#),
            "must open before it ends",
        );
        check(
            &cna(r#"windows = [{ open = "09:30", until = "09:30" }]"#),
            "must open before it ends",
        );
        check(&cna("release_lead_s = 1800\nwindows = [{ open = \"09:30\", until = \"11:30\" }, { open = \"12:00\", until = \"14:55\" }]"), "must be less than the 1800 s");
        check(&cna("release_lead_s = 40000"), "before midnight");
        check(&cna("windows = []"), "windows must not be empty");
        check(&cna("max_wait_days = 0"), "max_wait_days");
        check(&cna(r#"replace = "sometimes""#), "unknown variant");
        check(
            &cna(r#"windows = [{ open = "9h30", until = "14:55" }]"#),
            "invalid time",
        );
        check(&cna("foo = 1"), "unknown field");
        check(
            "[offhours_queue.markets.fx]\nenabled = true\n",
            "day_cutoff = \"00:00\"",
        );
        check("[offhours_queue.markets.fx]\n", "day_cutoff = \"00:00\"");
        check("[offhours_queue.markets.xx]\n", "not a known market");
        check("[offhours_queue.markets.CNA]\n", "not a known market");
        check("[offhours_queue]\nmax_total = 0\n", "max_per_account and max_total");
        check("[offhours_queue]\nrelease_rate_per_sec = 0\n", "release_rate_per_sec");
        check("[offhours_queue]\ntick_ms = 1\n", "tick_ms");
        check("[offhours_queue]\nstore_dir = \"\"\n", "store_dir");
        check("[offhours_queue]\nbar = 1\n", "unknown field");
        // A disabled section is still checked but needs no calendar-day market.
        assert!(parse("[offhours_queue.markets.fx]\nenabled = false\n").is_ok());
        // A market whose trading day is the calendar day may enable the queue.
        let fx = r#"
[markets.fx]
market = "fx"
timezone = "America/New_York"
day_cutoff = "00:00"
price_scale = 5

[offhours_queue.markets.fx]
windows = [{ open = "09:30", until = "16:00" }]
"#;
        assert!(parse(fx).is_ok());
    }

    #[test]
    fn queue_holiday_files_are_parsed_when_the_file_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account.toml");
        let holidays = dir.path().join("holidays.txt");
        let write = |cna_enabled: bool| {
            let text = format!(
                "[offhours_queue.markets.cna]\nenabled = {cna_enabled}\nholidays_file = \"holidays.txt\"\n\n{}",
                key_section()
            );
            std::fs::write(&path, text).unwrap();
        };
        write(true);
        std::fs::write(&holidays, "2026-10-01\n").unwrap();
        let cfg = AccountConfig::load(&path).unwrap();
        assert_eq!(
            cfg.queue_holidays_path(&cfg.offhours_queue.markets["cna"]),
            Some(holidays.clone())
        );
        // Malformed: a configuration error, which main turns into exit code 2.
        std::fs::write(&holidays, "2026/10/01\n").unwrap();
        let err = format!("{:#}", AccountConfig::load(&path).unwrap_err());
        assert!(
            err.contains("[offhours_queue.markets.cna] holidays_file") && err.contains("line 1"),
            "{err}"
        );
        // The file of a disabled market is not read.
        write(false);
        assert!(AccountConfig::load(&path).is_ok());
        // Missing: accepted, with no holidays.
        write(true);
        std::fs::remove_file(&holidays).unwrap();
        let cfg = AccountConfig::load(&path).unwrap();
        let schedule = crate::queue::QueueSchedule::load(&cfg).unwrap();
        let cna = schedule.get(Market::CnA).unwrap();
        assert_eq!(cna.holiday_source(), &crate::queue::HolidaySource::Missing(holidays));
        assert_eq!(cna.holiday_count(), 0);
    }

    #[test]
    fn dev_shared_data_is_valid() {
        use kunlun_common::config::expand_env_with;
        use kunlun_common::customer::{AccountStatus, ClientRepository, FileClientRepository};
        use kunlun_common::product::{StaticSymbolRepository, SymbolRepository};
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/account/account.toml");
        let cfg = load_repo_config(&path);
        let raw = std::fs::read_to_string(cfg.clients_path()).unwrap();

        // The file needs no variable at all, and its accounts carry no password: logins are
        // checked against kunlun-system's directory.
        let text = expand_env_with(&raw, "clients.toml", |_| None).unwrap();
        let clients = FileClientRepository::from_toml_str(&text).unwrap();
        assert_eq!(clients.len(), 5);
        let fa = |s: &str| s.parse::<kunlun_common::account_id::FullAccount>().unwrap();
        for rec in clients.all() {
            assert!(rec.password_hash.is_none(), "{}", rec.full_account);
        }
        assert_eq!(clients.status(&fa("A0010000001")), Some(AccountStatus::Active));
        assert_eq!(clients.status(&fa("A0010000005")), Some(AccountStatus::Suspended));
        assert!(!clients.can_trade(&fa("A0010000003"), Market::CnA));
        let symbols = StaticSymbolRepository::load(cfg.instruments_path()).unwrap();
        assert_eq!(symbols.len(), 7);
        for s in ["EURUSD", "USDJPY", "GBPUSD", "600519", "601318", "000001", "300750"] {
            assert!(symbols.get(s).is_some(), "{s}");
        }
        assert_eq!(
            symbols.venue_of("300750").unwrap().exchange,
            Some(kunlun_common::market::Exchange::Szse)
        );
    }
}
