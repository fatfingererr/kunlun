//! `[data_log]`: a service's connection to kunlun-data for business log events and audit records.
//!
//! ```toml
//! [data_log]
//! enabled = false                       # true: start the reporter and connect to kunlun-data
//! addr = "127.0.0.1:9110"               # kunlun-data [ingest] bind
//! queue_capacity = 100000               # items waiting for the background task; full: drop and count
//! buffer_size = 10000                   # items that arm the short delay before a batch is sent
//! delay_timer_ms = 50
//! flush_interval_ms = 1000              # a batch is sent at least this often
//! max_send_bytes = 8388608              # upper bound of one payload
//! estimated_event_size_bytes = 1500     # first guess of items per payload (max_send_bytes / this)
//! flush_timeout_ms = 3000               # bound of a flush, for example at shutdown
//! stats_interval_ms = 10000             # health checks of the reporter counters; 0 disables them
//! warning_delay_ms = 5000
//! warning_repeat_ms = 30000
//!
//! [redundant_channel.overrides.data_log]
//! ack_model = "cumulative"
//! slot_count = 1
//! ```
//!
//! The section is disabled by default: the service then opens no connection and the reporter
//! records nothing. The `data_log` channel always uses cumulative acknowledgments, because
//! kunlun-data acknowledges a payload only after its rows are stored; [`channel_config`] applies
//! that and the single-slot default on top of the service's `[redundant_channel]` section.

use std::time::Duration;

use serde::Deserialize;

use crate::redundant_channel::AckModel;
use crate::redundant_channel_config::{
    RedundantChannelOverrideToml, RedundantChannelTomlRoot, ResolvedRedundantChannelConfig,
};
use crate::uds_mux_protocol::MAX_PAYLOAD_LEN;

/// Label of the channel in `[redundant_channel.overrides]`.
pub const CHANNEL_LABEL: &str = "data_log";
/// Default kunlun-data address (the default `[ingest] bind` of kunlun-data).
pub const DEFAULT_ADDR: &str = "127.0.0.1:9110";
/// Connection slots of the `data_log` channel unless the override sets `slot_count`: kunlun-data
/// runs as a single instance on the same host.
pub const DEFAULT_SLOT_COUNT: usize = 1;
/// Smallest `max_send_bytes`.
pub const MIN_SEND_BYTES: usize = 4 * 1024;
/// Largest `max_send_bytes`: a quarter of the envelope payload limit.
pub const MAX_SEND_BYTES: usize = (MAX_PAYLOAD_LEN as usize) / 4;

/// `[data_log]`
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataLogConfig {
    /// Whether the reporter runs; when false, nothing is sent and no connection is opened
    pub enabled: bool,
    /// kunlun-data K11 address (`host:port`)
    pub addr: String,
    /// Capacity of the queue between `record()` and the background task (items); when it is full,
    /// further items are dropped and counted
    pub queue_capacity: usize,
    /// Number of buffered items that arms the short delay timer
    pub buffer_size: usize,
    /// Delay after `buffer_size` items before the batch is sent, so that more items join it
    /// (milliseconds)
    pub delay_timer_ms: u64,
    /// Interval of the timer that sends whatever is buffered (milliseconds)
    pub flush_interval_ms: u64,
    /// Upper bound of one payload (bytes); larger batches are split
    pub max_send_bytes: usize,
    /// Estimated encoded size of one item (bytes); sets the first split of a batch
    pub estimated_event_size_bytes: usize,
    /// Upper bound of a flush: how long it waits for kunlun-data to acknowledge (milliseconds)
    pub flush_timeout_ms: u64,
    /// Interval of the reporter health checks (queue depth, drops, stalled delivery)
    /// (milliseconds); 0 disables them
    pub stats_interval_ms: u64,
    /// How long delivery must stay stalled before the first warning (milliseconds)
    pub warning_delay_ms: u64,
    /// Interval of repeated warnings while delivery stays stalled (milliseconds)
    pub warning_repeat_ms: u64,
}

impl Default for DataLogConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: DEFAULT_ADDR.to_string(),
            queue_capacity: 100_000,
            buffer_size: 10_000,
            delay_timer_ms: 50,
            flush_interval_ms: 1_000,
            max_send_bytes: 8 * 1024 * 1024,
            estimated_event_size_bytes: 1_500,
            flush_timeout_ms: 3_000,
            stats_interval_ms: 10_000,
            warning_delay_ms: 5_000,
            warning_repeat_ms: 30_000,
        }
    }
}

impl DataLogConfig {
    /// Check the value ranges; the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        if self.addr.trim().is_empty() {
            return Err("[data_log] addr must not be empty".into());
        }
        if self.queue_capacity == 0 {
            return Err("[data_log] queue_capacity must be at least 1".into());
        }
        if self.buffer_size == 0 {
            return Err("[data_log] buffer_size must be at least 1".into());
        }
        if self.flush_interval_ms == 0 {
            return Err("[data_log] flush_interval_ms must be at least 1".into());
        }
        if !(MIN_SEND_BYTES..=MAX_SEND_BYTES).contains(&self.max_send_bytes) {
            return Err(format!(
                "[data_log] max_send_bytes must be between {MIN_SEND_BYTES} and {MAX_SEND_BYTES}"
            ));
        }
        if self.estimated_event_size_bytes == 0 {
            return Err("[data_log] estimated_event_size_bytes must be at least 1".into());
        }
        if self.flush_timeout_ms == 0 {
            return Err("[data_log] flush_timeout_ms must be at least 1".into());
        }
        Ok(())
    }

    /// Items per payload before the size check: `max_send_bytes / estimated_event_size_bytes`,
    /// at least 1.
    pub fn items_per_payload(&self) -> usize {
        (self.max_send_bytes / self.estimated_event_size_bytes.max(1)).max(1)
    }

    /// Short delay timer.
    pub fn delay_timer(&self) -> Duration {
        Duration::from_millis(self.delay_timer_ms)
    }

    /// Flush timer interval.
    pub fn flush_interval(&self) -> Duration {
        Duration::from_millis(self.flush_interval_ms.max(1))
    }

    /// Flush bound.
    pub fn flush_timeout(&self) -> Duration {
        Duration::from_millis(self.flush_timeout_ms.max(1))
    }
}

/// The `data_log` override used when a service lists none: cumulative acknowledgments, one slot.
pub fn default_channel_override() -> RedundantChannelOverrideToml {
    RedundantChannelOverrideToml {
        ack_model: Some("cumulative".to_string()),
        slot_count: Some(DEFAULT_SLOT_COUNT),
        ..RedundantChannelOverrideToml::default()
    }
}

/// Settings of the `data_log` channel from a service's `[redundant_channel]` section.
///
/// `[redundant_channel.overrides.data_log]` applies over the defaults as for any channel, except
/// that `slot_count` defaults to [`DEFAULT_SLOT_COUNT`] instead of the section default, and the
/// ack model is always cumulative: kunlun-data acknowledges stored rows cumulatively, so any other
/// model would either never release the outbox or release it before the rows are stored.
pub fn channel_config(root: &RedundantChannelTomlRoot) -> ResolvedRedundantChannelConfig {
    let mut root = root.clone();
    let entry = root
        .overrides
        .entry(CHANNEL_LABEL.to_string())
        .or_insert_with(default_channel_override);
    if entry.slot_count.is_none() {
        entry.slot_count = Some(DEFAULT_SLOT_COUNT);
    }
    let mut resolved = root.resolve(CHANNEL_LABEL);
    if !matches!(resolved.ack_model, AckModel::Cumulative) {
        tracing::warn!(
            "common.data_log: channel.ack_model.forced configured={:?} used=cumulative hint=\"kunlun-data acknowledges cumulatively; remove ack_model from [redundant_channel.overrides.data_log]\"",
            resolved.ack_model
        );
        resolved.ack_model = AckModel::Cumulative;
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redundant_channel_config::load_from_toml_str;

    #[derive(Debug, Deserialize)]
    struct Wrapper {
        #[serde(default)]
        data_log: DataLogConfig,
    }

    fn parse(text: &str) -> Result<DataLogConfig, toml::de::Error> {
        toml::from_str::<Wrapper>(text).map(|w| w.data_log)
    }

    #[test]
    fn defaults_are_disabled_and_valid() {
        let cfg = DataLogConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.addr, "127.0.0.1:9110");
        assert_eq!(cfg.queue_capacity, 100_000);
        assert_eq!(cfg.buffer_size, 10_000);
        assert_eq!(cfg.delay_timer_ms, 50);
        assert_eq!(cfg.flush_interval_ms, 1_000);
        assert_eq!(cfg.max_send_bytes, 8_388_608);
        assert_eq!(cfg.estimated_event_size_bytes, 1_500);
        assert_eq!(cfg.items_per_payload(), 5_592);
        assert!(cfg.validate().is_ok());
        assert_eq!(parse("").unwrap(), cfg);
        assert_eq!(parse("[data_log]\n").unwrap(), cfg);
    }

    #[test]
    fn fields_parse_and_unknown_keys_are_rejected() {
        let cfg = parse(
            r#"
[data_log]
enabled = true
addr = "10.0.0.5:9110"
queue_capacity = 10
buffer_size = 4
delay_timer_ms = 0
flush_interval_ms = 20
max_send_bytes = 65536
estimated_event_size_bytes = 100
flush_timeout_ms = 500
stats_interval_ms = 0
warning_delay_ms = 1
warning_repeat_ms = 2
"#,
        )
        .unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.addr, "10.0.0.5:9110");
        assert_eq!((cfg.queue_capacity, cfg.buffer_size), (10, 4));
        assert_eq!(cfg.delay_timer(), Duration::ZERO);
        assert_eq!(cfg.flush_interval(), Duration::from_millis(20));
        assert_eq!(cfg.items_per_payload(), 655);
        assert_eq!(cfg.flush_timeout(), Duration::from_millis(500));
        assert_eq!(
            (cfg.stats_interval_ms, cfg.warning_delay_ms, cfg.warning_repeat_ms),
            (0, 1, 2)
        );
        assert!(cfg.validate().is_ok());

        let err = parse("[data_log]\nenable = true\n").unwrap_err();
        assert!(err.to_string().contains("enable"), "{err}");
    }

    #[test]
    fn out_of_range_values_are_rejected() {
        let bad = [
            (
                "addr",
                DataLogConfig {
                    addr: " ".into(),
                    ..DataLogConfig::default()
                },
            ),
            (
                "queue_capacity",
                DataLogConfig {
                    queue_capacity: 0,
                    ..DataLogConfig::default()
                },
            ),
            (
                "buffer_size",
                DataLogConfig {
                    buffer_size: 0,
                    ..DataLogConfig::default()
                },
            ),
            (
                "flush_interval_ms",
                DataLogConfig {
                    flush_interval_ms: 0,
                    ..DataLogConfig::default()
                },
            ),
            (
                "max_send_bytes",
                DataLogConfig {
                    max_send_bytes: MIN_SEND_BYTES - 1,
                    ..DataLogConfig::default()
                },
            ),
            (
                "max_send_bytes",
                DataLogConfig {
                    max_send_bytes: MAX_SEND_BYTES + 1,
                    ..DataLogConfig::default()
                },
            ),
            (
                "estimated_event_size_bytes",
                DataLogConfig {
                    estimated_event_size_bytes: 0,
                    ..DataLogConfig::default()
                },
            ),
            (
                "flush_timeout_ms",
                DataLogConfig {
                    flush_timeout_ms: 0,
                    ..DataLogConfig::default()
                },
            ),
        ];
        for (field, cfg) in bad {
            let err = cfg.validate().unwrap_err();
            assert!(err.contains(field) && err.starts_with("[data_log]"), "{field}: {err}");
        }
        let edges = DataLogConfig {
            max_send_bytes: MIN_SEND_BYTES,
            estimated_event_size_bytes: usize::MAX,
            ..DataLogConfig::default()
        };
        assert!(edges.validate().is_ok());
        assert_eq!(edges.items_per_payload(), 1);
    }

    #[test]
    fn channel_defaults_to_one_cumulative_slot() {
        let root = load_from_toml_str("").unwrap();
        let r = channel_config(&root);
        assert_eq!(r.label, "data_log");
        assert!(matches!(r.ack_model, AckModel::Cumulative));
        assert_eq!(r.slot_count, 1);
        assert_eq!(r.outbox_high_water_bytes, 64 * 1024 * 1024);
        assert_eq!(r.shards, 0);
        let rt = r.to_runtime("account ", crate::uds_mux_protocol::SHARD_ID_NONE);
        assert_eq!(rt.channel_label, "data_log");
        assert_eq!(rt.slot_count, 1);
    }

    #[test]
    fn channel_override_applies_but_the_ack_model_stays_cumulative() {
        let root = load_from_toml_str(
            r#"
[redundant_channel.defaults]
slot_count = 2
heartbeat_interval_ms = 700

[redundant_channel.overrides.data_log]
ack_model = "resend"
reconnect_backoff_max_us = 200000
"#,
        )
        .unwrap();
        let r = channel_config(&root);
        assert!(matches!(r.ack_model, AckModel::Cumulative));
        assert_eq!(
            r.slot_count, 1,
            "the section default slot_count does not apply to data_log"
        );
        assert_eq!(r.heartbeat_interval_ms, 700);
        assert_eq!(r.reconnect_backoff_max_us, 200_000);

        let root = load_from_toml_str("[redundant_channel.overrides.data_log]\nslot_count = 2\n").unwrap();
        assert_eq!(channel_config(&root).slot_count, 2);
        // Other channels are untouched.
        assert_eq!(root.resolve("system").slot_count, 2);
    }

    #[test]
    fn default_override_matches_the_documented_block() {
        let o = default_channel_override();
        assert_eq!(o.ack_model.as_deref(), Some("cumulative"));
        assert_eq!(o.slot_count, Some(1));
        let documented =
            load_from_toml_str("[redundant_channel.overrides.data_log]\nack_model = \"cumulative\"\nslot_count = 1\n")
                .unwrap();
        let a = channel_config(&documented);
        let b = channel_config(&RedundantChannelTomlRoot::default());
        assert_eq!(
            (a.slot_count, a.outbox_high_water_bytes, a.heartbeat_interval_ms),
            (b.slot_count, b.outbox_high_water_bytes, b.heartbeat_interval_ms)
        );
    }
}
