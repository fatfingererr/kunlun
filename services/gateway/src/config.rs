//! `gateway.toml` configuration.
//!
//! ```toml
//! [gateway]
//! bind = "0.0.0.0:8888"
//! backup_ports = [8889, 8890]                # more listeners on the host of bind (none by default)
//! handshake_timeout_ms = 10000
//! max_frame_bytes = 65536
//!
//! [tls]
//! enabled = true
//! cert_path = '${KUNLUN_TLS_CERT:-}'
//! key_path = '${KUNLUN_TLS_KEY:-}'
//! dev_self_signed = false
//!
//! [dispatch]
//! addr = "127.0.0.1:8080"
//!
//! [guard]
//! [logging]
//! [shutdown]
//!
//! [market]                                  # market-data subscriptions (off by default)
//! enabled = true
//! quote_addr = "127.0.0.1:9130"             # K22 to kunlun-quote
//! subscriber = "gateway"
//! resync_ms = 60000
//! request_timeout_ms = 3000
//! client_keepalive = { idle_s = 30, interval_s = 10, retries = 3 }
//! max_symbols_per_connection = 20
//! max_requests_per_sec = 5
//! require_market_permission = false
//!
//! [redundant_channel.overrides.gateway_quote]   # K22; always cumulative, one slot unless set
//! slot_count = 1
//!
//! [bars]                                    # bar pages from kunlun-data (off by default)
//! enabled = true
//! data_addr = "127.0.0.1:9110"              # K23 to kunlun-data
//! request_timeout_ms = 5000
//! default_limit = 500
//! max_limit = 1000
//! max_page_bytes = 49152
//! max_inflight_per_session = 1
//! max_pages_per_sec = 2
//!
//! [redundant_channel.overrides.gateway_data]    # K23; always cumulative, two slots unless set
//! slot_count = 2
//!
//! [instruments]                             # instrument master pages from kunlun-data (off by default)
//! enabled = true
//! data_addr = "127.0.0.1:9110"              # K23 to kunlun-data; the [bars] link when the address is the same
//! request_timeout_ms = 5000
//! max_page_bytes = 49152
//! max_inflight_per_session = 1
//! max_pages_per_sec = 2
//!
//! [manager]                                 # manager-app connections (off by default)
//! enabled = true
//! system_addr = "127.0.0.1:7778"            # K24 to kunlun-system's manager listener
//! connect_timeout_ms = 3000
//!
//! [client_update]                           # trading-App update connections (off by default)
//! enabled = true
//! system_addr = "127.0.0.1:7780"            # K29 to kunlun-system's client-update listener
//! connect_timeout_ms = 3000
//! ```
//!
//! Every listener (`bind` and one per `[gateway] backup_ports` entry) serves the same: the same TLS
//! certificate, connection limits, blocklist, market data and kinds of connection.
//!
//! Unknown fields are rejected. With `[market]`, `[bars]` and `[instruments]` all `enabled = false`
//! none of their settings is used and the gateway relays exactly as a pure TLS front end. With
//! `[instruments]` and `[market]` both on, the K22 link declares the `instruments` feature and every
//! logged-in connection is told when kunlun-quote publishes a new version of the instrument master. A connection whose
//! first frame is a manager login (`0x02`) goes to kunlun-system with `[manager]` on; with it off
//! the gateway answers that login with E6003 and closes. A connection whose first frame is an
//! update hello (`0x03`) goes to kunlun-system with `[client_update]` on; with it off the gateway
//! answers that hello with E4004 (`not_served`) and closes.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::data_query::fills::FILLS_MAX_PAGE_BYTES;
use kunlun_common::data_query::instrument::INSTRUMENTS_MAX_PAGE_BYTES;
use kunlun_common::data_query::{BARS_MAX_LIMIT, BARS_MAX_PAGE_BYTES, BAR_WIRE_LEN};
use kunlun_common::logging::LoggingConfig;
use kunlun_common::quote::sub::MAX_SUBSCRIBER_CHARS;
use kunlun_common::quote::MAX_QUOTE_SYMBOLS;
use kunlun_common::redundant_channel::AckModel;
use kunlun_common::redundant_channel_config::{RedundantChannelTomlRoot, ResolvedRedundantChannelConfig};
use serde::Deserialize;

/// Maximum client frame length (`msg_type` plus payload).
pub const PROTOCOL_MAX_FRAME: usize = kunlun_common::wire::client::MAX_FRAME_LEN;

/// Label of the K22 channel to kunlun-quote in `[redundant_channel.overrides]`.
pub const LABEL_GATEWAY_QUOTE: &str = "gateway_quote";
/// Label of the K23 channel to kunlun-data in `[redundant_channel.overrides]`.
pub const LABEL_GATEWAY_DATA: &str = "gateway_data";

/// Complete `gateway.toml` configuration.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayConfig {
    /// listener
    pub gateway: GatewaySection,
    /// TLS
    pub tls: TlsSection,
    /// dispatch relay
    pub dispatch: DispatchSection,
    /// Connection protection.
    pub guard: GuardSection,
    /// Logging.
    pub logging: LoggingSection,
    /// Shutdown behavior.
    pub shutdown: ShutdownConfig,
    /// Market-data subscriptions.
    pub market: MarketSection,
    /// Bar pages.
    pub bars: BarsSection,
    /// Instrument master pages.
    pub instruments: InstrumentsSection,
    /// Fill history pages.
    pub fills: FillsSection,
    /// Manager-app connections.
    pub manager: ManagerSection,
    /// Trading-App update connections.
    pub client_update: ClientUpdateSection,
    /// Internal channel settings (`gateway_quote`, `gateway_data`).
    pub redundant_channel: RedundantChannelTomlRoot,
}

/// `[bars]`: bar pages (`0x22 BarsRequest`) answered by the gateway itself with pages it asks
/// kunlun-data for (K23).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BarsSection {
    /// Serve bar pages; when `false` (and `[market]` is off) bar requests are relayed to dispatch
    /// like any other message, which rejects them with 4004, and nothing below is used.
    pub enabled: bool,
    /// Address of kunlun-data's listener (`host:port`).
    pub data_addr: String,
    /// Time (milliseconds) kunlun-data may take for one page; a page without an answer in time is
    /// `unavailable`.
    pub request_timeout_ms: u64,
    /// Bars per page when the request leaves `limit` at 0.
    pub default_limit: u16,
    /// Most bars per page.
    pub max_limit: u16,
    /// Most bytes of bars per page, so a page always fits one client frame.
    pub max_page_bytes: usize,
    /// Bar requests one connection may have open at once; more are `rate_limited`.
    pub max_inflight_per_session: u32,
    /// Bar requests per second and connection (also the burst); more are `rate_limited`.
    pub max_pages_per_sec: u32,
}

impl Default for BarsSection {
    fn default() -> Self {
        Self {
            enabled: false,
            data_addr: "127.0.0.1:9110".into(),
            request_timeout_ms: 5_000,
            default_limit: 500,
            max_limit: BARS_MAX_LIMIT,
            max_page_bytes: BARS_MAX_PAGE_BYTES,
            max_inflight_per_session: 1,
            max_pages_per_sec: 2,
        }
    }
}

impl BarsSection {
    /// Check the section when it is enabled.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        anyhow::ensure!(!self.data_addr.trim().is_empty(), "[bars] data_addr must not be empty");
        anyhow::ensure!(
            self.request_timeout_ms > 0,
            "[bars] request_timeout_ms must be greater than 0"
        );
        anyhow::ensure!(
            (1..=BARS_MAX_LIMIT).contains(&self.max_limit),
            "[bars] max_limit must be in 1..={BARS_MAX_LIMIT}"
        );
        anyhow::ensure!(
            (1..=self.max_limit).contains(&self.default_limit),
            "[bars] default_limit must be in 1..=max_limit ({})",
            self.max_limit
        );
        anyhow::ensure!(
            (BAR_WIRE_LEN..=BARS_MAX_PAGE_BYTES).contains(&self.max_page_bytes),
            "[bars] max_page_bytes must be in {BAR_WIRE_LEN}..={BARS_MAX_PAGE_BYTES}"
        );
        anyhow::ensure!(
            self.max_inflight_per_session > 0,
            "[bars] max_inflight_per_session must be greater than 0"
        );
        anyhow::ensure!(
            self.max_pages_per_sec > 0,
            "[bars] max_pages_per_sec must be greater than 0"
        );
        Ok(())
    }

    /// Most bars of one page: `max_limit` and the byte budget together.
    pub fn page_bars(&self) -> usize {
        usize::from(self.max_limit)
            .min(self.max_page_bytes / BAR_WIRE_LEN)
            .max(1)
    }
}

/// Smallest `[instruments] max_page_bytes`: room for a few rows with long names.
pub const MIN_INSTRUMENT_PAGE_BYTES: u32 = 1_024;

/// `[instruments]`: instrument master pages (`0x23 InstrumentsRequest`) answered by the gateway
/// itself with pages it asks kunlun-data for (K23), and the notice `InstrumentsUpdated` to every
/// logged-in connection (with `[market]`, whose K22 link brings kunlun-quote's publications).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstrumentsSection {
    /// Serve instrument master pages; when `false` an `0x23` is rejected with 4004 (by the
    /// gateway with `[market]` on, else by dispatch), and nothing below is used.
    pub enabled: bool,
    /// Address of kunlun-data's listener (`host:port`); the `[bars]` link is shared when it names
    /// the same address.
    pub data_addr: String,
    /// Time (milliseconds) kunlun-data may take for one page; a page without an answer in time is
    /// `unavailable`.
    pub request_timeout_ms: u64,
    /// Most bytes of rows per page, so a page always fits one client frame.
    pub max_page_bytes: u32,
    /// Instrument requests one connection may have open at once; more are `rate_limited`.
    pub max_inflight_per_session: u32,
    /// Instrument requests per second and connection (also the burst); more are `rate_limited`.
    pub max_pages_per_sec: u32,
}

impl Default for InstrumentsSection {
    fn default() -> Self {
        Self {
            enabled: false,
            data_addr: "127.0.0.1:9110".into(),
            request_timeout_ms: 5_000,
            max_page_bytes: INSTRUMENTS_MAX_PAGE_BYTES,
            max_inflight_per_session: 1,
            max_pages_per_sec: 2,
        }
    }
}

impl InstrumentsSection {
    /// Check the section when it is enabled.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        anyhow::ensure!(
            !self.data_addr.trim().is_empty(),
            "[instruments] data_addr must not be empty"
        );
        anyhow::ensure!(
            self.request_timeout_ms > 0,
            "[instruments] request_timeout_ms must be greater than 0"
        );
        anyhow::ensure!(
            (MIN_INSTRUMENT_PAGE_BYTES..=INSTRUMENTS_MAX_PAGE_BYTES).contains(&self.max_page_bytes),
            "[instruments] max_page_bytes must be in {MIN_INSTRUMENT_PAGE_BYTES}..={INSTRUMENTS_MAX_PAGE_BYTES}"
        );
        anyhow::ensure!(
            self.max_inflight_per_session > 0,
            "[instruments] max_inflight_per_session must be greater than 0"
        );
        anyhow::ensure!(
            self.max_pages_per_sec > 0,
            "[instruments] max_pages_per_sec must be greater than 0"
        );
        Ok(())
    }
}

/// Smallest `[fills] max_page_bytes`: room for a few fills with long ExecIDs.
pub const MIN_FILL_PAGE_BYTES: u32 = 1_024;

/// `[fills]`: fill history pages (`0x24 FillsRequest`) of the account a connection logged in as,
/// answered by the gateway itself with pages it asks kunlun-data for (K23).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FillsSection {
    /// Serve fill history pages; when `false` an `0x24` is rejected with 4004 (by the gateway
    /// with `[market]` on, else by dispatch), and nothing below is used.
    pub enabled: bool,
    /// Address of kunlun-data's listener (`host:port`); the `[bars]` or `[instruments]` link is
    /// shared when it names the same address.
    pub data_addr: String,
    /// Time (milliseconds) kunlun-data may take for one page; a page without an answer in time is
    /// `unavailable`.
    pub request_timeout_ms: u64,
    /// Most bytes of fills per page, so a page always fits one client frame.
    pub max_page_bytes: u32,
    /// Fill requests one connection may have open at once; more are `rate_limited`.
    pub max_inflight_per_session: u32,
    /// Fill requests per second and connection (also the burst); more are `rate_limited`.
    pub max_pages_per_sec: u32,
}

impl Default for FillsSection {
    fn default() -> Self {
        Self {
            enabled: false,
            data_addr: "127.0.0.1:9110".into(),
            request_timeout_ms: 5_000,
            max_page_bytes: FILLS_MAX_PAGE_BYTES,
            max_inflight_per_session: 1,
            max_pages_per_sec: 5,
        }
    }
}

impl FillsSection {
    /// Check the section when it is enabled.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        anyhow::ensure!(!self.data_addr.trim().is_empty(), "[fills] data_addr must not be empty");
        anyhow::ensure!(
            self.request_timeout_ms > 0,
            "[fills] request_timeout_ms must be greater than 0"
        );
        anyhow::ensure!(
            (MIN_FILL_PAGE_BYTES..=FILLS_MAX_PAGE_BYTES).contains(&self.max_page_bytes),
            "[fills] max_page_bytes must be in {MIN_FILL_PAGE_BYTES}..={FILLS_MAX_PAGE_BYTES}"
        );
        anyhow::ensure!(
            self.max_inflight_per_session > 0,
            "[fills] max_inflight_per_session must be greater than 0"
        );
        anyhow::ensure!(
            self.max_pages_per_sec > 0,
            "[fills] max_pages_per_sec must be greater than 0"
        );
        Ok(())
    }
}

/// `[manager]`: manager-app connections. A connection whose first frame is `0x02 ManagerLogin`
/// is relayed to kunlun-system's manager listener (K24) the way a trading connection is relayed
/// to dispatch: relay header, the login frame, then bytes both ways. TLS, the blocklist and the
/// connection limits are the same for both kinds of connection.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagerSection {
    /// Relay manager-app connections; when `false` a manager login is answered with E6003
    /// (`reason = "not_served"`) and the connection is closed, and nothing below is used.
    pub enabled: bool,
    /// Address of kunlun-system's manager listener (`host:port`); its `[manager] allowed_peers`
    /// must hold this gateway's address.
    pub system_addr: String,
    /// Connection timeout in milliseconds.
    pub connect_timeout_ms: u64,
}

impl Default for ManagerSection {
    fn default() -> Self {
        Self {
            enabled: false,
            system_addr: "127.0.0.1:7778".into(),
            connect_timeout_ms: 3_000,
        }
    }
}

impl ManagerSection {
    /// Check the section when it is enabled.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        anyhow::ensure!(
            !self.system_addr.trim().is_empty(),
            "[manager] system_addr must not be empty"
        );
        anyhow::ensure!(
            self.connect_timeout_ms > 0,
            "[manager] connect_timeout_ms must be greater than 0"
        );
        Ok(())
    }

    /// Connection timeout to kunlun-system.
    pub fn connect_timeout(&self) -> Duration {
        Duration::from_millis(self.connect_timeout_ms.max(1))
    }
}

/// `[client_update]`: update connections of the trading App. A connection whose first frame is
/// `0x03 UpdateHello` is relayed to kunlun-system's client-update listener (K29) the way a manager
/// connection is relayed to the manager listener: relay header, the hello frame, then bytes both
/// ways (file data flows down unchanged). No login is involved; TLS, the blocklist and the
/// connection limits are the same as for every other connection.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientUpdateSection {
    /// Relay update connections; when `false` a hello is answered with E4004
    /// (`reason = "not_served"`) and the connection is closed, and nothing below is used.
    pub enabled: bool,
    /// Address of kunlun-system's client-update listener (`host:port`); its `[client_update]
    /// allowed_peers` must hold this gateway's address.
    pub system_addr: String,
    /// Connection timeout in milliseconds.
    pub connect_timeout_ms: u64,
}

impl Default for ClientUpdateSection {
    fn default() -> Self {
        Self {
            enabled: false,
            system_addr: "127.0.0.1:7780".into(),
            connect_timeout_ms: 3_000,
        }
    }
}

impl ClientUpdateSection {
    /// Check the section when it is enabled.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        anyhow::ensure!(
            !self.system_addr.trim().is_empty(),
            "[client_update] system_addr must not be empty"
        );
        anyhow::ensure!(
            self.connect_timeout_ms > 0,
            "[client_update] connect_timeout_ms must be greater than 0"
        );
        Ok(())
    }

    /// Connection timeout to kunlun-system.
    pub fn connect_timeout(&self) -> Duration {
        Duration::from_millis(self.connect_timeout_ms.max(1))
    }
}

/// `[market]`: market-data subscriptions answered by the gateway itself (message types
/// `0x20..=0x2F`), aggregated into one subscription at kunlun-quote (K22).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketSection {
    /// Serve market data; when `false` market-data requests are relayed to dispatch like any other
    /// message (dispatch rejects them with 4004) and nothing below is used.
    pub enabled: bool,
    /// Address of kunlun-quote (`host:port`).
    pub quote_addr: String,
    /// Subscriber name on kunlun-quote's allowlist.
    pub subscriber: String,
    /// Interval (milliseconds) of the reconciling `sync` with kunlun-quote.
    pub resync_ms: u64,
    /// Timeout (milliseconds) of one control request to kunlun-quote.
    pub request_timeout_ms: u64,
    /// TCP keepalive of client sockets, so a vanished client ends its connection (and its
    /// subscriptions) even when no byte is sent.
    pub client_keepalive: KeepaliveSection,
    /// Most symbols one connection may subscribe.
    pub max_symbols_per_connection: usize,
    /// Most market-data requests per second and connection (also the burst size).
    pub max_requests_per_sec: u32,
    /// Check the account's market permissions; reserved, must stay `false` (the gateway has no
    /// access to the account list).
    pub require_market_permission: bool,
}

impl Default for MarketSection {
    fn default() -> Self {
        Self {
            enabled: false,
            quote_addr: "127.0.0.1:9130".into(),
            subscriber: "gateway".into(),
            resync_ms: 60_000,
            request_timeout_ms: 3_000,
            client_keepalive: KeepaliveSection::default(),
            max_symbols_per_connection: 20,
            max_requests_per_sec: 5,
            require_market_permission: false,
        }
    }
}

/// TCP keepalive settings: probe after `idle_s` seconds without traffic, every `interval_s`
/// seconds, and give up after `retries` unanswered probes (where the platform lets the count be
/// set; elsewhere the system default applies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeepaliveSection {
    /// Idle seconds before the first probe.
    pub idle_s: u64,
    /// Seconds between probes.
    pub interval_s: u64,
    /// Unanswered probes before the connection is dropped.
    pub retries: u32,
}

impl Default for KeepaliveSection {
    fn default() -> Self {
        Self {
            idle_s: 30,
            interval_s: 10,
            retries: 3,
        }
    }
}

impl KeepaliveSection {
    /// Idle time before the first probe.
    pub fn idle(&self) -> Duration {
        Duration::from_secs(self.idle_s)
    }

    /// Time between probes.
    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_s)
    }
}

impl MarketSection {
    /// Check the section when it is enabled.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        anyhow::ensure!(
            !self.quote_addr.trim().is_empty(),
            "[market] quote_addr must not be empty"
        );
        let n = self.subscriber.chars().count();
        anyhow::ensure!(
            (1..=MAX_SUBSCRIBER_CHARS).contains(&n) && !self.subscriber.chars().any(char::is_whitespace),
            "[market] subscriber must be 1..={MAX_SUBSCRIBER_CHARS} characters without spaces"
        );
        anyhow::ensure!(self.resync_ms > 0, "[market] resync_ms must be greater than 0");
        anyhow::ensure!(
            self.request_timeout_ms > 0,
            "[market] request_timeout_ms must be greater than 0"
        );
        anyhow::ensure!(
            (1..=MAX_QUOTE_SYMBOLS).contains(&self.max_symbols_per_connection),
            "[market] max_symbols_per_connection must be in 1..={MAX_QUOTE_SYMBOLS}"
        );
        anyhow::ensure!(
            self.max_requests_per_sec > 0,
            "[market] max_requests_per_sec must be greater than 0"
        );
        let ka = &self.client_keepalive;
        anyhow::ensure!(
            ka.idle_s > 0 && ka.interval_s > 0 && ka.retries > 0,
            "[market] client_keepalive idle_s, interval_s and retries must be greater than 0"
        );
        anyhow::ensure!(
            !self.require_market_permission,
            "[market] require_market_permission = true is not supported: the gateway has no access to the account list; leave it false"
        );
        Ok(())
    }
}

/// Most `[gateway] backup_ports`.
pub const MAX_BACKUP_PORTS: usize = 8;

/// `[gateway]` section.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewaySection {
    /// Public listen address (the primary listener).
    pub bind: String,
    /// Ports of the backup listeners, on the host of `bind` (everything before its last `:`), in
    /// this order; empty by default. Each serves exactly as `bind` does. At most
    /// [`MAX_BACKUP_PORTS`], none equal to the port of `bind` and none twice, except `0` (a
    /// port the system picks).
    pub backup_ports: Vec<u16>,
    /// Milliseconds from accept to a complete first Login frame, including TLS handshake.
    pub handshake_timeout_ms: u64,
    /// Maximum client frame length, including `msg_type` and payload, capped by protocol at 65536.
    pub max_frame_bytes: usize,
}

impl Default for GatewaySection {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8888".into(),
            backup_ports: Vec::new(),
            handshake_timeout_ms: 10_000,
            max_frame_bytes: PROTOCOL_MAX_FRAME,
        }
    }
}

impl GatewaySection {
    /// Addresses of every listener: `bind`, then the host of `bind` with each backup port.
    pub fn listen_addrs(&self) -> Vec<String> {
        let host = self.bind.rsplit_once(':').map_or(self.bind.as_str(), |(host, _)| host);
        std::iter::once(self.bind.clone())
            .chain(self.backup_ports.iter().map(|port| format!("{host}:{port}")))
            .collect()
    }

    /// Check `backup_ports` against `bind` and each other.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.backup_ports.is_empty() {
            return Ok(());
        }
        anyhow::ensure!(
            self.backup_ports.len() <= MAX_BACKUP_PORTS,
            "[gateway] backup_ports holds {} ports; at most {MAX_BACKUP_PORTS} are allowed",
            self.backup_ports.len()
        );
        let bind_port = self
            .bind
            .rsplit_once(':')
            .and_then(|(_, port)| port.trim().parse::<u16>().ok())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "[gateway] bind {:?} must be host:port when backup_ports is set",
                    self.bind
                )
            })?;
        for (i, &port) in self.backup_ports.iter().enumerate() {
            if port == 0 {
                continue;
            }
            anyhow::ensure!(port != bind_port, "[gateway] backup_ports: {port} is the port of bind");
            anyhow::ensure!(
                !self.backup_ports[..i].contains(&port),
                "[gateway] backup_ports: {port} is listed twice"
            );
        }
        Ok(())
    }
}

/// `[tls]` section.
///
/// Certificate selection ([`TlsSection::mode`]): `cert_path` and `key_path` both set selects the
/// fixed certificate files, whatever `dev_self_signed` says; neither set leaves the choice to
/// `dev_self_signed`; exactly one set is a configuration error. An empty or whitespace-only path
/// counts as unset, so `'${KUNLUN_TLS_CERT:-}'` with the variable unset means "no file".
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsSection {
    /// Enable TLS; plaintext is only for local debugging.
    pub enabled: bool,
    /// Server certificate chain PEM (server certificate first, then the issuing CA)
    pub cert_path: String,
    /// Server private key PEM
    pub key_path: String,
    /// Development mode when no certificate files are set: generate a CA and a server certificate
    /// at every start (private keys only in memory) and write the CA certificate to the log directory
    pub dev_self_signed: bool,
    /// Subject alternative name for development certificates.
    pub dev_subject_alt_names: Vec<String>,
    /// Development CA certificate filename relative to `[logging] dir`.
    pub dev_ca_file: String,
}

impl Default for TlsSection {
    fn default() -> Self {
        Self {
            enabled: true,
            cert_path: String::new(),
            key_path: String::new(),
            dev_self_signed: false,
            dev_subject_alt_names: vec!["localhost".into(), "127.0.0.1".into()],
            dev_ca_file: "gateway-dev-ca.pem".into(),
        }
    }
}

/// Where the gateway's TLS certificate comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsMode {
    /// `enabled = false`: plaintext, local debugging only
    Disabled,
    /// Fixed certificate chain and private key files
    Files {
        /// Certificate chain PEM
        cert_path: PathBuf,
        /// Private key PEM
        key_path: PathBuf,
    },
    /// Certificate generated at startup (`dev_self_signed = true`, no files set)
    DevSelfSigned,
}

impl TlsSection {
    /// Certificate source selected by this section; fails when only one of `cert_path` and
    /// `key_path` is set, or when TLS is enabled with neither files nor `dev_self_signed`.
    pub fn mode(&self) -> anyhow::Result<TlsMode> {
        if !self.enabled {
            return Ok(TlsMode::Disabled);
        }
        match (non_blank(&self.cert_path), non_blank(&self.key_path)) {
            (Some(cert), Some(key)) => Ok(TlsMode::Files { cert_path: PathBuf::from(cert), key_path: PathBuf::from(key) }),
            (None, None) if self.dev_self_signed => Ok(TlsMode::DevSelfSigned),
            (None, None) =>
                anyhow::bail!(
                    "[tls] enabled requires cert_path and key_path (KUNLUN_TLS_CERT and KUNLUN_TLS_KEY), or dev_self_signed = true"
                ),
            (Some(_), None) => anyhow::bail!("[tls] cert_path is set but key_path is empty; set both or neither"),
            (None, Some(_)) => anyhow::bail!("[tls] key_path is set but cert_path is empty; set both or neither"),
        }
    }
}

/// `s` without surrounding whitespace, or `None` when nothing is left.
fn non_blank(s: &str) -> Option<&str> {
    Some(s.trim()).filter(|t| !t.is_empty())
}

/// `[dispatch]` section.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DispatchSection {
    /// Dispatch relay address.
    pub addr: String,
    /// Connection timeout in milliseconds.
    pub connect_timeout_ms: u64,
}

impl Default for DispatchSection {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:8080".into(),
            connect_timeout_ms: 3_000,
        }
    }
}

/// `[guard]`: lightweight connection protection.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GuardSection {
    /// Global concurrent connection limit; zero means unlimited.
    pub max_connections: u64,
    /// Per-IP concurrent connection limit; zero means unlimited.
    pub per_ip_max_concurrent: u32,
    /// Per-IP new connections per second; zero means unlimited.
    pub per_ip_new_per_sec: u32,
    /// Sources exempt from per-IP limits but still subject to global limits and the blocklist.
    pub trusted_ips: Vec<IpAddr>,
    /// Failures within the window before blocking: protocol failures and manager logins refused
    /// for their credentials.
    pub ban_after_failures: u32,
    /// Block duration in seconds.
    pub ban_secs: u32,
    /// Failure-counting window in seconds.
    pub failure_window_secs: u32,
}

impl Default for GuardSection {
    fn default() -> Self {
        Self {
            max_connections: 1000,
            per_ip_max_concurrent: 20,
            per_ip_new_per_sec: 10,
            trusted_ips: Vec::new(),
            ban_after_failures: 5,
            ban_secs: 300,
            failure_window_secs: 60,
        }
    }
}

/// `[logging]`: shared logging configuration and log directory.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingSection {
    /// Timestamp UTC offset in hours.
    pub utc_offset_hours: i8,
    /// Default log level.
    pub level: String,
    /// Whether to output ANSI colors.
    pub ansi: Option<bool>,
    /// Log directory, also used for the development CA certificate.
    pub dir: PathBuf,
}

impl Default for LoggingSection {
    fn default() -> Self {
        let base = LoggingConfig::default();
        Self {
            utc_offset_hours: base.utc_offset_hours,
            level: base.level,
            ansi: base.ansi,
            dir: PathBuf::from("logs"),
        }
    }
}

impl LoggingSection {
    /// Convert to shared logging configuration.
    pub fn to_logging_config(&self) -> LoggingConfig {
        LoggingConfig {
            utc_offset_hours: self.utc_offset_hours,
            level: self.level.clone(),
            ansi: self.ansi,
        }
    }
}

impl GatewayConfig {
    /// Load from a file; `${...}` references are expanded from the environment and `.env`.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = kunlun_common::config::read_config_file(path)?;
        Self::from_toml_str(&text)
            .map_err(|e| anyhow::anyhow!("failed to parse configuration file {}: {e}", path.display()))
    }

    /// Load and validate a TOML string.
    pub fn from_toml_str(text: &str) -> anyhow::Result<Self> {
        let cfg: Self = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate configuration values.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=PROTOCOL_MAX_FRAME).contains(&self.gateway.max_frame_bytes),
            "[gateway] max_frame_bytes must be in 1..={PROTOCOL_MAX_FRAME}"
        );
        self.gateway.validate()?;
        self.tls.mode()?;
        self.market.validate()?;
        if self.market.enabled {
            anyhow::ensure!(
                self.quote_channel().slot_count >= 1,
                "[redundant_channel.overrides.{LABEL_GATEWAY_QUOTE}] slot_count must be at least 1"
            );
        }
        self.bars.validate()?;
        self.instruments.validate()?;
        self.fills.validate()?;
        if self.bars.enabled || self.instruments.enabled || self.fills.enabled {
            anyhow::ensure!(
                self.data_channel().slot_count >= 1,
                "[redundant_channel.overrides.{LABEL_GATEWAY_DATA}] slot_count must be at least 1"
            );
        }
        self.manager.validate()?;
        self.client_update.validate()?;
        Ok(())
    }

    /// Whether the gateway answers some client requests itself (`[market]`, `[bars]`,
    /// `[instruments]` or `[fills]`), so the relay reads dispatch's frames whole instead of
    /// copying bytes.
    pub fn serves_any(&self) -> bool {
        self.market.enabled || self.bars.enabled || self.instruments.enabled || self.fills.enabled
    }

    /// Settings of the K23 channel: `[redundant_channel.overrides.gateway_data]` over the
    /// defaults, with two slots unless configured, and always cumulative acknowledgments
    /// (kunlun-data answers every query with `commit_with_reply`).
    pub fn data_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut root = self.redundant_channel.clone();
        let entry = root.overrides.entry(LABEL_GATEWAY_DATA.to_string()).or_default();
        if entry.slot_count.is_none() {
            entry.slot_count = Some(2);
        }
        let mut resolved = root.resolve(LABEL_GATEWAY_DATA);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Settings of the K22 channel: `[redundant_channel.overrides.gateway_quote]` over the
    /// defaults, with one slot unless configured, and always cumulative acknowledgments (the quote
    /// service answers and acknowledges every request with `commit_with_reply`).
    pub fn quote_channel(&self) -> ResolvedRedundantChannelConfig {
        let mut root = self.redundant_channel.clone();
        let entry = root.overrides.entry(LABEL_GATEWAY_QUOTE.to_string()).or_default();
        if entry.slot_count.is_none() {
            entry.slot_count = Some(1);
        }
        let mut resolved = root.resolve(LABEL_GATEWAY_QUOTE);
        resolved.ack_model = AckModel::Cumulative;
        resolved
    }

    /// Handshake timeout.
    pub fn handshake_timeout(&self) -> Duration {
        Duration::from_millis(self.gateway.handshake_timeout_ms.max(1))
    }

    /// Dispatch connection timeout.
    pub fn dispatch_connect_timeout(&self) -> Duration {
        Duration::from_millis(self.dispatch.connect_timeout_ms.max(1))
    }
}

/// Resolve the configuration path: CLI > `KUNLUN_CONFIG_DIR/gateway/gateway.toml` > `configs/dev/gateway/gateway.toml`.
pub fn resolve_config_path(cli: Option<PathBuf>) -> PathBuf {
    cli.unwrap_or_else(|| kunlun_common::config::service_config_path("gateway"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_require_tls_material() {
        assert!(GatewayConfig::from_toml_str("").is_err());
        let cfg = GatewayConfig::from_toml_str("[tls]\ndev_self_signed = true\n").unwrap();
        assert_eq!(cfg.gateway.bind, "0.0.0.0:8888");
        assert!(
            cfg.gateway.backup_ports.is_empty(),
            "no backup listener unless configured"
        );
        assert_eq!(cfg.gateway.listen_addrs(), ["0.0.0.0:8888"]);
        assert_eq!(cfg.gateway.max_frame_bytes, 65536);
        assert_eq!(cfg.dispatch.addr, "127.0.0.1:8080");
        let plain = GatewayConfig::from_toml_str("[tls]\nenabled = false\n").unwrap();
        assert!(!plain.tls.enabled);
    }

    #[test]
    fn rejects_unknown_and_bad_frame_limit() {
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[gateway]\nfoo = 1\n").is_err());
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[gateway]\nmax_frame_bytes = 70000\n").is_err());
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[gateway]\nmax_frame_bytes = 0\n").is_err());
    }

    #[test]
    fn backup_ports_listen_on_the_host_of_bind() {
        let section = |bind: &str, ports: &[u16]| GatewaySection {
            bind: bind.into(),
            backup_ports: ports.to_vec(),
            ..GatewaySection::default()
        };
        assert_eq!(
            section("0.0.0.0:8888", &[8889, 8890]).listen_addrs(),
            ["0.0.0.0:8888", "0.0.0.0:8889", "0.0.0.0:8890"]
        );
        assert_eq!(section("[::]:8888", &[8889]).listen_addrs(), ["[::]:8888", "[::]:8889"]);
        assert_eq!(
            section("localhost:8888", &[9000]).listen_addrs(),
            ["localhost:8888", "localhost:9000"]
        );
        assert_eq!(
            section("127.0.0.1:0", &[0, 0]).listen_addrs(),
            ["127.0.0.1:0", "127.0.0.1:0", "127.0.0.1:0"]
        );

        let cfg =
            GatewayConfig::from_toml_str("[tls]\nenabled = false\n[gateway]\nbackup_ports = [8889, 8890]\n").unwrap();
        assert_eq!(cfg.gateway.backup_ports, [8889, 8890]);
        assert_eq!(
            cfg.gateway.listen_addrs(),
            ["0.0.0.0:8888", "0.0.0.0:8889", "0.0.0.0:8890"]
        );
        // Several 0 (ports the system picks) are fine, also beside a bind on 0.
        assert!(GatewayConfig::from_toml_str(
            "[tls]\nenabled = false\n[gateway]\nbind = \"127.0.0.1:0\"\nbackup_ports = [0, 0]\n"
        )
        .is_ok());
        assert!(GatewayConfig::from_toml_str(
            "[tls]\nenabled = false\n[gateway]\nbackup_ports = [9001, 9002, 9003, 9004, 9005, 9006, 9007, 9008]\n"
        )
        .is_ok());
        for (bad, what) in [
            (
                "backup_ports = [9001, 9002, 9003, 9004, 9005, 9006, 9007, 9008, 9009]",
                "at most 8",
            ),
            ("backup_ports = [8888]", "the port of bind"),
            ("backup_ports = [8889, 8890, 8889]", "listed twice"),
            ("bind = \"0.0.0.0\"\nbackup_ports = [8889]", "host:port"),
            ("backup_ports = [70000]", "backup_ports"),
            ("backup_ports = [-1]", "backup_ports"),
        ] {
            let text = format!("[tls]\nenabled = false\n[gateway]\n{bad}\n");
            let err = GatewayConfig::from_toml_str(&text).unwrap_err().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
    }

    const DEV_CONFIG: &str = include_str!("../../../configs/dev/gateway/gateway.toml");

    #[test]
    fn dev_config_file_parses() {
        // Expanded without any variables: every host reference falls back to loopback.
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let cfg = GatewayConfig::from_toml_str(&text).unwrap();
        assert_eq!(cfg.gateway.bind, "0.0.0.0:8888");
        assert_eq!(cfg.gateway.backup_ports, [8889, 8890]);
        assert!(cfg.tls.dev_self_signed);
        assert_eq!(cfg.dispatch.addr, "127.0.0.1:8080");
        assert_eq!(cfg.tls.dev_subject_alt_names, ["localhost", "127.0.0.1", "127.0.0.1"]);
    }

    #[test]
    fn dev_config_file_takes_host_addresses_from_env() {
        let vars = |name: &str| match name {
            "KUNLUN_GATEWAY_HOST" => Some("192.0.2.10".to_string()),
            "KUNLUN_PROXY_HOST" => Some("192.0.2.20".to_string()),
            _ => None,
        };
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", vars).unwrap();
        let cfg = GatewayConfig::from_toml_str(&text).unwrap();
        assert_eq!(cfg.dispatch.addr, "192.0.2.20:8080");
        assert_eq!(cfg.tls.dev_subject_alt_names, ["localhost", "127.0.0.1", "192.0.2.10"]);
    }

    fn tls(cert: &str, key: &str, dev: bool) -> TlsSection {
        TlsSection {
            cert_path: cert.into(),
            key_path: key.into(),
            dev_self_signed: dev,
            ..TlsSection::default()
        }
    }

    #[test]
    fn fixed_certificate_files_take_precedence_over_dev_mode() {
        let files = TlsMode::Files {
            cert_path: "tls/server.pem".into(),
            key_path: "tls/server.key".into(),
        };
        assert_eq!(tls("tls/server.pem", "tls/server.key", true).mode().unwrap(), files);
        assert_eq!(tls("tls/server.pem", "tls/server.key", false).mode().unwrap(), files);
        assert_eq!(tls(" tls/server.pem ", "tls/server.key\n", true).mode().unwrap(), files);
        assert_eq!(tls("", "", true).mode().unwrap(), TlsMode::DevSelfSigned);
        assert_eq!(
            tls("  ", "\t", true).mode().unwrap(),
            TlsMode::DevSelfSigned,
            "blank paths count as unset"
        );
        assert!(tls("", "", false).mode().is_err());
        let disabled = TlsSection {
            enabled: false,
            ..tls("", "", false)
        };
        assert_eq!(disabled.mode().unwrap(), TlsMode::Disabled);
    }

    #[test]
    fn exactly_one_certificate_file_is_rejected() {
        for (cert, key) in [("tls/server.pem", ""), ("", "tls/server.key"), ("tls/server.pem", "  ")] {
            for dev in [true, false] {
                let err = tls(cert, key, dev).mode().unwrap_err().to_string();
                assert!(err.contains("set both or neither"), "{err}");
            }
        }
        let text = "[tls]\ndev_self_signed = true\ncert_path = \"tls/server.pem\"\n";
        assert!(GatewayConfig::from_toml_str(text).is_err());
    }

    #[test]
    fn dev_config_file_takes_certificate_files_from_env() {
        let vars = |name: &str| match name {
            "KUNLUN_TLS_CERT" => Some(r"C:\kunlun\tls\server.pem".to_string()),
            "KUNLUN_TLS_KEY" => Some("/opt/kunlun/configs/tls/server.key".to_string()),
            _ => None,
        };
        for config in [DEV_CONFIG, COMPOSE_CONFIG] {
            let text = kunlun_common::config::expand_env_with(config, "gateway.toml", vars).unwrap();
            let cfg = GatewayConfig::from_toml_str(&text).unwrap();
            assert!(cfg.tls.dev_self_signed);
            assert_eq!(
                cfg.tls.mode().unwrap(),
                TlsMode::Files {
                    cert_path: r"C:\kunlun\tls\server.pem".into(),
                    key_path: "/opt/kunlun/configs/tls/server.key".into(),
                }
            );

            let only_cert = |name: &str| if name == "KUNLUN_TLS_CERT" { vars(name) } else { None };
            let text = kunlun_common::config::expand_env_with(config, "gateway.toml", only_cert).unwrap();
            assert!(
                GatewayConfig::from_toml_str(&text).is_err(),
                "a certificate without its key"
            );

            let text = kunlun_common::config::expand_env_with(config, "gateway.toml", |_| Some(String::new())).unwrap();
            assert_eq!(
                GatewayConfig::from_toml_str(&text).unwrap().tls.mode().unwrap(),
                TlsMode::DevSelfSigned
            );
        }
    }

    const COMPOSE_CONFIG: &str = include_str!("../../../deploy/compose/gateway/gateway.toml");

    #[test]
    fn config_files_open_the_backup_ports() {
        for config in [DEV_CONFIG, COMPOSE_CONFIG] {
            let text = kunlun_common::config::expand_env_with(config, "gateway.toml", |_| None).unwrap();
            let cfg = GatewayConfig::from_toml_str(&text).unwrap();
            assert_eq!(
                cfg.gateway.listen_addrs(),
                ["0.0.0.0:8888", "0.0.0.0:8889", "0.0.0.0:8890"]
            );
        }
    }

    #[test]
    fn market_is_off_by_default_and_checked_when_on() {
        let cfg = GatewayConfig::from_toml_str("[tls]\nenabled = false\n").unwrap();
        assert!(!cfg.market.enabled);
        assert_eq!(cfg.market.max_symbols_per_connection, 20);
        assert_eq!(cfg.market.max_requests_per_sec, 5);
        assert_eq!(
            cfg.market.client_keepalive,
            KeepaliveSection {
                idle_s: 30,
                interval_s: 10,
                retries: 3
            }
        );
        // A disabled section is not checked.
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[market]\nmax_requests_per_sec = 0\n").is_ok());
        for (bad, what) in [
            ("max_requests_per_sec = 0", "max_requests_per_sec"),
            ("max_symbols_per_connection = 0", "max_symbols_per_connection"),
            ("subscriber = \"gate way\"", "subscriber"),
            ("quote_addr = \" \"", "quote_addr"),
            ("resync_ms = 0", "resync_ms"),
            (
                "client_keepalive = { idle_s = 0, interval_s = 10, retries = 3 }",
                "client_keepalive",
            ),
            ("require_market_permission = true", "require_market_permission"),
        ] {
            let text = format!("[tls]\nenabled = false\n[market]\nenabled = true\n{bad}\n");
            let err = GatewayConfig::from_toml_str(&text).unwrap_err().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[market]\nfoo = 1\n").is_err());
        assert!(GatewayConfig::from_toml_str(
            "[tls]\nenabled = false\n[market]\nclient_keepalive = { idle_s = 1, foo = 2 }\n"
        )
        .is_err());
        let text = "[tls]\nenabled = false\n[market]\nenabled = true\n[redundant_channel.overrides.gateway_quote]\nslot_count = 0\n";
        assert!(GatewayConfig::from_toml_str(text)
            .unwrap_err()
            .to_string()
            .contains("slot_count"));
        // The K22 channel defaults to one slot and is always cumulative.
        let text = "[tls]\nenabled = false\n[redundant_channel.overrides.gateway_quote]\nack_model = \"resend\"\n";
        let ch = GatewayConfig::from_toml_str(text).unwrap().quote_channel();
        assert_eq!((ch.slot_count, matches!(ch.ack_model, AckModel::Cumulative)), (1, true));
    }

    #[test]
    fn config_files_serve_market_data_from_the_order_host() {
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let dev = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(dev.market.enabled);
        assert_eq!(
            (dev.market.quote_addr.as_str(), dev.market.subscriber.as_str()),
            ("127.0.0.1:9130", "gateway")
        );
        assert_eq!(dev.quote_channel().slot_count, 1);
        let vars = |name: &str| (name == "KUNLUN_ORDER_HOST").then(|| "192.0.2.30".to_string());
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", vars).unwrap();
        assert_eq!(
            GatewayConfig::from_toml_str(&text).unwrap().market.quote_addr,
            "192.0.2.30:9130"
        );

        let text = kunlun_common::config::expand_env_with(COMPOSE_CONFIG, "gateway.toml", |_| None).unwrap();
        let compose = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(compose.market.enabled);
        assert_eq!(compose.market.quote_addr, "203.0.113.30:9130");
        assert_eq!(compose.quote_channel().slot_count, 2);
        // Apart from the address and the slots, both files serve the same.
        let strip = |m: &MarketSection| MarketSection {
            quote_addr: String::new(),
            ..m.clone()
        };
        assert_eq!(
            format!("{:?}", strip(&dev.market)),
            format!("{:?}", strip(&compose.market))
        );
    }

    #[test]
    fn bars_are_off_by_default_and_checked_when_on() {
        let cfg = GatewayConfig::from_toml_str("[tls]\nenabled = false\n").unwrap();
        assert!(!cfg.bars.enabled && !cfg.serves_any());
        assert_eq!(
            (cfg.bars.default_limit, cfg.bars.max_limit, cfg.bars.max_page_bytes),
            (500, 1_000, 49_152)
        );
        assert_eq!((cfg.bars.max_inflight_per_session, cfg.bars.max_pages_per_sec), (1, 2));
        assert_eq!(cfg.bars.page_bars(), 927, "the byte budget caps a page below max_limit");
        assert!(
            GatewayConfig::from_toml_str("[tls]\nenabled = false\n[bars]\nmax_limit = 0\n").is_ok(),
            "a disabled section is not checked"
        );
        for (bad, what) in [
            ("data_addr = \" \"", "data_addr"),
            ("request_timeout_ms = 0", "request_timeout_ms"),
            ("max_limit = 1001", "max_limit"),
            ("default_limit = 0", "default_limit"),
            ("default_limit = 600\nmax_limit = 500", "default_limit"),
            ("max_page_bytes = 52", "max_page_bytes"),
            ("max_page_bytes = 60000", "max_page_bytes"),
            ("max_inflight_per_session = 0", "max_inflight_per_session"),
            ("max_pages_per_sec = 0", "max_pages_per_sec"),
        ] {
            let text = format!("[tls]\nenabled = false\n[bars]\nenabled = true\n{bad}\n");
            let err = GatewayConfig::from_toml_str(&text).unwrap_err().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[bars]\nfoo = 1\n").is_err());
        let text = "[tls]\nenabled = false\n[bars]\nenabled = true\n[redundant_channel.overrides.gateway_data]\nslot_count = 0\n";
        assert!(GatewayConfig::from_toml_str(text)
            .unwrap_err()
            .to_string()
            .contains("gateway_data"));
        // K23 defaults to two slots (gateway host to proxy host) and is always cumulative.
        let text = "[tls]\nenabled = false\n[bars]\nenabled = true\n[redundant_channel.overrides.gateway_data]\nack_model = \"resend\"\n";
        let cfg = GatewayConfig::from_toml_str(text).unwrap();
        let ch = cfg.data_channel();
        assert_eq!((ch.slot_count, matches!(ch.ack_model, AckModel::Cumulative)), (2, true));
        assert!(cfg.serves_any());
    }

    #[test]
    fn instruments_are_off_by_default_and_checked_when_on() {
        let cfg = GatewayConfig::from_toml_str("[tls]\nenabled = false\n").unwrap();
        let i = &cfg.instruments;
        assert!(!i.enabled && !cfg.serves_any());
        assert_eq!(
            (i.data_addr.as_str(), i.request_timeout_ms, i.max_page_bytes),
            ("127.0.0.1:9110", 5_000, 49_152)
        );
        assert_eq!((i.max_inflight_per_session, i.max_pages_per_sec), (1, 2));
        assert!(
            GatewayConfig::from_toml_str("[tls]\nenabled = false\n[instruments]\nmax_pages_per_sec = 0\n").is_ok(),
            "a disabled section is not checked"
        );
        for (bad, what) in [
            ("data_addr = \" \"", "data_addr"),
            ("request_timeout_ms = 0", "request_timeout_ms"),
            ("max_page_bytes = 100", "max_page_bytes"),
            ("max_page_bytes = 49153", "max_page_bytes"),
            ("max_inflight_per_session = 0", "max_inflight_per_session"),
            ("max_pages_per_sec = 0", "max_pages_per_sec"),
        ] {
            let text = format!("[tls]\nenabled = false\n[instruments]\nenabled = true\n{bad}\n");
            let err = GatewayConfig::from_toml_str(&text).unwrap_err().to_string();
            assert!(err.contains(what) && err.contains("[instruments]"), "{bad}: {err}");
        }
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[instruments]\nfoo = 1\n").is_err());
        // The section alone makes the gateway answer requests itself, over the K23 channel.
        let text = "[tls]\nenabled = false\n[instruments]\nenabled = true\n[redundant_channel.overrides.gateway_data]\nslot_count = 0\n";
        assert!(GatewayConfig::from_toml_str(text)
            .unwrap_err()
            .to_string()
            .contains("gateway_data"));
        let cfg = GatewayConfig::from_toml_str("[tls]\nenabled = false\n[instruments]\nenabled = true\n").unwrap();
        assert!(cfg.serves_any() && !cfg.bars.enabled);
    }

    #[test]
    fn config_files_pull_bars_from_the_proxy_host() {
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let dev = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(dev.bars.enabled);
        assert_eq!(dev.bars.data_addr, "127.0.0.1:9110");
        assert_eq!(dev.data_channel().slot_count, 2);
        let vars = |name: &str| (name == "KUNLUN_PROXY_HOST").then(|| "192.0.2.20".to_string());
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", vars).unwrap();
        let cfg = GatewayConfig::from_toml_str(&text).unwrap();
        assert_eq!(
            (cfg.bars.data_addr.as_str(), cfg.dispatch.addr.as_str()),
            ("192.0.2.20:9110", "192.0.2.20:8080"),
            "data runs beside dispatch"
        );

        let text = kunlun_common::config::expand_env_with(COMPOSE_CONFIG, "gateway.toml", |_| None).unwrap();
        let compose = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(compose.bars.enabled);
        assert_eq!(compose.bars.data_addr, "192.0.2.20:9110");
        assert_eq!(compose.data_channel().slot_count, 2);
        let strip = |b: &BarsSection| BarsSection {
            data_addr: String::new(),
            ..b.clone()
        };
        assert_eq!(format!("{:?}", strip(&dev.bars)), format!("{:?}", strip(&compose.bars)));
    }

    #[test]
    fn config_files_serve_instruments_from_the_proxy_host() {
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let dev = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(dev.instruments.enabled && dev.market.enabled, "pages and notices");
        assert_eq!(
            dev.instruments.data_addr, dev.bars.data_addr,
            "one K23 link for bars and instruments"
        );
        let vars = |name: &str| (name == "KUNLUN_PROXY_HOST").then(|| "192.0.2.20".to_string());
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", vars).unwrap();
        assert_eq!(
            GatewayConfig::from_toml_str(&text).unwrap().instruments.data_addr,
            "192.0.2.20:9110"
        );

        // The deployment template carries the section switched off, pointed at host B.
        let text = kunlun_common::config::expand_env_with(COMPOSE_CONFIG, "gateway.toml", |_| None).unwrap();
        let compose = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(!compose.instruments.enabled);
        assert_eq!(compose.instruments.data_addr, compose.bars.data_addr);
        assert!(
            COMPOSE_CONFIG.lines().any(|l| l.trim() == "[instruments]"),
            "the template names the section"
        );
        let strip = |i: &InstrumentsSection| InstrumentsSection {
            enabled: false,
            data_addr: String::new(),
            ..i.clone()
        };
        assert_eq!(
            format!("{:?}", strip(&dev.instruments)),
            format!("{:?}", strip(&compose.instruments))
        );
        assert_eq!(
            format!("{:?}", strip(&dev.instruments)),
            format!("{:?}", strip(&InstrumentsSection::default())),
            "the defaults"
        );
    }

    #[test]
    fn fills_are_off_by_default_and_checked_when_on() {
        let cfg = GatewayConfig::from_toml_str(
            "[tls]
enabled = false
",
        )
        .unwrap();
        let f = &cfg.fills;
        assert!(!f.enabled && !cfg.serves_any());
        assert_eq!(
            (
                f.data_addr.as_str(),
                f.request_timeout_ms,
                f.max_page_bytes,
                f.max_inflight_per_session,
                f.max_pages_per_sec
            ),
            ("127.0.0.1:9110", 5_000, 49_152, 1, 5)
        );
        assert!(
            GatewayConfig::from_toml_str(
                "[tls]
enabled = false
[fills]
max_pages_per_sec = 0
"
            )
            .is_ok(),
            "a disabled section is not checked"
        );
        for (bad, what) in [
            ("data_addr = \" \"", "data_addr"),
            ("request_timeout_ms = 0", "request_timeout_ms"),
            ("max_page_bytes = 100", "max_page_bytes"),
            ("max_page_bytes = 49153", "max_page_bytes"),
            ("max_inflight_per_session = 0", "max_inflight_per_session"),
            ("max_pages_per_sec = 0", "max_pages_per_sec"),
        ] {
            let err = GatewayConfig::from_toml_str(&format!(
                "[tls]
enabled = false
[fills]
enabled = true
{bad}
"
            ))
            .unwrap_err()
            .to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
        let cfg = GatewayConfig::from_toml_str(
            "[tls]
enabled = false
[fills]
enabled = true
",
        )
        .unwrap();
        assert!(cfg.serves_any() && !cfg.bars.enabled && !cfg.instruments.enabled);
    }

    #[test]
    fn config_files_serve_fills_from_the_proxy_host() {
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let dev = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(dev.fills.enabled);
        assert_eq!(
            dev.fills.data_addr, dev.bars.data_addr,
            "one K23 link for bars, instruments and fills"
        );
        // The deployment template carries the section switched off, pointed at host B.
        let text = kunlun_common::config::expand_env_with(COMPOSE_CONFIG, "gateway.toml", |_| None).unwrap();
        let compose = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(!compose.fills.enabled);
        assert_eq!(compose.fills.data_addr, compose.bars.data_addr);
        let strip = |f: &FillsSection| FillsSection {
            enabled: false,
            data_addr: String::new(),
            ..f.clone()
        };
        assert_eq!(
            format!("{:?}", strip(&dev.fills)),
            format!("{:?}", strip(&compose.fills))
        );
        assert_eq!(
            format!("{:?}", strip(&dev.fills)),
            format!("{:?}", strip(&FillsSection::default())),
            "the defaults"
        );
    }

    /// kunlun-data lets this gateway in: its listener is open to the gateway host.
    #[test]
    fn the_data_service_lets_this_gateway_in() {
        const DATA_DEV: &str = include_str!("../../../configs/dev/data/data.toml");
        const DATA_COMPOSE: &str = include_str!("../../../deploy/compose/data/data.toml");
        let line = |text: &'static str, key: &str| text.lines().find(|l| l.starts_with(key)).unwrap_or_default();
        assert_eq!(line(DATA_DEV, "bind = "), "bind = \"0.0.0.0:9110\"");
        assert!(line(DATA_DEV, "allowed_peers").contains("\"${KUNLUN_GATEWAY_HOST:-127.0.0.1}\""));
        assert!(
            line(DATA_COMPOSE, "allowed_peers").contains("\"192.0.2.10\""),
            "compose data lets kunlun-a in"
        );
    }

    #[test]
    fn manager_is_off_by_default_and_checked_when_on() {
        let cfg = GatewayConfig::from_toml_str("[tls]\nenabled = false\n").unwrap();
        assert!(!cfg.manager.enabled);
        assert_eq!(
            (cfg.manager.system_addr.as_str(), cfg.manager.connect_timeout_ms),
            ("127.0.0.1:7778", 3_000)
        );
        assert!(
            GatewayConfig::from_toml_str("[tls]\nenabled = false\n[manager]\nconnect_timeout_ms = 0\n").is_ok(),
            "a disabled section is not checked"
        );
        for (bad, what) in [
            ("system_addr = \" \"", "system_addr"),
            ("connect_timeout_ms = 0", "connect_timeout_ms"),
        ] {
            let text = format!("[tls]\nenabled = false\n[manager]\nenabled = true\n{bad}\n");
            let err = GatewayConfig::from_toml_str(&text).unwrap_err().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[manager]\nfoo = 1\n").is_err());
        assert!(!cfg.serves_any(), "manager connections do not change the trading relay");
    }

    #[test]
    fn config_files_relay_manager_connections_to_the_proxy_host() {
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let dev = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(dev.manager.enabled);
        assert_eq!(dev.manager.system_addr, "127.0.0.1:7778");
        let vars = |name: &str| (name == "KUNLUN_PROXY_HOST").then(|| "192.0.2.20".to_string());
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", vars).unwrap();
        let cfg = GatewayConfig::from_toml_str(&text).unwrap();
        assert_eq!(
            (cfg.manager.system_addr.as_str(), cfg.dispatch.addr.as_str()),
            ("192.0.2.20:7778", "192.0.2.20:8080"),
            "system runs beside dispatch"
        );

        let text = kunlun_common::config::expand_env_with(COMPOSE_CONFIG, "gateway.toml", |_| None).unwrap();
        let compose = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(compose.manager.enabled);
        assert_eq!(compose.manager.system_addr, "192.0.2.20:7778");
        let strip = |m: &ManagerSection| ManagerSection {
            system_addr: String::new(),
            ..m.clone()
        };
        assert_eq!(
            format!("{:?}", strip(&dev.manager)),
            format!("{:?}", strip(&compose.manager))
        );
    }

    #[test]
    fn client_update_is_off_by_default_and_checked_when_on() {
        let cfg = GatewayConfig::from_toml_str("[tls]\nenabled = false\n").unwrap();
        assert!(!cfg.client_update.enabled);
        assert_eq!(
            (
                cfg.client_update.system_addr.as_str(),
                cfg.client_update.connect_timeout_ms
            ),
            ("127.0.0.1:7780", 3_000)
        );
        assert!(
            GatewayConfig::from_toml_str("[tls]\nenabled = false\n[client_update]\nconnect_timeout_ms = 0\n").is_ok(),
            "a disabled section is not checked"
        );
        for (bad, what) in [
            ("system_addr = \" \"", "system_addr"),
            ("connect_timeout_ms = 0", "connect_timeout_ms"),
        ] {
            let text = format!("[tls]\nenabled = false\n[client_update]\nenabled = true\n{bad}\n");
            let err = GatewayConfig::from_toml_str(&text).unwrap_err().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
        assert!(GatewayConfig::from_toml_str("[tls]\nenabled = false\n[client_update]\nfoo = 1\n").is_err());
        assert!(!cfg.serves_any(), "update connections do not change the trading relay");
    }

    #[test]
    fn config_files_relay_update_connections_to_the_proxy_host() {
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", |_| None).unwrap();
        let dev = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(dev.client_update.enabled);
        assert_eq!(dev.client_update.system_addr, "127.0.0.1:7780");
        let vars = |name: &str| (name == "KUNLUN_PROXY_HOST").then(|| "192.0.2.20".to_string());
        let text = kunlun_common::config::expand_env_with(DEV_CONFIG, "gateway.toml", vars).unwrap();
        let cfg = GatewayConfig::from_toml_str(&text).unwrap();
        assert_eq!(
            (cfg.client_update.system_addr.as_str(), cfg.manager.system_addr.as_str()),
            ("192.0.2.20:7780", "192.0.2.20:7778"),
            "both listeners of kunlun-system"
        );

        // The deployment template carries the section switched off.
        let text = kunlun_common::config::expand_env_with(COMPOSE_CONFIG, "gateway.toml", |_| None).unwrap();
        let compose = GatewayConfig::from_toml_str(&text).unwrap();
        assert!(!compose.client_update.enabled);
        assert_eq!(compose.client_update.system_addr, "192.0.2.20:7780");
        assert!(
            COMPOSE_CONFIG.lines().any(|l| l.trim() == "[client_update]"),
            "the template names the section"
        );
    }

    /// kunlun-system lets this gateway relay update connections: its client-update listener binds
    /// the port the gateway dials and allows the gateway host.
    #[test]
    fn the_system_service_lets_this_gateway_relay_updates() {
        const SYSTEM_DEV: &str = include_str!("../../../configs/dev/system/system.toml");
        const SYSTEM_COMPOSE: &str = include_str!("../../../deploy/compose/system/system.toml");
        let section = |text: &'static str| -> Vec<&'static str> {
            text.lines()
                .skip_while(|l| l.trim() != "[client_update]")
                .skip(1)
                .take_while(|l| !l.starts_with('['))
                .collect()
        };
        let dev = section(SYSTEM_DEV);
        assert!(dev.contains(&"enabled = true"), "{dev:?}");
        assert!(dev.contains(&"bind = \"0.0.0.0:7780\""), "{dev:?}");
        assert!(
            dev.iter()
                .any(|l| l.starts_with("allowed_peers") && l.contains("\"${KUNLUN_GATEWAY_HOST:-127.0.0.1}\"")),
            "{dev:?}"
        );
        let compose = section(SYSTEM_COMPOSE);
        assert!(compose.contains(&"enabled = false"), "the template is off: {compose:?}");
        assert!(compose.contains(&"bind = \"0.0.0.0:7780\""), "{compose:?}");
        assert!(
            compose
                .iter()
                .any(|l| l.starts_with("allowed_peers") && l.contains("\"192.0.2.10\"")),
            "{compose:?}"
        );
    }

    /// kunlun-system lets this gateway relay manager-app connections: its manager listener binds
    /// the port the gateway dials and allows the gateway host.
    #[test]
    fn the_system_service_lets_this_gateway_in() {
        const SYSTEM_DEV: &str = include_str!("../../../configs/dev/system/system.toml");
        const SYSTEM_COMPOSE: &str = include_str!("../../../deploy/compose/system/system.toml");
        let section = |text: &'static str| -> Vec<&'static str> {
            text.lines()
                .skip_while(|l| l.trim() != "[manager]")
                .skip(1)
                .take_while(|l| !l.starts_with('['))
                .collect()
        };
        for system in [SYSTEM_DEV, SYSTEM_COMPOSE] {
            let lines = section(system);
            assert!(lines.contains(&"enabled = true"), "{lines:?}");
            assert!(lines.contains(&"bind = \"0.0.0.0:7778\""), "{lines:?}");
        }
        let peers = |text: &'static str| {
            section(text)
                .into_iter()
                .find(|l| l.starts_with("allowed_peers"))
                .unwrap_or_default()
        };
        assert!(
            peers(SYSTEM_DEV).contains("\"${KUNLUN_GATEWAY_HOST:-127.0.0.1}\""),
            "dev system lets the gateway host in"
        );
        assert!(
            peers(SYSTEM_COMPOSE).contains("\"192.0.2.10\""),
            "compose system lets kunlun-a in"
        );
    }

    /// The quote service's allowlists know this gateway: the subscriber name, and the gateway's
    /// address among the listener's peers.
    #[test]
    fn the_quote_service_lets_this_gateway_in() {
        const QUOTE_DEV: &str = include_str!("../../../configs/dev/quote/quote.toml");
        const QUOTE_COMPOSE: &str = include_str!("../../../deploy/compose/quote/quote.toml");
        for quote in [QUOTE_DEV, QUOTE_COMPOSE] {
            assert!(
                quote.contains("[registry.subscribers.gateway]"),
                "the subscriber gateway is on the allowlist"
            );
        }
        assert!(
            QUOTE_DEV.contains("\"${KUNLUN_GATEWAY_HOST:-127.0.0.1}\""),
            "dev quote lets the gateway host in"
        );
        let peers = QUOTE_COMPOSE
            .lines()
            .find(|l| l.starts_with("allowed_peers"))
            .unwrap_or_default();
        assert!(
            peers.contains("\"203.0.113.10\""),
            "compose quote lets kunlun-a in: {peers}"
        );
    }
}
