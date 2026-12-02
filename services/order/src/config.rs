//! order service configuration (`configs/<env>/order/order.toml`).
//!
//! | Section | Contents |
//! |---|---|
//! | `[order]` | intake listen address and the sources allowed to connect, journal directory, fault injection |
//! | `[logging]`, `[shutdown]` | shared settings (see `kunlun_common::logging`, `kunlun_common::config`) |
//! | `[heartbeat]` | Ver=6 heartbeat: whether to reply Alive, per-market order-stop times |
//! | `[router.symbol_overrides]` | symbol -> market (`fx`, `cna`, `cna.sse`, `cna.szse`) |
//! | `[engine.fx]`, `[engine.cna]` | engine switches and simulation behavior (see `kunlun_sim_core::SimConfig`); `[engine.cna.quote_bar]` for bar-driven matching |
//! | `[quote_link]` | K19: the A-share engine's subscription at the quote service (`fill_mode = "quote_bar"`) |
//! | `[calendar]` | where the A-share engine's holidays come from: the holiday file alone, or kunlun-quote's trading calendar over K19, cached on disk |
//! | `[report]` | reply address, Tag 49/56, deadline for draining reports on shutdown |
//! | `[journal]` | group commit interval, whether to fsync |
//! | `[redundant_channel]` | channel parameters for K5 (`order_forward`), K6a (`reply_intake`) and K19 (`order_quote`) |
//! | `[markets.fx]`, `[markets.cna]` | market parameters (see `kunlun_common::market::MarketParams`) |
//!
//! Relative paths (`[engine.cna.quote_bar] holidays_file`) are resolved against the directory of
//! the configuration file; `[calendar] cache_dir` is relative to `[order] data_dir`.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use chrono::NaiveTime;
use kunlun_common::config::{load_toml, ShutdownConfig};
use kunlun_common::fix_protocol::dialect;
use kunlun_common::logging::LoggingConfig;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::quote::sub::MAX_SUBSCRIBER_CHARS;
use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;
use kunlun_sim_core::SimConfig;
use serde::{Deserialize, Deserializer};

/// Config label for the K5 channel.
pub const LABEL_ORDER_FORWARD: &str = "order_forward";
/// Config label for the K6a channel.
pub const LABEL_REPLY_INTAKE: &str = "reply_intake";
/// Config label for the K19 channel (order -> quote).
pub const LABEL_ORDER_QUOTE: &str = "order_quote";

/// The entire configuration.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderConfig {
    /// `[order]`
    #[serde(default)]
    pub order: OrderSection,
    /// `[logging]`
    #[serde(default)]
    pub logging: LoggingConfig,
    /// `[shutdown]`
    #[serde(default)]
    pub shutdown: ShutdownConfig,
    /// `[heartbeat]`
    #[serde(default)]
    pub heartbeat: HeartbeatSection,
    /// `[router]`
    #[serde(default)]
    pub router: RouterSection,
    /// `[engine]`
    #[serde(default)]
    pub engine: EngineSection,
    /// `[quote_link]`
    #[serde(default)]
    pub quote_link: QuoteLinkSection,
    /// `[calendar]`
    #[serde(default)]
    pub calendar: CalendarSection,
    /// `[report]`
    #[serde(default)]
    pub report: ReportSection,
    /// `[journal]`
    #[serde(default)]
    pub journal: JournalSection,
    /// `[redundant_channel]`
    #[serde(default)]
    pub redundant_channel: RedundantChannelTomlRoot,
    /// `[markets]`
    #[serde(default)]
    pub markets: MarketsSection,
    /// Directory of the configuration file; relative paths are resolved against it (empty when
    /// parsed from a string: the working directory)
    #[serde(skip)]
    pub base_dir: PathBuf,
}

/// `[order]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OrderSection {
    /// Listen address shared by K5 and K8
    pub bind: String,
    /// Source IPs allowed to connect (the hosts of account and kunlun-system); a connection from
    /// any other address is closed before a byte is read. An empty list means no restriction
    pub allowed_peers: Vec<IpAddr>,
    /// Journal root directory (subdirectories per market, files per trading day)
    pub data_dir: PathBuf,
    /// Reject one out of every N business packets with an envelope Reject (0 = disabled; the
    /// `KUNLUN_ORDER_FAULT_REJECT_EVERY_N` environment variable takes precedence)
    pub fault_reject_every_n: u64,
    /// Deadline (milliseconds) for a new connection to send its first frame
    pub first_frame_timeout_ms: u64,
}

impl Default for OrderSection {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:9999".to_string(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            data_dir: PathBuf::from("./data/order"),
            fault_reject_every_n: 0,
            first_frame_timeout_ms: 30_000,
        }
    }
}

/// `[heartbeat]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HeartbeatSection {
    /// Whether to reply Alive upon receiving Start or Alive
    pub reply_alive: bool,
    /// Order-stop time per market (`HH:MM` in the market's local time); at the time, Stop is sent
    /// to all heartbeat connections; unlisted markets receive nothing
    pub stop_times: BTreeMap<String, String>,
}

impl Default for HeartbeatSection {
    fn default() -> Self {
        Self {
            reply_alive: true,
            stop_times: BTreeMap::new(),
        }
    }
}

impl HeartbeatSection {
    /// Parse the order-stop times.
    pub fn parsed_stop_times(&self) -> Result<Vec<(Market, NaiveTime)>, String> {
        let mut out = Vec::new();
        for (k, v) in &self.stop_times {
            let market = Market::parse(k).ok_or_else(|| format!("[heartbeat.stop_times] unknown market {k:?}"))?;
            let t = kunlun_common::market::params::hhmm::parse(v)
                .map_err(|e| format!("[heartbeat.stop_times] {k}={v:?} cannot be parsed: {e}"))?;
            out.push((market, t));
        }
        Ok(out)
    }
}

/// `[router]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RouterSection {
    /// Symbol -> market (`fx`, `cna`, `cna.sse`, `cna.szse`; MICs are also accepted for exchanges)
    pub symbol_overrides: BTreeMap<String, String>,
}

/// `[engine]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EngineSection {
    /// `[engine.fx]`
    pub fx: EngineEntry,
    /// `[engine.cna]`
    pub cna: EngineEntry,
}

impl EngineSection {
    /// Engine settings for the given market.
    pub fn entry(&self, market: Market) -> &EngineEntry {
        match market {
            Market::Fx => &self.fx,
            Market::CnA => &self.cna,
        }
    }
}

/// A single engine: `enabled` plus simulation behavior settings (the same TOML table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineEntry {
    /// Whether the engine is enabled; when disabled, orders for that market are always
    /// rejected with an envelope Reject
    pub enabled: bool,
    /// Simulation behavior
    pub sim: SimConfig,
}

impl Default for EngineEntry {
    fn default() -> Self {
        Self {
            enabled: true,
            sim: SimConfig::default(),
        }
    }
}

impl<'de> Deserialize<'de> for EngineEntry {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut table = toml::Table::deserialize(d)?;
        let enabled = match table.remove("enabled") {
            None => true,
            Some(toml::Value::Boolean(b)) => b,
            Some(other) => {
                return Err(D::Error::custom(format!("enabled must be a boolean, got {other}")));
            }
        };
        let sim: SimConfig = toml::Value::Table(table).try_into().map_err(D::Error::custom)?;
        Ok(Self { enabled, sim })
    }
}

/// `[quote_link]`: K19, the A-share engine's subscription at the quote service. The subscribed
/// symbols are exactly those with orders resting for bars.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuoteLinkSection {
    /// Whether to connect to the quote service (used with `[engine.cna] fill_mode = "quote_bar"`)
    pub enabled: bool,
    /// Address of the quote service (`host:port`)
    pub addr: String,
    /// Subscriber name on the quote service's allowlist
    pub subscriber: String,
    /// Interval (milliseconds) of the reconciling `sync`
    pub resync_ms: u64,
    /// Timeout (milliseconds) of one control request; also exposes half-open connections
    pub request_timeout_ms: u64,
}

impl Default for QuoteLinkSection {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: "127.0.0.1:9130".to_string(),
            subscriber: "order-cna".to_string(),
            resync_ms: 60_000,
            request_timeout_ms: 3_000,
        }
    }
}

impl QuoteLinkSection {
    fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.addr.trim().is_empty() {
            return Err("[quote_link] addr must not be empty".to_string());
        }
        let n = self.subscriber.chars().count();
        if n == 0 || n > MAX_SUBSCRIBER_CHARS {
            return Err(format!(
                "[quote_link] subscriber={:?} must have 1 to {MAX_SUBSCRIBER_CHARS} characters",
                self.subscriber
            ));
        }
        if self.resync_ms == 0 || self.request_timeout_ms == 0 {
            return Err("[quote_link] resync_ms and request_timeout_ms must be greater than 0".to_string());
        }
        Ok(())
    }
}

/// Where the A-share engine's holidays come from (`[calendar] source`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSourceKind {
    /// `[engine.cna.quote_bar] holidays_file` alone, read once at startup
    #[default]
    File,
    /// kunlun-quote's trading calendar over K19, swapped in while running and cached; the holiday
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

/// `[calendar]`: the A-share engine's holidays (used with `[engine.cna] fill_mode = "quote_bar"`).
///
/// With `source = "quote"` K19 declares the `calendar` feature: the quote service answers with
/// its trading calendar and pushes every change, the engine's holidays are replaced at once and
/// the snapshot is kept in `cache_dir` for the next start. `source = "quote"` without
/// `[quote_link]` or without `quote_bar` is accepted: the holiday file and the cache are used.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CalendarSection {
    /// `file` or `quote`
    pub source: CalendarSourceKind,
    /// Directory of the cached calendar, relative to `[order] data_dir`
    pub cache_dir: PathBuf,
}

impl Default for CalendarSection {
    fn default() -> Self {
        Self {
            source: CalendarSourceKind::File,
            cache_dir: PathBuf::from("calendar"),
        }
    }
}

impl CalendarSection {
    fn validate(&self) -> Result<(), String> {
        if self.cache_dir.as_os_str().is_empty() {
            return Err("[calendar] cache_dir must not be empty".to_string());
        }
        Ok(())
    }
}

/// `[report]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReportSection {
    /// reply's K6a address
    pub reply_addr: String,
    /// Tag 49 for FX reports
    pub sender_comp_id_fx: String,
    /// Tag 49 for A-share reports
    pub sender_comp_id_cna: String,
    /// Tag 56
    pub target_comp_id: String,
    /// Role marker for the K6a handshake
    pub client_role: String,
    /// Deadline (milliseconds) for waiting on shutdown until all reports are sent and acked
    pub shutdown_flush_ms: u64,
}

impl Default for ReportSection {
    fn default() -> Self {
        Self {
            reply_addr: "127.0.0.1:4880".to_string(),
            sender_comp_id_fx: dialect::SENDER_COMP_ID_FX.to_string(),
            sender_comp_id_cna: dialect::SENDER_COMP_ID_CNA.to_string(),
            target_comp_id: dialect::DEFAULT_TARGET_COMP_ID.to_string(),
            client_role: "order".to_string(),
            shutdown_flush_ms: 3_000,
        }
    }
}

impl ReportSection {
    /// Tag 49 for the given market.
    pub fn sender_comp_id(&self, market: Market) -> &str {
        match market {
            Market::Fx => &self.sender_comp_id_fx,
            Market::CnA => &self.sender_comp_id_cna,
        }
    }
}

/// `[journal]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JournalSection {
    /// Group commit interval (milliseconds, 0-1000): the minimum interval between two fsyncs,
    /// and also the flush period when there are only inbound records
    pub group_commit_ms: u64,
    /// Whether to fsync; when disabled, writes go only to the OS cache (a process crash loses
    /// no data, but a power failure may lose the last segment)
    pub fsync: bool,
}

impl Default for JournalSection {
    fn default() -> Self {
        Self {
            group_commit_ms: 50,
            fsync: true,
        }
    }
}

/// `[markets]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketsSection {
    /// `[markets.fx]`; falls back to `MarketParams::fx_default()` when unset
    pub fx: Option<MarketParams>,
    /// `[markets.cna]`; falls back to `MarketParams::cna_default()` when unset
    pub cna: Option<MarketParams>,
}

impl MarketsSection {
    /// Parameters for the given market (configuration takes precedence, otherwise defaults).
    pub fn params(&self, market: Market) -> MarketParams {
        let configured = match market {
            Market::Fx => self.fx.clone(),
            Market::CnA => self.cna.clone(),
        };
        configured.unwrap_or_else(|| MarketParams::default_for(market))
    }
}

impl OrderConfig {
    /// Load the file and validate it.
    pub fn load(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let mut cfg: OrderConfig = load_toml(path.as_ref()).map_err(|e| anyhow::anyhow!("{e}"))?;
        cfg.base_dir = path.as_ref().parent().map(Path::to_path_buf).unwrap_or_default();
        cfg.validate()
            .map_err(|e| anyhow::anyhow!("invalid configuration {}: {e}", path.as_ref().display()))?;
        Ok(cfg)
    }

    /// `p` resolved against the configuration file's directory.
    pub fn resolve(&self, p: &Path) -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    /// Holiday file of the A-share engine's bar-driven matching, when one is configured.
    pub fn cna_holidays_path(&self) -> Option<PathBuf> {
        let file = &self.engine.cna.sim.quote_bar.holidays_file;
        (!file.as_os_str().is_empty()).then(|| self.resolve(file))
    }

    /// Directory of the cached trading calendar: `[calendar] cache_dir` under `[order] data_dir`.
    pub fn calendar_cache_dir(&self) -> PathBuf {
        self.order.data_dir.join(&self.calendar.cache_dir)
    }

    /// Parse from a string and validate (used by tests and tools).
    pub fn from_toml_str(text: &str) -> anyhow::Result<Self> {
        let cfg: OrderConfig = toml::from_str(text)?;
        cfg.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(cfg)
    }

    /// Validate configuration values.
    pub fn validate(&self) -> Result<(), String> {
        self.order
            .bind
            .parse::<SocketAddr>()
            .map_err(|e| format!("[order] bind={:?} is not a valid address: {e}", self.order.bind))?;
        if self.report.reply_addr.trim().is_empty() {
            return Err("[report] reply_addr must not be empty".to_string());
        }
        for (name, v) in [
            ("sender_comp_id_fx", &self.report.sender_comp_id_fx),
            ("sender_comp_id_cna", &self.report.sender_comp_id_cna),
            ("target_comp_id", &self.report.target_comp_id),
        ] {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_graphic() && b != b'=') {
                return Err(format!("[report] {name}={v:?} must be non-empty printable ASCII"));
            }
        }
        if self.report.sender_comp_id_fx == self.report.sender_comp_id_cna {
            return Err("[report] Tag 49 of the two markets must differ".to_string());
        }
        if self.journal.group_commit_ms > 1_000 {
            return Err(format!(
                "[journal] group_commit_ms={} exceeds the limit of 1000",
                self.journal.group_commit_ms
            ));
        }
        self.heartbeat.parsed_stop_times()?;
        crate::router::market::OverrideTable::from_config(&self.router.symbol_overrides)?;
        self.quote_link.validate()?;
        self.calendar.validate()?;
        if self.engine.fx.sim.quote_bar() {
            return Err("[engine.fx] fill_mode = \"quote_bar\" is available for cna only".to_string());
        }
        for market in Market::ALL {
            let entry = self.engine.entry(market);
            entry.sim.validate().map_err(|e| format!("[engine.{market}] {e}"))?;
            let params = self.markets.params(market);
            if params.market != market {
                return Err(format!("[markets.{market}] market field is {}", params.market));
            }
            params.validate().map_err(|e| format!("[markets.{market}] {e}"))?;
            params.tz().map_err(|e| format!("[markets.{market}] {e}"))?;
        }
        Ok(())
    }

    /// Default config file path: `order/order.toml` under `KUNLUN_CONFIG_DIR`
    /// (default `./configs/dev`).
    pub fn default_path() -> PathBuf {
        kunlun_common::config::service_config_path("order")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_uses_defaults() {
        let cfg = OrderConfig::from_toml_str("").unwrap();
        assert_eq!(cfg.order.bind, "0.0.0.0:9999");
        assert_eq!(
            cfg.order.allowed_peers,
            [IpAddr::from([127, 0, 0, 1])],
            "only this host unless configured"
        );
        assert!(cfg.engine.fx.enabled && cfg.engine.cna.enabled);
        assert!(!cfg.engine.cna.sim.quote_bar(), "instant is the program default");
        assert!(!cfg.quote_link.enabled);
        assert_eq!(cfg.cna_holidays_path(), None);
        assert_eq!(
            cfg.calendar,
            CalendarSection {
                source: CalendarSourceKind::File,
                cache_dir: PathBuf::from("calendar")
            }
        );
        assert_eq!(cfg.calendar_cache_dir(), PathBuf::from("./data/order").join("calendar"));
        assert_eq!(cfg.report.target_comp_id, "KUNLUN-ORD");
        assert_eq!(cfg.journal.group_commit_ms, 50);
        assert_eq!(cfg.markets.params(Market::CnA).buy_lot_size, 100);
    }

    #[test]
    fn engine_entry_splits_enabled_from_sim() {
        let cfg = OrderConfig::from_toml_str(
            r#"
[engine.fx]
enabled = false
fill_delay_ms = 5
[engine.fx.chaos]
enabled = true
seed = 3
[engine.cna]
partial_fill_pct = 50
"#,
        )
        .unwrap();
        assert!(!cfg.engine.fx.enabled);
        assert_eq!(cfg.engine.fx.sim.fill_delay_ms, 5);
        assert!(cfg.engine.fx.sim.chaos.enabled);
        assert!(cfg.engine.cna.enabled);
        assert_eq!(cfg.engine.cna.sim.partial_fill_pct, 50);
    }

    #[test]
    fn invalid_values_are_rejected() {
        assert!(OrderConfig::from_toml_str("[order]\nbind = \"nope\"").is_err());
        assert!(OrderConfig::from_toml_str("[engine.fx]\nenabled = 1").is_err());
        assert!(OrderConfig::from_toml_str("[engine.fx]\nunknown = 1").is_err());
        assert!(OrderConfig::from_toml_str("[heartbeat.stop_times]\nfx = \"25:00\"").is_err());
        assert!(OrderConfig::from_toml_str("[router.symbol_overrides]\nXAUUSD = \"bond\"").is_err());
        assert!(OrderConfig::from_toml_str("[journal]\ngroup_commit_ms = 5000").is_err());
        assert!(OrderConfig::from_toml_str("[report]\nsender_comp_id_cna = \"KUNLUN-FX\"").is_err());
        assert!(OrderConfig::from_toml_str("[engine.fx]\nfill_mode = \"quote_bar\"").is_err());
        assert!(OrderConfig::from_toml_str("[engine.cna.quote_bar]\nmax_participation_pct = 0").is_err());
        assert!(OrderConfig::from_toml_str("[quote_link]\nenabled = true\nsubscriber = \"\"").is_err());
        assert!(OrderConfig::from_toml_str("[quote_link]\nenabled = true\nresync_ms = 0").is_err());
        assert!(OrderConfig::from_toml_str("[quote_link]\nlease_ms = 1").is_err());
        assert!(OrderConfig::from_toml_str("[calendar]\nsource = \"database\"").is_err());
        assert!(OrderConfig::from_toml_str("[calendar]\ncache_dir = \"\"").is_err());
        assert!(OrderConfig::from_toml_str("[calendar]\nquote_addr = \"127.0.0.1:9130\"").is_err());
    }

    #[test]
    fn calendar_section() {
        let cfg = OrderConfig::from_toml_str(
            "[order]\ndata_dir = \"/var/lib/kunlun/order\"\n[calendar]\nsource = \"quote\"\n",
        )
        .unwrap();
        assert_eq!(cfg.calendar.source, CalendarSourceKind::Quote);
        assert_eq!(
            cfg.calendar_cache_dir(),
            PathBuf::from("/var/lib/kunlun/order").join("calendar")
        );
        // `source = "quote"` without [quote_link] or quote_bar is accepted.
        assert!(!cfg.quote_link.enabled && !cfg.engine.cna.sim.quote_bar());
        let cfg = OrderConfig::from_toml_str("[calendar]\nsource = \"file\"\ncache_dir = \"cal/cna\"\n").unwrap();
        assert_eq!(cfg.calendar.source.as_str(), "file");
        assert_eq!(cfg.calendar_cache_dir(), PathBuf::from("./data/order").join("cal/cna"));
        assert_eq!(CalendarSourceKind::Quote.as_str(), "quote");
    }

    #[test]
    fn quote_bar_and_quote_link_sections() {
        let mut cfg = OrderConfig::from_toml_str(
            r#"
[engine.cna]
fill_mode = "quote_bar"
[engine.cna.quote_bar]
rule = "conservative"
holidays_file = "../quote/cna_holidays.txt"
[quote_link]
enabled = true
addr = "127.0.0.1:19130"
"#,
        )
        .unwrap();
        assert!(cfg.engine.cna.sim.quote_bar());
        assert_eq!(
            cfg.engine.cna.sim.quote_bar.rule,
            kunlun_sim_core::bar_match::Rule::Conservative
        );
        assert_eq!(
            cfg.quote_link,
            QuoteLinkSection {
                enabled: true,
                addr: "127.0.0.1:19130".into(),
                subscriber: "order-cna".into(),
                resync_ms: 60_000,
                request_timeout_ms: 3_000
            }
        );
        cfg.base_dir = PathBuf::from("/etc/kunlun/order");
        assert_eq!(
            cfg.cna_holidays_path(),
            Some(PathBuf::from("/etc/kunlun/order").join("../quote/cna_holidays.txt"))
        );
    }

    #[test]
    fn dev_config_file_is_valid() {
        let raw = include_str!("../../../configs/dev/order/order.toml");
        // Expanded without any variables: the proxy host falls back to loopback.
        let text = kunlun_common::config::expand_env_with(raw, "order.toml", |_| None).unwrap();
        let cfg = OrderConfig::from_toml_str(&text).unwrap();
        assert_eq!(cfg.order.bind, "0.0.0.0:9999");
        assert_eq!(cfg.report.reply_addr, "127.0.0.1:4880");
        assert_eq!(
            cfg.order.allowed_peers,
            [IpAddr::from([127, 0, 0, 1]), IpAddr::from([127, 0, 0, 1])]
        );
        let vars = |name: &str| (name == "KUNLUN_PROXY_HOST").then(|| "192.0.2.20".to_string());
        let text = kunlun_common::config::expand_env_with(raw, "order.toml", vars).unwrap();
        let proxy = OrderConfig::from_toml_str(&text).unwrap();
        assert_eq!(proxy.report.reply_addr, "192.0.2.20:4880");
        assert_eq!(
            proxy.order.allowed_peers,
            [IpAddr::from([127, 0, 0, 1]), IpAddr::from([192, 0, 2, 20])],
            "account and kunlun-system on the proxy host"
        );
        let k6a = cfg.redundant_channel.resolve(LABEL_REPLY_INTAKE);
        assert_eq!(k6a.slot_count, 2);
        assert!(matches!(
            k6a.ack_model,
            kunlun_common::redundant_channel::AckModel::Cumulative
        ));
        assert_eq!(cfg.markets.params(Market::Fx).timezone, "America/New_York");
        assert_eq!(cfg.markets.params(Market::CnA).timezone, "Asia/Shanghai");
        // The template fills A-shares at once (its quote service serves recorded bars of past
        // days); the bar-driven settings stay ready for fill_mode = "quote_bar", with the local
        // quote service.
        assert!(!cfg.engine.cna.sim.quote_bar() && !cfg.engine.fx.sim.quote_bar());
        assert_eq!(
            cfg.engine.cna.sim.quote_bar,
            kunlun_sim_core::QuoteBarConfig {
                holidays_file: PathBuf::from("../quote/cna_holidays.txt"),
                ..kunlun_sim_core::QuoteBarConfig::default()
            }
        );
        assert!(cfg.quote_link.enabled);
        assert_eq!(
            (cfg.quote_link.addr.as_str(), cfg.quote_link.subscriber.as_str()),
            ("127.0.0.1:9130", "order-cna")
        );
        let k19 = cfg.redundant_channel.resolve(LABEL_ORDER_QUOTE);
        assert_eq!(k19.slot_count, 1);
        assert!(matches!(
            k19.ack_model,
            kunlun_common::redundant_channel::AckModel::Cumulative
        ));
        // The holidays follow kunlun-quote's calendar, cached under the data directory.
        assert_eq!(
            cfg.calendar,
            CalendarSection {
                source: CalendarSourceKind::Quote,
                cache_dir: PathBuf::from("calendar")
            }
        );
        assert_eq!(cfg.calendar_cache_dir(), PathBuf::from("./data/order/calendar"));
        let mut loaded = cfg.clone();
        loaded.base_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/order");
        assert!(
            loaded.cna_holidays_path().unwrap().exists(),
            "the holiday file shared with quote"
        );
    }

    #[test]
    fn compose_config_file_matches_dev() {
        let raw = include_str!("../../../deploy/compose/order/order.toml");
        let compose =
            OrderConfig::from_toml_str(&kunlun_common::config::expand_env_with(raw, "order.toml", |_| None).unwrap())
                .unwrap();
        let raw = include_str!("../../../configs/dev/order/order.toml");
        let dev =
            OrderConfig::from_toml_str(&kunlun_common::config::expand_env_with(raw, "order.toml", |_| None).unwrap())
                .unwrap();
        // In the container deploy/compose/ is configs/compose/, so the dev file is two levels up.
        // The compose cluster matches A-shares on bars; the development template fills at once.
        let mut cna = compose.engine.cna.clone();
        assert_eq!(
            cna.sim.quote_bar.holidays_file,
            PathBuf::from("../../dev/quote/cna_holidays.txt")
        );
        assert!(cna.sim.quote_bar() && !dev.engine.cna.sim.quote_bar());
        cna.sim.quote_bar.holidays_file = dev.engine.cna.sim.quote_bar.holidays_file.clone();
        cna.sim.fill_mode = dev.engine.cna.sim.fill_mode;
        assert_eq!(cna, dev.engine.cna);
        assert_eq!(compose.quote_link, dev.quote_link);
        assert_eq!(compose.calendar, dev.calendar);
        let k19 = compose.redundant_channel.resolve(LABEL_ORDER_QUOTE);
        assert!(matches!(
            k19.ack_model,
            kunlun_common::redundant_channel::AckModel::Cumulative
        ));
        // Host B (account, kunlun-system) reaches order on host C over the back network.
        assert_eq!(
            compose.order.allowed_peers,
            [IpAddr::from([127, 0, 0, 1]), IpAddr::from([203, 0, 113, 20])]
        );
    }

    #[test]
    fn allowed_peers_parse_and_reject_bad_addresses() {
        let cfg = OrderConfig::from_toml_str("[order]\nallowed_peers = [\"127.0.0.1\", \"::1\", \"198.51.100.4\"]\n")
            .unwrap();
        assert_eq!(cfg.order.allowed_peers.len(), 3);
        assert!(OrderConfig::from_toml_str("[order]\nallowed_peers = []\n")
            .unwrap()
            .order
            .allowed_peers
            .is_empty());
        assert!(OrderConfig::from_toml_str("[order]\nallowed_peers = [\"account-host\"]\n").is_err());
    }
}
