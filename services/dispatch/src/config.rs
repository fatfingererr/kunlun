//! `dispatch.toml` configuration.
//!
//! ```toml
//! [relay]          # Internet clients relayed in from gateway (K2)
//! bind = "0.0.0.0:8080"
//! allowed_peers = ["127.0.0.1"]
//!
//! [dma]            # directly connected DMA clients (K3); off unless enabled
//! enabled = false
//! bind = "0.0.0.0:8081"
//! [dma.tls]
//! enabled = false
//!
//! [login_backoff]  # password logins of an account answered late after repeated failures
//! enabled = true
//! free_failures = 3
//!
//! [reply_ingress]  # reply -> dispatch reply ingress (K6b)
//! bind = "127.0.0.1:9102"
//! dma_priority = false
//!
//! [http]
//! bind = "127.0.0.1:7700"
//!
//! [account_link]   # dispatch -> account (K4)
//! addr = "127.0.0.1:9101"
//! slot_count = 1
//!
//! [announcements]  # system announcements from kunlun-system on the [directory] connection (K25)
//! enabled = false
//! resubscribe_refused_ms = 300000
//!
//! [position_link]  # dispatch -> position (K15): client queries of kinds 5–9 and target changes
//! enabled = false
//! addr = "127.0.0.1:9120"
//! request_timeout_ms = 6000
//! max_in_flight = 256
//!
//! [limits]
//! [rate_limit]
//! [customer]
//!
//! [data_log]       # audit records (login, failed login, session close) to kunlun-data (K11)
//! enabled = false
//! addr = "127.0.0.1:9110"
//!
//! [logging]
//! [shutdown]
//!
//! [redundant_channel.overrides.data_log]
//! ack_model = "cumulative"
//! slot_count = 1
//!
//! [redundant_channel.overrides.position_query]
//! ack_model = "cumulative"
//! slot_count = 1
//! ```
//!
//! With `[dma] enabled = false` (the default) dispatch does not listen for DMA clients at all.
//! With `[data_log] enabled = false` dispatch records no audit events and opens no connection to
//! kunlun-data. With `[position_link] enabled = false` dispatch opens no connection to
//! kunlun-position and answers client position queries (kinds 5–9) and target changes with
//! status 4004; every other query and every order is handled exactly the same either way.
//!
//! Every section has defaults, so an empty file is enough to start; unknown fields are always
//! rejected to keep misspelled keys from being silently ignored.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::data_log::DataLogConfig;
use kunlun_common::logging::LoggingConfig;
use kunlun_common::redundant_channel::{AckModel, RedundantConfig};
use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;
use kunlun_common::uds_mux_protocol::SHARD_ID_NONE;
use serde::Deserialize;

/// The whole `dispatch.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DispatchConfig {
    /// gateway relay listener
    pub relay: RelayConfig,
    /// DMA listener
    pub dma: DmaConfig,
    /// account-level backoff of password logins
    pub login_backoff: LoginBackoffConfig,
    /// reply ingress
    pub reply_ingress: ReplyIngressConfig,
    /// admin HTTP
    pub http: HttpConfig,
    /// account link
    pub account_link: AccountLinkConfig,
    /// position link (client position queries and target changes)
    pub position_link: PositionLinkConfig,
    /// session and connection limits
    pub limits: LimitsConfig,
    /// per-account order entry rate
    pub rate_limit: RateLimitConfig,
    /// customer data
    pub customer: CustomerConfig,
    /// the `auth` view of kunlun-system's directory (K25)
    pub directory: DirectoryConfig,
    /// system announcements of kunlun-system (K25, the directory's connection)
    pub announcements: AnnouncementsConfig,
    /// audit reporting to kunlun-data
    pub data_log: DataLogConfig,
    /// logging
    pub logging: LoggingConfig,
    /// shutdown process
    pub shutdown: ShutdownConfig,
    /// reliable channel parameters (the `data_log` and `position_query` channels; the account link has its own section)
    pub redundant_channel: RedundantChannelTomlRoot,
}

/// `[relay]`: only accepts connections from gateway.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayConfig {
    /// listen address
    pub bind: String,
    /// gateway IPs allowed to connect; an empty list rejects everything
    pub allowed_peers: Vec<IpAddr>,
    /// max concurrent connections
    pub max_connections: u64,
    /// time limit from accept to login completion (milliseconds)
    pub handshake_timeout_ms: u64,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".into(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            max_connections: 1024,
            handshake_timeout_ms: 10_000,
        }
    }
}

/// `[dma]`: directly connected DMA clients; off by default.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DmaConfig {
    /// whether the DMA listener runs; disabled, nothing listens on `bind`
    pub enabled: bool,
    /// listen address
    pub bind: String,
    /// max concurrent connections
    pub max_connections: u64,
    /// max concurrent connections per source IP (0 = unlimited)
    pub per_ip_max_concurrent: u32,
    /// max new connections per second per source IP (0 = unlimited)
    pub per_ip_new_per_sec: u32,
    /// time limit from accept to login completion (milliseconds, including TLS handshake)
    pub handshake_timeout_ms: u64,
    /// ban the source IP after this many login or protocol failures within the window
    pub ban_after_failures: u32,
    /// ban duration in seconds
    pub ban_secs: u32,
    /// failure counting window (seconds)
    pub failure_window_secs: u32,
    /// TLS (optional)
    pub tls: DmaTlsConfig,
}

impl Default for DmaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "0.0.0.0:8081".into(),
            max_connections: 1024,
            per_ip_max_concurrent: 32,
            per_ip_new_per_sec: 20,
            handshake_timeout_ms: 10_000,
            ban_after_failures: 10,
            ban_secs: 300,
            failure_window_secs: 60,
            tls: DmaTlsConfig::default(),
        }
    }
}

/// `[login_backoff]`: after `free_failures` consecutive failed password logins of one account
/// (from any source), each further password login of the account waits before its password is
/// checked, `initial_delay_ms` doubled per further failure up to `max_delay_ms`; the right
/// password still logs in after the wait, and a success clears the count (see
/// [`crate::login_backoff`]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoginBackoffConfig {
    /// whether failed password logins slow down the next logins of the account
    pub enabled: bool,
    /// consecutive failed password logins of one account answered without a wait
    pub free_failures: u32,
    /// wait of the first login after them (milliseconds)
    pub initial_delay_ms: u64,
    /// longest wait (milliseconds); keep it well under the clients' login timeout (10 s by default)
    pub max_delay_ms: u64,
    /// a failure count without a new failure for this long starts again (milliseconds)
    pub reset_after_ms: u64,
}

impl Default for LoginBackoffConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            free_failures: 3,
            initial_delay_ms: 500,
            max_delay_ms: 5_000,
            reset_after_ms: 900_000,
        }
    }
}

/// `[dma.tls]`: TLS for the DMA ingress; disabled by default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DmaTlsConfig {
    /// whether enabled
    pub enabled: bool,
    /// certificate chain PEM path
    pub cert_path: String,
    /// private key PEM path
    pub key_path: String,
}

/// `[reply_ingress]`: reply -> dispatch Ver=11 reply ingress.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplyIngressConfig {
    /// listen address (binding to loopback only is recommended)
    pub bind: String,
    /// `true`: when the account has a DMA session, push only to DMA; `false`: push to all sessions of the account
    pub dma_priority: bool,
    /// number of parallel lanes; the same account always lands on the same lane (FIFO), different accounts run in parallel
    pub lanes: usize,
    /// queue length per lane
    pub lane_queue: usize,
    /// cumulative ack batch size
    pub ack_batch_size: u32,
    /// cumulative ack batch interval (milliseconds)
    pub ack_batch_interval_ms: u64,
    /// allowed source IPs; an empty list skips the check (the listen address is already restricted to loopback)
    pub allowed_peers: Vec<IpAddr>,
    /// upper bound of the retry interval (milliseconds) when forwarding to account fails
    pub forward_retry_max_ms: u64,
}

impl Default for ReplyIngressConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9102".into(),
            dma_priority: false,
            lanes: 8,
            lane_queue: 1024,
            ack_batch_size: 16,
            ack_batch_interval_ms: 5,
            allowed_peers: Vec::new(),
            forward_retry_max_ms: 2_000,
        }
    }
}

/// `[http]`: admin interface.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpConfig {
    /// whether enabled
    pub enabled: bool,
    /// listen address (loopback only)
    pub bind: String,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: "127.0.0.1:7700".into(),
        }
    }
}

/// `[account_link]`: dispatch -> account RedundantChannel (label `account_link`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccountLinkConfig {
    /// account's K4 address
    pub addr: String,
    /// slot count (1 active + N-1 standby; use 1 for same-host deployment)
    pub slot_count: usize,
    /// TCP connect timeout (milliseconds)
    pub connect_timeout_ms: u64,
    /// max time a single upstream message waits for outbox space (milliseconds); on timeout account is treated as temporarily unavailable
    pub send_timeout_ms: u64,
    /// resend Hello if no HelloAck arrives within this long (milliseconds)
    pub hello_retry_ms: u64,
    /// heartbeat interval (milliseconds)
    pub heartbeat_interval_ms: u64,
    /// heartbeat timeout (milliseconds)
    pub heartbeat_timeout_ms: u64,
    /// consecutive heartbeat timeouts before the link is considered down
    pub heartbeat_miss_threshold: u32,
    /// initial reconnect backoff (milliseconds)
    pub reconnect_backoff_initial_ms: u64,
    /// max reconnect backoff (milliseconds)
    pub reconnect_backoff_max_ms: u64,
    /// outbox byte limit
    pub outbox_high_water_bytes: usize,
}

impl Default for AccountLinkConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:9101".into(),
            slot_count: 1,
            connect_timeout_ms: 2_000,
            send_timeout_ms: 1_000,
            hello_retry_ms: 2_000,
            heartbeat_interval_ms: 500,
            heartbeat_timeout_ms: 1_500,
            heartbeat_miss_threshold: 3,
            reconnect_backoff_initial_ms: 100,
            reconnect_backoff_max_ms: 2_000,
            outbox_high_water_bytes: 64 * 1024 * 1024,
        }
    }
}

/// `[position_link]`: dispatch -> position RedundantChannel (label `position_query`, K15) for
/// client queries of kinds 5–9 and target changes; channel parameters come from
/// `[redundant_channel.overrides.position_query]` (one slot unless configured, always
/// cumulative acknowledgments).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PositionLinkConfig {
    /// whether position queries and target changes go to kunlun-position; disabled, they are answered with status 4004
    pub enabled: bool,
    /// kunlun-position's listener (shared with K14)
    pub addr: String,
    /// longest wait for an answer (milliseconds); afterwards the client gets status 6003
    pub request_timeout_ms: u64,
    /// position queries and target changes waiting for an answer at once; beyond it the client gets status 6001
    pub max_in_flight: usize,
}

impl Default for PositionLinkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: "127.0.0.1:9120".into(),
            request_timeout_ms: 6_000,
            max_in_flight: 256,
        }
    }
}

/// Label of the `position_query` channel.
pub const LABEL_POSITION_QUERY: &str = crate::position_link::CHANNEL_LABEL;

/// `[limits]`: session downstream queue and idle settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    /// downstream bounded channel capacity per session
    pub session_queue_capacity: usize,
    /// max wait time (milliseconds) after the downstream channel fills up; if still full, disconnect as a slow consumer
    pub slow_consumer_grace_ms: u64,
    /// disconnect if no upstream frame arrives within this long after login (milliseconds; 0 = no check)
    pub idle_timeout_ms: u64,
    /// disconnect a session after this many consecutive protocol errors
    pub max_protocol_errors: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            session_queue_capacity: 4096,
            slow_consumer_grace_ms: 1_500,
            idle_timeout_ms: 0,
            max_protocol_errors: 32,
        }
    }
}

/// `[rate_limit]`: per-account token bucket (new/cancel/replace orders count; queries and heartbeats do not).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateLimitConfig {
    /// whether enabled
    pub enabled: bool,
    /// default messages per second; for DMA accounts, the customer data setting takes precedence when present (0 = unlimited)
    pub default_per_sec: u32,
    /// bucket capacity; 0 means equal to the per-second rate
    pub burst: u32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_per_sec: 50,
            burst: 0,
        }
    }
}

/// `[customer]`: customer data source.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomerConfig {
    /// `clients.toml` path; when unset, uses `clients.toml` under the config directory
    pub clients_path: Option<PathBuf>,
}

/// `[directory]`: the `auth` view of kunlun-system's daily directory (K25). Enabled, dispatch
/// subscribes at kunlun-system, swaps every applied publication in while running, closes the
/// sessions of accounts that are no longer active, and keeps the newest publication in
/// `last_applied` for a restart without kunlun-system; `clients.toml` is used only until the
/// first publication arrives. Disabled, `clients.toml` is read once at start.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DirectoryConfig {
    /// Whether the directory is used.
    pub enabled: bool,
    /// kunlun-system's listener.
    pub system_addr: String,
    /// The last applied publication.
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
            last_applied: PathBuf::from("./data/dispatch/directory-auth.json"),
            request_timeout_ms: 3_000,
            retry_interval_ms: 1_000,
        }
    }
}

/// `[announcements]`: the system announcements of kunlun-system on the connection of `[directory]`
/// (which must be enabled). Enabled, dispatch subscribes at kunlun-system, sends every announcement
/// to every client session (`Notification` kind 8) and again to each session that logs in while it
/// lasts. Disabled, nothing is subscribed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnnouncementsConfig {
    /// Whether announcements are subscribed.
    pub enabled: bool,
    /// Wait after kunlun-system refused the subscription (announcements off, or a kunlun-system
    /// without them) before asking again; a reconnect asks at once (milliseconds).
    pub resubscribe_refused_ms: u64,
}

impl Default for AnnouncementsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            resubscribe_refused_ms: 300_000,
        }
    }
}

impl CustomerConfig {
    /// The `clients.toml` path actually in use.
    pub fn resolved_clients_path(&self) -> PathBuf {
        self.clients_path
            .clone()
            .unwrap_or_else(|| kunlun_common::config::shared_path("clients.toml"))
    }
}

impl DispatchConfig {
    /// Load from a file; `${...}` references are expanded from the environment and `.env`.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = kunlun_common::config::read_config_file(path)?;
        Self::from_toml_str(&text).map_err(|e| anyhow::anyhow!("failed to parse config file {}: {e}", path.display()))
    }

    /// Load from a TOML string and validate.
    pub fn from_toml_str(text: &str) -> anyhow::Result<Self> {
        let cfg: Self = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Check that config values are within sane ranges.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.account_link.slot_count >= 1,
            "[account_link] slot_count must be at least 1"
        );
        anyhow::ensure!(
            self.reply_ingress.lanes >= 1,
            "[reply_ingress] lanes must be at least 1"
        );
        anyhow::ensure!(
            self.reply_ingress.lane_queue >= 1,
            "[reply_ingress] lane_queue must be at least 1"
        );
        anyhow::ensure!(
            self.limits.session_queue_capacity >= 1,
            "[limits] session_queue_capacity must be at least 1"
        );
        if self.login_backoff.enabled {
            let b = &self.login_backoff;
            anyhow::ensure!(
                b.initial_delay_ms >= 1,
                "[login_backoff] initial_delay_ms must be at least 1"
            );
            anyhow::ensure!(
                b.max_delay_ms >= b.initial_delay_ms,
                "[login_backoff] max_delay_ms must be at least initial_delay_ms"
            );
            anyhow::ensure!(
                b.max_delay_ms <= 60_000,
                "[login_backoff] max_delay_ms must be at most 60000"
            );
            anyhow::ensure!(
                b.reset_after_ms >= 1,
                "[login_backoff] reset_after_ms must be at least 1"
            );
        }
        if self.dma.tls.enabled {
            anyhow::ensure!(
                !self.dma.tls.cert_path.is_empty() && !self.dma.tls.key_path.is_empty(),
                "[dma.tls] cert_path and key_path must be set when enabled"
            );
        }
        self.data_log.validate().map_err(anyhow::Error::msg)?;
        if self.directory.enabled {
            anyhow::ensure!(
                !self.directory.system_addr.trim().is_empty(),
                "[directory] system_addr must be set when enabled"
            );
            anyhow::ensure!(
                !self.directory.last_applied.as_os_str().is_empty(),
                "[directory] last_applied must be set when enabled"
            );
            anyhow::ensure!(
                self.directory.request_timeout_ms >= 1,
                "[directory] request_timeout_ms must be at least 1"
            );
        }
        if self.announcements.enabled {
            anyhow::ensure!(
                self.directory.enabled,
                "[announcements] enabled needs [directory] enabled (it uses that connection to kunlun-system)"
            );
            anyhow::ensure!(
                self.announcements.resubscribe_refused_ms >= 1_000,
                "[announcements] resubscribe_refused_ms must be at least 1000"
            );
        }
        if self.position_link.enabled {
            anyhow::ensure!(
                !self.position_link.addr.trim().is_empty(),
                "[position_link] addr must be set when enabled"
            );
            anyhow::ensure!(
                self.position_link.request_timeout_ms >= 1,
                "[position_link] request_timeout_ms must be at least 1"
            );
            anyhow::ensure!(
                self.position_link.max_in_flight >= 1,
                "[position_link] max_in_flight must be at least 1"
            );
        }
        Ok(())
    }

    /// Settings of the K15 channel: `[redundant_channel.overrides.position_query]` over the
    /// defaults, one slot unless configured, always cumulative acknowledgments (kunlun-position
    /// answers every query with `commit_with_reply`).
    pub fn position_link_channel(&self) -> RedundantConfig {
        let mut root = self.redundant_channel.clone();
        let entry = root.overrides.entry(LABEL_POSITION_QUERY.to_string()).or_default();
        if entry.slot_count.is_none() {
            entry.slot_count = Some(1);
        }
        let mut resolved = root.resolve(LABEL_POSITION_QUERY);
        resolved.ack_model = AckModel::Cumulative;
        resolved.to_runtime(crate::account_link::CLIENT_ROLE, SHARD_ID_NONE)
    }

    /// Relay handshake time limit.
    pub fn relay_handshake_timeout(&self) -> Duration {
        Duration::from_millis(self.relay.handshake_timeout_ms.max(1))
    }

    /// DMA handshake time limit.
    pub fn dma_handshake_timeout(&self) -> Duration {
        Duration::from_millis(self.dma.handshake_timeout_ms.max(1))
    }
}

/// Resolve the config file path: command line > `KUNLUN_CONFIG_DIR/dispatch/dispatch.toml` > `configs/dev/dispatch/dispatch.toml`.
pub fn resolve_config_path(cli: Option<PathBuf>) -> PathBuf {
    if let Some(p) = cli {
        return p;
    }
    kunlun_common::config::service_config_path("dispatch")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_uses_defaults() {
        let cfg = DispatchConfig::from_toml_str("").unwrap();
        assert_eq!(cfg.relay.bind, "0.0.0.0:8080");
        assert_eq!(cfg.dma.bind, "0.0.0.0:8081");
        assert!(!cfg.dma.enabled, "no DMA listener unless enabled");
        assert_eq!(cfg.login_backoff, LoginBackoffConfig::default());
        assert!(cfg.login_backoff.enabled);
        assert_eq!(cfg.reply_ingress.bind, "127.0.0.1:9102");
        assert!(!cfg.reply_ingress.dma_priority);
        assert_eq!(cfg.http.bind, "127.0.0.1:7700");
        assert_eq!(cfg.account_link.addr, "127.0.0.1:9101");
        assert_eq!(cfg.account_link.slot_count, 1);
        assert_eq!(cfg.limits.session_queue_capacity, 4096);
        assert_eq!(cfg.position_link, PositionLinkConfig::default());
        assert!(!cfg.position_link.enabled);
        let ch = cfg.position_link_channel();
        assert_eq!(
            (ch.channel_label.as_str(), ch.slot_count, ch.client_role.as_str()),
            ("position_query", 1, "dispatch")
        );
        assert!(matches!(ch.ack_model, AckModel::Cumulative));
    }

    #[test]
    fn position_link_is_validated_when_enabled() {
        let cfg = DispatchConfig::from_toml_str(
            "[position_link]\nenabled = true\naddr = \"127.0.0.1:9999\"\nrequest_timeout_ms = 500\n[redundant_channel.overrides.position_query]\nslot_count = 2\nack_model = \"resend\"\n"
        ).unwrap();
        assert_eq!(
            (
                cfg.position_link.addr.as_str(),
                cfg.position_link.request_timeout_ms,
                cfg.position_link.max_in_flight
            ),
            ("127.0.0.1:9999", 500, 256)
        );
        let ch = cfg.position_link_channel();
        assert_eq!(ch.slot_count, 2);
        assert!(matches!(ch.ack_model, AckModel::Cumulative), "always cumulative");
        for bad in ["addr = \"\"", "request_timeout_ms = 0", "max_in_flight = 0"] {
            let text = format!("[position_link]\nenabled = true\n{bad}\n");
            assert!(
                DispatchConfig::from_toml_str(&text)
                    .unwrap_err()
                    .to_string()
                    .contains("[position_link]"),
                "{bad}"
            );
            // Disabled, the values are not used.
            assert!(
                DispatchConfig::from_toml_str(&format!("[position_link]\n{bad}\n")).is_ok(),
                "{bad}"
            );
        }
        assert!(DispatchConfig::from_toml_str("[position_link]\nadress = \"x\"\n").is_err());
    }

    const DEV_CONFIG: &str = include_str!("../../../configs/dev/dispatch/dispatch.toml");

    #[test]
    fn dev_config_file_parses() {
        // Expanded without any variables: the gateway host falls back to loopback, and the
        // repeated loopback entry is accepted.
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "dispatch.toml", |_| None).unwrap();
        let cfg = DispatchConfig::from_toml_str(&text).unwrap();
        assert_eq!(cfg.relay.bind, "0.0.0.0:8080");
        assert_eq!(
            cfg.relay.allowed_peers,
            [IpAddr::from([127, 0, 0, 1]), IpAddr::from([127, 0, 0, 1])]
        );
        assert_eq!(cfg.dma.bind, "0.0.0.0:8081");
        assert!(!cfg.dma.enabled, "the template keeps DMA off");
        assert_eq!(cfg.login_backoff, LoginBackoffConfig::default());
        assert_eq!(cfg.reply_ingress.bind, "127.0.0.1:9102");
        assert_eq!(cfg.account_link.addr, "127.0.0.1:9101");
        assert!(cfg.customer.clients_path.is_none());
        assert!(cfg.data_log.enabled);
        assert_eq!(cfg.data_log.addr, "127.0.0.1:9110");
        assert!(cfg.position_link.enabled);
        assert_eq!(cfg.position_link.addr, "127.0.0.1:9120");
        assert!(
            cfg.directory.enabled && cfg.announcements.enabled,
            "the dev cluster takes announcements"
        );
        assert_eq!(cfg.announcements.resubscribe_refused_ms, 300_000);
        assert_eq!(cfg.position_link_channel().slot_count, 1);
        let channel = kunlun_common::data_log::channel_config(&cfg.redundant_channel);
        assert_eq!(channel.slot_count, 1);
        assert!(matches!(
            channel.ack_model,
            kunlun_common::redundant_channel::AckModel::Cumulative
        ));
    }

    #[test]
    fn compose_config_file_parses_with_data_log_on() {
        let text = include_str!("../../../deploy/compose/dispatch/dispatch.toml");
        let cfg = DispatchConfig::from_toml_str(
            &kunlun_common::config::expand_env_with(text, "dispatch.toml", |_| None).unwrap(),
        )
        .unwrap();
        assert_eq!(cfg.relay.allowed_peers, [IpAddr::from([192, 0, 2, 10])]);
        assert!(cfg.data_log.enabled);
        let dev = DispatchConfig::from_toml_str(
            &kunlun_common::config::expand_env_with(DEV_CONFIG, "dispatch.toml", |_| None).unwrap(),
        )
        .unwrap();
        assert_eq!(cfg.data_log, dev.data_log);
        assert_eq!(cfg.position_link, dev.position_link);
        assert_eq!(cfg.announcements, dev.announcements);
        assert_eq!(
            (cfg.dma.enabled, &cfg.login_backoff),
            (dev.dma.enabled, &dev.login_backoff)
        );
        assert!(!cfg.dma.enabled);
        assert_eq!(
            kunlun_common::data_log::channel_config(&cfg.redundant_channel).slot_count,
            1
        );
    }

    #[test]
    fn data_log_is_off_by_default_and_validated() {
        let cfg = DispatchConfig::from_toml_str("").unwrap();
        assert!(!cfg.data_log.enabled);
        let cfg = DispatchConfig::from_toml_str(
            "[data_log]\nenabled = true\n[redundant_channel.overrides.data_log]\nslot_count = 2\n",
        )
        .unwrap();
        assert!(cfg.data_log.enabled);
        assert_eq!(
            kunlun_common::data_log::channel_config(&cfg.redundant_channel).slot_count,
            2
        );
        let err = DispatchConfig::from_toml_str("[data_log]\nmax_send_bytes = 1\n").unwrap_err();
        assert!(err.to_string().contains("[data_log] max_send_bytes"), "{err}");
        assert!(DispatchConfig::from_toml_str("[data_log]\nadress = \"x\"\n").is_err());
    }

    #[test]
    fn dev_config_file_takes_gateway_host_from_env() {
        let vars = |name: &str| (name == "KUNLUN_GATEWAY_HOST").then(|| "192.0.2.10".to_string());
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "dispatch.toml", vars).unwrap();
        let cfg = DispatchConfig::from_toml_str(&text).unwrap();
        assert_eq!(
            cfg.relay.allowed_peers,
            [IpAddr::from([127, 0, 0, 1]), IpAddr::from([192, 0, 2, 10])]
        );
    }

    #[test]
    fn announcements_are_off_by_default_and_need_the_directory() {
        let cfg = DispatchConfig::from_toml_str("").unwrap();
        assert_eq!(
            cfg.announcements,
            AnnouncementsConfig {
                enabled: false,
                resubscribe_refused_ms: 300_000
            }
        );
        let err = DispatchConfig::from_toml_str("[announcements]\nenabled = true\n").unwrap_err();
        assert!(err.to_string().contains("[directory]"), "{err}");
        let on = "[directory]\nenabled = true\n[announcements]\nenabled = true\n";
        assert!(DispatchConfig::from_toml_str(on).unwrap().announcements.enabled);
        assert!(DispatchConfig::from_toml_str(&format!("{on}resubscribe_refused_ms = 10\n")).is_err());
        assert!(DispatchConfig::from_toml_str("[announcements]\nresubscribe = 1\n").is_err());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(DispatchConfig::from_toml_str("[relay]\nbindd = \"x\"\n").is_err());
        assert!(DispatchConfig::from_toml_str("[nope]\n").is_err());
    }

    #[test]
    fn login_backoff_is_validated_when_enabled() {
        let cfg = DispatchConfig::from_toml_str(
            "[login_backoff]
free_failures = 1
initial_delay_ms = 50
max_delay_ms = 200
",
        )
        .unwrap();
        assert_eq!(
            (
                cfg.login_backoff.free_failures,
                cfg.login_backoff.initial_delay_ms,
                cfg.login_backoff.max_delay_ms
            ),
            (1, 50, 200)
        );
        for bad in [
            "initial_delay_ms = 0",
            "max_delay_ms = 100
initial_delay_ms = 200",
            "max_delay_ms = 60001",
            "reset_after_ms = 0",
        ] {
            let err = DispatchConfig::from_toml_str(&format!(
                "[login_backoff]
{bad}
"
            ))
            .unwrap_err();
            assert!(err.to_string().contains("[login_backoff]"), "{bad}: {err}");
            assert!(
                DispatchConfig::from_toml_str(&format!(
                    "[login_backoff]
enabled = false
{bad}
"
                ))
                .is_ok(),
                "{bad}"
            );
        }
        assert!(DispatchConfig::from_toml_str(
            "[login_backoff]
free = 1
"
        )
        .is_err());
        assert!(
            DispatchConfig::from_toml_str(
                "[dma]
enabled = true
"
            )
            .unwrap()
            .dma
            .enabled
        );
    }

    #[test]
    fn tls_requires_paths() {
        assert!(DispatchConfig::from_toml_str("[dma.tls]\nenabled = true\n").is_err());
        let ok = DispatchConfig::from_toml_str("[dma.tls]\nenabled = true\ncert_path = \"a\"\nkey_path = \"b\"\n");
        assert!(ok.is_ok());
    }

    #[test]
    fn parses_peers_and_overrides() {
        let cfg = DispatchConfig::from_toml_str(
            r#"
[relay]
allowed_peers = ["127.0.0.1", "::1"]
[reply_ingress]
dma_priority = true
lanes = 4
[customer]
clients_path = "x/clients.toml"
"#,
        )
        .unwrap();
        assert_eq!(cfg.relay.allowed_peers.len(), 2);
        assert!(cfg.reply_ingress.dma_priority);
        assert_eq!(cfg.reply_ingress.lanes, 4);
        assert_eq!(cfg.customer.resolved_clients_path(), PathBuf::from("x/clients.toml"));
    }
}
