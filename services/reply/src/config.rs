//! `reply.toml` configuration.
//!
//! Every section has defaults; missing sections or fields always fall back to defaults. Unknown
//! fields are rejected outright, so a typo cannot silently apply a default.
//!
//! ```toml
//! [reply]
//! logs_dir = "./logs"
//!
//! [intake]
//! bind = "0.0.0.0:4880"
//! allowed_peers = ["127.0.0.1"]
//!
//! [reply_seq]
//! system_addr = "127.0.0.1:7777"
//! increment_max = 1
//! refill_threshold_pct = 10.0
//!
//! [dispatch_link]
//! addr = "127.0.0.1:9102"
//!
//! [position_link]                     # K14 copy of every forwarded report; off by default
//! enabled = false
//! addr = "127.0.0.1:9120"
//! send_deadline_ms = 5
//!
//! [fix_log]
//! fsync_interval_ms = 1000
//!
//! [dead_letter]
//! fsync = true
//!
//! [shutdown]
//! grace_ms = 5000
//!
//! [redundant_channel.overrides.reply_intake]
//! slot_count = 2
//!
//! [redundant_channel.overrides.reply_dispatch]
//! slot_count = 1
//!
//! [redundant_channel.overrides.reply_position]
//! slot_count = 1
//! ```

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::logging::LoggingConfig;
use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;
use kunlun_common::ver11_protocol::MAX_REPLY_SEQ;
use serde::Deserialize;

/// Label of the K6a inbound channel in `[redundant_channel.overrides]`.
pub const LABEL_INTAKE: &str = "reply_intake";
/// Label of the K6b outbound channel in `[redundant_channel.overrides]`.
pub const LABEL_DISPATCH: &str = "reply_dispatch";
/// Label of the K10 system channel in `[redundant_channel.overrides]`.
pub const LABEL_SYSTEM: &str = "system";
/// Label of the K14 outbound channel to position in `[redundant_channel.overrides]`.
pub const LABEL_POSITION: &str = "reply_position";

/// The whole `reply.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplyConfig {
    /// Shared service-level settings
    pub reply: ReplySection,
    /// Logging
    pub logging: LoggingConfig,
    /// K6a inbound
    pub intake: IntakeConfig,
    /// reply_seq sequence range
    pub reply_seq: ReplySeqConfig,
    /// K6b outbound
    pub dispatch_link: DispatchLinkConfig,
    /// K14 outbound copy to position
    pub position_link: PositionLinkConfig,
    /// Raw FIX persistence
    pub fix_log: FixLogConfig,
    /// Failed-reply persistence
    pub dead_letter: DeadLetterConfig,
    /// Shutdown flow
    pub shutdown: ShutdownConfig,
    /// Reliable channel parameters (defaults + per-label overrides)
    pub redundant_channel: RedundantChannelTomlRoot,
}

/// `[reply]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplySection {
    /// Log root directory; fix-log, dead-letter, and sequence-range records all default to
    /// `{logs_dir}/{UTC YYYYMMDD}/`
    pub logs_dir: PathBuf,
    /// Interval (milliseconds) at which counters are written to the log; 0 disables output
    pub metrics_interval_ms: u64,
}

impl Default for ReplySection {
    fn default() -> Self {
        Self {
            logs_dir: PathBuf::from("./logs"),
            metrics_interval_ms: 10_000,
        }
    }
}

/// `[intake]`: K6a listener.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IntakeConfig {
    /// Listener address
    pub bind: String,
    /// Source IPs allowed to connect; an empty list means no restriction
    pub allowed_peers: Vec<IpAddr>,
    /// Queue capacity (messages) between the listener and the worker
    pub queue_capacity: usize,
}

impl Default for IntakeConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:4880".to_string(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            queue_capacity: 4096,
        }
    }
}

/// `[reply_seq]`: requests sequence ranges from system over K10.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplySeqConfig {
    /// system address
    pub system_addr: String,
    /// Upper bound of the increment per allocation; 1 means strictly sequential, anything
    /// greater than 1 increments randomly by `1..=increment_max` each time
    pub increment_max: u64,
    /// Prefetch the next range when the remaining share of the active range drops below this
    /// percentage
    pub refill_threshold_pct: f64,
    /// Timeout (milliseconds) for a single sequence-range request
    pub request_timeout_ms: u64,
    /// Retry interval (milliseconds) after a failed sequence-range request
    pub retry_backoff_ms: u64,
}

impl Default for ReplySeqConfig {
    fn default() -> Self {
        Self {
            system_addr: "127.0.0.1:7777".to_string(),
            increment_max: 1,
            refill_threshold_pct: 10.0,
            request_timeout_ms: 6_000,
            retry_backoff_ms: 2_000,
        }
    }
}

impl ReplySeqConfig {
    /// Request timeout
    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms.max(1))
    }

    /// Retry interval
    pub fn retry_backoff(&self) -> Duration {
        Duration::from_millis(self.retry_backoff_ms.max(1))
    }
}

/// `[dispatch_link]`: K6b outbound.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DispatchLinkConfig {
    /// dispatch reply-intake address
    pub addr: String,
    /// Cap on messages forwarded but still waiting for a dispatch ack; when full, the worker
    /// pauses intake and backpressures order
    pub max_inflight: usize,
    /// Accepted but unused: dispatch ack progress is delivered by the channel itself
    pub ack_poll_interval_ms: u64,
    /// Interval (milliseconds) for resending while dispatch is unavailable
    pub send_retry_backoff_ms: u64,
}

impl Default for DispatchLinkConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:9102".to_string(),
            max_inflight: 65_536,
            ack_poll_interval_ms: 2,
            send_retry_backoff_ms: 200,
        }
    }
}

impl DispatchLinkConfig {
    /// Resend interval
    pub fn send_retry_backoff(&self) -> Duration {
        Duration::from_millis(self.send_retry_backoff_ms.max(1))
    }
}

/// `[position_link]`: K14 outbound copy of every forwarded report to position.
///
/// The copy is best effort and never part of the K6a commit condition: each send waits at most
/// `send_deadline_ms`, and after `breaker_failures` consecutive failed sends the copies are
/// skipped for `breaker_cooldown_ms` before one probe send is tried again. Reports missed in the
/// meantime are recovered by position from reply's fix-log.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PositionLinkConfig {
    /// Whether reports are copied to position
    pub enabled: bool,
    /// position K14 listener address
    pub addr: String,
    /// Longest wait (milliseconds) for one send: write lock plus outbox room
    pub send_deadline_ms: u64,
    /// Consecutive failed sends that open the breaker
    pub breaker_failures: u32,
    /// Time (milliseconds) the breaker stays open before a probe send
    pub breaker_cooldown_ms: u64,
}

impl Default for PositionLinkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: "127.0.0.1:9120".to_string(),
            send_deadline_ms: 5,
            breaker_failures: 3,
            breaker_cooldown_ms: 1_000,
        }
    }
}

impl PositionLinkConfig {
    /// Deadline of one send.
    pub fn send_deadline(&self) -> Duration {
        Duration::from_millis(self.send_deadline_ms.max(1))
    }

    /// Time the breaker stays open.
    pub fn breaker_cooldown(&self) -> Duration {
        Duration::from_millis(self.breaker_cooldown_ms)
    }
}

/// `[fix_log]`: raw FIX persistence.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FixLogConfig {
    /// Whether persistence is enabled
    pub enabled: bool,
    /// Root directory; falls back to `[reply] logs_dir` when unset
    pub dir: Option<PathBuf>,
    /// Write queue capacity (messages); when full, it backpressures the processing pipeline
    pub channel_capacity: usize,
    /// Maximum messages written per batch
    pub batch_max: usize,
    /// fsync interval (milliseconds)
    pub fsync_interval_ms: u64,
    /// Log a warning when a single fsync exceeds this many milliseconds
    pub slow_fsync_warn_ms: u64,
}

impl Default for FixLogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: None,
            channel_capacity: 65_536,
            batch_max: 1_024,
            fsync_interval_ms: 1_000,
            slow_fsync_warn_ms: 200,
        }
    }
}

/// `[dead_letter]`: failed-reply persistence.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeadLetterConfig {
    /// Root directory; falls back to `[reply] logs_dir` when unset
    pub dir: Option<PathBuf>,
    /// Whether to fsync after each write
    pub fsync: bool,
}

impl Default for DeadLetterConfig {
    fn default() -> Self {
        Self { dir: None, fsync: true }
    }
}

impl ReplyConfig {
    /// Root directory actually used by fix-log.
    pub fn fix_log_dir(&self) -> PathBuf {
        self.fix_log.dir.clone().unwrap_or_else(|| self.reply.logs_dir.clone())
    }

    /// Root directory actually used by dead-letter.
    pub fn dead_letter_dir(&self) -> PathBuf {
        self.dead_letter
            .dir
            .clone()
            .unwrap_or_else(|| self.reply.logs_dir.clone())
    }

    /// Root directory for ID-range records.
    pub fn seq_log_dir(&self) -> &Path {
        &self.reply.logs_dir
    }

    /// Validate configuration values and return the first error.
    pub fn validate(&self) -> Result<(), String> {
        if self.intake.bind.trim().is_empty() {
            return Err("[intake] bind must not be empty".into());
        }
        if self.intake.queue_capacity == 0 {
            return Err("[intake] queue_capacity must be greater than zero".into());
        }
        if self.reply_seq.system_addr.trim().is_empty() {
            return Err("[reply_seq] system_addr must not be empty".into());
        }
        if self.reply_seq.increment_max == 0 {
            return Err("[reply_seq] increment_max must be at least 1".into());
        }
        if self.reply_seq.increment_max > MAX_REPLY_SEQ {
            return Err(format!("[reply_seq] increment_max must not exceed {MAX_REPLY_SEQ}"));
        }
        let pct = self.reply_seq.refill_threshold_pct;
        if !(pct > 0.0 && pct < 100.0) {
            return Err(format!(
                "[reply_seq] refill_threshold_pct must be between 0 and 100 (exclusive); got {pct}"
            ));
        }
        if self.dispatch_link.addr.trim().is_empty() {
            return Err("[dispatch_link] addr must not be empty".into());
        }
        if self.dispatch_link.max_inflight == 0 {
            return Err("[dispatch_link] max_inflight must be greater than zero".into());
        }
        if self.fix_log.channel_capacity == 0 || self.fix_log.batch_max == 0 {
            return Err("[fix_log] channel_capacity and batch_max must be greater than zero".into());
        }
        if self.position_link.enabled {
            if self.position_link.addr.trim().is_empty() {
                return Err("[position_link] addr must not be empty".into());
            }
            if self.position_link.send_deadline_ms == 0 {
                return Err("[position_link] send_deadline_ms must be greater than zero".into());
            }
            if self.position_link.breaker_failures == 0 {
                return Err("[position_link] breaker_failures must be at least 1".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_uses_defaults() {
        let cfg: ReplyConfig = kunlun_common::config::parse_toml("").unwrap();
        assert_eq!(cfg.intake.bind, "0.0.0.0:4880");
        assert_eq!(cfg.reply_seq.increment_max, 1);
        assert_eq!(cfg.dispatch_link.addr, "127.0.0.1:9102");
        assert_eq!(cfg.fix_log.fsync_interval_ms, 1_000);
        assert!(!cfg.position_link.enabled);
        assert_eq!(cfg.position_link.addr, "127.0.0.1:9120");
        assert_eq!(cfg.position_link.send_deadline(), Duration::from_millis(5));
        assert_eq!(
            (
                cfg.position_link.breaker_failures,
                cfg.position_link.breaker_cooldown_ms
            ),
            (3, 1_000)
        );
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn sections_and_channel_overrides_parse() {
        let text = r#"
[reply]
logs_dir = "/tmp/x"

[intake]
bind = "127.0.0.1:14880"
allowed_peers = ["127.0.0.1", "::1"]

[reply_seq]
increment_max = 256

[fix_log]
dir = "/tmp/fix"

[redundant_channel.overrides.reply_intake]
slot_count = 2

[redundant_channel.overrides.reply_dispatch]
slot_count = 1

[position_link]
enabled = true
addr = "127.0.0.1:19120"
send_deadline_ms = 20
breaker_failures = 5
breaker_cooldown_ms = 250

[redundant_channel.overrides.reply_position]
slot_count = 1
outbox_high_water_bytes = 4096
"#;
        let cfg: ReplyConfig = kunlun_common::config::parse_toml(text).unwrap();
        cfg.validate().unwrap();
        assert!(cfg.position_link.enabled);
        assert_eq!(cfg.position_link.addr, "127.0.0.1:19120");
        assert_eq!(cfg.position_link.send_deadline(), Duration::from_millis(20));
        assert_eq!(cfg.position_link.breaker_cooldown(), Duration::from_millis(250));
        assert_eq!(
            cfg.redundant_channel.resolve(LABEL_POSITION).outbox_high_water_bytes,
            4096
        );
        assert_eq!(cfg.intake.allowed_peers.len(), 2);
        assert_eq!(cfg.reply_seq.increment_max, 256);
        assert_eq!(cfg.fix_log_dir(), PathBuf::from("/tmp/fix"));
        assert_eq!(cfg.dead_letter_dir(), PathBuf::from("/tmp/x"));
        assert_eq!(cfg.redundant_channel.resolve(LABEL_INTAKE).slot_count, 2);
        assert_eq!(cfg.redundant_channel.resolve(LABEL_DISPATCH).slot_count, 1);
    }

    #[test]
    fn dev_config_file_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/reply/reply.toml");
        // Expanded without any variables: the order host falls back to loopback, and the
        // repeated loopback entry is accepted.
        let raw = std::fs::read_to_string(&path).unwrap();
        let text = kunlun_common::config::expand_env_with(&raw, "reply.toml", |_| None).unwrap();
        let cfg: ReplyConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.intake.bind, "0.0.0.0:4880");
        assert_eq!(cfg.intake.allowed_peers.len(), 2);
        assert_eq!(cfg.dispatch_link.addr, "127.0.0.1:9102");
        assert_eq!(cfg.reply_seq.system_addr, "127.0.0.1:7777");
        assert_eq!(cfg.redundant_channel.resolve(LABEL_INTAKE).slot_count, 2);
        assert_eq!(cfg.redundant_channel.resolve(LABEL_DISPATCH).slot_count, 1);
        assert_eq!(cfg.redundant_channel.resolve(LABEL_SYSTEM).slot_count, 1);
        // The dev cluster feeds position (kunlun-position starts before reply).
        assert!(cfg.position_link.enabled);
        assert_eq!(cfg.position_link.addr, "127.0.0.1:9120");
        assert_eq!(cfg.position_link.send_deadline(), Duration::from_millis(5));
        assert_eq!(cfg.redundant_channel.resolve(LABEL_POSITION).slot_count, 1);
        assert!(
            cfg.redundant_channel
                .resolve(LABEL_POSITION)
                .seq_rebase_resend_sent_frames
        );
    }

    #[test]
    fn unknown_field_is_rejected() {
        let r: Result<ReplyConfig, _> = kunlun_common::config::parse_toml("[intake]\nbnid = \"x\"\n");
        assert!(r.is_err());
    }

    #[test]
    fn validate_rejects_bad_values() {
        let mut cfg = ReplyConfig::default();
        cfg.reply_seq.increment_max = 0;
        assert!(cfg.validate().is_err());
        let mut cfg = ReplyConfig::default();
        cfg.reply_seq.refill_threshold_pct = 100.0;
        assert!(cfg.validate().is_err());
        let mut cfg = ReplyConfig::default();
        cfg.dispatch_link.max_inflight = 0;
        assert!(cfg.validate().is_err());
        // Position link values are checked only when the link is enabled.
        let mut cfg = ReplyConfig::default();
        cfg.position_link.addr = String::new();
        cfg.position_link.breaker_failures = 0;
        assert!(cfg.validate().is_ok());
        cfg.position_link.enabled = true;
        assert!(cfg.validate().unwrap_err().contains("[position_link] addr"));
        cfg.position_link.addr = "127.0.0.1:9120".into();
        assert!(cfg.validate().unwrap_err().contains("breaker_failures"));
        cfg.position_link.breaker_failures = 1;
        cfg.position_link.send_deadline_ms = 0;
        assert!(cfg.validate().unwrap_err().contains("send_deadline_ms"));
    }
}
